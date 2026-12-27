//! Typed SQLite repositories implementing `crates/domain` persistence traits.

pub mod known_hosts;
mod port_forward;
mod snippet;

pub use port_forward::SqlitePortForwardRepository;
pub use snippet::SqliteSnippetRepository;

use std::str::FromStr;

use domain::model::{
    AppSettings, AuthMethod, CloudflareAuthMode, Folder, FolderId, HostKeyId, HostKeyRecord,
    HostPatternKind, Identity, IdentityId, KeepalivePolicy, SecretKeyRef, ServerId, ServerProfile,
    TransportKind, TrustState, canonical_openssh_host,
};
use domain::traits::{
    BoxFuture, FolderRepository, HostKeyRepository, IdentityRepository, ServerRepository,
    SettingsRepository,
};
use domain::{DomainError, DomainResult};
use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};

use crate::db::StorageHandle;
use crate::repositories::known_hosts::{
    find_matching_hashed_ids, is_key_revoked_for_exact, matches_hashed_host,
};

const APP_SETTINGS_KEY: &str = "app_settings";

fn map_sql_err(context: &str, err: rusqlite::Error) -> DomainError {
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

fn normalize_exact_host(host: &str) -> String {
    let trimmed = host.trim().to_ascii_lowercase();
    trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(&trimmed)
        .to_string()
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

fn read_folder(row: &Row<'_>) -> rusqlite::Result<Folder> {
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
                    conn.execute(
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
                    Ok(())
                })
                .await
        })
    }

    fn delete<'a>(&'a self, id: FolderId) -> BoxFuture<'a, DomainResult<()>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(move |conn| {
                    conn.execute(
                        "DELETE FROM folders WHERE id = ?1",
                        params![id.as_canonical_string()],
                    )
                    .map_err(|err| map_sql_err("delete folder", err))?;
                    Ok(())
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

