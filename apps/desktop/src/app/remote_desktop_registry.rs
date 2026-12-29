//! Runtime registry tracking active Remote Desktop sessions so graceful app exit
//! disconnects all VNC and RDP drivers before tearing down tunnels and SSH pools.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use remote::RemoteDesktopSessionHandle;
use tokio::sync::Notify;

#[derive(Default)]
struct RegistryState {
    next_id: AtomicU64,
    shutting_down: AtomicBool,
    sessions: StdMutex<HashMap<u64, RemoteDesktopSessionHandle>>,
    drained: Notify,
}

/// Active registration guard returned when starting a Remote Desktop driver session.
pub struct RegisteredRemoteSession {
    id: u64,
    registry: RemoteDesktopRegistry,
}

impl Drop for RegisteredRemoteSession {
    fn drop(&mut self) {
        self.registry.unregister(self.id);
    }
}

/// Process-wide tracker for active VNC/RDP sessions used during application shutdown.
#[derive(Clone, Default)]
pub struct RemoteDesktopRegistry {
    state: Arc<RegistryState>,
}

impl RemoteDesktopRegistry {
    /// Construct an empty Remote Desktop session registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a newly connected session handle, returning `None` if shutdown started.
    pub fn register(&self, handle: RemoteDesktopSessionHandle) -> Option<RegisteredRemoteSession> {
        if self.state.shutting_down.load(Ordering::Acquire) {
            handle.disconnect();
            return None;
        }
        let id = self.state.next_id.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut guard = match self.state.sessions.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if self.state.shutting_down.load(Ordering::Acquire) {
                handle.disconnect();
                return None;
            }
            guard.insert(id, handle);
        }
        Some(RegisteredRemoteSession {
            id,
            registry: self.clone(),
        })
    }

    fn unregister(&self, id: u64) {
        let now_empty = {
            let mut guard = match self.state.sessions.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.remove(&id);
            guard.is_empty()
        };
        if now_empty {
            self.state.drained.notify_waiters();
        }
    }

    /// Disconnect all active VNC/RDP sessions cleanly and wait up to `timeout` for cleanup.
    pub async fn shutdown(&self, timeout: Duration) {
        self.state.shutting_down.store(true, Ordering::Release);
        let handles: Vec<RemoteDesktopSessionHandle> = {
            let guard = match self.state.sessions.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.values().cloned().collect()
        };
        for handle in handles {
            handle.disconnect();
        }

        let wait_result = tokio::time::timeout(timeout, async {
            loop {
                let notified = self.state.drained.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let is_empty = match self.state.sessions.lock() {
                    Ok(guard) => guard.is_empty(),
                    Err(poisoned) => poisoned.into_inner().is_empty(),
                };
                if is_empty {
                    break;
                }
                notified.await;
            }
        })
        .await;
        if wait_result.is_err() {
            tracing::warn!("timed out waiting for remote desktop sessions to disconnect cleanly");
        }
    }
}

#[cfg(test)]
mod tests {
    use remote::{LatestFrameMailbox, RemoteDesktopCommand};
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    use super::*;

    #[tokio::test]
    async fn shutdown_disconnects_registered_sessions_and_awaits_drop() {
        let registry = RemoteDesktopRegistry::new();
        let (cmd_tx, mut cmd_rx) = mpsc::channel(8);
        let cancel = CancellationToken::new();
        let handle =
            RemoteDesktopSessionHandle::new(LatestFrameMailbox::new(), cmd_tx, cancel.clone());
        let registration = registry.register(handle).expect("register");

        let reg_clone = registry.clone();
        let shutdown_task = tokio::spawn(async move {
            reg_clone.shutdown(Duration::from_secs(2)).await;
        });

        assert!(matches!(
            cmd_rx.recv().await,
            Some(RemoteDesktopCommand::Disconnect)
        ));
        assert!(cancel.is_cancelled());
        drop(registration);
        shutdown_task.await.expect("shutdown completes cleanly");

        // Post-shutdown registrations are rejected immediately.
        let (late_tx, _late_rx) = mpsc::channel(4);
        let late_cancel = CancellationToken::new();
        let late_handle = RemoteDesktopSessionHandle::new(
            LatestFrameMailbox::new(),
            late_tx,
            late_cancel.clone(),
        );
        assert!(registry.register(late_handle).is_none());
        assert!(late_cancel.is_cancelled());
    }
}
