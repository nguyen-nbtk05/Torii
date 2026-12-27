//! Durable deletion history and guarded pruning for multi-device sync.

use domain::model::{SyncEntityKind, SyncTombstone, TOMBSTONE_RETENTION_MS};
use domain::traits::{BoxFuture, SyncTombstoneRepository};
use domain::{DomainError, DomainResult};
use rusqlite::{Row, TransactionBehavior, params};

use super::map_sql_err;
use super::sync_state::{now_ms, read_state};
use crate::db::StorageHandle;

#[derive(Clone)]
pub struct SqliteSyncTombstoneRepository {
    handle: StorageHandle,
}

impl SqliteSyncTombstoneRepository {
    pub fn new(handle: StorageHandle) -> Self {
        Self { handle }
    }
}

fn read_tombstone(row: &Row<'_>) -> rusqlite::Result<SyncTombstone> {
    let tombstone = SyncTombstone {
        entity_kind: row
            .get::<_, String>(0)?
            .parse::<SyncEntityKind>()
            .map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(err),
                )
            })?,
        entity_id: row.get(1)?,
        deleted_at_ms: row.get(2)?,
        device_id: row.get(3)?,
    };
    tombstone.validate().map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(err))
    })?;
    Ok(tombstone)
}

impl SyncTombstoneRepository for SqliteSyncTombstoneRepository {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<SyncTombstone>>> {
        Box::pin(async move {
            self.handle.with_connection(|conn| {
                let mut statement = conn.prepare("SELECT entity_kind, entity_id, deleted_at_ms, device_id FROM sync_tombstones ORDER BY entity_kind, entity_id")
                    .map_err(|err| map_sql_err("prepare sync tombstone list", err))?;
                statement.query_map([], read_tombstone).map_err(|err| map_sql_err("query sync tombstones", err))?
                    .collect::<rusqlite::Result<Vec<_>>>().map_err(|err| map_sql_err("read sync tombstones", err))
            }).await
        })
    }

