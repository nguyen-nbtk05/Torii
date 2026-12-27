//! Remote TCP forwarding with exact inbound route registration and cancellation.

use std::time::Duration;

use domain::model::PortForwardRule;
use domain::{DomainError, DomainResult};
use russh::Channel;
use russh::client::Msg;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{ConnectionGuard, ForwardRuntimeState, drain_connections, pipe_stream};
use crate::pool::PooledSession;
use crate::transport::{ForwardedRouteLease, connect_direct_tcp};

pub(super) struct RemoteCleanupTarget {
    pub(super) session: PooledSession,
    pub(super) bind_host: String,
    pub(super) port: u16,
}

impl RemoteCleanupTarget {
    pub(super) async fn cancel(&self) -> DomainResult<()> {
        if self.session.cancellation_token().is_cancelled() {
            return Ok(());
        }
        self.session
            .cancel_tcpip_forward(&self.bind_host, self.port, CancellationToken::new())
            .await
    }
}

pub(super) struct RemoteForward {
    lease: ForwardedRouteLease,
    incoming: mpsc::Receiver<Channel<Msg>>,
    port: u16,
}

impl RemoteForward {
    pub(super) async fn start(
        session: &PooledSession,
        rule: &PortForwardRule,
        cancel: CancellationToken,
    ) -> DomainResult<Self> {
        let (lease, incoming) =
            session.register_forwarded_route(&rule.bind_host, rule.bind_port, cancel.clone())?;
        let port = session
            .tcpip_forward(&rule.bind_host, rule.bind_port, cancel)
            .await?;
        Ok(Self {
            lease,
            incoming,
            port,
        })
    }

    pub(super) async fn serve(
        self,
        rule: PortForwardRule,
        session: PooledSession,
        state: watch::Sender<ForwardRuntimeState>,
        cancel: CancellationToken,
    ) -> Result<(), (DomainError, Option<RemoteCleanupTarget>)> {
        let Self {
            lease,
            mut incoming,
            port,
        } = self;
        let session_cancel = session.cancellation_token();
        let streams_cancel = cancel.child_token();
        let mut connections = JoinSet::new();
        let result = loop {
            tokio::select! {
                biased;
                _ = session_cancel.cancelled() => break Err(DomainError::Transport("SSH session disconnected".into())),
                _ = cancel.cancelled() => break Ok(()),
                completed = connections.join_next(), if !connections.is_empty() => {
                    if let Some(Err(error)) = completed { tracing::warn!(%error, "remote forward connection task failed"); }
                }
                channel = incoming.recv() => match channel {
                    Some(channel) => {
                        let guard = ConnectionGuard::new(state.clone());
                        let rule = rule.clone();
                        let cancel = streams_cancel.child_token();
                        connections.spawn(async move {
                            let _guard = guard;
                            if let Err(error) = forward_to_local(channel, &rule, cancel).await {
                                tracing::debug!(%error, "remote forward connection ended");
                            }
                        });
                    }
                    None => break Err(DomainError::Transport("remote forwarding route closed".into())),
                }
            }
        };
        // Disable inbound routes before awaiting remote cancellation or stream shutdown.
        drop(lease);
        incoming.close();
        while let Ok(channel) = incoming.try_recv() {
            // ChannelStream closes the individual channel on drop.
            drop(channel.into_stream());
        }
        drain_connections(&streams_cancel, &mut connections).await;
        if session_cancel.is_cancelled() {
            return result.map_err(|error| (error, None));
        }
        let target = RemoteCleanupTarget {
            session,
            bind_host: rule.bind_host.clone(),
            port,
        };
        let cleanup = target.cancel().await;
        match (result, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Ok(()), Err(error)) => Err((error, Some(target))),
            (Err(error), Ok(())) => Err((error, None)),
            (Err(error), Err(cleanup)) => {
                tracing::warn!(%cleanup, "remote forwarding listener cleanup failed");
                Err((error, Some(target)))
            }
        }
    }
}

async fn forward_to_local(
    channel: Channel<Msg>,
    rule: &PortForwardRule,
    cancel: CancellationToken,
) -> DomainResult<()> {
    let channel_stream = channel.into_stream();
    let (Some(host), Some(port)) = (&rule.target_host, rule.target_port) else {
        return Err(DomainError::Validation(
            "remote forwarding target is missing".into(),
        ));
    };
    let stream = connect_direct_tcp(host, port, Duration::from_secs(15), cancel.clone()).await?;
    pipe_stream(stream, channel_stream, &cancel).await
}