fn read_identity(row: &Row<'_>) -> rusqlite::Result<Identity> {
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
                    conn.execute(
                        "DELETE FROM identities WHERE id = ?1",
                        params![id.as_canonical_string()],
                    )
                    .map_err(|err| map_sql_err("delete identity", err))?;
                    Ok(())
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

fn read_server(row: &Row<'_>) -> rusqlite::Result<ServerProfile> {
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
                    conn.execute(
                        "DELETE FROM servers WHERE id = ?1",
                        params![id.as_canonical_string()],
                    )
                    .map_err(|err| map_sql_err("delete server", err))?;
                    Ok(())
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
}

fn read_host_key(row: &Row<'_>) -> rusqlite::Result<HostKeyRecord> {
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
                        .transaction()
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
                               AND algorithm = ?3 AND trust_state = 'trusted'",
                            params![record.host, record.port as i64, record.algorithm],
                        )
                        .map_err(|err| map_sql_err("delete replaced exact host key", err))?;

                    transaction
                        .execute(
                            "INSERT INTO host_keys (
                                id, host_pattern_kind, host, port, algorithm,
                                public_key_blob, fingerprint_sha256, trust_state,
                                first_seen_ms, last_seen_ms
                             ) VALUES (?1, 'exact', ?2, ?3, ?4, ?5, ?6, 'trusted', ?7, ?8)",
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
                        .map_err(|err| map_sql_err("insert replacement host key", err))?;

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
        let mut record = record.clone();
        Box::pin(async move {
            record.validate()?;
            if record.host_pattern_kind == HostPatternKind::Exact {
                record.host = normalize_exact_host(&record.host);
            } else if crate::repositories::known_hosts::parse_hashed_host_token(&record.host)
                .is_none()
            {
                return Err(DomainError::Validation(
                    "revoked hashed host entry must be a valid '|1|<salt>|<hash>' token".into(),
                ));
            }
            record.trust_state = TrustState::Revoked;
            handle
                .with_connection(move |conn| {
                    let transaction = conn
                        .transaction()
                        .map_err(|err| map_sql_err("begin save_revoked transaction", err))?;
                    let updated = transaction
                        .execute(
                            "UPDATE host_keys SET trust_state = 'revoked', last_seen_ms = ?1
                             WHERE host_pattern_kind = ?2 AND host = ?3 AND port = ?4
                               AND algorithm = ?5 AND fingerprint_sha256 = ?6",
                            params![
                                record.last_seen_ms,
                                record.host_pattern_kind.as_str(),
                                record.host,
                                record.port as i64,
                                record.algorithm,
                                record.fingerprint_sha256,
                            ],
                        )
                        .map_err(|err| map_sql_err("upgrade host key to revoked", err))?;

                    // Always upgrade matching opposite-representation trusted rows so
                    // exact and hashed records never diverge with one left trusted.
                    if record.host_pattern_kind == HostPatternKind::Exact {
                        let canonical = canonical_openssh_host(&record.host, record.port);
                        let hashed_ids = find_matching_hashed_ids(
                            &transaction,
                            &record.algorithm,
                            Some(&record.fingerprint_sha256),
                            Some(TrustState::Trusted),
                            &canonical,
                        )?;
                        for row_id in hashed_ids {
                            transaction
                                .execute(
                                    "UPDATE host_keys SET trust_state = 'revoked', last_seen_ms = ?1 WHERE id = ?2",
                                    params![record.last_seen_ms, row_id],
                                )
                                .map_err(|err| map_sql_err("revoke matching hashed key", err))?;
                        }
                    } else {
                        let mut stmt = transaction
                            .prepare(
                                "SELECT id, host, port FROM host_keys
                                 WHERE host_pattern_kind = 'exact' AND algorithm = ?1
                                   AND fingerprint_sha256 = ?2 AND trust_state = 'trusted'",
                            )
                            .map_err(|err| map_sql_err("prepare exact revocation scan", err))?;
                        let candidates: Vec<(String, String, u16)> = stmt
                            .query_map(
                                params![record.algorithm, record.fingerprint_sha256],
                                |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? as u16)),
                            )
                            .map_err(|err| map_sql_err("query exact revocation scan", err))?
                            .collect::<rusqlite::Result<Vec<_>>>()
                            .map_err(|err| map_sql_err("collect exact revocation scan", err))?;
                        drop(stmt);
                        for (row_id, exact_host, exact_port) in candidates {
                            let canonical = canonical_openssh_host(&exact_host, exact_port);
                            if matches_hashed_host(&record.host, &canonical)? {
                                transaction
                                    .execute(
                                        "UPDATE host_keys SET trust_state = 'revoked', last_seen_ms = ?1 WHERE id = ?2",
                                        params![record.last_seen_ms, row_id],
                                    )
                                    .map_err(|err| map_sql_err("revoke exact key via hashed entry", err))?;
                            }
                        }
                    }

                    if updated == 0 {
                        transaction
                            .execute(
                                "INSERT INTO host_keys (
                                    id, host_pattern_kind, host, port, algorithm,
                                    public_key_blob, fingerprint_sha256, trust_state,
                                    first_seen_ms, last_seen_ms
                                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'revoked', ?8, ?9)",
                                params![
                                    record.id.as_canonical_string(),
                                    record.host_pattern_kind.as_str(),
                                    record.host,
                                    record.port as i64,
                                    record.algorithm,
                                    record.public_key_blob,
                                    record.fingerprint_sha256,
                                    record.first_seen_ms,
                                    record.last_seen_ms,
                                ],
                            )
                            .map_err(|err| map_sql_err("insert revoked host key", err))?;
                    }
                    transaction
                        .commit()
                        .map_err(|err| map_sql_err("commit save_revoked transaction", err))?;
                    Ok(())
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

impl SettingsRepository for SqliteSettingsRepository {
    fn load(&self) -> BoxFuture<'_, DomainResult<AppSettings>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            handle
                .with_connection(|conn| {
                    let stored: Option<String> = conn
                        .query_row(
                            "SELECT value_json FROM app_settings WHERE key = ?1",
                            params![APP_SETTINGS_KEY],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(|err| map_sql_err("load app settings", err))?;
                    match stored {
                        Some(json) => {
                            let settings: AppSettings =
                                serde_json::from_str(&json).map_err(|err| {
                                    DomainError::Storage(format!(
                                        "invalid app_settings JSON: {err}"
                                    ))
                                })?;
                            settings.validate()?;
                            Ok(settings)
                        }
                        None => Ok(AppSettings::default()),
                    }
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
                    conn.execute(
                        "INSERT INTO app_settings (key, value_json, updated_at_ms)
                         VALUES (?1, ?2, ?3)
                         ON CONFLICT(key) DO UPDATE SET
                             value_json = excluded.value_json,
                             updated_at_ms = excluded.updated_at_ms",
                        params![APP_SETTINGS_KEY, json, now_ms],
                    )
                    .map_err(|err| map_sql_err("save app settings", err))?;
                    Ok(())
                })
                .await
        })
    }
}
