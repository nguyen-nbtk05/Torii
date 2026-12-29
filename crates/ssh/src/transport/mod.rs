//! SSH transport connectors, timeout budgets, and `russh` client handler integration.

pub mod cloudflare_ws;
pub mod proxy_jump;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::model::ServerProfile;
use domain::{DomainError, DomainResult};
use russh::client::{self, ChannelOpenHandle, DisconnectReason, Handle, Msg, Session};
use russh::keys::PublicKeyOrCertificate;
use russh::{Channel, ChannelOpenFailure};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::auth::host_key::HostKeyChecker;
use crate::auth::{ResolvedCredentials, authenticate_session};

/// Default TCP or WebSocket connect timeout (15 seconds per contract).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Default SSH handshake and authentication timeout (15 seconds per contract).
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// Default keepalive probe interval (30 seconds per contract).
pub const DEFAULT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);

/// Default consecutive missed keepalive replies before closing a session.
pub const DEFAULT_KEEPALIVE_MAX_MISSED: usize = 3;

type RouteKey = (String, u16);
type ForwardedChannel = Channel<Msg>;

struct ForwardedRoute {
    incoming: mpsc::Sender<ForwardedChannel>,
    cancel: CancellationToken,
}

type ForwardedRoutes = Arc<Mutex<HashMap<RouteKey, Arc<ForwardedRoute>>>>;

/// A registration lease owns exactly one remote-forward route on its pooled session.
pub(crate) struct ForwardedRouteLease {
    routes: ForwardedRoutes,
    key: RouteKey,
    route: Arc<ForwardedRoute>,
}

impl Drop for ForwardedRouteLease {
    fn drop(&mut self) {
        match self.routes.lock() {
            Ok(mut routes) => {
                if routes
                    .get(&self.key)
                    .is_some_and(|route| Arc::ptr_eq(route, &self.route))
                {
                    routes.remove(&self.key);
                }
            }
            Err(_) => tracing::warn!("remote forwarding route registry lock poisoned"),
        }
    }
}

/// Shared liveness and disconnect notification handle attached to [`SshClientHandler`].
pub struct SessionLifecycle {
    alive: AtomicBool,
    cancel: CancellationToken,
    disconnected: Notify,
    forwarded_routes: ForwardedRoutes,
}

impl SessionLifecycle {
    /// Construct a fresh live lifecycle handle tied to `cancel`.
    pub fn new(cancel: CancellationToken) -> Self {
        Self {
            alive: AtomicBool::new(true),
            cancel,
            disconnected: Notify::new(),
            forwarded_routes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Return whether the transport is still considered alive and uncancelled.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire) && !self.cancel.is_cancelled()
    }

    /// Register an exact address/port pair before requesting remote TCP forwarding.
    pub(crate) fn register_forwarded_route(
        &self,
        address: &str,
        port: u16,
        cancel: CancellationToken,
    ) -> DomainResult<(ForwardedRouteLease, mpsc::Receiver<ForwardedChannel>)> {
        if !self.is_alive() || cancel.is_cancelled() {
            return Err(DomainError::Cancelled);
        }
        if port == 0 {
            return Err(DomainError::Validation(
                "forwarded route requires a resolved port".into(),
            ));
        }
        let mut routes = self.forwarded_routes.lock().map_err(|_| {
            DomainError::Transport("remote forwarding route registry lock poisoned".into())
        })?;
        let key = (address.to_owned(), port);
        if routes.contains_key(&key) {
            return Err(DomainError::Conflict(format!(
                "remote forwarding route {address}:{port} already registered"
            )));
        }
        let (incoming, receiver) = mpsc::channel(64);
        let route = Arc::new(ForwardedRoute { incoming, cancel });
        routes.insert(key.clone(), route.clone());
        Ok((
            ForwardedRouteLease {
                routes: self.forwarded_routes.clone(),
                key,
                route,
            },
            receiver,
        ))
    }

    fn forwarded_route(&self, address: &str, port: u32) -> Option<Arc<ForwardedRoute>> {
        if !self.is_alive() {
            return None;
        }
        let port = u16::try_from(port).ok()?;
        let routes = match self.forwarded_routes.lock() {
            Ok(routes) => routes,
            Err(_) => {
                tracing::warn!("remote forwarding route registry lock poisoned");
                return None;
            }
        };
        routes
            .get(&(address.to_owned(), port))
            .filter(|route| !route.cancel.is_cancelled())
            .cloned()
    }

