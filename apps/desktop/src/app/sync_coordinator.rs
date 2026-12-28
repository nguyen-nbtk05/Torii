//! Composition-root orchestration for E2EE sync cycles and scheduled background sync.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use domain::model::{SyncConfig, SyncRecord, SyncReport, SyncSettings, TrustState};
use domain::traits::SettingsRepository;
use domain::traits::{CancellationSignal, HostKeyRepository, SecretStore, SyncBackend};
use domain::{DomainError, DomainResult};
use storage::{apply_remote_sync_changes_if_unchanged, collect_local_sync_snapshot_with_baseline};
use sync::{
    ApplySyncPlan, GitBackend, GitBackendConfig, S3Backend, S3BackendConfig, SyncCancellation,
    WebDavBackend,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::app::runtime::AsyncRuntime;
use crate::app::vault_store::SwitchablePersistentStore;
use crate::app::{AppServices, UiEvent};
use crate::platform::app_data_dir;

/// Construct a concrete [`SyncBackend`] from persisted device-local sync configuration and
/// credentials resolved on demand from `secrets`.
pub async fn build_sync_backend(
    config: &SyncConfig,
    secrets: &dyn SecretStore,
    default_git_dir: Option<PathBuf>,
) -> DomainResult<Box<dyn SyncBackend>> {
    config.validate()?;
    match config {
        SyncConfig::WebDav {
            endpoint,
            username,
            secret_ref,
        } => {
            let secret = match secret_ref {
                Some(reference) => Some(secrets.get(reference).await?),
                None => None,
            };
            let backend = WebDavBackend::new(endpoint, username.as_deref(), secret)?;
            Ok(Box::new(backend))
        }
        SyncConfig::S3 {
            endpoint,
            region,
            bucket,
            prefix,
            path_style,
            access_key_id,
            secret_ref,
        } => {
            let secret_access_key = secrets.get(secret_ref).await?;
            let backend = S3Backend::new(S3BackendConfig {
                endpoint: endpoint.clone(),
                region: region.clone(),
                bucket: bucket.clone(),
                prefix: prefix.clone(),
                path_style: *path_style,
                access_key_id: access_key_id.clone(),
                secret_access_key,
            })?;
            Ok(Box::new(backend))
        }
        SyncConfig::Git {
            remote_url,
            branch,
            local_directory,
            secret_ref,
        } => {
            let credential = match secret_ref {
                Some(reference) => Some(secrets.get(reference).await?),
                None => None,
            };
            let dir = local_directory
                .as_deref()
                .map(PathBuf::from)
                .or(default_git_dir)
                .unwrap_or_else(|| app_data_dir().join("sync-git"));
            let backend = GitBackend::new(GitBackendConfig {
                remote_url: remote_url.clone(),
                branch: branch.clone(),
                local_directory: dir,
                credential,
            })?;
            Ok(Box::new(backend))
        }
    }
}

/// Test backend connectivity and authentication without touching encrypted objects.
pub async fn test_sync_connection(
    config: &SyncConfig,
    secrets: &dyn SecretStore,
    cancel: CancellationToken,
) -> DomainResult<()> {
    let backend = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(DomainError::Cancelled),
        result = build_sync_backend(config, secrets, None) => result?,
    };
    let signal = SyncCancellation(cancel);
    backend.test_connection(&signal).await
}

