//! Typed SQLite repositories implementing `crates/domain` persistence traits.

pub mod known_hosts;
pub(crate) mod port_forward;
pub(crate) mod remote_desktop;
pub(crate) mod snippet;
pub(crate) mod sync_state;
pub(crate) mod sync_tombstone;

pub use port_forward::SqlitePortForwardRepository;
pub use remote_desktop::SqliteRemoteDesktopRepository;
pub use snippet::SqliteSnippetRepository;
pub use sync_state::SqliteSyncStateRepository;
pub use sync_tombstone::SqliteSyncTombstoneRepository;

use std::str::FromStr;

use domain::model::{
    AppSettings, AuthMethod, CloudflareAuthMode, Folder, FolderId, HostKeyId, HostKeyRecord,
    HostPatternKind, Identity, IdentityId, KeepalivePolicy, SecretKeyRef, ServerId, ServerProfile,
    TransportKind, TrustState, canonical_openssh_host, normalize_exact_host,
};
use domain::traits::{
    BoxFuture, FolderRepository, HostKeyRepository, IdentityRepository, ServerRepository,
    SettingsRepository,
};
use domain::{DomainError, DomainResult};
use rusqlite::{OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::db::StorageHandle;
use crate::repositories::known_hosts::{
    find_matching_hashed_ids, is_key_revoked_for_exact, is_key_revoked_for_hashed,
    matches_hashed_host,
};
use sync_tombstone::{
    read_host_key_tombstone, record_discarded_host_key, remove_discarded_host_key,
};

pub(crate) const APP_SETTINGS_KEY: &str = "app_settings";

pub(crate) fn map_sql_err(context: &str, err: rusqlite::Error) -> DomainError {
    DomainError::Storage(format!("{context}: {err}"))
}

fn parse_optional_id<T: FromStr<Err = DomainError>>(
    value: Option<String>,
) -> rusqlite::Result<Option<T>> {
    match value {
        Some(text) => T::from_str(&text).map(Some).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
        }),
        None => Ok(None),
    }
}

fn parse_required_id<T: FromStr<Err = DomainError>>(value: String) -> rusqlite::Result<T> {
    T::from_str(&value).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
    })
}

/// Record nullable relationship changes as local revisions before deleting a parent.
fn delete_with_detached_children(
    conn: &mut rusqlite::Connection,
    id: &str,
    table: &str,
    children: &[(&str, &str)],
) -> DomainResult<()> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|err| map_sql_err("begin parent deletion", err))?;
    if table == "servers" {
        // JSON transports reference servers without foreign keys. Silently rewriting
        // a tunnel or ProxyJump to direct TCP would retarget profiles at a different
        // machine, so refuse the deletion while dependents still name this server;
        // the user must repoint them first. (Sync-driven deletions instead preserve
        // the transport and let connection attempts fail with NotFound.)
        let referenced = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM remote_desktops WHERE json_extract(transport_json, '$.kind') = 'ssh_tunnel' AND json_extract(transport_json, '$.server_id') = ?1) OR EXISTS(SELECT 1 FROM servers WHERE id <> ?1 AND transport_kind = 'proxy_jump' AND json_extract(transport_config_json, '$.jump_server_id') = ?1)",
            [id],
            |row| row.get::<_, bool>(0),
        ).map_err(|err| map_sql_err("check server transport dependents", err))?;
        if referenced {
            return Err(DomainError::Conflict(
                "server is still referenced by a remote desktop SSH tunnel or ProxyJump; repoint or remove those profiles first".into(),
            ));
        }
    }
    for (child, foreign_key) in children {
        let reset_shares = if *child == "remote_desktops" {
            ", options_json = json_set(options_json, '$.shared_folders', json('[]'))"
        } else {
            ""
        };
        tx.execute(&format!("UPDATE {child} SET {foreign_key} = NULL, updated_at_ms = MAX(updated_at_ms + (updated_at_ms < 9223372036854775807), CAST(unixepoch('subsec') * 1000 AS INTEGER)){reset_shares} WHERE {foreign_key} = ?1"), [id])
            .map_err(|err| map_sql_err("detach synced child", err))?;
    }
    tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [id])
        .map_err(|err| map_sql_err("delete synced parent", err))?;
    tx.commit()
        .map_err(|err| map_sql_err("commit parent deletion", err))
}

/// SQLite implementation of [`FolderRepository`].
#[derive(Clone)]
pub struct SqliteFolderRepository {
    handle: StorageHandle,
}

impl SqliteFolderRepository {
    pub fn new(handle: StorageHandle) -> Self {
        Self { handle }
    }
}

pub(crate) fn read_folder(row: &Row<'_>) -> rusqlite::Result<Folder> {
    Ok(Folder {
        id: parse_required_id(row.get(0)?)?,
        name: row.get(1)?,
        parent_id: parse_optional_id(row.get(2)?)?,
        sort_order: row.get(3)?,
        created_at_ms: row.get(4)?,
        updated_at_ms: row.get(5)?,
    })
}

