//! Recursive `ProxyJump` (`direct-tcpip`) transport with cycle detection
//! and parent-child teardown propagation.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use domain::model::{ServerId, ServerProfile};
use domain::{DomainError, DomainResult};
use russh::client::Handle;
use tokio_util::sync::CancellationToken;

use crate::auth::{ResolvedCredentials, host_key::HostKeyChecker};
use crate::pool::SessionPool;
use crate::transport::{SessionLifecycle, SshClientHandler, handshake_and_auth_with_lifecycle};

/// Connection context passed when tunneling through a `ProxyJump` bastion.
pub struct ProxyJumpRequest<'a> {
    pub target: &'a ServerProfile,
    pub jump_server_id: ServerId,
    pub credentials: &'a ResolvedCredentials,
    pub host_key_checker: Arc<HostKeyChecker>,
    pub lifecycle: Option<Arc<SessionLifecycle>>,
    pub handshake_timeout: Duration,
    pub cancel: CancellationToken,
}

/// Establish an SSH session to `request.target` tunneled through `request.jump_server_id`.
///
/// Tracks `visited` server identifiers to reject cycles with [`DomainError::ProxyJumpCycle`],
/// borrows the bastion session from `pool`, opens a `direct-tcpip` channel, and returns
/// the bastion's cancellation token so callers can cascade teardown to dependent hops.
pub async fn connect_via_proxy_jump(
    pool: &SessionPool,
    request: ProxyJumpRequest<'_>,
    visited: &mut HashSet<ServerId>,
) -> DomainResult<(Handle<SshClientHandler>, CancellationToken)> {
    if !visited.insert(request.target.id) {
        return Err(DomainError::ProxyJumpCycle(format!(
            "server '{}' appears twice in ProxyJump chain",
            request.target.name
        )));
    }
    if visited.contains(&request.jump_server_id) {
        return Err(DomainError::ProxyJumpCycle(format!(
            "ProxyJump cycle detected while jumping to bastion '{}'",
            request.jump_server_id
        )));
    }

    let bastion = pool
        .acquire_with_visited(request.jump_server_id, visited, request.cancel.clone())
        .await?;
    let bastion_cancel = bastion.cancellation_token();
    let direct_channel = bastion
        .open_direct_tcpip_with_cancel(
            &request.target.host,
            request.target.port,
            request.handshake_timeout,
            request.cancel.clone(),
        )
        .await?;
    let stream = direct_channel.into_stream();

    let handle = handshake_and_auth_with_lifecycle(
        stream,
        request.target,
        request.credentials,
        request.host_key_checker,
        request.lifecycle,
        request.handshake_timeout,
        request.cancel,
    )
    .await?;

    Ok((handle, bastion_cancel))
}
