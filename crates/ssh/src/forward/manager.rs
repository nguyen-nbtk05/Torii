//! Lifecycle management for forwarding rules and pooled SSH disconnects.

use std::collections::HashMap;
use std::sync::Arc;

use domain::model::{ForwardKind, PortForwardId, PortForwardRule, ServerId};
use domain::traits::PortForwardRepository;
use domain::{DomainError, DomainResult};
use tokio::sync::{Mutex, oneshot, watch};
use tokio_util::sync::CancellationToken;

use super::local;
use super::remote::{RemoteCleanupTarget, RemoteForward};
use crate::pool::SessionPool;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardRuntimeState {
    Stopped,
    Starting,
    Active { active_connections: usize },
    Disconnected { reason: String },
}

struct RuleRuntime {
    server_id: ServerId,
    cancel: CancellationToken,
    state: watch::Sender<ForwardRuntimeState>,
    finished: watch::Sender<Option<DomainResult<()>>>,
    pending_cleanup: Mutex<Option<RemoteCleanupTarget>>,
}

impl RuleRuntime {
    fn new(server_id: ServerId, cancel: CancellationToken) -> Self {
        Self {
            server_id,
            cancel,
            state: watch::channel(ForwardRuntimeState::Starting).0,
            finished: watch::channel(None).0,
            pending_cleanup: Mutex::new(None),
        }
    }

    async fn retry_pending_cleanup(&self) -> DomainResult<()> {
        let target = self.pending_cleanup.lock().await.take();
        if let Some(target) = target
            && let Err(error) = target.cancel().await
        {
            *self.pending_cleanup.lock().await = Some(target);
            return Err(error);
        }
        Ok(())
    }

    async fn wait(&self) -> DomainResult<()> {
        let mut finished = self.finished.subscribe();
        loop {
            if let Some(result) = finished.borrow_and_update().clone() {
                return result;
            }
            finished
                .changed()
                .await
                .map_err(|_| DomainError::Transport("forwarding worker disappeared".into()))?;
        }
    }
}

/// Ensures a stopped worker always notifies waiters, including unexpected task aborts.
struct CompletionGuard(Arc<RuleRuntime>);

impl Drop for CompletionGuard {
    fn drop(&mut self) {
        if self.0.finished.borrow().is_none() {
            let reason = "forwarding worker terminated unexpectedly".to_owned();
            self.0
                .state
                .send_replace(ForwardRuntimeState::Disconnected {
                    reason: reason.clone(),
                });
            self.0
                .finished
                .send_replace(Some(Err(DomainError::Transport(reason))));
            self.0.cancel.cancel();
        }
    }
}

/// Owns listeners and stream tasks, leaving the underlying SSH connection to SessionPool.
#[derive(Clone)]
pub struct ForwardManager {
    pool: SessionPool,
    repository: Arc<dyn PortForwardRepository>,
    rules: Arc<Mutex<HashMap<PortForwardId, Arc<RuleRuntime>>>>,
}