impl FolderRepository for SqliteFolderRepository {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<Folder>>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(|conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, name, parent_id, sort_order, created_at_ms, updated_at_ms
                             FROM folders ORDER BY sort_order ASC, name ASC",
                        )
                        .map_err(|err| map_sql_err("prepare folder list", err))?;
                    let items = stmt
                        .query_map([], read_folder)
                        .map_err(|err| map_sql_err("query folders", err))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|err| map_sql_err("collect folders", err))?;
                    Ok(items)
                })
                .await
        })
    }

    fn get<'a>(&'a self, id: FolderId) -> BoxFuture<'a, DomainResult<Option<Folder>>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(move |conn| {
                    conn.query_row(
                        "SELECT id, name, parent_id, sort_order, created_at_ms, updated_at_ms
                         FROM folders WHERE id = ?1",
                        params![id.as_canonical_string()],
                        read_folder,
                    )
                    .optional()
                    .map_err(|err| map_sql_err("get folder", err))
                })
                .await
        })
    }

    fn save<'a>(&'a self, folder: &'a Folder) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        let folder = folder.clone();
        Box::pin(async move {
            folder.validate()?;
            handle
                .with_connection(move |conn| {
                    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(|err| map_sql_err("begin folder save", err))?;
                    if let Some(parent) = folder.parent_id
                        && tx.query_row("WITH RECURSIVE ancestors(id) AS (SELECT ?1 UNION SELECT f.parent_id FROM folders f JOIN ancestors a ON f.id = a.id WHERE f.parent_id IS NOT NULL) SELECT EXISTS(SELECT 1 FROM ancestors WHERE id = ?2)", params![parent.as_canonical_string(), folder.id.as_canonical_string()], |row| row.get::<_, bool>(0))
                            .map_err(|err| map_sql_err("check folder ancestry", err))?
                    {
                        return Err(DomainError::Validation("folder parent would create a cycle".into()));
                    }
                    tx.execute(
                        "INSERT INTO folders (id, name, parent_id, sort_order, created_at_ms, updated_at_ms)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                         ON CONFLICT(id) DO UPDATE SET
                             name = excluded.name,
                             parent_id = excluded.parent_id,
                             sort_order = excluded.sort_order,
                             updated_at_ms = excluded.updated_at_ms",
                        params![
                            folder.id.as_canonical_string(),
                            folder.name,
                            folder.parent_id.map(|id| id.as_canonical_string()),
                            folder.sort_order,
                            folder.created_at_ms,
                            folder.updated_at_ms,
                        ],
                    )
                    .map_err(|err| map_sql_err("save folder", err))?;
                    tx.commit().map_err(|err| map_sql_err("commit folder save", err))
                })
                .await
        })
    }

    fn delete<'a>(&'a self, id: FolderId) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(move |conn| {
                    delete_with_detached_children(
                        conn,
                        &id.as_canonical_string(),
                        "folders",
                        &[
                            ("folders", "parent_id"),
                            ("servers", "folder_id"),
                            ("snippets", "folder_id"),
                        ],
                    )
                })
                .await
        })
    }
}

/// SQLite implementation of [`IdentityRepository`].
#[derive(Clone)]
pub struct SqliteIdentityRepository {
    handle: StorageHandle,
}

impl SqliteIdentityRepository {
    pub fn new(handle: StorageHandle) -> Self {
        Self { handle }
    }
}

pub(crate) fn read_identity(row: &Row<'_>) -> rusqlite::Result<Identity> {
    let auth_text: String = row.get(3)?;
    Ok(Identity {
        id: parse_required_id(row.get(0)?)?,
        name: row.get(1)?,
        username: row.get(2)?,
        auth_method: AuthMethod::from_str(&auth_text).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(err))
        })?,
        secret_ref: parse_optional_id::<SecretKeyRef>(row.get(4)?)?,
        passphrase_ref: parse_optional_id::<SecretKeyRef>(row.get(5)?)?,
        created_at_ms: row.get(6)?,
        updated_at_ms: row.get(7)?,
    })
}

impl IdentityRepository for SqliteIdentityRepository {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<Identity>>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(|conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, name, username, auth_method, secret_ref, passphrase_ref,
                                    created_at_ms, updated_at_ms
                             FROM identities ORDER BY name ASC",
                        )
                        .map_err(|err| map_sql_err("prepare identity list", err))?;
                    let items = stmt
                        .query_map([], read_identity)
                        .map_err(|err| map_sql_err("query identities", err))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|err| map_sql_err("collect identities", err))?;
                    Ok(items)
                })
                .await
        })
    }

    fn get<'a>(&'a self, id: IdentityId) -> BoxFuture<'a, DomainResult<Option<Identity>>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(move |conn| {
                    conn.query_row(
                        "SELECT id, name, username, auth_method, secret_ref, passphrase_ref,
                                created_at_ms, updated_at_ms
                         FROM identities WHERE id = ?1",
                        params![id.as_canonical_string()],
                        read_identity,
                    )
                    .optional()
                    .map_err(|err| map_sql_err("get identity", err))
                })
                .await
        })
    }

    fn save<'a>(&'a self, identity: &'a Identity) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        let identity = identity.clone();
        Box::pin(async move {
            identity.validate()?;
            handle
                .with_connection(move |conn| {
                    conn.execute(
                        "INSERT INTO identities (
                            id, name, username, auth_method, secret_ref, passphrase_ref,
                            created_at_ms, updated_at_ms
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                         ON CONFLICT(id) DO UPDATE SET
                             name = excluded.name,
                             username = excluded.username,
                             auth_method = excluded.auth_method,
                             secret_ref = excluded.secret_ref,
                             passphrase_ref = excluded.passphrase_ref,
                             updated_at_ms = excluded.updated_at_ms",
                        params![
                            identity.id.as_canonical_string(),
                            identity.name,
                            identity.username,
                            identity.auth_method.as_str(),
                            identity
                                .secret_ref
                                .as_ref()
                                .map(SecretKeyRef::as_key_string),
                            identity
                                .passphrase_ref
                                .as_ref()
                                .map(SecretKeyRef::as_key_string),
                            identity.created_at_ms,
                            identity.updated_at_ms,
                        ],
                    )
                    .map_err(|err| map_sql_err("save identity", err))?;
                    Ok(())
                })
                .await
        })
    }

    fn delete<'a>(&'a self, id: IdentityId) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(move |conn| {
                    delete_with_detached_children(
                        conn,
                        &id.as_canonical_string(),
                        "identities",
                        &[("servers", "identity_id")],
                    )
                })
                .await
        })
    }
}

/// SQLite implementation of [`ServerRepository`].
#[derive(Clone)]
pub struct SqliteServerRepository {
    handle: StorageHandle,
}

impl SqliteServerRepository {
    pub fn new(handle: StorageHandle) -> Self {
        Self { handle }
    }
}

