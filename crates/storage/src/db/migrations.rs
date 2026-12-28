//! Deterministic forward-only SQLite migrations keyed by `PRAGMA user_version`.

use domain::model::{HostKeyNaturalKey, HostPatternKind, SyncEntityKind};
use domain::{DomainError, DomainResult};
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, Transaction, TransactionBehavior};

/// Current supported SQLite schema version.
pub const SCHEMA_VERSION: i64 = 3;

const INITIAL_SCHEMA_SQL: &str = r#"
CREATE TABLE folders (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    parent_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE identities (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    username TEXT NOT NULL,
    auth_method TEXT NOT NULL,
    secret_ref TEXT,
    passphrase_ref TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE servers (
    id TEXT PRIMARY KEY,
    folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    host TEXT NOT NULL,
    port INTEGER NOT NULL DEFAULT 22,
    username TEXT,
    identity_id TEXT REFERENCES identities(id) ON DELETE SET NULL,
    auth_method TEXT,
    secret_ref TEXT,
    passphrase_ref TEXT,
    transport_kind TEXT NOT NULL,
    transport_config_json TEXT NOT NULL,
    keepalive_interval_secs INTEGER NOT NULL DEFAULT 30,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE host_keys (
    id TEXT PRIMARY KEY,
    host_pattern_kind TEXT NOT NULL DEFAULT 'exact' CHECK (host_pattern_kind IN ('exact', 'hashed_hmac_sha1')),
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    algorithm TEXT NOT NULL,
    public_key_blob BLOB NOT NULL,
    fingerprint_sha256 TEXT NOT NULL,
    trust_state TEXT NOT NULL DEFAULT 'trusted' CHECK (trust_state IN ('trusted', 'revoked')),
    first_seen_ms INTEGER NOT NULL,
    last_seen_ms INTEGER NOT NULL,
    UNIQUE(host_pattern_kind, host, port, algorithm, fingerprint_sha256)
);

CREATE TABLE app_settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_servers_folder_id ON servers(folder_id);
CREATE INDEX idx_host_keys_host_port ON host_keys(host_pattern_kind, host, port);
CREATE UNIQUE INDEX idx_host_keys_single_trusted
    ON host_keys(host_pattern_kind, host, port, algorithm)
    WHERE trust_state = 'trusted';
"#;

const WORKFLOW_SCHEMA_SQL: &str = r#"
CREATE TABLE snippets (
    id TEXT PRIMARY KEY,
    folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    command TEXT NOT NULL,
    tags_json TEXT NOT NULL DEFAULT '[]',
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE port_forwards (
    id TEXT PRIMARY KEY,
    server_id TEXT NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('local', 'remote', 'dynamic_socks5')),
    bind_host TEXT NOT NULL DEFAULT '127.0.0.1',
    bind_port INTEGER NOT NULL,
    target_host TEXT,
    target_port INTEGER,
    auto_start_on_connect INTEGER NOT NULL DEFAULT 0 CHECK (auto_start_on_connect IN (0, 1)),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_snippets_folder_id ON snippets(folder_id);
CREATE INDEX idx_port_forwards_server_id ON port_forwards(server_id);
"#;

const REMOTE_SYNC_SCHEMA_SQL: &str = r#"
CREATE TABLE remote_desktops (
    id TEXT PRIMARY KEY,
    server_id TEXT REFERENCES servers(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    protocol TEXT NOT NULL CHECK (protocol IN ('vnc', 'rdp')),
    host TEXT NOT NULL,
    port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    username TEXT,
    domain TEXT,
    secret_ref TEXT,
    transport_json TEXT NOT NULL,
    options_json TEXT NOT NULL,
    tls_fingerprint_sha256 TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE sync_tombstones (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    deleted_at_ms INTEGER NOT NULL,
    device_id TEXT NOT NULL,
    PRIMARY KEY (entity_kind, entity_id)
);

CREATE TABLE sync_state (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_remote_desktops_server_id ON remote_desktops(server_id);
CREATE INDEX idx_sync_tombstones_deleted_at ON sync_tombstones(deleted_at_ms);

CREATE TRIGGER app_settings_current_schema_insert BEFORE INSERT ON app_settings
WHEN NEW.key = 'app_settings' AND (
    json_type(NEW.value_json, '$.sync') IS NOT 'object'
    OR COALESCE(json_type(NEW.value_json, '$.use_local_vault'), '') NOT IN ('true', 'false')
    OR json_type(NEW.value_json, '$.local_vault_auto_lock_mins') IS NOT 'integer'
)
BEGIN
    SELECT RAISE(ABORT, 'app settings require a schema 3 client');
END;

CREATE TRIGGER app_settings_current_schema_update BEFORE UPDATE ON app_settings
WHEN NEW.key = 'app_settings' AND (
    json_type(NEW.value_json, '$.sync') IS NOT 'object'
    OR COALESCE(json_type(NEW.value_json, '$.use_local_vault'), '') NOT IN ('true', 'false')
    OR json_type(NEW.value_json, '$.local_vault_auto_lock_mins') IS NOT 'integer'
)
BEGIN
    SELECT RAISE(ABORT, 'app settings require a schema 3 client');
END;
"#;

/// Install the canonical host-key identity function on every storage connection, including
/// connections opening an already-migrated database.
fn register_sync_functions(connection: &Connection) -> DomainResult<()> {
    connection
        .create_scalar_function(
            "host_key_sync_entity_id",
            5,
            FunctionFlags::SQLITE_UTF8
                | FunctionFlags::SQLITE_DETERMINISTIC
                | FunctionFlags::SQLITE_INNOCUOUS,
            |context| {
                let kind = context
                    .get::<String>(0)?
                    .parse::<HostPatternKind>()
                    .map_err(|err| rusqlite::Error::UserFunctionError(Box::new(err)))?;
                let key = HostKeyNaturalKey::new(
                    kind,
                    &context.get::<String>(1)?,
                    context.get::<u16>(2)?,
                    &context.get::<String>(3)?,
                    &context.get::<String>(4)?,
                );
                Ok(key.sync_entity_id())
            },
        )
        .map_err(|err| DomainError::Storage(format!("register host-key sync identity: {err}")))
}

/// Tracking lives at the table boundary so cascades, known_hosts imports and replacement of
/// trusted host keys obey the same transaction semantics as ordinary repository edits.
fn create_sync_tracking_triggers(transaction: &Transaction<'_>) -> DomainResult<()> {
    for (table, kind, updated_at) in [
        ("folders", SyncEntityKind::Folder, "updated_at_ms"),
        ("identities", SyncEntityKind::Identity, "updated_at_ms"),
        ("servers", SyncEntityKind::Server, "updated_at_ms"),
        ("host_keys", SyncEntityKind::HostKey, "last_seen_ms"),
        ("snippets", SyncEntityKind::Snippet, "updated_at_ms"),
        (
            "port_forwards",
            SyncEntityKind::PortForward,
            "updated_at_ms",
        ),
        (
            "remote_desktops",
            SyncEntityKind::RemoteDesktop,
            "updated_at_ms",
        ),
    ] {
        let clear_older = format!("deleted_at_ms < NEW.{updated_at}");
        let (old_id, new_id, clear_condition) = if kind == SyncEntityKind::HostKey {
            (
                "host_key_sync_entity_id(OLD.host_pattern_kind, OLD.host, OLD.port, OLD.algorithm, OLD.fingerprint_sha256)",
                "host_key_sync_entity_id(NEW.host_pattern_kind, NEW.host, NEW.port, NEW.algorithm, NEW.fingerprint_sha256)",
                format!("({clear_older} OR NEW.trust_state = 'revoked')"),
            )
        } else {
            ("OLD.id", "NEW.id", clear_older)
        };
        // A revived owner supersedes any SecretBundle tombstone left from when its
        // secret was cleared, so clear that kind alongside the owner's own tombstone.
        let secret_clear = if matches!(
            kind,
            SyncEntityKind::Identity | SyncEntityKind::Server | SyncEntityKind::RemoteDesktop
        ) {
            format!(
                "\n                DELETE FROM sync_tombstones WHERE entity_kind = 'secret_bundle' AND entity_id = {new_id} AND {clear_condition};"
            )
        } else {
            String::new()
        };
        let kind = kind.as_str();
        transaction.execute_batch(&format!(r#"
            DROP TRIGGER IF EXISTS sync_{table}_delete;
            DROP TRIGGER IF EXISTS sync_{table}_insert;
            DROP TRIGGER IF EXISTS sync_{table}_update;

            CREATE TRIGGER sync_{table}_delete AFTER DELETE ON {table} BEGIN
                INSERT INTO sync_tombstones (entity_kind, entity_id, deleted_at_ms, device_id)
                SELECT '{kind}', {old_id}, MAX(CAST(unixepoch('subsec') * 1000 AS INTEGER), OLD.{updated_at}), device_id
                FROM (SELECT json_extract(value_json, '$.sync.device_id') AS device_id FROM app_settings WHERE key = 'app_settings')
                WHERE typeof(device_id) = 'text' AND length(trim(device_id)) > 0
                ON CONFLICT(entity_kind, entity_id) DO UPDATE SET
                    deleted_at_ms = excluded.deleted_at_ms, device_id = excluded.device_id
                WHERE excluded.deleted_at_ms > sync_tombstones.deleted_at_ms
                    OR (excluded.deleted_at_ms = sync_tombstones.deleted_at_ms AND excluded.device_id > sync_tombstones.device_id);
            END;

            CREATE TRIGGER sync_{table}_insert AFTER INSERT ON {table} BEGIN
                DELETE FROM sync_tombstones WHERE entity_kind = '{kind}' AND entity_id = {new_id}
                    AND {clear_condition};{secret_clear}
            END;

            CREATE TRIGGER sync_{table}_update AFTER UPDATE ON {table} BEGIN
                DELETE FROM sync_tombstones WHERE entity_kind = '{kind}' AND entity_id = {new_id}
                    AND {clear_condition};{secret_clear}
            END;
        "#)).map_err(|err| DomainError::Storage(format!("create sync tracking triggers for {table}: {err}")))?;
    }
    Ok(())
}

/// Apply all pending schema migrations forward inside transactions.
pub fn run_migrations(connection: &mut Connection) -> DomainResult<()> {
    register_sync_functions(connection)?;
    // Serialize concurrent openers before reading the version so migrations cannot race.
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|err| {
            DomainError::Storage(format!("failed to begin migration transaction: {err}"))
        })?;
    let current_version: i64 = transaction
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .map_err(|err| {
            DomainError::Storage(format!("failed to read PRAGMA user_version: {err}"))
        })?;

    if !(0..=SCHEMA_VERSION).contains(&current_version) {
        return Err(DomainError::Storage(format!(
            "database schema version {current_version} is outside the supported range 0..={SCHEMA_VERSION}"
        )));
    }

    if current_version < 1 {
        transaction
            .execute_batch(INITIAL_SCHEMA_SQL)
            .map_err(|err| {
                DomainError::Storage(format!("failed to apply initial schema: {err}"))
            })?;
    }

    if current_version < 2 {
        transaction
            .execute_batch(WORKFLOW_SCHEMA_SQL)
            .map_err(|err| {
                DomainError::Storage(format!("failed to apply workflow schema: {err}"))
            })?;
    }
    if current_version < 3 {
        transaction
            .execute_batch(REMOTE_SYNC_SCHEMA_SQL)
            .map_err(|err| {
                DomainError::Storage(format!(
                    "failed to apply remote desktop and sync schema: {err}"
                ))
            })?;
        create_sync_tracking_triggers(&transaction)?;
        transaction
            .pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(|err| {
                DomainError::Storage(format!("failed to update PRAGMA user_version: {err}"))
            })?;
    } else {
        // Already-migrated databases keep the trigger definitions from the code that
        // migrated them; refresh them so trigger fixes apply without a version bump.
        create_sync_tracking_triggers(&transaction)?;
    }

    transaction.commit().map_err(|err| {
        DomainError::Storage(format!("failed to commit migration transaction: {err}"))
    })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(connection: &Connection) -> i64 {
        connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    fn initial_database() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(INITIAL_SCHEMA_SQL).unwrap();
        connection.pragma_update(None, "user_version", 1).unwrap();
        connection
    }

    #[test]
    fn upgrades_existing_rows_and_is_idempotent() {
        let mut connection = initial_database();
        connection.execute_batch(r#"
            PRAGMA foreign_keys = ON;
            INSERT INTO folders (id, name, created_at_ms, updated_at_ms)
                VALUES ('8f4849f8-10f1-4fde-95a7-a022f23896fe', 'Backends', 10, 20);
            INSERT INTO servers (id, folder_id, name, host, transport_kind, transport_config_json, created_at_ms, updated_at_ms)
                VALUES ('24b6e422-3dfa-4d0e-8dd4-6c1ccbce8692', '8f4849f8-10f1-4fde-95a7-a022f23896fe', 'Node', 'node.internal', 'direct_tcp', '{"kind":"direct_tcp"}', 30, 40);
            INSERT INTO host_keys (id, host, port, algorithm, public_key_blob, fingerprint_sha256, first_seen_ms, last_seen_ms)
                VALUES ('45b0c8e8-e04a-4bee-a117-f52f8d81a075', 'node.internal', 22, 'ssh-ed25519', X'0102', 'SHA256:fixture', 50, 60);
        "#).unwrap();
        let prior_rows: Vec<String> = [
            "SELECT * FROM folders",
            "SELECT * FROM servers",
            "SELECT * FROM host_keys",
        ]
        .into_iter()
        .map(|query| snapshot_row(&connection, query))
        .collect();
        run_migrations(&mut connection).unwrap();
        run_migrations(&mut connection).unwrap();
        assert_eq!(version(&connection), SCHEMA_VERSION);
        for (query, expected) in [
            "SELECT * FROM folders",
            "SELECT * FROM servers",
            "SELECT * FROM host_keys",
        ]
        .into_iter()
        .zip(prior_rows)
        {
            assert_eq!(snapshot_row(&connection, query), expected);
        }
        let objects: i64 = connection.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name IN ('snippets', 'port_forwards', 'idx_snippets_folder_id', 'idx_port_forwards_server_id', 'remote_desktops', 'sync_tombstones', 'sync_state', 'idx_remote_desktops_server_id', 'idx_sync_tombstones_deleted_at')", [], |row| row.get(0)).unwrap();
        assert_eq!(objects, 9);
    }

    fn snapshot_row(connection: &Connection, query: &str) -> String {
        connection
            .query_row(query, [], |row| {
                let values = (0..row.as_ref().column_count())
                    .map(|index| row.get::<_, rusqlite::types::Value>(index))
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(format!("{values:?}"))
            })
            .unwrap()
    }

    #[test]
    fn fresh_database_reaches_current_schema() {
        let mut connection = Connection::open_in_memory().unwrap();
        run_migrations(&mut connection).unwrap();
        assert_eq!(version(&connection), SCHEMA_VERSION);
        assert_eq!(version(&connection), 3);
    }

    #[test]
    fn upgrades_workflow_schema_preserving_all_prior_tables() {
        let mut connection = initial_database();
        connection.execute_batch(WORKFLOW_SCHEMA_SQL).unwrap();
        connection.pragma_update(None, "user_version", 2).unwrap();
        connection.execute_batch(r#"
            PRAGMA foreign_keys = ON;
            INSERT INTO folders (id, name, created_at_ms, updated_at_ms) VALUES ('folder', 'Folder', 1, 2);
            INSERT INTO identities (id, name, username, auth_method, created_at_ms, updated_at_ms) VALUES ('identity', 'Identity', 'user', 'ssh_agent', 1, 2);
            INSERT INTO servers (id, folder_id, name, host, identity_id, transport_kind, transport_config_json, created_at_ms, updated_at_ms) VALUES ('server', 'folder', 'Server', 'localhost', 'identity', 'direct_tcp', '{"kind":"direct_tcp"}', 1, 2);
            INSERT INTO host_keys (id, host, port, algorithm, public_key_blob, fingerprint_sha256, first_seen_ms, last_seen_ms) VALUES ('hostkey', 'localhost', 22, 'ssh-ed25519', X'01', 'SHA256:fixture', 1, 2);
            INSERT INTO app_settings VALUES ('app_settings', '{}', 1);
            INSERT INTO snippets (id, folder_id, name, command, created_at_ms, updated_at_ms) VALUES ('snippet', 'folder', 'Snippet', 'date', 1, 2);
            INSERT INTO port_forwards (id, server_id, name, kind, bind_port, target_host, target_port, created_at_ms, updated_at_ms) VALUES ('forward', 'server', 'Forward', 'local', 8080, 'localhost', 80, 1, 2);
        "#).unwrap();
        let tables = [
            "folders",
            "identities",
            "servers",
            "host_keys",
            "app_settings",
            "snippets",
            "port_forwards",
        ];
        let snapshots: Vec<_> = tables
            .iter()
            .map(|table| snapshot_row(&connection, &format!("SELECT * FROM {table}")))
            .collect();
        run_migrations(&mut connection).unwrap();
        assert_eq!(version(&connection), 3);
        for (table, snapshot) in tables.iter().zip(snapshots) {
            assert_eq!(
                snapshot_row(&connection, &format!("SELECT * FROM {table}")),
                snapshot
            );
        }
    }

    #[test]
    fn failed_remote_sync_migration_rolls_back_to_workflow_schema() {
        let mut connection = initial_database();
        connection.execute_batch(WORKFLOW_SCHEMA_SQL).unwrap();
        connection.pragma_update(None, "user_version", 2).unwrap();
        connection
            .execute_batch("CREATE TABLE sync_state (key TEXT PRIMARY KEY);")
            .unwrap();
        assert!(run_migrations(&mut connection).is_err());
        assert_eq!(version(&connection), 2);
        let new_tables: i64 = connection.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name IN ('remote_desktops', 'sync_tombstones')", [], |row| row.get(0)).unwrap();
        assert_eq!(new_tables, 0);
    }

    #[test]
    fn upgraded_database_rejects_settings_writes_from_an_already_open_old_client() {
        use domain::model::{AppSettings, SyncSettings};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.db");
        let old_client = Connection::open(&path).unwrap();
        old_client.execute_batch(INITIAL_SCHEMA_SQL).unwrap();
        old_client.execute_batch(WORKFLOW_SCHEMA_SQL).unwrap();
        old_client.pragma_update(None, "user_version", 2).unwrap();
        let legacy = r#"{"ui_locale":"en","ui_theme":"system","terminal":{"font_family":"Fixture","font_size":12.0,"theme_name":"theme","scrollback_lines":100,"paste_protection":true,"osc52_policy":"disabled"}}"#;
        old_client
            .execute(
                "INSERT INTO app_settings VALUES ('app_settings', ?1, 1)",
                [legacy],
            )
            .unwrap();

        let mut new_client = Connection::open(&path).unwrap();
        run_migrations(&mut new_client).unwrap();
        let saved_legacy: String = new_client
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = 'app_settings'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(saved_legacy, legacy);
        let mut settings: AppSettings = serde_json::from_str(&saved_legacy).unwrap();
        assert_eq!(settings.sync, SyncSettings::default());
        settings.sync.device_id = Some("configured-device".into());
        settings.use_local_vault = true;
        settings.local_vault_auto_lock_mins = 15;
        let current = serde_json::to_string(&settings).unwrap();
        new_client
            .execute(
                "UPDATE app_settings SET value_json = ?1 WHERE key = 'app_settings'",
                [&current],
            )
            .unwrap();
        let old_write = "INSERT INTO app_settings (key, value_json, updated_at_ms) VALUES ('app_settings', ?1, 2) ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms";
        assert!(old_client.execute(old_write, [legacy]).is_err());
        assert!(
            old_client
                .execute(
                    "UPDATE app_settings SET value_json = ?1 WHERE key = 'app_settings'",
                    [legacy]
                )
                .is_err()
        );
        let retained: String = new_client
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = 'app_settings'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(retained, current);
    }

    #[test]
    fn revived_owner_insert_and_update_clear_secret_bundle_tombstone() {
        let mut connection = Connection::open_in_memory().unwrap();
        run_migrations(&mut connection).unwrap();
        let tombstone_count = |deleted_at_ms: i64| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM sync_tombstones WHERE entity_kind = 'secret_bundle' AND entity_id = 'server1' AND deleted_at_ms = ?1",
                    [deleted_at_ms],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        };
        connection
            .execute_batch(
                "INSERT INTO sync_tombstones VALUES ('secret_bundle', 'server1', 100, 'dev-a');
                 INSERT INTO sync_tombstones VALUES ('server', 'server1', 100, 'dev-a');
                 INSERT INTO servers (id, name, host, transport_kind, transport_config_json, created_at_ms, updated_at_ms) VALUES ('server1', 'New', 'localhost', 'direct_tcp', '{\"kind\":\"direct_tcp\"}', 1, 200);",
            )
            .unwrap();
        assert_eq!(
            tombstone_count(100),
            0,
            "insert must clear stale tombstones"
        );

        connection
            .execute_batch(
                "INSERT INTO sync_tombstones VALUES ('secret_bundle', 'server1', 300, 'dev-a');
                 UPDATE servers SET updated_at_ms = 250 WHERE id = 'server1';",
            )
            .unwrap();
        assert_eq!(
            tombstone_count(300),
            1,
            "a tombstone newer than the owner revision must survive"
        );
        connection
            .execute(
                "UPDATE servers SET updated_at_ms = 400 WHERE id = 'server1'",
                [],
            )
            .unwrap();
        assert_eq!(
            tombstone_count(300),
            0,
            "update must clear superseded tombstone"
        );
    }

    #[test]
    fn failed_migration_rolls_back_and_preserves_version() {
        let mut connection = initial_database();
        connection
            .execute_batch("CREATE TABLE port_forwards (id TEXT PRIMARY KEY);")
            .unwrap();
        assert!(run_migrations(&mut connection).is_err());
        assert_eq!(version(&connection), 1);
        let snippets: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'snippets'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(snippets, 0);
    }
}
