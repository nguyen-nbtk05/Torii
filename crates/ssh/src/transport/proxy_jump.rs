//! `ProxyJump` (`direct-tcpip`) transport tunneling over an already-acquired bastion handle.

use std::sync::Arc;
use std::time::Duration;

use domain::DomainResult;
use domain::model::ServerProfile;
use russh::client::Handle;
use tokio_util::sync::CancellationToken;

use crate::auth::{ResolvedCredentials, host_key::HostKeyChecker};
use crate::pool::PooledSession;
use crate::transport::{SessionLifecycle, SshClientHandler, handshake_and_auth_with_lifecycle};

/// Establish an SSH session to `target` tunneled through an already-established `bastion`.
#[allow(clippy::too_many_arguments)]
pub async fn connect_over_bastion(
    bastion: &PooledSession,
    target: &ServerProfile,
    credentials: &ResolvedCredentials,
    host_key_checker: Arc<HostKeyChecker>,
    lifecycle: Option<Arc<SessionLifecycle>>,
    connect_timeout: Duration,
    handshake_timeout: Duration,
    cancel: CancellationToken,
) -> DomainResult<Handle<SshClientHandler>> {
    let direct_channel = bastion
        .open_direct_tcpip_with_cancel(&target.host, target.port, connect_timeout, cancel.clone())
        .await?;
    let stream = direct_channel.into_stream();

    handshake_and_auth_with_lifecycle(
        stream,
        target,
        credentials,
        host_key_checker,
        lifecycle,
        handshake_timeout,
        cancel,
    )
    .await
}