pub(crate) fn read_server(row: &Row<'_>) -> rusqlite::Result<ServerProfile> {
    let auth_method = match row.get::<_, Option<String>>(7)? {
        Some(text) => Some(AuthMethod::from_str(&text).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(err))
        })?),
        None => None,
    };
    let transport_kind_col: String = row.get(10)?;
    let transport_json: String = row.get(11)?;
    let transport: TransportKind = serde_json::from_str(&transport_json).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(11, rusqlite::types::Type::Text, Box::new(err))
    })?;
    if transport.as_str() != transport_kind_col {
        return Err(rusqlite::Error::FromSqlConversionFailure(
            10,
            rusqlite::types::Type::Text,
            Box::new(DomainError::Validation(format!(
                "transport_kind column '{transport_kind_col}' disagrees with JSON kind '{}'",
                transport.as_str()
            ))),
        ));
    }
    let port_raw: i64 = row.get(4)?;
    let port = u16::try_from(port_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Integer, Box::new(err))
    })?;
    let keepalive_secs_raw: i64 = row.get(12)?;
    let keepalive_secs = u32::try_from(keepalive_secs_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(12, rusqlite::types::Type::Integer, Box::new(err))
    })?;

    Ok(ServerProfile {
        id: parse_required_id(row.get(0)?)?,
        folder_id: parse_optional_id(row.get(1)?)?,
        name: row.get(2)?,
        host: row.get(3)?,
        port,
        username: row.get(5)?,
        identity_id: parse_optional_id(row.get(6)?)?,
        auth_method,
        secret_ref: parse_optional_id::<SecretKeyRef>(row.get(8)?)?,
        passphrase_ref: parse_optional_id::<SecretKeyRef>(row.get(9)?)?,
        transport,
        keepalive: KeepalivePolicy {
            interval_secs: keepalive_secs,
            max_missed_probes: KeepalivePolicy::default().max_missed_probes,
        },
        created_at_ms: row.get(13)?,
        updated_at_ms: row.get(14)?,
    })
}

impl ServerRepository for SqliteServerRepository {
    fn compare_and_set_cloudflare_jwt<'a>(
        &'a self,
        id: ServerId,
        expected: &'a TransportKind,
        jwt_ref: Option<SecretKeyRef>,
        jwt_expires_at_ms: Option<i64>,
    ) -> BoxFuture<'a, DomainResult<bool>> {
        let expected = expected.clone();
        Box::pin(async move {
            let updated = expected.with_cloudflare_jwt(jwt_ref, jwt_expires_at_ms)?;
            self.handle.with_connection(move |conn| {
                let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(|err| map_sql_err("begin JWT metadata update", err))?;
                let transport_json: Option<String> = transaction.query_row(
                    "SELECT transport_config_json FROM servers WHERE id = ?1 AND transport_kind = 'cloudflare_access_ws'",
                    [id.as_canonical_string()], |row| row.get(0),
                ).optional().map_err(|err| map_sql_err("read JWT metadata", err))?;
                let Some(transport_json) = transport_json else { return Ok(false); };
                let current: TransportKind = serde_json::from_str(&transport_json)
                    .map_err(|err| DomainError::Storage(format!("invalid stored transport: {err}")))?;
                if current != expected {
                    return Ok(false);
                }
                let updated_json = serde_json::to_string(&updated)
                    .map_err(|err| DomainError::Storage(format!("serialize JWT metadata: {err}")))?;
                transaction.execute("UPDATE servers SET transport_config_json = ?1 WHERE id = ?2", params![updated_json, id.as_canonical_string()])
                    .map_err(|err| map_sql_err("update JWT metadata", err))?;
                transaction.commit().map_err(|err| map_sql_err("commit JWT metadata", err))?;
                Ok(true)
            }).await
        })
    }

    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<ServerProfile>>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(|conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, folder_id, name, host, port, username, identity_id,
                                    auth_method, secret_ref, passphrase_ref, transport_kind,
                                    transport_config_json, keepalive_interval_secs,
                                    created_at_ms, updated_at_ms
                             FROM servers ORDER BY name ASC",
                        )
                        .map_err(|err| map_sql_err("prepare server list", err))?;
                    let items = stmt
                        .query_map([], read_server)
                        .map_err(|err| map_sql_err("query servers", err))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|err| map_sql_err("collect servers", err))?;
                    Ok(items)
                })
                .await
        })
    }

    fn get<'a>(&'a self, id: ServerId) -> BoxFuture<'a, DomainResult<Option<ServerProfile>>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(move |conn| {
                    conn.query_row(
                        "SELECT id, folder_id, name, host, port, username, identity_id,
                                auth_method, secret_ref, passphrase_ref, transport_kind,
                                transport_config_json, keepalive_interval_secs,
                                created_at_ms, updated_at_ms
                         FROM servers WHERE id = ?1",
                        params![id.as_canonical_string()],
                        read_server,
                    )
                    .optional()
                    .map_err(|err| map_sql_err("get server", err))
                })
                .await
        })
    }

    fn save<'a>(&'a self, server: &'a ServerProfile) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        let server = server.clone();
        Box::pin(async move {
            server.validate()?;
            handle
                .with_connection(move |conn| {
                    let tx = conn
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(|err| map_sql_err("begin save server transaction", err))?;
                    let existing_transport_json: Option<String> = tx
                        .query_row(
                            "SELECT transport_config_json FROM servers WHERE id = ?1",
                            params![server.id.as_canonical_string()],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(|err| map_sql_err("read existing server transport", err))?;
                    let mut effective_transport = server.transport.clone();
                    if let Some(json) = existing_transport_json {
                        let existing_transport: TransportKind = serde_json::from_str(&json)
                            .map_err(|err| {
                                DomainError::Storage(format!("invalid stored transport: {err}"))
                            })?;
                        if let (
                            TransportKind::CloudflareAccessWs {
                                hostname: existing_host,
                                auth:
                                    CloudflareAuthMode::InteractiveSso {
                                        jwt_ref: existing_ref,
                                        jwt_expires_at_ms: existing_expiry,
                                    },
                            },
                            TransportKind::CloudflareAccessWs {
                                hostname: incoming_host,
                                auth: CloudflareAuthMode::InteractiveSso { .. },
                            },
                        ) = (&existing_transport, &effective_transport)
                            && existing_host
                                .trim()
                                .eq_ignore_ascii_case(incoming_host.trim())
                        {
                            let (jwt_ref, jwt_expires_at_ms) =
                                if existing_ref.is_some() == existing_expiry.is_some() {
                                    (existing_ref.clone(), *existing_expiry)
                                } else {
                                    (None, None)
                                };
                            effective_transport = effective_transport
                                .with_cloudflare_jwt(jwt_ref, jwt_expires_at_ms)?;
                        }
                    }
                    let transport_json =
                        serde_json::to_string(&effective_transport).map_err(|err| {
                            DomainError::Storage(format!("serialize transport config: {err}"))
                        })?;
                    tx.execute(
                        "INSERT INTO servers (
                            id, folder_id, name, host, port, username, identity_id,
                            auth_method, secret_ref, passphrase_ref, transport_kind,
                            transport_config_json, keepalive_interval_secs,
                            created_at_ms, updated_at_ms
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                         ON CONFLICT(id) DO UPDATE SET
                             folder_id = excluded.folder_id,
                             name = excluded.name,
                             host = excluded.host,
                             port = excluded.port,
                             username = excluded.username,
                             identity_id = excluded.identity_id,
                             auth_method = excluded.auth_method,
                             secret_ref = excluded.secret_ref,
                             passphrase_ref = excluded.passphrase_ref,
                             transport_kind = excluded.transport_kind,
                             transport_config_json = excluded.transport_config_json,
                             keepalive_interval_secs = excluded.keepalive_interval_secs,
                             updated_at_ms = excluded.updated_at_ms",
                        params![
                            server.id.as_canonical_string(),
                            server.folder_id.map(|id| id.as_canonical_string()),
                            server.name,
                            server.host,
                            server.port as i64,
                            server.username,
                            server.identity_id.map(|id| id.as_canonical_string()),
                            server.auth_method.map(AuthMethod::as_str),
                            server.secret_ref.as_ref().map(SecretKeyRef::as_key_string),
                            server
                                .passphrase_ref
                                .as_ref()
                                .map(SecretKeyRef::as_key_string),
                            effective_transport.as_str(),
                            transport_json,
                            server.keepalive.interval_secs as i64,
                            server.created_at_ms,
                            server.updated_at_ms,
                        ],
                    )
                    .map_err(|err| map_sql_err("save server", err))?;
                    tx.commit()
                        .map_err(|err| map_sql_err("commit save server", err))?;
                    Ok(())
                })
                .await
        })
    }

    fn delete<'a>(&'a self, id: ServerId) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(move |conn| {
                    delete_with_detached_children(
                        conn,
                        &id.as_canonical_string(),
                        "servers",
                        &[("remote_desktops", "server_id")],
                    )
                })
                .await
        })
    }
}