/// Execute one complete end-to-end encrypted sync cycle (collect -> merge -> apply atomically).
pub async fn run_sync_cycle(
    services: &AppServices,
    sync_settings: &SyncSettings,
    rebootstrap: bool,
    cancel: CancellationToken,
) -> DomainResult<SyncReport> {
    let _cycle_guard = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(DomainError::Cancelled),
        guard = services.sync_cycle_lock.lock() => guard,
    };
    sync_settings.validate()?;
    let device_id = sync_settings
        .device_id
        .as_deref()
        .ok_or_else(|| DomainError::Validation("sync device ID is missing".into()))?;
    let config = sync_settings
        .backend
        .as_ref()
        .ok_or_else(|| DomainError::Validation("sync backend is not configured".into()))?;
    let passphrase_ref = sync_settings
        .passphrase_ref
        .as_ref()
        .ok_or_else(|| DomainError::Validation("sync passphrase reference is missing".into()))?;

    let persistent_secrets = services.secrets.persistent().as_ref();
    let passphrase = persistent_secrets.get(passphrase_ref).await?;
    let backend = build_sync_backend(config, persistent_secrets, None).await?;
    let signal = SyncCancellation(cancel);
    signal.check()?;

    if rebootstrap {
        let now_ms = current_epoch_ms()?;
        let settings_guard = services.settings_lock.lock().await;
        if services.settings.load().await?.sync != *sync_settings {
            return Err(DomainError::SyncConflict(
                "sync configuration changed before rebootstrap".into(),
            ));
        }
        let (local_snapshot, baseline) = collect_local_sync_snapshot_with_baseline(
            &services.storage,
            persistent_secrets,
            device_id,
        )
        .await?;
        let host_keys = services.host_keys.list().await?;
        drop(settings_guard);
        let revoked: Vec<SyncRecord> = host_keys
            .into_iter()
            .filter(|hk| hk.trust_state == TrustState::Revoked)
            .map(|hk| {
                let updated_at_ms = hk.last_seen_ms;
                SyncRecord {
                    payload: domain::model::SyncPayload::HostKey(hk),
                    updated_at_ms,
                    device_id: device_id.to_string(),
                }
            })
            .collect();
        let plan: ApplySyncPlan = services
            .sync_engine
            .rebootstrap_from_remote(
                backend.as_ref(),
                &revoked,
                &local_snapshot.tombstones,
                &passphrase,
                now_ms,
                &signal,
            )
            .await?;
        signal.check()?;
        let _settings_guard = services.settings_lock.lock().await;
        apply_remote_sync_changes_if_unchanged(
            &services.storage,
            persistent_secrets,
            &plan.state,
            &plan.local_upserts,
            &plan.local_deletes,
            plan.prune_tombstones_before_ms,
            plan.is_rebootstrap,
            Some(&baseline),
            Some(&plan.surviving_tombstones),
        )
        .await?;
        return Ok(plan.report);
    }

    let mut retried = false;
    loop {
        let now_ms = current_epoch_ms()?;
        let settings_guard = services.settings_lock.lock().await;
        if services.settings.load().await?.sync != *sync_settings {
            return Err(DomainError::SyncConflict(
                "sync configuration changed during the cycle".into(),
            ));
        }
        let (local_snapshot, baseline) = collect_local_sync_snapshot_with_baseline(
            &services.storage,
            persistent_secrets,
            device_id,
        )
        .await?;
        drop(settings_guard);
        let plan: ApplySyncPlan = services
            .sync_engine
            .sync_once(
                backend.as_ref(),
                &local_snapshot,
                &passphrase,
                now_ms,
                &signal,
            )
            .await?;

        signal.check()?;
        let _settings_guard = services.settings_lock.lock().await;
        match apply_remote_sync_changes_if_unchanged(
            &services.storage,
            persistent_secrets,
            &plan.state,
            &plan.local_upserts,
            &plan.local_deletes,
            plan.prune_tombstones_before_ms,
            plan.is_rebootstrap,
            Some(&baseline),
            Some(&plan.surviving_tombstones),
        )
        .await
        {
            Ok(()) => return Ok(plan.report),
            Err(DomainError::SyncConflict(_)) if !retried && !signal.is_cancelled() => {
                retried = true;
                tracing::info!(
                    "local state changed concurrently during sync cycle; retrying once from refreshed baseline"
                );
            }
            Err(err) => return Err(err),
        }
    }
}

struct SchedulerSlot {
    cancel: CancellationToken,
    handle: JoinHandle<()>,
    sync_cycle_lock: Arc<tokio::sync::Mutex<()>>,
}

/// Abort a scheduler task only after its in-flight sync cycle (including the
/// secret/SQLite apply and rollback phases) has released the cycle lock. The
/// wait is unbounded on purpose: aborting mid-apply would drop the apply future
/// and bypass its rollback paths, diverging the secret store from SQLite. Once
/// the lock is free the task is idle (between cycles) and aborting is safe.
async fn abort_after_cycle_drain(slot: &mut SchedulerSlot) {
    let _guard = slot.sync_cycle_lock.lock().await;
    slot.handle.abort();
}

/// Manages optional background periodic E2EE sync timers and cancels cleanly on exit.
#[derive(Clone, Default)]
pub struct AutoSyncScheduler {
    shutting_down: Arc<AtomicBool>,
    slot: Arc<StdMutex<Option<SchedulerSlot>>>,
}

