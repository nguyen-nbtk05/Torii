//! Durable deletion history and guarded pruning for multi-device sync.

use domain::model::{
    HostKeyRecord, SyncEntityKind, SyncTombstone, SyncVaultId, TOMBSTONE_RETENTION_MS,
};
use domain::traits::{BoxFuture, SyncTombstoneRepository};
use domain::{DomainError, DomainResult};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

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

pub(crate) fn read_tombstone(row: &Row<'_>) -> rusqlite::Result<SyncTombstone> {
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

pub(super) fn read_host_key_tombstone(
    conn: &Connection,
    entity_id: &str,
) -> DomainResult<Option<SyncTombstone>> {
    conn.query_row("SELECT entity_kind, entity_id, deleted_at_ms, device_id FROM sync_tombstones WHERE entity_kind = 'host_key' AND entity_id = ?1", [entity_id], read_tombstone)
        .optional().map_err(|err| map_sql_err("read host-key tombstone", err))
}

pub(crate) fn save_tombstone(conn: &Connection, tombstone: &SyncTombstone) -> DomainResult<()> {
    tombstone.validate()?;
    conn.execute("INSERT INTO sync_tombstones (entity_kind, entity_id, deleted_at_ms, device_id)
        SELECT ?1, ?2, ?3, ?4 WHERE ?1 <> 'host_key' OR NOT EXISTS (
            SELECT 1 FROM host_keys WHERE trust_state = 'revoked'
                AND host_key_sync_entity_id(host_pattern_kind, host, port, algorithm, fingerprint_sha256) = ?2
        )
        ON CONFLICT(entity_kind, entity_id) DO UPDATE SET deleted_at_ms = excluded.deleted_at_ms, device_id = excluded.device_id
        WHERE excluded.deleted_at_ms > sync_tombstones.deleted_at_ms OR (excluded.deleted_at_ms = sync_tombstones.deleted_at_ms AND excluded.device_id > sync_tombstones.device_id)",
        params![tombstone.entity_kind.as_str(), tombstone.entity_id, tombstone.deleted_at_ms, tombstone.device_id])
        .map_err(|err| map_sql_err("save sync tombstone", err))?;
    Ok(())
}

fn logical_host_key_tombstone(
    conn: &Connection,
    record: &HostKeyRecord,
) -> DomainResult<Option<SyncTombstone>> {
    let device_id: Option<String> = conn.query_row(
        "SELECT json_extract(value_json, '$.sync.device_id') FROM app_settings WHERE key = 'app_settings'",
        [], |row| row.get::<_, Option<String>>(0),
    ).optional().map_err(|err| map_sql_err("read local sync device", err))?.flatten();
    Ok(device_id
        .filter(|id| !id.trim().is_empty())
        .map(|device_id| SyncTombstone {
            entity_kind: SyncEntityKind::HostKey,
            entity_id: record.natural_key().sync_entity_id(),
            deleted_at_ms: record.last_seen_ms.max(0),
            device_id,
        }))
}

/// Track a trusted revision that lost sync reconciliation even if it never became a local row.
pub(super) fn record_discarded_host_key(
    transaction: &Transaction<'_>,
    record: &HostKeyRecord,
) -> DomainResult<()> {
    if let Some(tombstone) = logical_host_key_tombstone(transaction, record)? {
        save_tombstone(transaction, &tombstone)?;
    }
    Ok(())
}

/// A sync reconciliation uses the losing revision's logical time, while ordinary local deletes
/// still use the SQLite trigger's wall time. Preserve any tombstone that predated this deletion.
pub(super) fn remove_discarded_host_key(
    transaction: &Transaction<'_>,
    record: &HostKeyRecord,
) -> DomainResult<()> {
    let tombstone = logical_host_key_tombstone(transaction, record)?;
    let previous = match &tombstone {
        Some(tombstone) => read_host_key_tombstone(transaction, &tombstone.entity_id)?,
        None => None,
    };
    transaction
        .execute(
            "DELETE FROM host_keys WHERE id = ?1",
            [record.id.as_canonical_string()],
        )
        .map_err(|err| map_sql_err("remove superseded trusted host key", err))?;
    if let Some(mut tombstone) = tombstone {
        if let Some(previous) = previous
            && (previous.deleted_at_ms, &previous.device_id)
                > (tombstone.deleted_at_ms, &tombstone.device_id)
        {
            tombstone = previous;
        }
        tombstone.validate()?;
        let updated = transaction.execute("UPDATE sync_tombstones SET deleted_at_ms = ?1, device_id = ?2 WHERE entity_kind = 'host_key' AND entity_id = ?3",
            params![tombstone.deleted_at_ms, tombstone.device_id, tombstone.entity_id])
            .map_err(|err| map_sql_err("reconcile host-key deletion timestamp", err))?;
        if updated != 1 {
            return Err(DomainError::Storage(
                "missing host-key tombstone during sync reconciliation".into(),
            ));
        }
    }
    Ok(())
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
            let tombstone = tombstone.clone();
            self.handle
                .with_connection(move |conn| save_tombstone(conn, &tombstone))
                .await
        })
    }

    fn prune_before(
        &self,
        vault_id: SyncVaultId,
        cutoff_ms: i64,
    ) -> BoxFuture<'_, DomainResult<usize>> {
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
                    if read_state(&transaction)?.is_none_or(|state| state.vault_id != vault_id || state.tombstone_horizon_ms < cutoff_ms) {
                        return Err(DomainError::SyncConflict(
                            "publish the tombstone horizon for this vault before pruning local deletion history"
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
        let vault_id = SyncVaultId::generate();
        let replacement_vault = SyncVaultId::generate();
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
            tombstones.prune_before(vault_id, now).await,
            Err(DomainError::Validation(_))
        ));
        assert!(matches!(
            tombstones.prune_before(vault_id, cutoff).await,
            Err(DomainError::SyncConflict(_))
        ));
        assert_eq!(tombstones.list().await.unwrap().len(), 3);
        states
            .save(&SyncState {
                vault_id,
                last_sync_at_ms: Some(now),
                tombstone_horizon_ms: cutoff,
            })
            .await
            .unwrap();
        assert!(matches!(
            tombstones.prune_before(replacement_vault, cutoff).await,
            Err(DomainError::SyncConflict(_))
        ));
        states
            .save(&SyncState {
                vault_id: replacement_vault,
                last_sync_at_ms: Some(now),
                tombstone_horizon_ms: cutoff - 1,
            })
            .await
            .unwrap();
        assert!(matches!(
            tombstones.prune_before(vault_id, cutoff).await,
            Err(DomainError::SyncConflict(_))
        ));
        assert!(matches!(
            tombstones.prune_before(replacement_vault, cutoff).await,
            Err(DomainError::SyncConflict(_))
        ));
        assert_eq!(tombstones.list().await.unwrap().len(), 3);
        states
            .save(&SyncState {
                vault_id: replacement_vault,
                last_sync_at_ms: Some(now),
                tombstone_horizon_ms: cutoff,
            })
            .await
            .unwrap();
        assert_eq!(
            tombstones
                .prune_before(replacement_vault, cutoff)
                .await
                .unwrap(),
            1
        );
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
        assert!(deleted[0].deleted_at_ms >= 3);
        assert_eq!(repository.list().await.unwrap(), vec![replacement]);
    }

    #[tokio::test]
    async fn competing_synced_keys_leave_the_same_logical_tombstones_in_either_order() {
        let first = HostKeyRecord {
            last_seen_ms: 20,
            ..host_key("localhost")
        };
        let second = HostKeyRecord {
            id: HostKeyId::generate(),
            public_key_blob: vec![2],
            fingerprint_sha256: "SHA256:other".into(),
            last_seen_ms: 21,
            ..first.clone()
        };
        let newer_first = HostKeyRecord {
            id: HostKeyId::generate(),
            last_seen_ms: 30,
            ..first.clone()
        };
        let expected = SyncTombstone {
            entity_kind: SyncEntityKind::HostKey,
            entity_id: second.natural_key().sync_entity_id(),
            deleted_at_ms: second.last_seen_ms,
            device_id: "device-local".into(),
        };
        for order in [
            [&first, &second, &newer_first],
            [&second, &first, &newer_first],
        ] {
            let handle = StorageHandle::open_in_memory().unwrap();
            configure_device(&handle).await;
            let repository = SqliteHostKeyRepository::new(handle.clone());
            let tombstones = SqliteSyncTombstoneRepository::new(handle);
            for revision in order {
                repository.upsert_synced(revision).await.unwrap();
            }
            repository.upsert_synced(&second).await.unwrap();
            let live = repository.list().await.unwrap();
            assert_eq!(live.len(), 1);
            assert_eq!(live[0].natural_key(), newer_first.natural_key());
            assert_eq!(live[0].last_seen_ms, 30);
            assert_eq!(tombstones.list().await.unwrap(), vec![expected.clone()]);
        }
    }

    #[tokio::test]
    async fn independently_revoked_key_supersedes_a_newer_replacement_tombstone() {
        let handle = StorageHandle::open_in_memory().unwrap();
        configure_device(&handle).await;
        let repository = SqliteHostKeyRepository::new(handle.clone());
        let tombstones = SqliteSyncTombstoneRepository::new(handle);
        let trusted = HostKeyRecord {
            last_seen_ms: 20,
            ..host_key("localhost")
        };
        repository.save_trusted(&trusted).await.unwrap();
        let replacement = HostKeyRecord {
            id: HostKeyId::generate(),
            public_key_blob: vec![2],
            fingerprint_sha256: "SHA256:replacement".into(),
            last_seen_ms: 21,
            ..trusted.clone()
        };
        repository
            .replace_trusted_for_target(&replacement)
            .await
            .unwrap();
        let deleted = tombstones.list().await.unwrap();
        assert_eq!(deleted.len(), 1);
        assert!(deleted[0].deleted_at_ms >= replacement.last_seen_ms);

        let revoked = HostKeyRecord {
            id: HostKeyId::generate(),
            trust_state: TrustState::Revoked,
            last_seen_ms: 10,
            ..trusted
        };
        repository.upsert_synced(&revoked).await.unwrap();
        assert!(tombstones.list().await.unwrap().is_empty());
        tombstones.save(&deleted[0]).await.unwrap();
        assert!(tombstones.list().await.unwrap().is_empty());
        let records = repository.list().await.unwrap();
        assert!(
            records
                .iter()
                .any(|key| key.natural_key() == revoked.natural_key()
                    && key.trust_state == TrustState::Revoked)
        );
        assert!(
            records
                .iter()
                .any(|key| key.natural_key() == replacement.natural_key()
                    && key.trust_state == TrustState::Trusted)
        );
    }

    #[tokio::test]
    async fn synced_trusted_key_does_not_compete_with_a_tombstoned_local_revision() {
        let handle = StorageHandle::open_in_memory().unwrap();
        configure_device(&handle).await;
        let repository = SqliteHostKeyRepository::new(handle.clone());
        let tombstones = SqliteSyncTombstoneRepository::new(handle);
        let deleted_key = HostKeyRecord {
            last_seen_ms: 20,
            ..host_key("localhost")
        };
        repository.save_trusted(&deleted_key).await.unwrap();
        repository.delete(deleted_key.id).await.unwrap();
        let prior = tombstones.list().await.unwrap();
        assert_eq!(prior.len(), 1);
        repository.save_trusted(&deleted_key).await.unwrap();
        assert_eq!(tombstones.list().await.unwrap(), prior);
        let incoming = HostKeyRecord {
            id: HostKeyId::generate(),
            public_key_blob: vec![2],
            fingerprint_sha256: "SHA256:incoming".into(),
            last_seen_ms: 10,
            ..deleted_key.clone()
        };
        repository.upsert_synced(&incoming).await.unwrap();
        assert_eq!(repository.list().await.unwrap(), vec![incoming.clone()]);
        assert_eq!(tombstones.list().await.unwrap(), prior);
        repository.upsert_synced(&deleted_key).await.unwrap();
        assert_eq!(repository.list().await.unwrap(), vec![incoming]);
        assert_eq!(tombstones.list().await.unwrap(), prior);
    }
}