/// SQLite implementation of [`HostKeyRepository`].
#[derive(Clone)]
pub struct SqliteHostKeyRepository {
    handle: StorageHandle,
}

impl SqliteHostKeyRepository {
    pub fn new(handle: StorageHandle) -> Self {
        Self { handle }
    }

    /// Apply a sync or backup revision by canonical security identity, preserving local row IDs
    /// and monotonic revocation. Different trusted keys for one target resolve by latest sighting
    /// and fingerprint as a stable tie-breaker, respecting the single-trusted-key index.
    pub async fn upsert_synced(&self, record: &HostKeyRecord) -> DomainResult<()> {
        let record = normalize_host_key(record)?;
        self.handle
            .with_connection(move |conn| {
                let transaction = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|err| map_sql_err("begin synced host key update", err))?;
                upsert_synced_host_key(&transaction, record)?;
                transaction
                    .commit()
                    .map_err(|err| map_sql_err("commit synced host key update", err))
            })
            .await
    }
}

pub(crate) fn read_host_key(row: &Row<'_>) -> rusqlite::Result<HostKeyRecord> {
    let pattern_text: String = row.get(1)?;
    let state_text: String = row.get(7)?;
    let port_raw: i64 = row.get(3)?;
    let port = u16::try_from(port_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Integer, Box::new(err))
    })?;
    Ok(HostKeyRecord {
        id: parse_required_id(row.get(0)?)?,
        host_pattern_kind: HostPatternKind::from_str(&pattern_text).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(err))
        })?,
        host: row.get(2)?,
        port,
        algorithm: row.get(4)?,
        public_key_blob: row.get(5)?,
        fingerprint_sha256: row.get(6)?,
        trust_state: TrustState::from_str(&state_text).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(err))
        })?,
        first_seen_ms: row.get(8)?,
        last_seen_ms: row.get(9)?,
    })
}

pub(crate) fn normalize_host_key(record: &HostKeyRecord) -> DomainResult<HostKeyRecord> {
    let mut record = record.clone();
    if record.host_pattern_kind == HostPatternKind::Exact {
        record.host = normalize_exact_host(&record.host);
    } else if known_hosts::parse_hashed_host_token(&record.host).is_none() {
        return Err(DomainError::Validation(
            "hashed host entry must be a valid '|1|<salt>|<hash>' token".into(),
        ));
    }
    record.validate()?;
    Ok(record)
}

fn upsert_host_key(transaction: &Transaction<'_>, record: &HostKeyRecord) -> DomainResult<()> {
    let updated = transaction.execute(
        "UPDATE host_keys SET trust_state = CASE WHEN trust_state = 'revoked' THEN 'revoked' ELSE ?6 END,
             first_seen_ms = MIN(first_seen_ms, ?7), last_seen_ms = MAX(last_seen_ms, ?8)
         WHERE host_pattern_kind = ?1 AND host = ?2 AND port = ?3 AND algorithm = ?4 AND fingerprint_sha256 = ?5",
        params![record.host_pattern_kind.as_str(), record.host, record.port, record.algorithm, record.fingerprint_sha256, record.trust_state.as_str(), record.first_seen_ms, record.last_seen_ms],
    ).map_err(|err| map_sql_err("update host key by natural key", err))?;
    if updated > 0 {
        return Ok(());
    }
    let mut id = record.id.as_canonical_string();
    if transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM host_keys WHERE id = ?1)",
            [&id],
            |row| row.get::<_, bool>(0),
        )
        .map_err(|err| map_sql_err("check host key row ID", err))?
    {
        id = HostKeyId::generate().as_canonical_string();
    }
    transaction.execute(
        "INSERT INTO host_keys (id, host_pattern_kind, host, port, algorithm, public_key_blob, fingerprint_sha256, trust_state, first_seen_ms, last_seen_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![id, record.host_pattern_kind.as_str(), record.host, record.port, record.algorithm, record.public_key_blob, record.fingerprint_sha256, record.trust_state.as_str(), record.first_seen_ms, record.last_seen_ms],
    ).map_err(|err| map_sql_err("upsert host key by natural key", err))?;
    Ok(())
}

