//! Lifecycle management for forwarding rules and pooled SSH disconnects.

use std::collections::HashMap;
use std::sync::Arc;

use domain::model::{ForwardKind, PortForwardId, PortForwardRule, ServerId};
use domain::traits::PortForwardRepository;
use domain::{DomainError, DomainResult};
use tokio::sync::{Mutex, oneshot, watch};
use tokio_util::sync::CancellationToken;

use super::{local, remote::RemoteForward};
use crate::pool::SessionPool;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardRuntimeState {
    Stopped,
    Starting,
    Active { active_connections: usize },
    Disconnected { reason: String },
}

struct RuleRuntime {
    cancel: CancellationToken,
    state: watch::Sender<ForwardRuntimeState>,
    finished: watch::Sender<Option<DomainResult<()>>>,
}

impl RuleRuntime {
    fn new(cancel: CancellationToken) -> Self {
        Self {
            cancel,
            state: watch::channel(ForwardRuntimeState::Starting).0,
            finished: watch::channel(None).0,
        }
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
        let entry = Arc::new(RuleRuntime::new(cancel.child_token()));
        {
            let mut rules = self.rules.lock().await;
            if rules
                .get(&rule.id)
                .is_some_and(|entry| entry.finished.borrow().is_none())
            {
                return Err(DomainError::Conflict(
                    "port forwarding rule is already running".into(),
                ));
            }
            rules.insert(rule.id, entry.clone());
        }
        let pool = self.pool.clone();
        let (ready, result) = oneshot::channel();
        tokio::spawn(run_worker(pool, rule, entry, ready));
        result.await.map_err(|_| {
            DomainError::Transport("forwarding worker disappeared during startup".into())
        })?
    }

    pub async fn stop(&self, id: PortForwardId) -> DomainResult<()> {
        let Some(entry) = self.rules.lock().await.get(&id).cloned() else {
            return Ok(());
        };
        if entry.finished.borrow().is_some() {
            entry.state.send_replace(ForwardRuntimeState::Stopped);
            return Ok(());
        }
        entry.cancel.cancel();
        match entry.wait().await {
            Ok(()) | Err(DomainError::Cancelled) => Ok(()),
            Err(error) => Err(error),
        }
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
            let outcome = if matches!(
                self.state(id).await,
                ForwardRuntimeState::Active { .. } | ForwardRuntimeState::Starting
            ) {
                Ok(())
            } else {
                self.start(rule, true, cancel.child_token()).await
            };
            results.push((id, outcome));
        }
        Ok(results)
    }

    pub async fn shutdown(&self) -> DomainResult<()> {
        let entries: Vec<_> = self
            .rules
            .lock()
            .await
            .values()
            .filter(|entry| entry.finished.borrow().is_none())
            .cloned()
            .collect();
        for entry in &entries {
            entry.cancel.cancel();
        }
        let mut outcome = Ok(());
        for entry in entries {
            if let Err(error) = entry.wait().await
                && error != DomainError::Cancelled
            {
                if outcome.is_ok() {
                    outcome = Err(error);
                } else {
                    tracing::warn!(%error, "forwarding shutdown failed");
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
                remote
                    .serve(rule, session, entry.state.clone(), entry.cancel.clone())
                    .await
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
