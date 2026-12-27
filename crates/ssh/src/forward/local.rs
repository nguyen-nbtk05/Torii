//! Local listening and SOCKS5 forwarding over a pooled SSH session.

use std::time::Duration;

use domain::model::{ForwardKind, PortForwardRule};
use domain::{DomainError, DomainResult};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{ConnectionGuard, ForwardRuntimeState, drain_connections, pipe_stream, socks5};
use crate::pool::PooledSession;

pub(super) async fn bind_listener(
    rule: &PortForwardRule,
    cancel: &CancellationToken,
) -> DomainResult<TcpListener> {
    tokio::select! {
        _ = cancel.cancelled() => Err(DomainError::Cancelled),
        result = TcpListener::bind((rule.bind_host.as_str(), rule.bind_port)) => result.map_err(|error| DomainError::PortForwardBindFailed(format!("{}:{}: {error}", rule.bind_host, rule.bind_port))),
    }
}

pub(super) async fn serve_listener(
    listener: TcpListener,
    rule: PortForwardRule,
    session: PooledSession,
    state: watch::Sender<ForwardRuntimeState>,
    cancel: CancellationToken,
) -> DomainResult<()> {
    let session_cancel = session.cancellation_token();
    let streams_cancel = cancel.child_token();
    let mut connections = JoinSet::new();
    let result = loop {
        tokio::select! {
            biased;
            _ = session_cancel.cancelled() => break Err(DomainError::Transport("SSH session disconnected".into())),
            _ = cancel.cancelled() => break Ok(()),
            completed = connections.join_next(), if !connections.is_empty() => {
                if let Some(Err(error)) = completed {
                    tracing::warn!(%error, "local forward connection task failed");
                }
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let guard = ConnectionGuard::new(state.clone());
                    let session = session.clone();
                    let rule = rule.clone();
                    let cancel = streams_cancel.child_token();
                    connections.spawn(async move {
                        let _guard = guard;
                        if let Err(error) = forward_connection(stream, &rule, &session, cancel).await {
                            tracing::debug!(%error, "local forward connection ended");
                        }
                    });
                }
                Err(error) => break Err(DomainError::Transport(format!("port forwarding listener failed: {error}"))),
            }
        }
    };
    drop(listener);
    drain_connections(&streams_cancel, &mut connections).await;
    result
}

async fn forward_connection(
    stream: TcpStream,
    rule: &PortForwardRule,
    session: &PooledSession,
    cancel: CancellationToken,
) -> DomainResult<()> {
    if rule.kind == ForwardKind::DynamicSocks5 {
        return socks5::serve(stream, session, cancel).await;
    }
    let (Some(host), Some(port)) = (&rule.target_host, rule.target_port) else {
        return Err(DomainError::Validation(
            "local forwarding target is missing".into(),
        ));
    };
    let channel = session
        .open_direct_tcpip_with_cancel(host, port, Duration::from_secs(15), cancel.clone())
        .await?;
    pipe_stream(stream, channel.into_stream(), &cancel).await
}