fn upsert_revoked_host_key(
    transaction: &Transaction<'_>,
    record: &HostKeyRecord,
) -> DomainResult<bool> {
    upsert_host_key(transaction, record)?;
    // Preserve cross-representation revocation when an exact host and its OpenSSH hash coexist.
    let opposite_ids = match record.host_pattern_kind {
        HostPatternKind::Exact => {
            let canonical = canonical_openssh_host(&record.host, record.port);
            find_matching_hashed_ids(
                transaction,
                &record.algorithm,
                Some(&record.fingerprint_sha256),
                Some(TrustState::Trusted),
                &canonical,
            )?
        }
        HostPatternKind::HashedHmac => {
            let mut statement = transaction.prepare("SELECT id, host, port FROM host_keys WHERE host_pattern_kind = 'exact' AND algorithm = ?1 AND fingerprint_sha256 = ?2 AND trust_state = 'trusted'")
                .map_err(|err| map_sql_err("prepare exact revocation scan", err))?;
            let candidates = statement
                .query_map(
                    params![record.algorithm, record.fingerprint_sha256],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, u16>(2)?,
                        ))
                    },
                )
                .map_err(|err| map_sql_err("query exact revocation scan", err))?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|err| map_sql_err("collect exact revocation scan", err))?;
            let mut matching = Vec::new();
            for (id, host, port) in candidates {
                if matches_hashed_host(&record.host, &canonical_openssh_host(&host, port))? {
                    matching.push(id);
                }
            }
            matching
        }
    };
    let changed = !opposite_ids.is_empty();
    for id in opposite_ids {
        transaction.execute("UPDATE host_keys SET trust_state = 'revoked', last_seen_ms = MAX(last_seen_ms, ?1) WHERE id = ?2", params![record.last_seen_ms, id])
            .map_err(|err| map_sql_err("revoke corresponding host key", err))?;
    }
    Ok(changed)
}

/// Reconcile a validated, normalized host key from an encrypted backup archive inside the
/// caller's transaction, preserving monotonic revocation and single-trusted uniqueness.
pub(crate) fn reconcile_backup_host_key(
    transaction: &Transaction<'_>,
    mut record: HostKeyRecord,
) -> DomainResult<bool> {
    let existing: Option<HostKeyRecord> = transaction
        .query_row(
            "SELECT id, host_pattern_kind, host, port, algorithm, public_key_blob, fingerprint_sha256, trust_state, first_seen_ms, last_seen_ms FROM host_keys
             WHERE host_pattern_kind = ?1 AND host = ?2 AND port = ?3 AND algorithm = ?4 AND fingerprint_sha256 = ?5",
            params![
                record.host_pattern_kind.as_str(),
                record.host,
                record.port,
                record.algorithm,
                record.fingerprint_sha256
            ],
            read_host_key,
        )
        .optional()
        .map_err(|err| map_sql_err("lookup backup host key", err))?;
    if let Some(existing) = &existing {
        record.id = existing.id;
        record.first_seen_ms = record.first_seen_ms.min(existing.first_seen_ms);
        record.last_seen_ms = record.last_seen_ms.max(existing.last_seen_ms);
    }
    let revoked = match record.host_pattern_kind {
        HostPatternKind::Exact => is_key_revoked_for_exact(
            transaction,
            &record.host,
            record.port,
            &record.algorithm,
            &record.fingerprint_sha256,
        )?,
        HostPatternKind::HashedHmac => is_key_revoked_for_hashed(
            transaction,
            &record.host,
            &record.algorithm,
            &record.fingerprint_sha256,
        )?,
    };
    if revoked || record.trust_state == TrustState::Revoked {
        record.trust_state = TrustState::Revoked;
        let changed = existing.as_ref().is_none_or(|old| {
            old.trust_state != record.trust_state
                || old.first_seen_ms != record.first_seen_ms
                || old.last_seen_ms != record.last_seen_ms
        });
        let opposite_changed = upsert_revoked_host_key(transaction, &record)?;
        return Ok(changed || opposite_changed);
    }

    let competing: Option<HostKeyRecord> = transaction
        .query_row(
            "SELECT id, host_pattern_kind, host, port, algorithm, public_key_blob, fingerprint_sha256, trust_state, first_seen_ms, last_seen_ms FROM host_keys
             WHERE host_pattern_kind = ?1 AND host = ?2 AND port = ?3 AND algorithm = ?4 AND fingerprint_sha256 <> ?5 AND trust_state = 'trusted'",
            params![
                record.host_pattern_kind.as_str(),
                record.host,
                record.port,
                record.algorithm,
                record.fingerprint_sha256
            ],
            read_host_key,
        )
        .optional()
        .map_err(|err| map_sql_err("lookup competing backup trusted host key", err))?;
    let replaced = competing.is_some();
    if let Some(competing) = competing {
        if (competing.last_seen_ms, &competing.fingerprint_sha256)
            > (record.last_seen_ms, &record.fingerprint_sha256)
        {
            return Ok(false);
        }
        // Go through the synced path's logical tombstone handling so the losing
        // key is recorded at its sighting time, not the table's wall-clock
        // delete trigger time.
        remove_discarded_host_key(transaction, &competing)?;
    }
    let changed = existing.as_ref().is_none_or(|old| {
        old.trust_state != record.trust_state
            || old.first_seen_ms != record.first_seen_ms
            || old.last_seen_ms != record.last_seen_ms
    });
    upsert_host_key(transaction, &record)?;
    Ok(replaced || changed)
}