    fn save<'a>(&'a self, tombstone: &'a SyncTombstone) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            tombstone.validate()?;
            let tombstone = tombstone.clone();
            self.handle.with_connection(move |conn| {
                conn.execute("INSERT INTO sync_tombstones (entity_kind, entity_id, deleted_at_ms, device_id) VALUES (?1, ?2, ?3, ?4)
                    ON CONFLICT(entity_kind, entity_id) DO UPDATE SET deleted_at_ms = excluded.deleted_at_ms, device_id = excluded.device_id
                    WHERE excluded.deleted_at_ms > sync_tombstones.deleted_at_ms OR (excluded.deleted_at_ms = sync_tombstones.deleted_at_ms AND excluded.device_id > sync_tombstones.device_id)",
                    params![tombstone.entity_kind.as_str(), tombstone.entity_id, tombstone.deleted_at_ms, tombstone.device_id])
                    .map_err(|err| map_sql_err("save sync tombstone", err))?;
                Ok(())
            }).await
        })
    }

    fn prune_before(&self, cutoff_ms: i64) -> BoxFuture<'_, DomainResult<usize>> {
        Box::pin(async move {
            self.handle
                .with_connection(move |conn| {
                    if !(0..=now_ms()?.saturating_sub(TOMBSTONE_RETENTION_MS)).contains(&cutoff_ms)
                    {
                        return Err(DomainError::Validation(
                            "tombstone cutoff must be at least 90 days old".into(),
                        ));
                    }
                    let transaction = conn
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(|err| map_sql_err("begin tombstone pruning", err))?;
                    if read_state(&transaction)?.tombstone_horizon_ms < cutoff_ms {
                        return Err(DomainError::SyncConflict(
                            "publish the tombstone horizon before pruning local deletion history"
                                .into(),
                        ));
                    }
                    let deleted = transaction
                        .execute(
                            "DELETE FROM sync_tombstones WHERE deleted_at_ms < ?1",
                            [cutoff_ms],
                        )
                        .map_err(|err| map_sql_err("prune sync tombstones", err))?;
                    transaction
                        .commit()
                        .map_err(|err| map_sql_err("commit tombstone pruning", err))?;
                    Ok(deleted)
                })
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        SqliteFolderRepository, SqliteHostKeyRepository, SqliteIdentityRepository,
        SqlitePortForwardRepository, SqliteRemoteDesktopRepository, SqliteServerRepository,
        SqliteSettingsRepository, SqliteSnippetRepository, SqliteSyncStateRepository,
    };
    use domain::model::{
        AppSettings, AuthMethod, Folder, FolderId, ForwardKind, HostKeyId, HostKeyRecord,
        HostPatternKind, Identity, IdentityId, KeepalivePolicy, PortForwardId, PortForwardRule,
        RemoteDesktopId, RemoteDesktopOptions, RemoteDesktopProfile, RemoteDesktopProtocol,
        RemoteDesktopTransport, ServerId, ServerProfile, Snippet, SnippetId, SyncSettings,
        SyncState, TransportKind, TrustState,
    };
    use domain::traits::{
        FolderRepository, HostKeyRepository, IdentityRepository, PortForwardRepository,
        RemoteDesktopRepository, ServerRepository, SettingsRepository, SnippetRepository,
        SyncStateRepository,
    };

    async fn configure_device(handle: &StorageHandle) {
        SqliteSettingsRepository::new(handle.clone())
            .save(&AppSettings {
                sync: SyncSettings {
                    device_id: Some("device-local".into()),
                    ..SyncSettings::default()
                },
                ..AppSettings::default()
            })
            .await
            .unwrap();
    }

    fn folder() -> Folder {
        Folder {
            id: FolderId::generate(),
            name: "Folder".into(),
            parent_id: None,
            sort_order: 0,
            created_at_ms: 1,
            updated_at_ms: 2,
        }
    }

    fn host_key(host: &str) -> HostKeyRecord {
        HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: host.into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            public_key_blob: vec![1],
            fingerprint_sha256: "SHA256:fixture".into(),
            trust_state: TrustState::Trusted,
            first_seen_ms: 1,
            last_seen_ms: 2,
        }
    }

    #[tokio::test]
    async fn tombstones_track_all_entities_including_cascades_and_canonical_host_keys() {
        let handle = StorageHandle::open_in_memory().unwrap();
        let folders = SqliteFolderRepository::new(handle.clone());
        let identities = SqliteIdentityRepository::new(handle.clone());
        let servers = SqliteServerRepository::new(handle.clone());
        let host_keys = SqliteHostKeyRepository::new(handle.clone());
        let snippets = SqliteSnippetRepository::new(handle.clone());
        let forwards = SqlitePortForwardRepository::new(handle.clone());
        let profiles = SqliteRemoteDesktopRepository::new(handle.clone());
        let tombstones = SqliteSyncTombstoneRepository::new(handle.clone());

        let mut folder = folder();
        folders.save(&folder).await.unwrap();
        folders.delete(folder.id).await.unwrap();
        assert!(tombstones.list().await.unwrap().is_empty());
        configure_device(&handle).await;
        folders.save(&folder).await.unwrap();
        let identity = Identity {
            id: IdentityId::generate(),
            name: "Agent".into(),
            username: "user".into(),
            auth_method: AuthMethod::SshAgent,
            secret_ref: None,
            passphrase_ref: None,
            created_at_ms: 1,
            updated_at_ms: 2,
        };
        identities.save(&identity).await.unwrap();
        let server = ServerProfile {
            id: ServerId::generate(),
            folder_id: Some(folder.id),
            name: "Server".into(),
            host: "localhost".into(),
            port: 22,
            username: None,
            identity_id: Some(identity.id),
            auth_method: None,
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 1,
            updated_at_ms: 2,
        };
        servers.save(&server).await.unwrap();
        let key = host_key("LOCALHOST");
        host_keys.save_trusted(&key).await.unwrap();
        let snippet = Snippet {
            id: SnippetId::generate(),
            folder_id: Some(folder.id),
            name: "Fixture".into(),
            description: String::new(),
            command: "date".into(),
            tags: vec![],
            created_at_ms: 1,
            updated_at_ms: 2,
        };
        snippets.save(&snippet).await.unwrap();
        let forward = PortForwardRule {
            id: PortForwardId::generate(),
            server_id: server.id,
            name: "Forward".into(),
            kind: ForwardKind::Local,
            bind_host: "127.0.0.1".into(),
            bind_port: 8080,
            target_host: Some("localhost".into()),
            target_port: Some(80),
            auto_start_on_connect: false,
            created_at_ms: 1,
            updated_at_ms: 2,
        };
        forwards.save(&forward).await.unwrap();
        let profile = RemoteDesktopProfile {
            id: RemoteDesktopId::generate(),
            server_id: Some(server.id),
            name: "Remote".into(),
            protocol: RemoteDesktopProtocol::Vnc,
            host: "localhost".into(),
            port: 5900,
            username: None,
            domain: None,
            secret_ref: None,
            transport: RemoteDesktopTransport::DirectTcp,
            options: RemoteDesktopOptions::default(),
            tls_fingerprint_sha256: None,
            created_at_ms: 1,
            updated_at_ms: 2,
        };
        profiles.save(&profile).await.unwrap();

        folders.delete(folder.id).await.unwrap();
        identities.delete(identity.id).await.unwrap();
        host_keys.delete(key.id).await.unwrap();
        snippets.delete(snippet.id).await.unwrap();
        servers.delete(server.id).await.unwrap();
        assert!(forwards.get(forward.id).await.unwrap().is_none());
        assert!(
            profiles
                .get(profile.id)
                .await
                .unwrap()
                .unwrap()
                .server_id
                .is_none()
        );
        profiles.delete(profile.id).await.unwrap();

        let deleted = tombstones.list().await.unwrap();
        assert_eq!(deleted.len(), 7);
        for (kind, id) in [
            (SyncEntityKind::Folder, folder.id.as_canonical_string()),
            (SyncEntityKind::Identity, identity.id.as_canonical_string()),
            (SyncEntityKind::Server, server.id.as_canonical_string()),
            (SyncEntityKind::HostKey, key.natural_key().sync_entity_id()),
            (SyncEntityKind::Snippet, snippet.id.as_canonical_string()),
            (
                SyncEntityKind::PortForward,
                forward.id.as_canonical_string(),
            ),
            (
                SyncEntityKind::RemoteDesktop,
                profile.id.as_canonical_string(),
            ),
        ] {
            assert!(deleted.iter().any(|tombstone| tombstone.entity_kind == kind
                && tombstone.entity_id == id
                && tombstone.device_id == "device-local"
                && tombstone.deleted_at_ms >= 2));
        }

        let folder_deleted = deleted
            .iter()
            .find(|item| item.entity_kind == SyncEntityKind::Folder)
            .unwrap();
        folder.updated_at_ms = folder_deleted.deleted_at_ms;
        folders.save(&folder).await.unwrap();
        assert_eq!(tombstones.list().await.unwrap().len(), 7);
        folder.updated_at_ms += 1;
        folders.save(&folder).await.unwrap();
        assert_eq!(tombstones.list().await.unwrap().len(), 6);

        let key_deleted = deleted
            .iter()
            .find(|item| item.entity_kind == SyncEntityKind::HostKey)
            .unwrap();
        let restored_key = HostKeyRecord {
            id: HostKeyId::generate(),
            last_seen_ms: key_deleted.deleted_at_ms + 1,
            ..key
        };
        host_keys.save_trusted(&restored_key).await.unwrap();
        assert_eq!(tombstones.list().await.unwrap().len(), 5);
    }

    #[tokio::test]
    async fn failed_tombstone_write_rolls_back_entity_delete() {
        let handle = StorageHandle::open_in_memory().unwrap();
        configure_device(&handle).await;
        let folders = SqliteFolderRepository::new(handle.clone());
        let folder = folder();
        folders.save(&folder).await.unwrap();
        handle.with_connection(|conn| {
            conn.execute_batch("CREATE TRIGGER reject_sync_delete BEFORE INSERT ON sync_tombstones BEGIN SELECT RAISE(ABORT, 'injected tombstone failure'); END;").unwrap();
            Ok(())
        }).await.unwrap();
        assert!(folders.delete(folder.id).await.is_err());
        assert_eq!(folders.get(folder.id).await.unwrap(), Some(folder));
        assert!(
            SqliteSyncTombstoneRepository::new(handle)
                .list()
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn prune_requires_published_horizon_and_respects_retention_boundary() {
        let handle = StorageHandle::open_in_memory().unwrap();
        let tombstones = SqliteSyncTombstoneRepository::new(handle.clone());
        let states = SqliteSyncStateRepository::new(handle);
        let now = now_ms().unwrap();
        let cutoff = now - TOMBSTONE_RETENTION_MS;
        let expired = SyncTombstone {
            entity_kind: SyncEntityKind::Folder,
            entity_id: FolderId::generate().as_canonical_string(),
            deleted_at_ms: cutoff - 1,
            device_id: "device-a".into(),
        };
        let boundary = SyncTombstone {
            entity_id: FolderId::generate().as_canonical_string(),
            deleted_at_ms: cutoff,
            ..expired.clone()
        };
        let fresh = SyncTombstone {
            entity_id: FolderId::generate().as_canonical_string(),
            deleted_at_ms: now,
            ..expired.clone()
        };
        for tombstone in [&expired, &boundary, &fresh] {
            tombstones.save(tombstone).await.unwrap();
        }
        let winner = SyncTombstone {
            device_id: "device-z".into(),
            ..fresh.clone()
        };
        tombstones.save(&winner).await.unwrap();
        tombstones.save(&fresh).await.unwrap();
        assert!(tombstones.list().await.unwrap().contains(&winner));
        assert!(matches!(
            tombstones.prune_before(now).await,
            Err(DomainError::Validation(_))
        ));
        assert!(matches!(
            tombstones.prune_before(cutoff).await,
            Err(DomainError::SyncConflict(_))
        ));
        assert_eq!(tombstones.list().await.unwrap().len(), 3);
        states
            .save(&SyncState {
                last_sync_at_ms: Some(now),
                tombstone_horizon_ms: cutoff,
            })
            .await
            .unwrap();
        assert_eq!(tombstones.prune_before(cutoff).await.unwrap(), 1);
        let retained = tombstones.list().await.unwrap();
        assert_eq!(retained.len(), 2);
        assert!(retained.contains(&boundary));
        assert!(retained.contains(&winner));
    }

    #[tokio::test]
    async fn reopened_database_tracks_canonical_host_key_deletions() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture.db");
        let (handle, _) = StorageHandle::open(&path).unwrap();
        configure_device(&handle).await;
        let record = host_key("localhost");
        SqliteHostKeyRepository::new(handle.clone())
            .save_trusted(&record)
            .await
            .unwrap();
        drop(handle);

        let (reopened, recovery) = StorageHandle::open(&path).unwrap();
        assert!(recovery.is_none());
        SqliteHostKeyRepository::new(reopened.clone())
            .delete(record.id)
            .await
            .unwrap();
        let deleted = SqliteSyncTombstoneRepository::new(reopened)
            .list()
            .await
            .unwrap();
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].entity_id, record.natural_key().sync_entity_id());
    }

    #[tokio::test]
    async fn replacement_tracks_removed_host_keys_without_deleting_refreshed_identity() {
        let handle = StorageHandle::open_in_memory().unwrap();
        configure_device(&handle).await;
        let repository = SqliteHostKeyRepository::new(handle.clone());
        let tombstones = SqliteSyncTombstoneRepository::new(handle);
        let original = host_key("localhost");
        repository.save_trusted(&original).await.unwrap();
        let refreshed = HostKeyRecord {
            id: HostKeyId::generate(),
            last_seen_ms: 3,
            ..original.clone()
        };
        repository
            .replace_trusted_for_target(&refreshed)
            .await
            .unwrap();
        assert!(tombstones.list().await.unwrap().is_empty());
        let replacement = HostKeyRecord {
            id: HostKeyId::generate(),
            public_key_blob: vec![2],
            fingerprint_sha256: "SHA256:replacement".into(),
            last_seen_ms: 4,
            ..refreshed
        };
        repository
            .replace_trusted_for_target(&replacement)
            .await
            .unwrap();
        let deleted = tombstones.list().await.unwrap();
        assert_eq!(deleted.len(), 1);
        assert_eq!(
            deleted[0].entity_id,
            original.natural_key().sync_entity_id()
        );
        assert_eq!(repository.list().await.unwrap(), vec![replacement]);
    }
}
