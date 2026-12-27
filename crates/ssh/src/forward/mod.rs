//! Local (-L), remote (-R), and dynamic SOCKS5 (-D) port forwarding.

mod local;
mod manager;
mod remote;
mod socks5;

pub use manager::{ForwardManager, ForwardRuntimeState};

use domain::{DomainError, DomainResult};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

/// Keep the observable live connection count correct on every exit path.
struct ConnectionGuard {
    state: watch::Sender<ForwardRuntimeState>,
}

impl ConnectionGuard {
    fn new(state: watch::Sender<ForwardRuntimeState>) -> Self {
        state.send_modify(|current| {
            if let ForwardRuntimeState::Active { active_connections } = current {
                *active_connections += 1;
            }
        });
        Self { state }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.state.send_modify(|current| {
            if let ForwardRuntimeState::Active { active_connections } = current {
                *active_connections = active_connections.saturating_sub(1);
            }
        });
    }
}

async fn pipe_stream<A, B>(
    mut local: A,
    mut remote: B,
    cancel: &CancellationToken,
) -> DomainResult<()>
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    tokio::select! {
        _ = cancel.cancelled() => Ok(()),
        result = tokio::io::copy_bidirectional(&mut local, &mut remote) => result.map(|_| ()).map_err(|error| DomainError::Transport(format!("forwarded stream failed: {error}"))),
    }
}

async fn drain_connections(cancel: &CancellationToken, connections: &mut JoinSet<()>) {
    cancel.cancel();
    while let Some(result) = connections.join_next().await {
        if let Err(error) = result {
            tracing::warn!(%error, "forwarded stream worker failed");
        }
    }
}