/// Reconcile a validated, normalized host key in the caller's transaction.
pub(crate) fn upsert_synced_host_key(
    transaction: &Transaction<'_>,
    mut record: HostKeyRecord,
) -> DomainResult<()> {
    let existing: Option<HostKeyRecord> = transaction.query_row(
        "SELECT id, host_pattern_kind, host, port, algorithm, public_key_blob, fingerprint_sha256, trust_state, first_seen_ms, last_seen_ms FROM host_keys
         WHERE host_pattern_kind = ?1 AND host = ?2 AND port = ?3 AND algorithm = ?4 AND fingerprint_sha256 = ?5",
        params![record.host_pattern_kind.as_str(), record.host, record.port, record.algorithm, record.fingerprint_sha256], read_host_key,
    ).optional().map_err(|err| map_sql_err("lookup synced host key", err))?;
    if let Some(existing) = &existing {
        record.id = existing.id;
        record.first_seen_ms = record.first_seen_ms.min(existing.first_seen_ms);
        record.last_seen_ms = record.last_seen_ms.max(existing.last_seen_ms);
    }
    let revoked = match record.host_pattern_kind {
        HostPatternKind::Exact => is_key_revoked_for_exact(
            transaction,
            &record.host,
            record.port,
            &record.algorithm,
            &record.fingerprint_sha256,
        )?,
        HostPatternKind::HashedHmac => is_key_revoked_for_hashed(
            transaction,
            &record.host,
            &record.algorithm,
            &record.fingerprint_sha256,
        )?,
    };
    if revoked || record.trust_state == TrustState::Revoked {
        record.trust_state = TrustState::Revoked;
        return upsert_revoked_host_key(transaction, &record).map(|_| ());
    }

    if let Some(tombstone) =
        read_host_key_tombstone(transaction, &record.natural_key().sync_entity_id())?
        && tombstone.deleted_at_ms >= record.last_seen_ms
    {
        if let Some(existing) = &existing {
            remove_discarded_host_key(transaction, existing)?;
        }
        return Ok(());
    }

    let competing: Option<HostKeyRecord> = transaction.query_row(
        "SELECT id, host_pattern_kind, host, port, algorithm, public_key_blob, fingerprint_sha256, trust_state, first_seen_ms, last_seen_ms FROM host_keys
         WHERE host_pattern_kind = ?1 AND host = ?2 AND port = ?3 AND algorithm = ?4 AND fingerprint_sha256 <> ?5 AND trust_state = 'trusted'",
        params![record.host_pattern_kind.as_str(), record.host, record.port, record.algorithm, record.fingerprint_sha256], read_host_key,
    ).optional().map_err(|err| map_sql_err("lookup competing trusted host key", err))?;
    if let Some(competing) = competing {
        let already_deleted =
            read_host_key_tombstone(transaction, &competing.natural_key().sync_entity_id())?
                .is_some_and(|tombstone| tombstone.deleted_at_ms >= competing.last_seen_ms);
        if !already_deleted
            && (competing.last_seen_ms, &competing.fingerprint_sha256)
                > (record.last_seen_ms, &record.fingerprint_sha256)
        {
            return record_discarded_host_key(transaction, &record);
        }
        remove_discarded_host_key(transaction, &competing)?;
    }
    upsert_host_key(transaction, &record)
}

impl HostKeyRepository for SqliteHostKeyRepository {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<HostKeyRecord>>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(|conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, host_pattern_kind, host, port, algorithm,
                                    public_key_blob, fingerprint_sha256, trust_state,
                                    first_seen_ms, last_seen_ms
                             FROM host_keys ORDER BY host_pattern_kind ASC, host ASC, port ASC",
                        )
                        .map_err(|err| map_sql_err("prepare host key list", err))?;
                    let items = stmt
                        .query_map([], read_host_key)
                        .map_err(|err| map_sql_err("query host keys", err))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|err| map_sql_err("collect host keys", err))?;
                    Ok(items)
                })
                .await
        })
    }

    fn find_exact<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        algorithm: &'a str,
    ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>> {
        let handle = self.handle.clone();
        let host = normalize_exact_host(host);
        let algorithm = algorithm.to_string();
        Box::pin(async move {
            handle
                .with_connection(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, host_pattern_kind, host, port, algorithm,
                                    public_key_blob, fingerprint_sha256, trust_state,
                                    first_seen_ms, last_seen_ms
                             FROM host_keys
                             WHERE host_pattern_kind = 'exact' AND host = ?1 AND port = ?2
                               AND algorithm = ?3",
                        )
                        .map_err(|err| map_sql_err("prepare exact host key lookup", err))?;
                    let items = stmt
                        .query_map(params![host, port as i64, algorithm], read_host_key)
                        .map_err(|err| map_sql_err("query exact host keys", err))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|err| map_sql_err("collect exact host keys", err))?;
                    Ok(items)
                })
                .await
        })
    }

    fn list_hashed_by_algorithm<'a>(
        &'a self,
        algorithm: &'a str,
    ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>> {
        let handle = self.handle.clone();
        let algorithm = algorithm.to_string();
        Box::pin(async move {
            handle
                .with_connection(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, host_pattern_kind, host, port, algorithm,
                                    public_key_blob, fingerprint_sha256, trust_state,
                                    first_seen_ms, last_seen_ms
                             FROM host_keys
                             WHERE host_pattern_kind = 'hashed_hmac_sha1' AND algorithm = ?1",
                        )
                        .map_err(|err| map_sql_err("prepare hashed host key lookup", err))?;
                    let items = stmt
                        .query_map(params![algorithm], read_host_key)
                        .map_err(|err| map_sql_err("query hashed host keys", err))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|err| map_sql_err("collect hashed host keys", err))?;
                    Ok(items)
                })
                .await
        })
    }

    fn save_trusted<'a>(&'a self, record: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        let mut record = record.clone();
        Box::pin(async move {
            record.validate()?;
            if record.host_pattern_kind != HostPatternKind::Exact {
                return Err(DomainError::Validation(
                    "save_trusted accepts only exact host-key records".into(),
                ));
            }
            record.host = normalize_exact_host(&record.host);
            record.trust_state = TrustState::Trusted;
            handle
                .with_connection(move |conn| {
                    let transaction = conn
                        .transaction()
                        .map_err(|err| map_sql_err("begin save_trusted transaction", err))?;
                    if is_key_revoked_for_exact(
                        &transaction,
                        &record.host,
                        record.port,
                        &record.algorithm,
                        &record.fingerprint_sha256,
                    )? {
                        return Err(DomainError::HostKeyRevoked);
                    }
                    transaction
                        .execute(
                            "INSERT INTO host_keys (
                                id, host_pattern_kind, host, port, algorithm,
                                public_key_blob, fingerprint_sha256, trust_state,
                                first_seen_ms, last_seen_ms
                             ) VALUES (?1, 'exact', ?2, ?3, ?4, ?5, ?6, 'trusted', ?7, ?8)
                             ON CONFLICT(host_pattern_kind, host, port, algorithm, fingerprint_sha256)
                             DO UPDATE SET last_seen_ms = excluded.last_seen_ms",
                            params![
                                record.id.as_canonical_string(),
                                record.host,
                                record.port as i64,
                                record.algorithm,
                                record.public_key_blob,
                                record.fingerprint_sha256,
                                record.first_seen_ms,
                                record.last_seen_ms,
                            ],
                        )
                        .map_err(|err| map_sql_err("insert trusted host key", err))?;
                    transaction
                        .commit()
                        .map_err(|err| map_sql_err("commit save_trusted transaction", err))?;
                    Ok(())
                })
                .await
        })
    }

    fn replace_trusted_for_target<'a>(
        &'a self,
        record: &'a HostKeyRecord,
    ) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        let mut record = record.clone();
        Box::pin(async move {
            record.validate()?;
            if record.host_pattern_kind != HostPatternKind::Exact {
                return Err(DomainError::Validation(
                    "replace_trusted_for_target requires an exact replacement record".into(),
                ));
            }
            record.host = normalize_exact_host(&record.host);
            record.trust_state = TrustState::Trusted;
            handle
                .with_connection(move |conn| {
                    let transaction = conn
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(|err| map_sql_err("begin replace_trusted transaction", err))?;
                    if is_key_revoked_for_exact(
                        &transaction,
                        &record.host,
                        record.port,
                        &record.algorithm,
                        &record.fingerprint_sha256,
                    )? {
                        return Err(DomainError::HostKeyRevoked);
                    }

                    let canonical = canonical_openssh_host(&record.host, record.port);
                    let hashed_ids = find_matching_hashed_ids(
                        &transaction,
                        &record.algorithm,
                        None,
                        Some(TrustState::Trusted),
                        &canonical,
                    )?;
                    for row_id in hashed_ids {
                        transaction
                            .execute("DELETE FROM host_keys WHERE id = ?1", params![row_id])
                            .map_err(|err| map_sql_err("delete replaced hashed host key", err))?;
                    }

                    transaction
                        .execute(
                            "DELETE FROM host_keys
                             WHERE host_pattern_kind = 'exact' AND host = ?1 AND port = ?2
                               AND algorithm = ?3 AND trust_state = 'trusted' AND fingerprint_sha256 <> ?4",
                            params![record.host, record.port as i64, record.algorithm, record.fingerprint_sha256],
                        )
                        .map_err(|err| map_sql_err("delete replaced exact host key", err))?;

                    upsert_host_key(&transaction, &record)?;

                    transaction
                        .commit()
                        .map_err(|err| map_sql_err("commit replace_trusted transaction", err))?;
                    Ok(())
                })
                .await
        })
    }

    fn save_revoked<'a>(&'a self, record: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            let mut record = normalize_host_key(record)?;
            record.trust_state = TrustState::Revoked;
            handle
                .with_connection(move |conn| {
                    let transaction = conn
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(|err| map_sql_err("begin save_revoked transaction", err))?;
                    upsert_revoked_host_key(&transaction, &record)?;
                    transaction
                        .commit()
                        .map_err(|err| map_sql_err("commit save_revoked transaction", err))
                })
                .await
        })
    }

    fn delete<'a>(&'a self, id: HostKeyId) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(move |conn| {
                    conn.execute(
                        "DELETE FROM host_keys WHERE id = ?1",
                        params![id.as_canonical_string()],
                    )
                    .map_err(|err| map_sql_err("delete host key", err))?;
                    Ok(())
                })
                .await
        })
    }
}

