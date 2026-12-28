//! SQLite persistence for remote desktop profiles and non-secret connection metadata.

use domain::model::{
    RemoteDesktopId, RemoteDesktopOptions, RemoteDesktopProfile, RemoteDesktopProtocol,
    RemoteDesktopTransport, SecretKeyRef, ServerId,
};
use domain::traits::{BoxFuture, RemoteDesktopRepository};
use domain::{DomainError, DomainResult};
use rusqlite::{OptionalExtension, Row, params};
use std::str::FromStr;

use super::{map_sql_err, parse_optional_id, parse_required_id};
use crate::db::StorageHandle;

const SELECT_PROFILE: &str = "SELECT id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms FROM remote_desktops";

#[derive(Clone)]
pub struct SqliteRemoteDesktopRepository {
    handle: StorageHandle,
}

impl SqliteRemoteDesktopRepository {
    pub fn new(handle: StorageHandle) -> Self {
        Self { handle }
    }
}

pub(crate) fn read_profile(row: &Row<'_>) -> rusqlite::Result<RemoteDesktopProfile> {
    let invalid_json = |index, name, err: serde_json::Error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(DomainError::Validation(format!(
                "invalid {name} JSON (line {}, column {})",
                err.line(),
                err.column()
            ))),
        )
    };
    let transport_json: String = row.get(9)?;
    let transport: RemoteDesktopTransport = serde_json::from_str(&transport_json)
        .map_err(|err| invalid_json(9, "remote desktop transport", err))?;
    let options_json: String = row.get(10)?;
    let options: RemoteDesktopOptions = serde_json::from_str(&options_json)
        .map_err(|err| invalid_json(10, "remote desktop options", err))?;
    let profile = RemoteDesktopProfile {
        id: parse_required_id(row.get(0)?)?,
        server_id: parse_optional_id(row.get(1)?)?,
        name: row.get(2)?,
        protocol: RemoteDesktopProtocol::from_str(&row.get::<_, String>(3)?).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(err))
        })?,
        host: row.get(4)?,
        port: row.get(5)?,
        username: row.get(6)?,
        domain: row.get(7)?,
        secret_ref: parse_optional_id::<SecretKeyRef>(row.get(8)?)?,
        transport,
        options,
        tls_fingerprint_sha256: row.get(11)?,
        created_at_ms: row.get(12)?,
        updated_at_ms: row.get(13)?,
    };
    profile.validate().map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(err))
    })?;
    Ok(profile)
}

