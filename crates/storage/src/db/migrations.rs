//! Deterministic forward-only SQLite migrations keyed by `PRAGMA user_version`.

use domain::{DomainError, DomainResult};
use rusqlite::{Connection, TransactionBehavior};

/// Current supported SQLite schema version.
pub const SCHEMA_VERSION: i64 = 2;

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

/// Apply all pending schema migrations forward inside transactions.
pub fn run_migrations(connection: &mut Connection) -> DomainResult<()> {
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
        transaction
            .pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(|err| {
                DomainError::Storage(format!("failed to update PRAGMA user_version: {err}"))
            })?;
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
        assert_eq!(version(&connection), 2);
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
        let objects: i64 = connection.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name IN ('snippets', 'port_forwards', 'idx_snippets_folder_id', 'idx_port_forwards_server_id')", [], |row| row.get(0)).unwrap();
        assert_eq!(objects, 4);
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
        assert_eq!(version(&connection), 2);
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