/// SQLite implementation of [`SettingsRepository`].
#[derive(Clone)]
pub struct SqliteSettingsRepository {
    handle: StorageHandle,
}

impl SqliteSettingsRepository {
    pub fn new(handle: StorageHandle) -> Self {
        Self { handle }
    }
}

pub(crate) fn read_app_settings_entry(
    conn: &rusqlite::Connection,
) -> DomainResult<Option<(AppSettings, i64)>> {
    let stored: Option<(String, i64)> = conn
        .query_row(
            "SELECT value_json, updated_at_ms FROM app_settings WHERE key = ?1",
            params![APP_SETTINGS_KEY],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|err| map_sql_err("load app settings", err))?;
    match stored {
        Some((json, updated_at_ms)) => {
            let settings: AppSettings = serde_json::from_str(&json)
                .map_err(|err| DomainError::Storage(format!("invalid app_settings JSON: {err}")))?;
            settings.validate()?;
            Ok(Some((settings, updated_at_ms)))
        }
        None => Ok(None),
    }
}

impl SettingsRepository for SqliteSettingsRepository {
    fn load(&self) -> BoxFuture<'_, DomainResult<AppSettings>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(|conn| {
                    Ok(read_app_settings_entry(conn)?
                        .map(|(settings, _updated)| settings)
                        .unwrap_or_default())
                })
                .await
        })
    }

    fn save<'a>(&'a self, settings: &'a AppSettings) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        let settings = settings.clone();
        Box::pin(async move {
            settings.validate()?;
            let json = serde_json::to_string(&settings)
                .map_err(|err| DomainError::Storage(format!("serialize app settings: {err}")))?;
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            handle
                .with_connection(move |conn| {
                    // The stored revision is the sync revision for portable settings:
                    // device-local-only changes (sync setup, vault toggle, local shell)
                    // must not advance it, or a fresh device saving defaults could
                    // supersede another device's customized portable preferences.
                    let existing = read_app_settings_entry(conn)?;
                    let revision_ms = match &existing {
                        Some((existing_settings, existing_ms))
                            if existing_settings.portable() == settings.portable() =>
                        {
                            *existing_ms
                        }
                        // A portable edit must advance past an imported revision even
                        // when this device's clock is behind the revision's origin.
                        Some((_, existing_ms)) => now_ms.max(existing_ms.saturating_add(1)),
                        None if settings.portable() == AppSettings::default().portable() => 0,
                        None => now_ms,
                    };
                    conn.execute(
                        "INSERT INTO app_settings (key, value_json, updated_at_ms)
                         VALUES (?1, ?2, ?3)
                         ON CONFLICT(key) DO UPDATE SET
                             value_json = excluded.value_json,
                             updated_at_ms = excluded.updated_at_ms",
                        params![APP_SETTINGS_KEY, json, revision_ms],
                    )
                    .map_err(|err| map_sql_err("save app settings", err))?;
                    Ok(())
                })
                .await
        })
    }
}

#[cfg(test)]
mod sync_host_key_tests {
    use super::*;