impl RemoteDesktopRepository for SqliteRemoteDesktopRepository {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<RemoteDesktopProfile>>> {
        Box::pin(async move {
            self.handle
                .with_connection(|conn| {
                    let mut statement = conn
                        .prepare(&format!("{SELECT_PROFILE} ORDER BY name, id"))
                        .map_err(|err| map_sql_err("prepare remote desktop list", err))?;
                    statement
                        .query_map([], read_profile)
                        .map_err(|err| map_sql_err("query remote desktops", err))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|err| map_sql_err("read remote desktops", err))
                })
                .await
        })
    }

    fn list_by_server(
        &self,
        server_id: ServerId,
    ) -> BoxFuture<'_, DomainResult<Vec<RemoteDesktopProfile>>> {
        Box::pin(async move {
            self.handle
                .with_connection(move |conn| {
                    let mut statement = conn
                        .prepare(&format!(
                            "{SELECT_PROFILE} WHERE server_id = ?1 ORDER BY name, id"
                        ))
                        .map_err(|err| map_sql_err("prepare linked remote desktop list", err))?;
                    statement
                        .query_map([server_id.as_canonical_string()], read_profile)
                        .map_err(|err| map_sql_err("query linked remote desktops", err))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|err| map_sql_err("read linked remote desktops", err))
                })
                .await
        })
    }

    fn get(
        &self,
        id: RemoteDesktopId,
    ) -> BoxFuture<'_, DomainResult<Option<RemoteDesktopProfile>>> {
        Box::pin(async move {
            self.handle
                .with_connection(move |conn| {
                    conn.query_row(
                        &format!("{SELECT_PROFILE} WHERE id = ?1"),
                        [id.as_canonical_string()],
                        read_profile,
                    )
                    .optional()
                    .map_err(|err| map_sql_err("get remote desktop", err))
                })
                .await
        })
    }

    fn save<'a>(&'a self, profile: &'a RemoteDesktopProfile) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            profile.validate()?;
            let profile = profile.clone();
            self.handle.with_connection(move |conn| {
                let transport_json = serde_json::to_string(&profile.transport)
                    .map_err(|err| DomainError::Storage(format!("serialize remote desktop transport: {err}")))?;
                let options_json = serde_json::to_string(&profile.options)
                    .map_err(|err| DomainError::Storage(format!("serialize remote desktop options: {err}")))?;
                conn.execute(
                    "INSERT INTO remote_desktops (id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                     ON CONFLICT(id) DO UPDATE SET server_id = excluded.server_id, name = excluded.name, protocol = excluded.protocol,
                         host = excluded.host, port = excluded.port, username = excluded.username, domain = excluded.domain,
                         secret_ref = excluded.secret_ref, transport_json = excluded.transport_json, options_json = excluded.options_json,
                         tls_fingerprint_sha256 = excluded.tls_fingerprint_sha256, updated_at_ms = excluded.updated_at_ms",
                    params![profile.id.as_canonical_string(), profile.server_id.map(|id| id.as_canonical_string()), profile.name, profile.protocol.as_str(), profile.host, profile.port, profile.username, profile.domain, profile.secret_ref.as_ref().map(SecretKeyRef::as_key_string), transport_json, options_json, profile.tls_fingerprint_sha256, profile.created_at_ms, profile.updated_at_ms],
                ).map_err(|err| map_sql_err("save remote desktop", err))?;
                Ok(())
            }).await
        })
    }

    fn delete(&self, id: RemoteDesktopId) -> BoxFuture<'_, DomainResult<()>> {
        Box::pin(async move {
            self.handle
                .with_connection(move |conn| {
                    conn.execute(
                        "DELETE FROM remote_desktops WHERE id = ?1",
                        [id.as_canonical_string()],
                    )
                    .map_err(|err| map_sql_err("delete remote desktop", err))?;
                    Ok(())
                })
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SqliteServerRepository;
    use domain::model::{
        KeepalivePolicy, SecretKind, ServerProfile, SharedFolderRule, TransportKind,
    };
    use domain::traits::ServerRepository;

    fn fixture(server_id: Option<ServerId>) -> RemoteDesktopProfile {
        RemoteDesktopProfile {
            id: RemoteDesktopId::generate(),
            server_id,
            name: "Remote lab".into(),
            protocol: RemoteDesktopProtocol::Rdp,
            host: "localhost".into(),
            port: 3389,
            username: Some("user".into()),
            domain: Some("LAB".into()),
            secret_ref: Some(SecretKeyRef::generate(SecretKind::RemoteDesktopPassword)),
            transport: server_id
                .map(|server_id| RemoteDesktopTransport::SshTunnel { server_id })
                .unwrap_or(RemoteDesktopTransport::DirectTcp),
            options: RemoteDesktopOptions {
                enable_clipboard: true,
                enable_audio: false,
                enable_dynamic_resize: true,
                shared_folders: vec![SharedFolderRule {
                    name: "Work".into(),
                    local_path: "/tmp/work".into(),
                    read_only: true,
                }],
            },
            tls_fingerprint_sha256: Some("fixture".into()),
            created_at_ms: 10,
            updated_at_ms: 20,
        }
    }

    #[tokio::test]
    async fn profiles_round_trip_update_and_unlink_on_server_delete() {
        let handle = StorageHandle::open_in_memory().unwrap();
        let servers = SqliteServerRepository::new(handle.clone());
        let profiles = SqliteRemoteDesktopRepository::new(handle);
        let server_id = ServerId::generate();
        servers
            .save(&ServerProfile {
                id: server_id,
                folder_id: None,
                name: "Bastion".into(),
                host: "localhost".into(),
                port: 22,
                username: None,
                identity_id: None,
                auth_method: None,
                secret_ref: None,
                passphrase_ref: None,
                transport: TransportKind::DirectTcp,
                keepalive: KeepalivePolicy::default(),
                created_at_ms: 1,
                updated_at_ms: 2,
            })
            .await
            .unwrap();
        let mut linked = fixture(Some(server_id));
        let standalone = fixture(None);
        profiles.save(&linked).await.unwrap();
        profiles.save(&standalone).await.unwrap();
        assert_eq!(profiles.get(linked.id).await.unwrap(), Some(linked.clone()));
        assert_eq!(
            profiles.list_by_server(server_id).await.unwrap(),
            vec![linked.clone()]
        );
        assert_eq!(profiles.list().await.unwrap().len(), 2);

        linked.name = "Renamed".into();
        linked.updated_at_ms = 30;
        linked.transport = RemoteDesktopTransport::DirectTcp;
        profiles.save(&linked).await.unwrap();
        assert_eq!(profiles.get(linked.id).await.unwrap(), Some(linked.clone()));
        servers.delete(server_id).await.unwrap();
        linked.server_id = None;
        linked.transport = RemoteDesktopTransport::DirectTcp;
        linked.options.shared_folders.clear();
        let detached = profiles.get(linked.id).await.unwrap().unwrap();
        assert!(detached.updated_at_ms > linked.updated_at_ms);
        linked.updated_at_ms = detached.updated_at_ms;
        assert_eq!(profiles.get(linked.id).await.unwrap(), Some(linked.clone()));
        assert!(profiles.list_by_server(server_id).await.unwrap().is_empty());
        profiles.delete(linked.id).await.unwrap();
        assert_eq!(profiles.list().await.unwrap(), vec![standalone]);
    }

    #[tokio::test]
    async fn server_delete_rejects_while_tunnel_or_proxy_jump_dependents_exist() {
        let handle = StorageHandle::open_in_memory().unwrap();
        let servers = SqliteServerRepository::new(handle.clone());
        let profiles = SqliteRemoteDesktopRepository::new(handle);
        let bastion_id = ServerId::generate();
        let make_server = |id: ServerId, name: &str, transport: TransportKind| ServerProfile {
            id,
            folder_id: None,
            name: name.into(),
            host: "localhost".into(),
            port: 22,
            username: None,
            identity_id: None,
            auth_method: None,
            secret_ref: None,
            passphrase_ref: None,
            transport,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 1,
            updated_at_ms: 2,
        };
        servers
            .save(&make_server(
                bastion_id,
                "Bastion",
                TransportKind::DirectTcp,
            ))
            .await
            .unwrap();
        let jump_id = ServerId::generate();
        servers
            .save(&make_server(
                jump_id,
                "Via bastion",
                TransportKind::ProxyJump {
                    jump_server_id: bastion_id,
                },
            ))
            .await
            .unwrap();
        let tunneled = fixture(Some(bastion_id));
        profiles.save(&tunneled).await.unwrap();

        // Deletion is refused while transports still reference the bastion; silently
        // rewriting them to direct TCP would retarget profiles at another machine.
        let err = servers.delete(bastion_id).await.unwrap_err();
        assert!(matches!(err, DomainError::Conflict(_)));
        assert!(servers.get(bastion_id).await.unwrap().is_some());
        let preserved = profiles.get(tunneled.id).await.unwrap().unwrap();
        assert_eq!(
            preserved.transport,
            RemoteDesktopTransport::SshTunnel {
                server_id: bastion_id
            }
        );
        assert_eq!(
            servers.get(jump_id).await.unwrap().unwrap().transport,
            TransportKind::ProxyJump {
                jump_server_id: bastion_id
            }
        );

        // Once dependents are removed or repointed, deletion succeeds.
        profiles.delete(tunneled.id).await.unwrap();
        let mut survivor = servers.get(jump_id).await.unwrap().unwrap();
        survivor.transport = TransportKind::DirectTcp;
        survivor.updated_at_ms = 3;
        servers.save(&survivor).await.unwrap();
        servers.delete(bastion_id).await.unwrap();
        assert!(servers.get(bastion_id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn invalid_profiles_and_untyped_stored_values_are_rejected() {
        let handle = StorageHandle::open_in_memory().unwrap();
        let profiles = SqliteRemoteDesktopRepository::new(handle.clone());
        let profile = fixture(None);
        let invalid = RemoteDesktopProfile {
            port: 0,
            ..profile.clone()
        };
        assert!(matches!(
            profiles.save(&invalid).await,
            Err(DomainError::Validation(_))
        ));
        assert!(profiles.list().await.unwrap().is_empty());
        profiles.save(&profile).await.unwrap();
        handle
            .with_connection(|conn| {
                assert!(
                    conn.execute("UPDATE remote_desktops SET port = 0", [])
                        .is_err()
                );
                assert!(
                    conn.execute("UPDATE remote_desktops SET protocol = 'unsupported'", [])
                        .is_err()
                );
                conn.execute(
                    "UPDATE remote_desktops SET transport_json = ?1",
                    [r#"{"kind":"direct_tcp","password":"raw"}"#],
                )
                .unwrap();
                Ok(())
            })
            .await
            .unwrap();
        assert!(profiles.get(profile.id).await.is_err());
    }
}