impl ForwardManager {
    pub fn new(pool: SessionPool, repository: Arc<dyn PortForwardRepository>) -> Self {
        Self {
            pool,
            repository,
            rules: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Start an explicit rule. Non-loopback listeners require the caller's opt-in.
    pub async fn start(
        &self,
        rule: PortForwardRule,
        allow_non_loopback: bool,
        cancel: CancellationToken,
    ) -> DomainResult<()> {
        rule.validate()?;
        if rule.is_non_loopback_bind() && !allow_non_loopback {
            return Err(DomainError::Validation(
                "non-loopback port forwarding requires explicit confirmation".into(),
            ));
        }
        if cancel.is_cancelled() {
            return Err(DomainError::Cancelled);
        }
        // Decouple running listener lifetime from the caller's startup cancellation token so
        // closing a terminal tab cannot tear down active auto-started port forwards.
        let runtime_cancel = CancellationToken::new();
        let entry = Arc::new(RuleRuntime::new(rule.server_id, runtime_cancel));
        {
            let mut rules = self.rules.lock().await;
            if let Some(existing) = rules.get(&rule.id) {
                if existing.finished.borrow().is_none() {
                    return Err(DomainError::Conflict(
                        "port forwarding rule is already running".into(),
                    ));
                }
                if existing.pending_cleanup.lock().await.is_some() {
                    return Err(DomainError::Conflict(
                        "previous remote forwarding listener cleanup is still pending".into(),
                    ));
                }
            }
            rules.insert(rule.id, entry.clone());
        }
        let pool = self.pool.clone();
        let (ready, result) = oneshot::channel();
        tokio::spawn(run_worker(pool, rule, entry.clone(), ready));
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                entry.cancel.cancel();
                Err(DomainError::Cancelled)
            }
            outcome = result => outcome.map_err(|_| {
                DomainError::Transport("forwarding worker disappeared during startup".into())
            })?,
        }
    }