    fn record() -> HostKeyRecord {
        HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: "EXAMPLE.TEST".into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            public_key_blob: vec![1, 2, 3],
            fingerprint_sha256: "SHA256:fixture".into(),
            trust_state: TrustState::Trusted,
            first_seen_ms: 10,
            last_seen_ms: 20,
        }
    }

    #[tokio::test]
    async fn settings_save_only_advances_revision_for_portable_changes() {
        use domain::model::UiThemeMode;
        use domain::traits::SettingsRepository;

        let handle = StorageHandle::open_in_memory().unwrap();
        let repo = SqliteSettingsRepository::new(handle.clone());
        let revision = |handle: &StorageHandle| {
            let handle = handle.clone();
            async move {
                handle
                    .with_connection(|conn| {
                        Ok(read_app_settings_entry(conn)?.map(|(_, updated)| updated))
                    })
                    .await
                    .unwrap()
            }
        };

        // A first save of default portable preferences carries revision 0 so it
        // can never supersede a customized vault revision from another device.
        repo.save(&AppSettings::default()).await.unwrap();
        assert_eq!(revision(&handle).await, Some(0));

        // Device-local-only changes keep the revision.
        let mut device_local = AppSettings::default();
        device_local.sync.device_id = Some("device-a".into());
        device_local.use_local_vault = true;
        device_local.terminal.local_shell_program = Some("/bin/sh".into());
        repo.save(&device_local).await.unwrap();
        assert_eq!(revision(&handle).await, Some(0));

        // A portable change advances the revision, and later device-local-only
        // saves preserve it.
        let mut customized = device_local.clone();
        customized.ui_theme = UiThemeMode::Dark;
        repo.save(&customized).await.unwrap();
        let advanced = revision(&handle).await.unwrap();
        assert!(advanced > 0);
        customized.sync.device_id = Some("device-b".into());
        customized.terminal.local_shell_program = Some("/bin/bash".into());
        repo.save(&customized).await.unwrap();
        assert_eq!(revision(&handle).await, Some(advanced));

        // A portable edit also advances past an imported future revision even
        // though the local wall clock is behind it.
        let imported = advanced + 10_000_000;
        handle
            .with_connection(move |conn| {
                conn.execute("UPDATE app_settings SET updated_at_ms = ?1", [imported])
                    .map_err(|err| map_sql_err("seed imported settings revision", err))?;
                Ok(())
            })
            .await
            .unwrap();
        let mut edited = customized.clone();
        edited.ui_theme = UiThemeMode::Light;
        repo.save(&edited).await.unwrap();
        assert_eq!(revision(&handle).await, Some(imported + 1));
    }

    #[tokio::test]
    async fn sync_uses_natural_key_across_device_ids_and_never_unrevokes() {
        let repository = SqliteHostKeyRepository::new(StorageHandle::open_in_memory().unwrap());
        let trusted = record();
        repository.save_trusted(&trusted).await.unwrap();
        let revoked = HostKeyRecord {
            id: HostKeyId::generate(),
            host: "[example.test]".into(),
            trust_state: TrustState::Revoked,
            first_seen_ms: 5,
            last_seen_ms: 8,
            ..trusted.clone()
        };
        repository.upsert_synced(&revoked).await.unwrap();
        let newer_trusted = HostKeyRecord {
            id: HostKeyId::generate(),
            last_seen_ms: 50,
            ..trusted.clone()
        };
        repository.upsert_synced(&newer_trusted).await.unwrap();
        let stored = repository.list().await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].id, trusted.id);
        assert_eq!(stored[0].natural_key(), trusted.natural_key());
        assert_eq!(stored[0].trust_state, TrustState::Revoked);
        assert_eq!(stored[0].first_seen_ms, 5);
        assert_eq!(stored[0].last_seen_ms, 50);
    }

    #[tokio::test]
    async fn different_trusted_keys_resolve_to_one_row_in_either_order() {
        let left = record();
        let right = HostKeyRecord {
            id: HostKeyId::generate(),
            fingerprint_sha256: "SHA256:newer".into(),
            public_key_blob: vec![4],
            last_seen_ms: left.last_seen_ms + 1,
            ..left.clone()
        };
        for (first, second) in [(&left, &right), (&right, &left)] {
            let repository = SqliteHostKeyRepository::new(StorageHandle::open_in_memory().unwrap());
            repository.upsert_synced(first).await.unwrap();
            repository.upsert_synced(second).await.unwrap();
            let stored = repository.list().await.unwrap();
            assert_eq!(stored.len(), 1);
            assert_eq!(stored[0].natural_key(), right.natural_key());
        }
    }

    #[tokio::test]
    async fn synced_revocation_also_reconciles_openssh_hashed_host_records() {
        let repository = SqliteHostKeyRepository::new(StorageHandle::open_in_memory().unwrap());
        let trusted = record();
        repository.save_trusted(&trusted).await.unwrap();
        let hashed_host = known_hosts::encode_hashed_host(
            &canonical_openssh_host(&trusted.host, trusted.port),
            &[7; 20],
        )
        .unwrap();
        let revoked = HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::HashedHmac,
            host: hashed_host,
            port: 0,
            trust_state: TrustState::Revoked,
            ..trusted.clone()
        };
        repository.upsert_synced(&revoked).await.unwrap();
        repository.upsert_synced(&trusted).await.unwrap();
        let stored = repository.list().await.unwrap();
        assert_eq!(stored.len(), 2);
        assert!(
            stored
                .iter()
                .all(|record| record.trust_state == TrustState::Revoked)
        );
    }

    #[tokio::test]
    async fn revocation_matches_security_identity_even_if_incoming_row_id_is_already_used() {
        let repository = SqliteHostKeyRepository::new(StorageHandle::open_in_memory().unwrap());
        let target = record();
        let other = HostKeyRecord {
            id: HostKeyId::generate(),
            host: "other.test".into(),
            ..target.clone()
        };
        repository.save_trusted(&target).await.unwrap();
        repository.save_trusted(&other).await.unwrap();
        repository
            .save_revoked(&HostKeyRecord {
                id: other.id,
                ..target.clone()
            })
            .await
            .unwrap();
        let stored = repository.list().await.unwrap();
        assert_eq!(stored.len(), 2);
        assert!(
            stored
                .iter()
                .any(|key| key.id == target.id && key.trust_state == TrustState::Revoked)
        );
        assert!(
            stored
                .iter()
                .any(|key| key.id == other.id && key.trust_state == TrustState::Trusted)
        );
    }
}
