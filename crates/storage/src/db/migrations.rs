//! Deterministic forward-only SQLite migrations keyed by `PRAGMA user_version`.

use domain::{DomainError, DomainResult};
use rusqlite::Connection;

/// Current schema version shipped for milestone M1.
pub const SCHEMA_VERSION: i64 = 1;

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

/// Apply all pending schema migrations forward inside transactions.
pub fn run_migrations(connection: &mut Connection) -> DomainResult<()> {
    let current_version: i64 = connection
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .map_err(|err| {
            DomainError::Storage(format!("failed to read PRAGMA user_version: {err}"))
        })?;

    if current_version > SCHEMA_VERSION {
        return Err(DomainError::Storage(format!(
            "database schema version {current_version} is newer than supported version {SCHEMA_VERSION}"
        )));
    }

    if current_version < 1 {
        let transaction = connection.transaction().map_err(|err| {
            DomainError::Storage(format!("failed to begin migration transaction: {err}"))
        })?;
        transaction
            .execute_batch(INITIAL_SCHEMA_SQL)
            .map_err(|err| {
                DomainError::Storage(format!("failed to apply initial schema: {err}"))
            })?;
        transaction
            .pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(|err| {
                DomainError::Storage(format!("failed to update PRAGMA user_version: {err}"))
            })?;
        transaction.commit().map_err(|err| {
            DomainError::Storage(format!("failed to commit migration transaction: {err}"))
        })?;
    }

    Ok(())
}
