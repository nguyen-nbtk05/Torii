//! Single-flight E2EE synchronization engine with conditional-write conflict retry.

use std::collections::HashMap;
use std::sync::Arc;

use domain::model::{
    PutPrecondition, SyncEntityKind, SyncRecord, SyncReport, SyncSnapshot, SyncState,
    SyncTombstone, SyncVaultId,
};
use domain::traits::{CancellationSignal, SyncBackend};
use domain::{DomainError, DomainResult, SecretString};
use tokio::sync::Mutex;

use crate::crypto::{
    SYNC_OBJECTS_PREFIX, SyncObjectPathKind, SyncVaultKey, VAULT_META_KEY, VaultMetadata,
    entity_object_key, init_vault_metadata, open_sync_record, open_sync_tombstone,
    open_vault_metadata, parse_object_key, seal_sync_record, seal_sync_tombstone,
    tombstone_object_key,
};
use crate::merge::{
    MergeOutcome, RemoteDeleteCategory, RemotePutAction, merge_snapshots, rebootstrap_snapshot,
};

const MAX_CONFLICT_ATTEMPTS: usize = 3;

/// Complete local database updates returned after a remote sync commit succeeds.
#[derive(Debug, Clone)]
pub struct ApplySyncPlan {
    pub report: SyncReport,
    pub state: SyncState,
    pub local_upserts: Vec<SyncRecord>,
    pub local_deletes: Vec<(SyncEntityKind, String)>,
    pub surviving_tombstones: Vec<SyncTombstone>,
    pub prune_tombstones_before_ms: Option<i64>,
    pub is_rebootstrap: bool,
}

#[derive(Clone)]
enum CachedRemoteValue {
    Record(Box<SyncRecord>),
    Tombstone(SyncTombstone),
}

struct CachedRemoteEntry {
    etag: String,
    value: CachedRemoteValue,
}

struct CachedVaultSession {
    meta_etag: Option<String>,
    metadata: VaultMetadata,
    key: SyncVaultKey,
}

/// Orchestrates single-flight client-side E2EE sync cycles against any [`SyncBackend`].
#[derive(Clone, Default)]
pub struct SyncEngine {
    in_flight: Arc<Mutex<()>>,
}

impl SyncEngine {
    /// Construct a fresh single-flight sync engine.
    pub fn new() -> Self {
        Self::default()
    }