    /// Mark the transport disconnected, cancel dependent tokens, and wake watchers.
    pub fn mark_disconnected(&self) {
        self.alive.store(false, Ordering::Release);
        self.cancel.cancel();
        self.disconnected.notify_waiters();
    }

    /// Await transport disconnect (either from the SSH handler or external cancellation).
    pub async fn wait_disconnected(&self) {
        let notified = self.disconnected.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !self.alive.load(Ordering::Acquire) {
            return;
        }
        tokio::select! {
            _ = self.cancel.cancelled() => {},
            _ = notified => {},
        }
    }
}

/// `russh` client handler delegating host-key verification to [`HostKeyChecker`]
/// and rejecting unsolicited server-initiated channels by default.
pub struct SshClientHandler {
    checker: Arc<HostKeyChecker>,
    lifecycle: Option<Arc<SessionLifecycle>>,
}

impl SshClientHandler {
    pub fn new(checker: Arc<HostKeyChecker>) -> Self {
        Self {
            checker,
            lifecycle: None,
        }
    }

    /// Attach a [`SessionLifecycle`] notified immediately on transport disconnect.
    pub fn with_lifecycle(mut self, lifecycle: Arc<SessionLifecycle>) -> Self {
        self.lifecycle = Some(lifecycle);
        self
    }
}

impl client::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let public_key = server_public_key.public_key();
        match self.checker.verify_public_key(&public_key).await {
            Ok(()) => Ok(true),
            Err(err) => {
                tracing::warn!(error = %err, "SSH host-key verification rejected server key");
                Ok(false)
            }
        }
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<Msg>,
        connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(route) = self
            .lifecycle
            .as_ref()
            .and_then(|lifecycle| lifecycle.forwarded_route(connected_address, connected_port))
            && let Ok(permit) = route.incoming.try_reserve()
            && !route.cancel.is_cancelled()
        {
            reply.accept().await;
            permit.send(channel);
        } else {
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
        }
        Ok(())
    }

    async fn server_channel_open_forwarded_streamlocal(
        &mut self,
        _channel: Channel<Msg>,
        _socket_path: &str,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply
            .reject(ChannelOpenFailure::AdministrativelyProhibited)
            .await;
        Ok(())
    }

    async fn server_channel_open_agent_forward(
        &mut self,
        _channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply
            .reject(ChannelOpenFailure::AdministrativelyProhibited)
            .await;
        Ok(())
    }

    async fn server_channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply
            .reject(ChannelOpenFailure::AdministrativelyProhibited)
            .await;
        Ok(())
    }

    async fn server_channel_open_direct_tcpip(
        &mut self,
        _channel: Channel<Msg>,
        _host_to_connect: &str,
        _port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply
            .reject(ChannelOpenFailure::AdministrativelyProhibited)
            .await;
        Ok(())
    }

    async fn server_channel_open_direct_streamlocal(
        &mut self,
        _channel: Channel<Msg>,
        _socket_path: &str,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply
            .reject(ChannelOpenFailure::AdministrativelyProhibited)
            .await;
        Ok(())
    }

    async fn server_channel_open_x11(
        &mut self,
        _channel: Channel<Msg>,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply
            .reject(ChannelOpenFailure::AdministrativelyProhibited)
            .await;
        Ok(())
    }

    async fn disconnected(
        &mut self,
        reason: DisconnectReason<Self::Error>,
    ) -> Result<(), Self::Error> {
        tracing::debug!(?reason, "SSH client transport disconnected");
        if let Some(lifecycle) = &self.lifecycle {
            lifecycle.mark_disconnected();
        }
        match reason {
            DisconnectReason::ReceivedDisconnect(_) => Ok(()),
            DisconnectReason::Error(err) => Err(err),
        }
    }
}

/// Build a `russh` client configuration honoring the server's keepalive policy.
pub fn build_client_config(server: &ServerProfile) -> Arc<client::Config> {
    let mut config = client::Config::default();
    config.keepalive_interval = Some(Duration::from_secs(server.keepalive.interval_secs as u64));
    config.keepalive_max = server.keepalive.max_missed_probes as usize;
    Arc::new(config)
}