impl AutoSyncScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reconfigure the background timer to reflect updated [`SyncSettings`], draining any
    /// superseded task gracefully before launching replacement ticks.
    pub fn reconfigure(
        &self,
        runtime: &AsyncRuntime,
        services: AppServices,
        persistent_store: Arc<SwitchablePersistentStore>,
        settings: SyncSettings,
    ) {
        let mut guard = match self.slot.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let previous = guard.take();

        let next_interval = if self.shutting_down.load(Ordering::Acquire) || !settings.enabled {
            None
        } else {
            settings.auto_sync_interval_mins.filter(|mins| *mins > 0)
        };

        if (next_interval.is_none() || self.shutting_down.load(Ordering::Acquire))
            && previous.is_none()
        {
            return;
        }

        let cancel = CancellationToken::new();
        let loop_cancel = cancel.clone();
        let shutting_down = self.shutting_down.clone();
        let cycle_lock = services.sync_cycle_lock.clone();

        let handle = runtime.spawn(async move {
            if let Some(mut prev) = previous {
                prev.cancel.cancel();
                tokio::select! {
                    biased;
                    _ = loop_cancel.cancelled() => {
                        if tokio::time::timeout(Duration::from_secs(5), &mut prev.handle)
                            .await
                            .is_err()
                        {
                            abort_after_cycle_drain(&mut prev).await;
                        }
                        return;
                    }
                    res = tokio::time::timeout(Duration::from_secs(5), &mut prev.handle) => {
                        if res.is_err() {
                            tracing::warn!("superseded sync scheduler task exceeded graceful drain window");
                            abort_after_cycle_drain(&mut prev).await;
                        }
                    }
                }
            }

            if shutting_down.load(Ordering::Acquire) {
                return;
            }
            let Some(interval_mins) = next_interval else {
                return;
            };
            let period = Duration::from_secs(u64::from(interval_mins) * 60);
            let mut ticker = tokio::time::interval(period);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate cold tick so manual setup/vault unlock settles first.
            ticker.tick().await;

            loop {
                tokio::select! {
                    biased;
                    _ = loop_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        if shutting_down.load(Ordering::Acquire) || loop_cancel.is_cancelled() {
                            break;
                        }
                        if persistent_store.uses_local_vault()
                            && !persistent_store.local_vault().is_unlocked().await
                        {
                            continue;
                        }
                        let report = run_sync_cycle(
                            &services,
                            &settings,
                            false,
                            loop_cancel.child_token(),
                        )
                        .await;
                        match report {
                            Ok(report) => {
                                if services.ui_tx.send(UiEvent::SyncCompleted { report, silent: true }).is_err() {
                                    break;
                                }
                            }
                            Err(DomainError::Cancelled) | Err(DomainError::SyncConflict(_)) => {}
                            Err(err) => {
                                if services.ui_tx.send(UiEvent::SyncFailed { error: err, silent: true }).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        });

        *guard = Some(SchedulerSlot {
            cancel,
            handle,
            sync_cycle_lock: cycle_lock,
        });
    }

    /// Cancel any running background sync loop and wait up to `timeout` for cleanup.
    pub async fn shutdown(&self, timeout: Duration) {
        self.shutting_down.store(true, Ordering::Release);
        let active = {
            let mut guard = match self.slot.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.take()
        };
        let Some(mut slot) = active else {
            return;
        };
        slot.cancel.cancel();
        if tokio::time::timeout(timeout, &mut slot.handle)
            .await
            .is_err()
        {
            tracing::warn!(
                "sync scheduler task exceeded shutdown timeout; waiting for apply drain"
            );
            abort_after_cycle_drain(&mut slot).await;
        }
    }
}

fn current_epoch_ms() -> DomainResult<i64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| DomainError::Storage(format!("system time precedes Unix epoch: {err}")))?;
    i64::try_from(elapsed.as_millis())
        .map_err(|err| DomainError::Storage(format!("system timestamp out of range: {err}")))
}

#[cfg(test)]
mod tests {
    use domain::model::{SecretKeyRef, SecretKind, SyncBackendKind};
    use storage::SessionSecretCache;

    use super::*;

    #[tokio::test]
    async fn backend_builder_rejects_missing_s3_secret_and_supports_scheduler_shutdown() {
        let secrets = SessionSecretCache::new();
        let missing_s3 = SyncConfig::S3 {
            endpoint: "https://s3.example.test".into(),
            region: "us-east-1".into(),
            bucket: "torii".into(),
            prefix: None,
            path_style: true,
            access_key_id: "AKIAEXAMPLE".into(),
            secret_ref: SecretKeyRef::generate(SecretKind::SyncBackendSecret),
        };
        assert!(matches!(
            build_sync_backend(&missing_s3, &secrets, None).await,
            Err(DomainError::SecretNotFound)
        ));

        let dav_cfg = SyncConfig::WebDav {
            endpoint: "https://dav.example.test/torii".into(),
            username: Some("alice".into()),
            secret_ref: None,
        };
        assert_eq!(dav_cfg.kind(), SyncBackendKind::WebDav);
        assert!(build_sync_backend(&dav_cfg, &secrets, None).await.is_ok());

        let scheduler = AutoSyncScheduler::new();
        scheduler.shutdown(Duration::from_millis(50)).await;
        assert!(scheduler.shutting_down.load(Ordering::Acquire));
    }

    #[test]
    fn scheduler_reconfigure_drains_previous_task_and_shuts_down() {
        let rt = AsyncRuntime::new().expect("runtime");
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = storage::StorageHandle::open_in_memory().expect("storage");
        let (services, _ui_rx) = AppServices::build_with_data_dir(
            rt.clone(),
            storage,
            dir.path(),
            &Default::default(),
            None,
        );

        let scheduler = AutoSyncScheduler::new();
        let enabled_cfg = SyncSettings {
            enabled: true,
            auto_sync_interval_mins: Some(5),
            ..SyncSettings::default()
        };
        scheduler.reconfigure(
            &rt,
            services.clone(),
            services.persistent_store.clone(),
            enabled_cfg,
        );
        scheduler.reconfigure(
            &rt,
            services.clone(),
            services.persistent_store.clone(),
            SyncSettings::default(),
        );
        rt.block_on(async {
            scheduler.shutdown(Duration::from_millis(200)).await;
            services.pool.shutdown().await;
        });
        assert!(scheduler.shutting_down.load(Ordering::Acquire));
    }
}