    /// Execute one end-to-end encrypted synchronization cycle against `backend`.
    ///
    /// Overlapping concurrent calls fail immediately with [`DomainError::SyncConflict`], wrong
    /// passphrases fail fast via the vault sentinel canary, stale returning devices trigger
    /// [`DomainError::SyncRebootstrapRequired`], and HTTP `412`/Git push conflicts refetch changed
    /// remote objects, re-merge, and retry up to 3 attempts.
    pub async fn sync_once(
        &self,
        backend: &dyn SyncBackend,
        local: &SyncSnapshot,
        passphrase: &SecretString,
        now_ms: i64,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<ApplySyncPlan> {
        let _single_flight = self
            .in_flight
            .try_lock()
            .map_err(|_| DomainError::SyncConflict("sync cycle is already in progress".into()))?;
        self.run_loop(backend, local, None, passphrase, now_ms, cancel)
            .await
    }

    /// Explicitly rebootstrap a stale device from the authoritative remote vault without uploading
    /// stale local state, while preserving locally revoked SSH host keys monotonically.
    pub async fn rebootstrap_from_remote(
        &self,
        backend: &dyn SyncBackend,
        local_revoked_host_keys: &[SyncRecord],
        local_tombstones: &[SyncTombstone],
        passphrase: &SecretString,
        now_ms: i64,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<ApplySyncPlan> {
        let _single_flight = self
            .in_flight
            .try_lock()
            .map_err(|_| DomainError::SyncConflict("sync cycle is already in progress".into()))?;
        self.run_loop(
            backend,
            &SyncSnapshot {
                records: Vec::new(),
                tombstones: local_tombstones.to_vec(),
                state: None,
            },
            Some(local_revoked_host_keys),
            passphrase,
            now_ms,
            cancel,
        )
        .await
    }

    async fn run_loop(
        &self,
        backend: &dyn SyncBackend,
        local: &SyncSnapshot,
        rebootstrap_revoked_keys: Option<&[SyncRecord]>,
        passphrase: &SecretString,
        now_ms: i64,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<ApplySyncPlan> {
        let mut object_cache: HashMap<String, CachedRemoteEntry> = HashMap::new();
        let mut cached_vault: Option<CachedVaultSession> = None;
        let mut object_cache_vault = None;
        let mut total_downloaded = 0usize;

        for attempt in 0..MAX_CONFLICT_ATTEMPTS {
            cancel.check()?;

            let cycle_res: DomainResult<ApplySyncPlan> = async {
                backend.begin_batch(cancel).await?;
                let vault_session = load_or_init_vault_session(
                    backend,
                    passphrase,
                    &mut cached_vault,
                    rebootstrap_revoked_keys.is_none(),
                    cancel,
                )
                .await?;
                if let Some(state) = local.state.as_ref()
                    && state.vault_id == vault_session.metadata.vault_id
                    && state.last_sync_at_ms.is_some_and(|last| now_ms < last)
                {
                    return Err(DomainError::SyncConflict(
                        "local clock precedes last successful sync".into(),
                    ));
                }
                if object_cache_vault != Some(vault_session.metadata.vault_id) {
                    object_cache.clear();
                    object_cache_vault = Some(vault_session.metadata.vault_id);
                }

                let remote_listing = backend.list_objects(SYNC_OBJECTS_PREFIX, cancel).await?;
                let (remote_snapshot, etag_by_key, downloaded_now) = fetch_remote_snapshot(
                    backend,
                    &vault_session.key,
                    vault_session.metadata.vault_id,
                    &remote_listing,
                    &mut object_cache,
                    cancel,
                )
                .await?;
                total_downloaded += downloaded_now;

                let merge_outcome = if let Some(revoked_keys) = rebootstrap_revoked_keys {
                    rebootstrap_snapshot(
                        revoked_keys,
                        &local.tombstones,
                        &remote_snapshot,
                        &vault_session.metadata,
                        now_ms,
                    )?
                } else {
                    merge_snapshots(local, &remote_snapshot, &vault_session.metadata, now_ms)?
                };

                // The vault horizon may have advanced (with pruning) after our
                // listing but before publication; publishing from the stale merge
                // could resurrect a record the new horizon has forgotten. Recheck
                // and bail out before any record or tombstone upload.
                recheck_vault_horizon(
                    backend,
                    passphrase,
                    &vault_session.metadata,
                    rebootstrap_revoked_keys.is_some(),
                    local,
                    cancel,
                )
                .await?;

                let uploaded = self
                    .publish_merge_outcome(
                        backend,
                        &vault_session,
                        &merge_outcome,
                        &etag_by_key,
                        cancel,
                    )
                    .await?;

                Ok(ApplySyncPlan {
                    report: SyncReport {
                        uploaded,
                        downloaded: total_downloaded,
                        deleted: merge_outcome.local_deletes.len(),
                        conflicts_resolved: merge_outcome.conflicts_resolved + attempt,
                        pruned_tombstones: merge_outcome.pruned_tombstones.len(),
                        completed_at_ms: now_ms,
                    },
                    state: SyncState {
                        vault_id: vault_session.metadata.vault_id,
                        last_sync_at_ms: Some(now_ms),
                        tombstone_horizon_ms: merge_outcome.next_tombstone_horizon_ms,
                    },
                    local_upserts: merge_outcome.local_upserts,
                    local_deletes: merge_outcome.local_deletes,
                    surviving_tombstones: merge_outcome.surviving_tombstones,
                    prune_tombstones_before_ms: merge_outcome.prune_cutoff_ms,
                    is_rebootstrap: merge_outcome.is_rebootstrap,
                })
            }
            .await;

            match cycle_res {
                Ok(plan) => return Ok(plan),
                Err(DomainError::SyncConflict(msg)) => {
                    backend.abort_batch().await;
                    cached_vault = None;
                    if attempt + 1 >= MAX_CONFLICT_ATTEMPTS {
                        return Err(DomainError::SyncConflict(format!(
                            "{msg} (exceeded {MAX_CONFLICT_ATTEMPTS} retry attempts)"
                        )));
                    }
                }
                Err(err) => {
                    backend.abort_batch().await;
                    return Err(err);
                }
            }
        }

        Err(DomainError::SyncConflict(
            "sync retry loop exhausted".into(),
        ))
    }

    async fn publish_merge_outcome(
        &self,
        backend: &dyn SyncBackend,
        vault_session: &CachedVaultSession,
        outcome: &MergeOutcome,
        etag_by_key: &HashMap<String, String>,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<usize> {
        let mut uploaded = 0usize;
        let vault_id = vault_session.metadata.vault_id;

        for action in &outcome.remote_puts {
            cancel.check()?;
            let (key, bytes) = match action {
                RemotePutAction::Record(record) => (
                    entity_object_key(record.payload.entity_kind(), &record.payload.entity_id()),
                    seal_sync_record(&vault_session.key, vault_id, record)?,
                ),
                RemotePutAction::Tombstone(tombstone) => (
                    tombstone_object_key(tombstone.entity_kind, &tombstone.entity_id),
                    seal_sync_tombstone(&vault_session.key, vault_id, tombstone)?,
                ),
            };
            let precondition = write_precondition(etag_by_key.get(&key).map(String::as_str), &key)?;
            backend
                .put_object(&key, &bytes, precondition, cancel)
                .await?;
            uploaded += 1;
        }

        // Advance and publish vault metadata BEFORE pruning expired remote tombstones so no offline
        // client can sneak past without triggering rebootstrap.
        if outcome.next_tombstone_horizon_ms > vault_session.metadata.tombstone_horizon_ms {
            let next_meta = vault_session
                .metadata
                .with_tombstone_horizon(&vault_session.key, outcome.next_tombstone_horizon_ms)?;
            let meta_bytes = serde_json::to_vec(&next_meta).map_err(|err| {
                DomainError::SyncCrypto(format!("serialize updated vault metadata: {err}"))
            })?;
            let meta_precondition =
                write_precondition(vault_session.meta_etag.as_deref(), VAULT_META_KEY)?;
            backend
                .put_object(VAULT_META_KEY, &meta_bytes, meta_precondition, cancel)
                .await?;
            uploaded += 1;
        }

        for (category, kind, entity_id) in &outcome.remote_deletes {
            cancel.check()?;
            let key = match category {
                RemoteDeleteCategory::Record => entity_object_key(*kind, entity_id),
                RemoteDeleteCategory::Tombstone => tombstone_object_key(*kind, entity_id),
            };
            if let Some(etag) = etag_by_key.get(&key) {
                if etag.is_empty() {
                    return Err(DomainError::SyncBackend(format!(
                        "refusing conditional delete of '{key}' without a strong ETag"
                    )));
                }
                backend.delete_object(&key, etag, cancel).await?;
            }
        }

        backend.commit_batch(cancel).await?;
        Ok(uploaded)
    }
}

async fn recheck_vault_horizon(
    backend: &dyn SyncBackend,
    passphrase: &SecretString,
    used_metadata: &VaultMetadata,
    is_rebootstrap: bool,
    local: &SyncSnapshot,
    cancel: &dyn CancellationSignal,
) -> DomainResult<()> {
    let effective_last_sync = match &local.state {
        Some(state) if state.vault_id == used_metadata.vault_id => {
            state.last_sync_at_ms.unwrap_or(0)
        }
        _ => 0,
    };
    let Some(meta_obj) = backend.get_object(VAULT_META_KEY, cancel).await? else {
        return Err(if is_rebootstrap {
            DomainError::SyncConflict("vault metadata disappeared during sync; retrying".into())
        } else {
            DomainError::SyncRebootstrapRequired {
                last_sync_at_ms: effective_last_sync,
                tombstone_horizon_ms: used_metadata.tombstone_horizon_ms,
            }
        });
    };
    let (fresh_metadata, _) = open_vault_metadata(passphrase.clone(), &meta_obj.contents).await?;
    if fresh_metadata.vault_id == used_metadata.vault_id
        && fresh_metadata.tombstone_horizon_ms == used_metadata.tombstone_horizon_ms
    {
        return Ok(());
    }
    if fresh_metadata.vault_id == used_metadata.vault_id {
        // Same vault, advanced horizon: retry so the fresh merge itself decides
        // whether rebootstrap is actually required from the new horizon.
        Err(DomainError::SyncConflict(
            "vault tombstone horizon changed during sync; retrying with fresh metadata".into(),
        ))
    } else if is_rebootstrap {
        Err(DomainError::SyncConflict(
            "vault changed during rebootstrap; retrying with fresh metadata".into(),
        ))
    } else {
        Err(DomainError::SyncRebootstrapRequired {
            last_sync_at_ms: effective_last_sync,
            tombstone_horizon_ms: fresh_metadata.tombstone_horizon_ms,
        })
    }
}

fn write_precondition(etag: Option<&str>, key: &str) -> DomainResult<PutPrecondition> {
    match etag {
        None => Ok(PutPrecondition::CreateOnly),
        Some(etag) if !etag.trim().is_empty() => Ok(PutPrecondition::IfMatch(etag.to_owned())),
        Some(_) => Err(DomainError::SyncBackend(format!(
            "refusing conditional write of '{key}' without a strong ETag"
        ))),
    }
}

async fn load_or_init_vault_session(
    backend: &dyn SyncBackend,
    passphrase: &SecretString,
    cached_vault: &mut Option<CachedVaultSession>,
    allow_init: bool,
    cancel: &dyn CancellationSignal,
) -> DomainResult<CachedVaultSession> {
    if let Some(remote_meta_obj) = backend.get_object(VAULT_META_KEY, cancel).await? {
        if let Some(cached) = cached_vault.as_ref()
            && !remote_meta_obj.meta.etag.is_empty()
            && cached.meta_etag.as_deref() == Some(remote_meta_obj.meta.etag.as_str())
        {
            return Ok(CachedVaultSession {
                meta_etag: cached.meta_etag.clone(),
                metadata: cached.metadata.clone(),
                key: cached.key.clone(),
            });
        }
        let (metadata, key) =
            open_vault_metadata(passphrase.clone(), &remote_meta_obj.contents).await?;
        let session = CachedVaultSession {
            meta_etag: Some(remote_meta_obj.meta.etag),
            metadata,
            key,
        };
        *cached_vault = Some(CachedVaultSession {
            meta_etag: session.meta_etag.clone(),
            metadata: session.metadata.clone(),
            key: session.key.clone(),
        });
        Ok(session)
    } else {
        if !allow_init {
            return Err(DomainError::NotFound(
                "remote sync vault metadata is missing; rebootstrap requires an existing vault"
                    .into(),
            ));
        }
        let (metadata, key) = init_vault_metadata(passphrase.clone()).await?;
        let raw = serde_json::to_vec(&metadata).map_err(|err| {
            DomainError::SyncCrypto(format!("serialize initial vault metadata: {err}"))
        })?;
        let uploaded_meta = backend
            .put_object(VAULT_META_KEY, &raw, PutPrecondition::CreateOnly, cancel)
            .await?;
        let session = CachedVaultSession {
            meta_etag: Some(uploaded_meta.etag),
            metadata,
            key,
        };
        *cached_vault = Some(CachedVaultSession {
            meta_etag: session.meta_etag.clone(),
            metadata: session.metadata.clone(),
            key: session.key.clone(),
        });
        Ok(session)
    }
}

async fn fetch_remote_snapshot(
    backend: &dyn SyncBackend,
    vault_key: &SyncVaultKey,
    vault_id: SyncVaultId,
    listing: &[domain::model::SyncObjectMeta],
    cache: &mut HashMap<String, CachedRemoteEntry>,
    cancel: &dyn CancellationSignal,
) -> DomainResult<(SyncSnapshot, HashMap<String, String>, usize)> {
    let mut active_keys = HashMap::with_capacity(listing.len());
    for item in listing {
        if parse_object_key(&item.key).is_some() {
            active_keys.insert(item.key.clone(), item.etag.clone());
        }
    }

    cache.retain(|key, _| active_keys.contains_key(key));

    let mut records = Vec::new();
    let mut tombstones = Vec::new();
    let mut etag_by_key = HashMap::with_capacity(active_keys.len());
    let mut downloaded_count = 0usize;

    for meta in listing {
        cancel.check()?;
        let Some(parsed_path) = parse_object_key(&meta.key) else {
            continue;
        };

        let cached_hit = cache
            .get(&meta.key)
            .filter(|cached| !meta.etag.is_empty() && cached.etag == meta.etag)
            .map(|cached| cached.value.clone());

        let (actual_etag, value) = if let Some(hit) = cached_hit {
            (meta.etag.clone(), hit)
        } else {
            let Some(obj) = backend.get_object(&meta.key, cancel).await? else {
                continue;
            };
            downloaded_count += 1;
            let value = match &parsed_path {
                SyncObjectPathKind::Record {
                    entity_kind,
                    entity_id,
                } => CachedRemoteValue::Record(Box::new(open_sync_record(
                    vault_key,
                    vault_id,
                    *entity_kind,
                    entity_id,
                    &obj.contents,
                )?)),
                SyncObjectPathKind::Tombstone {
                    entity_kind,
                    entity_id,
                } => CachedRemoteValue::Tombstone(open_sync_tombstone(
                    vault_key,
                    vault_id,
                    *entity_kind,
                    entity_id,
                    &obj.contents,
                )?),
            };
            let etag = if !obj.meta.etag.is_empty() {
                obj.meta.etag
            } else {
                meta.etag.clone()
            };
            cache.insert(
                meta.key.clone(),
                CachedRemoteEntry {
                    etag: etag.clone(),
                    value: value.clone(),
                },
            );
            (etag, value)
        };

        etag_by_key.insert(meta.key.clone(), actual_etag);
        match value {
            CachedRemoteValue::Record(rec) => records.push(*rec),
            CachedRemoteValue::Tombstone(tomb) => tombstones.push(tomb),
        }
    }

    Ok((
        SyncSnapshot {
            records,
            tombstones,
            state: None,
        },
        etag_by_key,
        downloaded_count,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use domain::model::{Folder, FolderId, SyncObject, SyncObjectMeta, TOMBSTONE_RETENTION_MS};
    use domain::traits::BoxFuture;
    use tokio::sync::{Mutex as AsyncMutex, Notify};
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::SyncCancellation;

    struct MemoryConflictBackend {
        objects: AsyncMutex<HashMap<String, (String, Vec<u8>)>>,
        version: AtomicUsize,
        fail_first_put_conflicts: AtomicUsize,
        pause_on_list: Option<(Arc<Notify>, Arc<Notify>)>,
        inject_extra_remote_record: AsyncMutex<Option<(String, Vec<u8>)>>,
    }

    impl MemoryConflictBackend {
        fn new() -> Self {
            Self {
                objects: AsyncMutex::new(HashMap::new()),
                version: AtomicUsize::new(0),
                fail_first_put_conflicts: AtomicUsize::new(0),
                pause_on_list: None,
                inject_extra_remote_record: AsyncMutex::new(None),
            }
        }
    }

    impl SyncBackend for MemoryConflictBackend {
        fn test_connection<'a>(
            &'a self,
            cancel: &'a dyn CancellationSignal,
        ) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async move { cancel.check() })
        }

        fn list_objects<'a>(
            &'a self,
            prefix: &'a str,
            cancel: &'a dyn CancellationSignal,
        ) -> BoxFuture<'a, DomainResult<Vec<SyncObjectMeta>>> {
            Box::pin(async move {
                cancel.check()?;
                if let Some((entered, release)) = &self.pause_on_list {
                    entered.notify_waiters();
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(DomainError::Cancelled),
                        _ = release.notified() => {}
                    }
                }
                let guard = self.objects.lock().await;
                let mut list: Vec<SyncObjectMeta> = guard
                    .iter()
                    .filter(|(k, _)| k.starts_with(prefix))
                    .map(|(k, (etag, bytes))| SyncObjectMeta {
                        key: k.clone(),
                        etag: etag.clone(),
                        size_bytes: bytes.len() as u64,
                        modified_at_ms: None,
                    })
                    .collect();
                list.sort_by(|a, b| a.key.cmp(&b.key));
                Ok(list)
            })
        }

        fn get_object<'a>(
            &'a self,
            key: &'a str,
            cancel: &'a dyn CancellationSignal,
        ) -> BoxFuture<'a, DomainResult<Option<SyncObject>>> {
            Box::pin(async move {
                cancel.check()?;
                let guard = self.objects.lock().await;
                Ok(guard.get(key).map(|(etag, bytes)| SyncObject {
                    meta: SyncObjectMeta {
                        key: key.to_string(),
                        etag: etag.clone(),
                        size_bytes: bytes.len() as u64,
                        modified_at_ms: None,
                    },
                    contents: bytes.clone(),
                }))
            })
        }

        fn put_object<'a>(
            &'a self,
            key: &'a str,
            contents: &'a [u8],
            precondition: PutPrecondition,
            cancel: &'a dyn CancellationSignal,
        ) -> BoxFuture<'a, DomainResult<SyncObjectMeta>> {
            Box::pin(async move {
                cancel.check()?;
                if key.starts_with("objects/") {
                    let remaining = self.fail_first_put_conflicts.load(Ordering::SeqCst);
                    if remaining > 0 {
                        self.fail_first_put_conflicts
                            .store(remaining - 1, Ordering::SeqCst);
                        // Inject a concurrent remote object right as the conflict triggers.
                        if let Some((extra_key, extra_bytes)) =
                            self.inject_extra_remote_record.lock().await.take()
                        {
                            let v = self.version.fetch_add(1, Ordering::SeqCst) + 1;
                            self.objects
                                .lock()
                                .await
                                .insert(extra_key, (format!("etag-{v}"), extra_bytes));
                        }
                        return Err(DomainError::SyncConflict(
                            "simulated HTTP 412 conflict".into(),
                        ));
                    }
                }
                let mut guard = self.objects.lock().await;
                let existing = guard.get(key).map(|(etag, _)| etag.clone());
                match &precondition {
                    PutPrecondition::CreateOnly if existing.is_some() => {
                        return Err(DomainError::SyncConflict("already exists".into()));
                    }
                    PutPrecondition::IfMatch(expected)
                        if existing.as_deref() != Some(expected.as_str()) =>
                    {
                        return Err(DomainError::SyncConflict("etag mismatch".into()));
                    }
                    _ => {}
                }
                let v = self.version.fetch_add(1, Ordering::SeqCst) + 1;
                let etag = format!("etag-{v}");
                guard.insert(key.to_string(), (etag.clone(), contents.to_vec()));
                Ok(SyncObjectMeta {
                    key: key.to_string(),
                    etag,
                    size_bytes: contents.len() as u64,
                    modified_at_ms: None,
                })
            })
        }

        fn delete_object<'a>(
            &'a self,
            key: &'a str,
            etag: &'a str,
            cancel: &'a dyn CancellationSignal,
        ) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async move {
                cancel.check()?;
                let mut guard = self.objects.lock().await;
                if let Some((existing_etag, _)) = guard.get(key)
                    && !etag.is_empty()
                    && existing_etag != etag
                {
                    return Err(DomainError::SyncConflict("delete etag mismatch".into()));
                }
                guard.remove(key);
                Ok(())
            })
        }

        fn commit_batch<'a>(
            &'a self,
            cancel: &'a dyn CancellationSignal,
        ) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async move { cancel.check() })
        }
    }

    #[tokio::test]
    async fn rebootstrap_requires_existing_metadata_without_initializing_a_vault() {
        let backend = MemoryConflictBackend::new();
        let engine = SyncEngine::new();
        let passphrase = SecretString::new("fixture");
        let cancel = SyncCancellation(CancellationToken::new());
        assert!(matches!(
            engine
                .rebootstrap_from_remote(&backend, &[], &[], &passphrase, 100, &cancel)
                .await,
            Err(DomainError::NotFound(_))
        ));
        assert!(backend.objects.lock().await.is_empty());
    }

    #[test]
    fn existing_empty_etags_fail_closed() {
        assert!(matches!(
            write_precondition(None, VAULT_META_KEY),
            Ok(PutPrecondition::CreateOnly)
        ));
        assert!(matches!(
            write_precondition(Some(""), VAULT_META_KEY),
            Err(DomainError::SyncBackend(_))
        ));
        assert!(
            matches!(write_precondition(Some("etag"), VAULT_META_KEY), Ok(PutPrecondition::IfMatch(tag)) if tag == "etag")
        );
    }

    #[tokio::test]
    async fn single_flight_cancellation_and_412_conflict_retry_work_cleanly() {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let backend = Arc::new(MemoryConflictBackend {
            pause_on_list: Some((entered.clone(), release.clone())),
            ..MemoryConflictBackend::new()
        });
        let engine = SyncEngine::new();
        let passphrase = SecretString::new("engine-test-pass");
        let cancel = SyncCancellation(CancellationToken::new());

        let entered_fut = entered.notified();
        let engine_first = engine.clone();
        let backend_first = backend.clone();
        let pass_first = passphrase.clone();
        let cancel_first = cancel.clone();
        let first = tokio::spawn(async move {
            engine_first
                .sync_once(
                    backend_first.as_ref(),
                    &SyncSnapshot::default(),
                    &pass_first,
                    100,
                    &cancel_first,
                )
                .await
        });
        entered_fut.await;

        // Overlapping call while first is active rejects immediately as single-flight conflict.
        assert!(matches!(
            engine
                .sync_once(
                    backend.as_ref(),
                    &SyncSnapshot::default(),
                    &passphrase,
                    100,
                    &cancel
                )
                .await,
            Err(DomainError::SyncConflict(_))
        ));

        // Cancelling the running sync aborts cleanly.
        cancel.0.cancel();
        assert_eq!(first.await.unwrap().unwrap_err(), DomainError::Cancelled);

        // Next test: HTTP 412 conflict refetches newly arrived remote object, re-merges, and commits!
        let retry_backend = Arc::new(MemoryConflictBackend::new());
        let active_cancel = SyncCancellation(CancellationToken::new());
        let initial_plan = engine
            .sync_once(
                retry_backend.as_ref(),
                &SyncSnapshot::default(),
                &passphrase,
                100,
                &active_cancel,
            )
            .await
            .unwrap();
        let vault_id = initial_plan.state.vault_id;
        let meta_obj = retry_backend
            .get_object(VAULT_META_KEY, &active_cancel)
            .await
            .unwrap()
            .unwrap();
        let (_, vault_key) = open_vault_metadata(passphrase.clone(), &meta_obj.contents)
            .await
            .unwrap();

        let concurrent_folder_id = FolderId::generate();
        let concurrent_record = SyncRecord {
            payload: domain::model::SyncPayload::Folder(Folder {
                id: concurrent_folder_id,
                name: "ConcurrentRemote".into(),
                parent_id: None,
                sort_order: 2,
                created_at_ms: 10,
                updated_at_ms: 150,
            }),
            updated_at_ms: 150,
            device_id: "peer".into(),
        };
        let sealed_concurrent = seal_sync_record(&vault_key, vault_id, &concurrent_record).unwrap();
        *retry_backend.inject_extra_remote_record.lock().await = Some((
            entity_object_key(
                SyncEntityKind::Folder,
                &concurrent_folder_id.as_canonical_string(),
            ),
            sealed_concurrent,
        ));
        retry_backend
            .fail_first_put_conflicts
            .store(1, Ordering::SeqCst);

        let local_folder_id = FolderId::generate();
        let local_snapshot = SyncSnapshot {
            records: vec![SyncRecord {
                payload: domain::model::SyncPayload::Folder(Folder {
                    id: local_folder_id,
                    name: "LocalFolder".into(),
                    parent_id: None,
                    sort_order: 1,
                    created_at_ms: 10,
                    updated_at_ms: 200,
                }),
                updated_at_ms: 200,
                device_id: "local".into(),
            }],
            tombstones: vec![],
            state: Some(initial_plan.state),
        };

        let merged_plan = engine
            .sync_once(
                retry_backend.as_ref(),
                &local_snapshot,
                &passphrase,
                200,
                &active_cancel,
            )
            .await
            .unwrap();
        assert!(merged_plan.report.conflicts_resolved >= 1);
        assert!(
            merged_plan.local_upserts.iter().any(|rec| {
                matches!(&rec.payload, domain::model::SyncPayload::Folder(f) if f.name == "ConcurrentRemote")
            })
        );
    }

    #[tokio::test]
    async fn horizon_advance_after_listing_blocks_publication_and_requires_rebootstrap() {
        let inner = Arc::new(MemoryConflictBackend::new());
        let engine = SyncEngine::new();
        let passphrase = SecretString::new("horizon-recheck-pass");
        let cancel = SyncCancellation(CancellationToken::new());
        let seeded = engine
            .sync_once(
                inner.as_ref(),
                &SyncSnapshot::default(),
                &passphrase,
                100,
                &cancel,
            )
            .await
            .unwrap();
        let meta_obj = inner
            .get_object(VAULT_META_KEY, &cancel)
            .await
            .unwrap()
            .unwrap();
        let (metadata, vault_key) = open_vault_metadata(passphrase.clone(), &meta_obj.contents)
            .await
            .unwrap();

        struct HorizonAdvanceOnceBackend {
            inner: Arc<MemoryConflictBackend>,
            advanced_meta: Vec<u8>,
            swapped: std::sync::atomic::AtomicBool,
        }
        impl SyncBackend for HorizonAdvanceOnceBackend {
            fn test_connection<'a>(
                &'a self,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<()>> {
                self.inner.test_connection(c)
            }
            fn list_objects<'a>(
                &'a self,
                p: &'a str,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<Vec<SyncObjectMeta>>> {
                self.inner.list_objects(p, c)
            }
            fn get_object<'a>(
                &'a self,
                k: &'a str,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<Option<SyncObject>>> {
                Box::pin(async move {
                    // The recheck is the second metadata read of the cycle; serve
                    // an advanced horizon there while the listing/initial load saw 0.
                    if k == VAULT_META_KEY && self.swapped.swap(true, Ordering::SeqCst) {
                        return Ok(Some(SyncObject {
                            meta: SyncObjectMeta {
                                key: k.to_string(),
                                etag: "etag-advanced".into(),
                                size_bytes: self.advanced_meta.len() as u64,
                                modified_at_ms: None,
                            },
                            contents: self.advanced_meta.clone(),
                        }));
                    }
                    self.inner.get_object(k, c).await
                })
            }
            fn put_object<'a>(
                &'a self,
                k: &'a str,
                bytes: &'a [u8],
                pre: PutPrecondition,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<SyncObjectMeta>> {
                self.inner.put_object(k, bytes, pre, c)
            }
            fn delete_object<'a>(
                &'a self,
                k: &'a str,
                etag: &'a str,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<()>> {
                self.inner.delete_object(k, etag, c)
            }
            fn commit_batch<'a>(
                &'a self,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<()>> {
                self.inner.commit_batch(c)
            }
        }

        let advanced = metadata
            .with_tombstone_horizon(&vault_key, 999_000)
            .unwrap();
        let backend = HorizonAdvanceOnceBackend {
            inner: inner.clone(),
            advanced_meta: serde_json::to_vec(&advanced).unwrap(),
            swapped: std::sync::atomic::AtomicBool::new(false),
        };
        let folder_id = FolderId::generate();
        let local = SyncSnapshot {
            records: vec![SyncRecord {
                payload: domain::model::SyncPayload::Folder(Folder {
                    id: folder_id,
                    name: "MustNotUpload".into(),
                    parent_id: None,
                    sort_order: 0,
                    created_at_ms: 10,
                    updated_at_ms: 200,
                }),
                updated_at_ms: 200,
                device_id: "local".into(),
            }],
            tombstones: vec![],
            state: Some(seeded.state),
        };
        let err = engine
            .sync_once(&backend, &local, &passphrase, 300, &cancel)
            .await
            .unwrap_err();
        assert!(
            matches!(err, DomainError::SyncRebootstrapRequired { .. }),
            "got: {err}"
        );
        let folder_key =
            entity_object_key(SyncEntityKind::Folder, &folder_id.as_canonical_string());
        assert!(
            !inner.objects.lock().await.contains_key(&folder_key),
            "no record may be published from the stale merge"
        );
    }

    #[tokio::test]
    async fn expired_tombstones_advance_vault_horizon_before_prune_and_require_rebootstrap() {
        let backend = MemoryConflictBackend::new();
        let engine = SyncEngine::new();
        let passphrase = SecretString::new("horizon-test-pass");
        let cancel = SyncCancellation(CancellationToken::new());

        let day_ms = 24 * 60 * 60 * 1000i64;
        let now_ms = 200 * day_ms;
        let expired_id = FolderId::generate();

        let first = engine
            .sync_once(
                &backend,
                &SyncSnapshot {
                    records: vec![],
                    tombstones: vec![SyncTombstone {
                        entity_kind: SyncEntityKind::Folder,
                        entity_id: expired_id.as_canonical_string(),
                        deleted_at_ms: 10 * day_ms,
                        device_id: "dev-a".into(),
                    }],
                    state: None,
                },
                &passphrase,
                now_ms,
                &cancel,
            )
            .await
            .unwrap();

        let expected_horizon = now_ms - TOMBSTONE_RETENTION_MS;
        assert_eq!(first.state.tombstone_horizon_ms, expected_horizon);
        assert_eq!(first.prune_tombstones_before_ms, Some(expected_horizon));

        // Returning stale device fails with SyncRebootstrapRequired, then recovers via rebootstrap.
        let stale_snapshot = SyncSnapshot {
            records: vec![SyncRecord {
                payload: domain::model::SyncPayload::Folder(Folder {
                    id: expired_id,
                    name: "StaleResurrected".into(),
                    parent_id: None,
                    sort_order: 0,
                    created_at_ms: 1,
                    updated_at_ms: 5 * day_ms,
                }),
                updated_at_ms: 5 * day_ms,
                device_id: "stale-dev".into(),
            }],
            tombstones: vec![],
            state: Some(SyncState {
                vault_id: first.state.vault_id,
                last_sync_at_ms: Some(15 * day_ms),
                tombstone_horizon_ms: 0,
            }),
        };
        assert!(matches!(
            engine
                .sync_once(
                    &backend,
                    &stale_snapshot,
                    &passphrase,
                    now_ms + 1_000,
                    &cancel
                )
                .await,
            Err(DomainError::SyncRebootstrapRequired { .. })
        ));

        let rebootstrapped = engine
            .rebootstrap_from_remote(&backend, &[], &[], &passphrase, now_ms + 2_000, &cancel)
            .await
            .unwrap();
        assert!(rebootstrapped.is_rebootstrap);
        assert_eq!(rebootstrapped.state.tombstone_horizon_ms, expected_horizon);
        assert!(rebootstrapped.local_upserts.is_empty());
    }

    #[tokio::test]
    async fn concurrent_vault_init_conflict_retries_and_converges() {
        let shared = Arc::new(MemoryConflictBackend::new());
        let engine_peer = SyncEngine::new();
        let passphrase = SecretString::new("concurrent-init-pass");
        let cancel = SyncCancellation(CancellationToken::new());

        // Seed remote vault metadata before the racing client sees `CreateOnly` fail.
        let seeded = engine_peer
            .sync_once(
                shared.as_ref(),
                &SyncSnapshot::default(),
                &passphrase,
                100,
                &cancel,
            )
            .await
            .unwrap();

        struct InitConflictOnceBackend {
            inner: Arc<MemoryConflictBackend>,
            hide_meta_once: std::sync::atomic::AtomicBool,
        }
        impl SyncBackend for InitConflictOnceBackend {
            fn test_connection<'a>(
                &'a self,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<()>> {
                self.inner.test_connection(c)
            }
            fn list_objects<'a>(
                &'a self,
                p: &'a str,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<Vec<SyncObjectMeta>>> {
                self.inner.list_objects(p, c)
            }
            fn get_object<'a>(
                &'a self,
                k: &'a str,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<Option<SyncObject>>> {
                if k == VAULT_META_KEY && self.hide_meta_once.swap(false, Ordering::SeqCst) {
                    return Box::pin(async { Ok(None) });
                }
                self.inner.get_object(k, c)
            }
            fn put_object<'a>(
                &'a self,
                k: &'a str,
                bytes: &'a [u8],
                pre: PutPrecondition,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<SyncObjectMeta>> {
                self.inner.put_object(k, bytes, pre, c)
            }
            fn delete_object<'a>(
                &'a self,
                k: &'a str,
                etag: &'a str,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<()>> {
                self.inner.delete_object(k, etag, c)
            }
            fn commit_batch<'a>(
                &'a self,
                c: &'a dyn CancellationSignal,
            ) -> BoxFuture<'a, DomainResult<()>> {
                self.inner.commit_batch(c)
            }
        }

        let racing_backend = InitConflictOnceBackend {
            inner: shared,
            hide_meta_once: std::sync::atomic::AtomicBool::new(true),
        };
        let client_engine = SyncEngine::new();
        let retried = client_engine
            .sync_once(
                &racing_backend,
                &SyncSnapshot::default(),
                &passphrase,
                200,
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(retried.state.vault_id, seeded.state.vault_id);
        assert!(retried.report.conflicts_resolved >= 1);
    }
}