/// Open a direct TCP stream with bounded timeout and cancellation support.
///
/// Accepts DNS names, IPv4 addresses, and bare or bracketed IPv6 literals.
pub async fn connect_direct_tcp(
    host: &str,
    port: u16,
    timeout: Duration,
    cancel: CancellationToken,
) -> DomainResult<TcpStream> {
    let trimmed = host.trim();
    let bare_host = trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(trimmed);
    let display_target = if bare_host.contains(':') {
        format!("[{bare_host}]:{port}")
    } else {
        format!("{bare_host}:{port}")
    };
    tokio::select! {
        _ = cancel.cancelled() => Err(DomainError::Cancelled),
        result = tokio::time::timeout(timeout, TcpStream::connect((bare_host, port))) => {
            match result {
                Ok(Ok(stream)) => Ok(stream),
                Ok(Err(err)) => Err(DomainError::Transport(format!(
                    "failed to connect to {display_target}: {err}"
                ))),
                Err(_) => Err(DomainError::Timeout(format!(
                    "TCP connect to {display_target} exceeded {}s",
                    timeout.as_secs()
                ))),
            }
        }
    }
}

/// Run the SSH handshake (with pre-auth host-key check) and authenticate over any async stream
/// within a single combined timeout budget.
pub async fn handshake_and_auth<S>(
    stream: S,
    server: &ServerProfile,
    credentials: &ResolvedCredentials,
    checker: Arc<HostKeyChecker>,
    handshake_timeout: Duration,
    cancel: CancellationToken,
) -> DomainResult<Handle<SshClientHandler>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    handshake_and_auth_with_lifecycle(
        stream,
        server,
        credentials,
        checker,
        None,
        handshake_timeout,
        cancel,
    )
    .await
}

/// Run the SSH handshake and authentication while attaching an optional [`SessionLifecycle`].
pub async fn handshake_and_auth_with_lifecycle<S>(
    stream: S,
    server: &ServerProfile,
    credentials: &ResolvedCredentials,
    checker: Arc<HostKeyChecker>,
    lifecycle: Option<Arc<SessionLifecycle>>,
    handshake_timeout: Duration,
    cancel: CancellationToken,
) -> DomainResult<Handle<SshClientHandler>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let config = build_client_config(server);
    let mut handler = SshClientHandler::new(checker.clone());
    if let Some(lifecycle) = lifecycle {
        handler = handler.with_lifecycle(lifecycle);
    }

    let deadline = Instant::now() + handshake_timeout;
    let remaining_for_handshake = deadline.saturating_duration_since(Instant::now());
    let mut handle = tokio::select! {
        _ = cancel.cancelled() => return Err(DomainError::Cancelled),
        result = tokio::time::timeout(remaining_for_handshake, client::connect_stream(config, stream, handler)) => {
            match result {
                Ok(Ok(handle)) => handle,
                Ok(Err(err)) => {
                    if let Some(host_key_err) = checker.take_last_error() {
                        return Err(host_key_err);
                    }
                    return Err(DomainError::Transport(format!("SSH handshake failed: {err}")));
                }
                Err(_) => {
                    return Err(DomainError::Timeout(format!(
                        "SSH handshake exceeded {}s",
                        handshake_timeout.as_secs()
                    )));
                }
            }
        }
    };

    let remaining_for_auth = deadline.saturating_duration_since(Instant::now());
    if remaining_for_auth.is_zero() {
        return Err(DomainError::Timeout(format!(
            "SSH authentication exceeded {}s",
            handshake_timeout.as_secs()
        )));
    }
    tokio::select! {
        _ = cancel.cancelled() => Err(DomainError::Cancelled),
        result = tokio::time::timeout(remaining_for_auth, authenticate_session(&mut handle, credentials)) => {
            match result {
                Ok(Ok(())) => Ok(handle),
                Ok(Err(err)) => Err(err),
                Err(_) => Err(DomainError::Timeout(format!(
                    "SSH authentication exceeded {}s",
                    handshake_timeout.as_secs()
                ))),
            }
        }
    }
}