    pub async fn stop(&self, id: PortForwardId) -> DomainResult<()> {
        let Some(entry) = self.rules.lock().await.get(&id).cloned() else {
            return Ok(());
        };
        if entry.finished.borrow().is_some() {
            entry.retry_pending_cleanup().await?;
            entry.state.send_replace(ForwardRuntimeState::Stopped);
            return Ok(());
        }
        entry.cancel.cancel();
        let wait_result = entry.wait().await;
        entry.retry_pending_cleanup().await?;
        match wait_result {
            Ok(()) | Err(DomainError::Cancelled) => {
                entry.state.send_replace(ForwardRuntimeState::Stopped);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Stop every active or pending-cleanup forward bound to `server_id`.
    pub async fn stop_for_server(&self, server_id: ServerId) -> DomainResult<()> {
        let ids: Vec<_> = self
            .rules
            .lock()
            .await
            .iter()
            .filter(|(_, entry)| entry.server_id == server_id)
            .map(|(id, _)| *id)
            .collect();
        let mut first_error = Ok(());
        for id in ids {
            if let Err(error) = self.stop(id).await {
                if first_error.is_ok() {
                    first_error = Err(error);
                } else {
                    tracing::warn!(%error, %id, "failed stopping forward for deleted server");
                }
            }
        }
        first_error
    }

    pub async fn restart(
        &self,
        rule: PortForwardRule,
        allow_non_loopback: bool,
        cancel: CancellationToken,
    ) -> DomainResult<()> {
        rule.validate()?;
        if rule.is_non_loopback_bind() && !allow_non_loopback {
            return Err(DomainError::Validation(
                "non-loopback port forwarding requires explicit confirmation".into(),
            ));
        }
        self.stop(rule.id).await?;
        self.start(rule, allow_non_loopback, cancel).await
    }

    pub async fn state(&self, id: PortForwardId) -> ForwardRuntimeState {
        self.rules
            .lock()
            .await
            .get(&id)
            .map(|entry| entry.state.borrow().clone())
            .unwrap_or(ForwardRuntimeState::Stopped)
    }

    pub async fn subscribe(
        &self,
        id: PortForwardId,
    ) -> Option<watch::Receiver<ForwardRuntimeState>> {
        self.rules
            .lock()
            .await
            .get(&id)
            .map(|entry| entry.state.subscribe())
    }

    /// Start saved opt-in rules after explicit server connect. Return each startup failure
    /// individually. The caller must confirm non-loopback exposure when persisting a rule.
    pub async fn start_auto_forwards_for_server(
        &self,
        server_id: ServerId,
        cancel: CancellationToken,
    ) -> DomainResult<Vec<(PortForwardId, DomainResult<()>)>> {
        let rules = tokio::select! {
            _ = cancel.cancelled() => return Err(DomainError::Cancelled),
            result = self.repository.list_by_server(server_id) => result?,
        };
        let mut results = Vec::new();
        for rule in rules.into_iter().filter(|rule| rule.auto_start_on_connect) {
            let id = rule.id;
            // Re-verify the persisted rule right before starting so a concurrent edit or deletion
            // cannot launch an outdated forwarding configuration.
            let latest = match self.repository.get(id).await {
                Ok(Some(current))
                    if current.auto_start_on_connect && current.server_id == server_id =>
                {
                    current
                }
                Ok(_) => continue,
                Err(err) => {
                    results.push((id, Err(err)));
                    continue;
                }
            };
            let outcome = if matches!(
                self.state(id).await,
                ForwardRuntimeState::Active { .. } | ForwardRuntimeState::Starting
            ) {
                Ok(())
            } else {
                self.start(latest, true, cancel.child_token()).await
            };
            results.push((id, outcome));
        }
        Ok(results)
    }

    pub async fn shutdown(&self) -> DomainResult<()> {
        let entries: Vec<_> = self.rules.lock().await.values().cloned().collect();
        for entry in &entries {
            if entry.finished.borrow().is_none() {
                entry.cancel.cancel();
            }
        }
        let mut outcome = Ok(());
        for entry in entries {
            if entry.finished.borrow().is_none()
                && let Err(error) = entry.wait().await
                && error != DomainError::Cancelled
            {
                if outcome.is_ok() {
                    outcome = Err(error);
                } else {
                    tracing::warn!(%error, "forwarding shutdown failed");
                }
            }
            if let Err(error) = entry.retry_pending_cleanup().await {
                if outcome.is_ok() {
                    outcome = Err(error);
                } else {
                    tracing::warn!(%error, "forwarding remote cleanup failed during shutdown");
                }
            }
        }
        outcome
    }
}

async fn run_worker(
    pool: SessionPool,
    rule: PortForwardRule,
    entry: Arc<RuleRuntime>,
    ready: oneshot::Sender<DomainResult<()>>,
) {
    let _completion = CompletionGuard(entry.clone());
    let mut ready = Some(ready);
    let outcome = async {
        let session = pool.acquire(rule.server_id, entry.cancel.clone()).await?;
        match rule.kind {
            ForwardKind::Local | ForwardKind::DynamicSocks5 => {
                let listener = local::bind_listener(&rule, &entry.cancel).await?;
                notify_ready(&entry, &mut ready);
                local::serve_listener(
                    listener,
                    rule,
                    session,
                    entry.state.clone(),
                    entry.cancel.clone(),
                )
                .await
            }
            ForwardKind::Remote => {
                let remote = RemoteForward::start(&session, &rule, entry.cancel.clone()).await?;
                notify_ready(&entry, &mut ready);
                match remote
                    .serve(rule, session, entry.state.clone(), entry.cancel.clone())
                    .await
                {
                    Ok(()) => Ok(()),
                    Err((error, cleanup_target)) => {
                        if let Some(target) = cleanup_target {
                            *entry.pending_cleanup.lock().await = Some(target);
                        }
                        Err(error)
                    }
                }
            }
        }
    }
    .await;
    if let Some(ready) = ready
        && ready.send(outcome.clone()).is_err()
    {
        tracing::debug!("forwarding startup caller disappeared");
    }
    let next = match &outcome {
        Ok(()) | Err(DomainError::Cancelled) => ForwardRuntimeState::Stopped,
        Err(error) => ForwardRuntimeState::Disconnected {
            reason: error.to_string(),
        },
    };
    entry.state.send_replace(next);
    entry.finished.send_replace(Some(outcome));
}

fn notify_ready(entry: &RuleRuntime, ready: &mut Option<oneshot::Sender<DomainResult<()>>>) {
    entry.state.send_replace(ForwardRuntimeState::Active {
        active_connections: 0,
    });
    if let Some(ready) = ready.take()
        && ready.send(Ok(())).is_err()
    {
        // A caller that abandons the startup future must not leave an unmanaged listener.
        entry.cancel.cancel();
    }
}
