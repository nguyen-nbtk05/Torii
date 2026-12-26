//! Shared SSH connection pool with keepalive monitoring, cancellation cascading,
//! and safe borrower handles that never close the underlying transport on drop.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use domain::model::{CloudflareAuthMode, ServerId, ServerProfile, TransportKind};
use domain::traits::{
    BoxFuture, HostKeyRepository, HostKeyVerifier, IdentityRepository, SecretStore,
    ServerRepository, SshSessionHandle, TerminalResize, UrlLauncher,
};
use domain::{DomainError, DomainResult, SecretString};
use russh::client::{Handle, Msg};
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

use crate::auth::cloudflare_sso::{CloudflareSsoConfig, acquire_sso_token};
use crate::auth::host_key::{HostKeyChecker, TrustOnceCache};
use crate::auth::{ResolvedCredentials, resolve_credentials};
use crate::transport::cloudflare_ws::{
    build_jwt_headers, build_service_token_headers, connect_cloudflare_ws,
};
use crate::transport::{
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_HANDSHAKE_TIMEOUT, SessionLifecycle, SshClientHandler,
    connect_direct_tcp, handshake_and_auth_with_lifecycle, proxy_jump,
};

const JWT_EXPIRY_SAFETY_MARGIN_MS: i64 = 30_000;

/// Shared repository, credential, and verifier dependencies injected into [`SessionPool`].
#[derive(Clone)]
pub struct PoolDependencies {
    pub servers: Arc<dyn ServerRepository>,
    pub identities: Arc<dyn IdentityRepository>,
    pub secrets: Arc<dyn SecretStore>,
    pub host_keys: Arc<dyn HostKeyRepository>,
    pub host_key_verifier: Arc<dyn HostKeyVerifier>,
    pub trust_once: TrustOnceCache,
    pub url_launcher: Option<Arc<dyn UrlLauncher>>,
    pub connect_timeout: Duration,
    pub handshake_timeout: Duration,
}

impl PoolDependencies {
    pub fn new(
        servers: Arc<dyn ServerRepository>,
        identities: Arc<dyn IdentityRepository>,
        secrets: Arc<dyn SecretStore>,
        host_keys: Arc<dyn HostKeyRepository>,
        host_key_verifier: Arc<dyn HostKeyVerifier>,
    ) -> Self {
        Self {
            servers,
            identities,
            secrets,
            host_keys,
            host_key_verifier,
            trust_once: TrustOnceCache::new(),
            url_launcher: None,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
        }
    }

    /// Attach an OS browser launcher enabling Cloudflare Access Interactive Browser SSO.
    pub fn with_url_launcher(mut self, launcher: Arc<dyn UrlLauncher>) -> Self {
        self.url_launcher = Some(launcher);
        self
    }
}

/// Output event yielded by a [`ShellChannel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellEvent {
    Data(Vec<u8>),
    ExitStatus(u32),
    Eof,
}

/// Interactive SSH shell PTY channel borrowed from a [`PooledSession`].
///
/// Dropping or closing a [`ShellChannel`] only closes this channel and never
/// closes the shared underlying SSH transport.
pub struct ShellChannel {
    channel: Channel<Msg>,
    cancel: CancellationToken,
}

/// Read half of a split [`ShellChannel`] so output backpressure never blocks stdin writes.
pub struct ShellReader {
    read_half: ChannelReadHalf,
    cancel: CancellationToken,
}

impl ShellReader {
    /// Receive the next data, exit status, or EOF event from the remote shell.
    pub async fn read_event(&mut self) -> Option<ShellEvent> {
        loop {
            tokio::select! {
                _ = self.cancel.cancelled() => return Some(ShellEvent::Eof),
                msg = self.read_half.wait() => match msg {
                    Some(ChannelMsg::Data { data }) => return Some(ShellEvent::Data(data.to_vec())),
                    Some(ChannelMsg::ExtendedData { data, .. }) => return Some(ShellEvent::Data(data.to_vec())),
                    Some(ChannelMsg::ExitStatus { exit_status }) => return Some(ShellEvent::ExitStatus(exit_status)),
                    Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => return Some(ShellEvent::Eof),
                    Some(_) => continue,
                }
            }
        }
    }
}

/// Write/control half of a split [`ShellChannel`] dedicated to keyboard input, resize, and close.
pub struct ShellWriter {
    write_half: ChannelWriteHalf<Msg>,
    cancel: CancellationToken,
}

impl ShellWriter {
    /// Forward raw keyboard or pasted bytes to the remote shell stdin.
    pub async fn write_input(&self, bytes: &[u8]) -> DomainResult<()> {
        if self.cancel.is_cancelled() {
            return Err(DomainError::Cancelled);
        }
        self.write_half
            .data(bytes)
            .await
            .map_err(|err| DomainError::Transport(format!("failed to write shell input: {err}")))
    }

    /// Send a PTY resize request for this shell channel.
    pub async fn resize_pty(&self, cols: u16, rows: u16) -> DomainResult<()> {
        if self.cancel.is_cancelled() {
            return Err(DomainError::Cancelled);
        }
        self.write_half
            .window_change(cols as u32, rows as u32, 0, 0)
            .await
            .map_err(|err| DomainError::Transport(format!("failed to resize remote PTY: {err}")))
    }

    /// Close this shell channel without affecting sibling channels on the pooled session.
    pub async fn close(&self) -> DomainResult<()> {
        self.write_half
            .close()
            .await
            .map_err(|err| DomainError::Transport(format!("failed to close shell channel: {err}")))
    }
}

impl ShellChannel {
    /// Split into independent reader and writer halves so backpressure cannot stall `Ctrl+C`.
    pub fn split(self) -> (ShellReader, ShellWriter) {
        let (read_half, write_half) = self.channel.split();
        (
            ShellReader {
                read_half,
                cancel: self.cancel.clone(),
            },
            ShellWriter {
                write_half,
                cancel: self.cancel,
            },
        )
    }

    /// Forward raw keyboard or pasted bytes to the remote shell stdin.
    pub async fn write_input(&self, bytes: &[u8]) -> DomainResult<()> {
        if self.cancel.is_cancelled() {
            return Err(DomainError::Cancelled);
        }
        self.channel
            .data(bytes)
            .await
            .map_err(|err| DomainError::Transport(format!("failed to write shell input: {err}")))
    }

    /// Receive the next data, exit status, or EOF event from the remote shell.
    pub async fn read_event(&mut self) -> Option<ShellEvent> {
        loop {
            tokio::select! {
                _ = self.cancel.cancelled() => return Some(ShellEvent::Eof),
                msg = self.channel.wait() => match msg {
                    Some(ChannelMsg::Data { data }) => return Some(ShellEvent::Data(data.to_vec())),
                    Some(ChannelMsg::ExtendedData { data, .. }) => return Some(ShellEvent::Data(data.to_vec())),
                    Some(ChannelMsg::ExitStatus { exit_status }) => return Some(ShellEvent::ExitStatus(exit_status)),
                    Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => return Some(ShellEvent::Eof),
                    Some(_) => continue,
                }
            }
        }
    }

    /// Send a PTY resize request for this shell channel.
    pub async fn resize_pty(&self, cols: u16, rows: u16) -> DomainResult<()> {
        if self.cancel.is_cancelled() {
            return Err(DomainError::Cancelled);
        }
        self.channel
            .window_change(cols as u32, rows as u32, 0, 0)
            .await
            .map_err(|err| DomainError::Transport(format!("failed to resize remote PTY: {err}")))
    }

    /// Close this shell channel without affecting sibling channels on the pooled session.
    pub async fn close(self) -> DomainResult<()> {
        self.channel
            .close()
            .await
            .map_err(|err| DomainError::Transport(format!("failed to close shell channel: {err}")))
    }
}

impl TerminalResize for ShellChannel {
    fn resize(&self, cols: u16, rows: u16) -> BoxFuture<'_, DomainResult<()>> {
        Box::pin(async move { self.resize_pty(cols, rows).await })
    }
}

struct PooledSessionEntry {
    server_id: ServerId,
    handle: Handle<SshClientHandler>,
    lifecycle: Arc<SessionLifecycle>,
    cancel: CancellationToken,
    channel_timeout: Duration,
}

/// Borrowed handle over a pooled SSH transport.
///
/// Cloning or dropping this handle never closes the underlying transport;
/// explicit teardown goes through [`SessionPool::disconnect`] or [`SessionPool::shutdown`].
#[derive(Clone)]
pub struct PooledSession {
    entry: Arc<PooledSessionEntry>,
}

impl PooledSession {
    /// Return the cancellation token tied to this session's lifetime.
    pub fn cancellation_token(&self) -> CancellationToken {
        self.entry.cancel.clone()
    }

    /// Open a new interactive PTY shell channel multiplexed over this shared transport.
    pub async fn open_shell(
        &self,
        cols: u16,
        rows: u16,
        term_name: &str,
    ) -> DomainResult<ShellChannel> {
        let timeout = self.entry.channel_timeout;
        let cancel = self.entry.cancel.child_token();
        self.open_shell_with_cancel(cols, rows, term_name, timeout, cancel)
            .await
    }

    /// Open an interactive PTY shell channel honoring a caller timeout and cancellation token.
    pub async fn open_shell_with_cancel(
        &self,
        cols: u16,
        rows: u16,
        term_name: &str,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> DomainResult<ShellChannel> {
        if !self.is_alive() {
            return Err(DomainError::Transport(
                "SSH session is no longer alive".into(),
            ));
        }

        let channel = tokio::select! {
            _ = cancel.cancelled() => return Err(DomainError::Cancelled),
            _ = self.entry.cancel.cancelled() => {
                return Err(DomainError::Transport("SSH session closed".into()));
            }
            res = tokio::time::timeout(timeout, self.entry.handle.channel_open_session()) => match res {
                Ok(Ok(ch)) => ch,
                Ok(Err(err)) => {
                    return Err(DomainError::Transport(format!("failed to open session channel: {err}")));
                }
                Err(_) => return Err(DomainError::Timeout("opening SSH session channel timed out".into())),
            }
        };

        tokio::select! {
            _ = cancel.cancelled() => {
                drop(channel.close().await);
                return Err(DomainError::Cancelled);
            }
            res = tokio::time::timeout(
                timeout,
                channel.request_pty(true, term_name, cols as u32, rows as u32, 0, 0, &[]),
            ) => match res {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    return Err(DomainError::Transport(format!("failed to allocate PTY: {err}")));
                }
                Err(_) => return Err(DomainError::Timeout("PTY allocation timed out".into())),
            }
        }

        tokio::select! {
            _ = cancel.cancelled() => {
                drop(channel.close().await);
                return Err(DomainError::Cancelled);
            }
            res = tokio::time::timeout(timeout, channel.request_shell(true)) => match res {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    return Err(DomainError::Transport(format!("failed to start shell: {err}")));
                }
                Err(_) => return Err(DomainError::Timeout("starting remote shell timed out".into())),
            }
        }

        Ok(ShellChannel {
            channel,
            cancel: self.entry.cancel.child_token(),
        })
    }

    /// Open a one-shot remote command execution channel (hook for monitoring and snippets).
    pub async fn open_exec(
        &self,
        command: &str,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> DomainResult<Channel<Msg>> {
        if !self.is_alive() {
            return Err(DomainError::Transport(
                "SSH session is no longer alive".into(),
            ));
        }
        let channel = tokio::select! {
            _ = cancel.cancelled() => return Err(DomainError::Cancelled),
            _ = self.entry.cancel.cancelled() => {
                return Err(DomainError::Transport("SSH session closed".into()));
            }
            res = tokio::time::timeout(timeout, self.entry.handle.channel_open_session()) => match res {
                Ok(Ok(ch)) => ch,
                Ok(Err(err)) => {
                    return Err(DomainError::Transport(format!("failed to open exec channel: {err}")));
                }
                Err(_) => return Err(DomainError::Timeout("opening exec channel timed out".into())),
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => {
                drop(channel.close().await);
                Err(DomainError::Cancelled)
            }
            res = tokio::time::timeout(timeout, channel.exec(true, command)) => match res {
                Ok(Ok(())) => Ok(channel),
                Ok(Err(err)) => Err(DomainError::Transport(format!("failed to exec command: {err}"))),
                Err(_) => Err(DomainError::Timeout("remote exec request timed out".into())),
            }
        }
    }

    /// Open a named SSH subsystem channel (for example `"sftp"`).
    pub async fn open_subsystem(
        &self,
        subsystem: &str,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> DomainResult<Channel<Msg>> {
        if !self.is_alive() {
            return Err(DomainError::Transport(
                "SSH session is no longer alive".into(),
            ));
        }
        let channel = tokio::select! {
            _ = cancel.cancelled() => return Err(DomainError::Cancelled),
            _ = self.entry.cancel.cancelled() => {
                return Err(DomainError::Transport("SSH session closed".into()));
            }
            res = tokio::time::timeout(timeout, self.entry.handle.channel_open_session()) => match res {
                Ok(Ok(ch)) => ch,
                Ok(Err(err)) => {
                    return Err(DomainError::Transport(format!("failed to open subsystem channel: {err}")));
                }
                Err(_) => return Err(DomainError::Timeout("opening subsystem channel timed out".into())),
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => {
                drop(channel.close().await);
                Err(DomainError::Cancelled)
            }
            res = tokio::time::timeout(timeout, channel.request_subsystem(true, subsystem)) => match res {
                Ok(Ok(())) => Ok(channel),
                Ok(Err(err)) => Err(DomainError::Transport(format!("failed to request subsystem '{subsystem}': {err}"))),
                Err(_) => Err(DomainError::Timeout(format!("subsystem '{subsystem}' request timed out"))),
            }
        }
    }

    /// Open a `direct-tcpip` forwarding channel (used by `ProxyJump` and port forwarding).
    pub async fn open_direct_tcpip(&self, host: &str, port: u16) -> DomainResult<Channel<Msg>> {
        self.open_direct_tcpip_with_cancel(
            host,
            port,
            self.entry.channel_timeout,
            self.entry.cancel.child_token(),
        )
        .await
    }

    /// Open a `direct-tcpip` channel honoring an explicit timeout and cancellation token.
    pub async fn open_direct_tcpip_with_cancel(
        &self,
        host: &str,
        port: u16,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> DomainResult<Channel<Msg>> {
        if !self.is_alive() {
            return Err(DomainError::Transport(
                "SSH bastion session is closed".into(),
            ));
        }
        tokio::select! {
            _ = cancel.cancelled() => Err(DomainError::Cancelled),
            _ = self.entry.cancel.cancelled() => {
                Err(DomainError::Transport("SSH bastion session closed".into()))
            }
            res = tokio::time::timeout(
                timeout,
                self.entry.handle.channel_open_direct_tcpip(host, port as u32, "127.0.0.1", 0),
            ) => match res {
                Ok(Ok(ch)) => Ok(ch),
                Ok(Err(err)) => Err(DomainError::Transport(format!(
                    "failed to open direct-tcpip channel to {host}:{port}: {err}"
                ))),
                Err(_) => Err(DomainError::Timeout(format!(
                    "opening direct-tcpip channel to {host}:{port} timed out"
                ))),
            }
        }
    }
}

impl SshSessionHandle for PooledSession {
    fn server_id(&self) -> ServerId {
        self.entry.server_id
    }

    fn is_alive(&self) -> bool {
        self.entry.lifecycle.is_alive() && !self.entry.handle.is_closed()
    }
}

/// Shared connection pool caching at most one authenticated SSH transport per [`ServerId`].
#[derive(Clone)]
pub struct SessionPool {
    deps: PoolDependencies,
    sessions: Arc<RwLock<HashMap<ServerId, Arc<PooledSessionEntry>>>>,
    dial_locks: Arc<Mutex<HashMap<ServerId, Arc<Mutex<()>>>>>,
    cf_jwt_cache: Arc<RwLock<HashMap<String, (SecretString, i64)>>>,
}

fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

impl SessionPool {
    pub fn new(deps: PoolDependencies) -> Self {
        Self {
            deps,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            dial_locks: Arc::new(Mutex::new(HashMap::new())),
            cf_jwt_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    async fn server_dial_lock(&self, server_id: ServerId) -> Arc<Mutex<()>> {
        let mut locks = self.dial_locks.lock().await;
        locks
            .entry(server_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Borrow an existing healthy session for `server_id`, or establish and cache one.
    pub async fn acquire(
        &self,
        server_id: ServerId,
        cancel: CancellationToken,
    ) -> DomainResult<PooledSession> {
        let mut visited = HashSet::new();
        self.acquire_with_visited(server_id, &mut visited, cancel)
            .await
    }

    pub(crate) fn acquire_with_visited<'a>(
        &'a self,
        server_id: ServerId,
        visited: &'a mut HashSet<ServerId>,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, DomainResult<PooledSession>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(DomainError::Cancelled);
            }

            if let Some(existing) = self.live_cached_session(server_id).await {
                return Ok(existing);
            }

            // Serialize concurrent dials for the same ServerId so only one transport opens.
            let dial_lock = self.server_dial_lock(server_id).await;
            let _dial_guard = tokio::select! {
                _ = cancel.cancelled() => return Err(DomainError::Cancelled),
                guard = dial_lock.lock() => guard,
            };

            if cancel.is_cancelled() {
                return Err(DomainError::Cancelled);
            }
            if let Some(existing) = self.live_cached_session(server_id).await {
                return Ok(existing);
            }

            let server =
                self.deps.servers.get(server_id).await?.ok_or_else(|| {
                    DomainError::NotFound(format!("server {server_id} not found"))
                })?;
            server.validate()?;
            let credentials = resolve_credentials(
                &server,
                self.deps.identities.as_ref(),
                self.deps.secrets.as_ref(),
            )
            .await?;

            self.connect_and_cache(&server, &credentials, visited, cancel)
                .await
        })
    }

    async fn live_cached_session(&self, server_id: ServerId) -> Option<PooledSession> {
        let existing = self.sessions.read().await.get(&server_id).cloned()?;
        if existing.lifecycle.is_alive() && !existing.handle.is_closed() {
            Some(PooledSession { entry: existing })
        } else {
            None
        }
    }

    /// Connect using an ad-hoc profile (for example from Quick Connect) without requiring
    /// it to be pre-saved in `ServerRepository`.
    pub async fn connect_ephemeral(
        &self,
        server: &ServerProfile,
        credentials: &ResolvedCredentials,
        cancel: CancellationToken,
    ) -> DomainResult<PooledSession> {
        server.validate()?;
        let mut visited = HashSet::new();
        self.connect_and_cache(server, credentials, &mut visited, cancel)
            .await
    }

    async fn connect_and_cache(
        &self,
        server: &ServerProfile,
        credentials: &ResolvedCredentials,
        visited: &mut HashSet<ServerId>,
        cancel: CancellationToken,
    ) -> DomainResult<PooledSession> {
        let base_cancel = CancellationToken::new();
        let (handle, lifecycle, session_cancel) = self
            .open_transport(server, credentials, visited, cancel, base_cancel)
            .await?;
        let entry = self.build_entry(server, handle, lifecycle, session_cancel);
        self.sessions.write().await.insert(server.id, entry.clone());
        Ok(PooledSession { entry })
    }

    async fn lookup_cached_cf_jwt(
        &self,
        hostname: &str,
        jwt_ref: Option<&domain::model::SecretKeyRef>,
        jwt_expires_at_ms: Option<i64>,
    ) -> Option<SecretString> {
        let now_ms = current_epoch_ms();
        let key = hostname.trim().to_ascii_lowercase();
        if let Some((token, expiry)) = self.cf_jwt_cache.read().await.get(&key).cloned()
            && expiry > now_ms + JWT_EXPIRY_SAFETY_MARGIN_MS
        {
            return Some(token);
        }
        if let (Some(reference), Some(expiry)) = (jwt_ref, jwt_expires_at_ms)
            && expiry > now_ms + JWT_EXPIRY_SAFETY_MARGIN_MS
        {
            match self.deps.secrets.get(reference).await {
                Ok(token) => {
                    self.cf_jwt_cache
                        .write()
                        .await
                        .insert(key, (token.clone(), expiry));
                    return Some(token);
                }
                Err(err) => {
                    tracing::debug!(error = %err, "cached Cloudflare JWT lookup failed");
                }
            }
        }
        None
    }

    async fn store_cached_cf_jwt(
        &self,
        hostname: &str,
        jwt_ref: Option<&domain::model::SecretKeyRef>,
        token: SecretString,
        expires_at_ms: i64,
    ) {
        let key = hostname.trim().to_ascii_lowercase();
        self.cf_jwt_cache
            .write()
            .await
            .insert(key, (token.clone(), expires_at_ms));
        if let Some(reference) = jwt_ref
            && let Err(err) = self.deps.secrets.set(reference, token).await
        {
            tracing::debug!(error = %err, "failed to persist Cloudflare JWT to secret store");
        }
    }

    async fn evict_cached_cf_jwt(
        &self,
        hostname: &str,
        jwt_ref: Option<&domain::model::SecretKeyRef>,
    ) {
        let key = hostname.trim().to_ascii_lowercase();
        self.cf_jwt_cache.write().await.remove(&key);
        if let Some(reference) = jwt_ref
            && let Err(err) = self.deps.secrets.delete(reference).await
        {
            tracing::debug!(error = %err, "failed to delete evicted Cloudflare JWT");
        }
    }

    async fn open_transport(
        &self,
        server: &ServerProfile,
        credentials: &ResolvedCredentials,
        visited: &mut HashSet<ServerId>,
        connect_cancel: CancellationToken,
        base_cancel: CancellationToken,
    ) -> DomainResult<(
        Handle<SshClientHandler>,
        Arc<SessionLifecycle>,
        CancellationToken,
    )> {
        let checker = Arc::new(HostKeyChecker::new(
            server.host.clone(),
            server.port,
            self.deps.host_keys.clone(),
            self.deps.host_key_verifier.clone(),
            self.deps.trust_once.clone(),
        ));

        match &server.transport {
            TransportKind::DirectTcp => {
                let lifecycle = Arc::new(SessionLifecycle::new(base_cancel.clone()));
                let stream = connect_direct_tcp(
                    &server.host,
                    server.port,
                    self.deps.connect_timeout,
                    connect_cancel.clone(),
                )
                .await?;
                let handle = handshake_and_auth_with_lifecycle(
                    stream,
                    server,
                    credentials,
                    checker,
                    Some(lifecycle.clone()),
                    self.deps.handshake_timeout,
                    connect_cancel,
                )
                .await?;
                Ok((handle, lifecycle, base_cancel))
            }
            TransportKind::ProxyJump { jump_server_id } => {
                // Establish jump hop first so lifecycle cancels cleanly when bastion dies.
                let placeholder_lifecycle = Arc::new(SessionLifecycle::new(base_cancel.clone()));
                let request = proxy_jump::ProxyJumpRequest {
                    target: server,
                    jump_server_id: *jump_server_id,
                    credentials,
                    host_key_checker: checker,
                    lifecycle: Some(placeholder_lifecycle.clone()),
                    handshake_timeout: self.deps.handshake_timeout,
                    cancel: connect_cancel,
                };
                let (handle, parent_cancel) =
                    proxy_jump::connect_via_proxy_jump(self, request, visited).await?;
                let linked_cancel = parent_cancel.child_token();
                // Link bastion cancellation to this transport's lifecycle immediately.
                let linked_lifecycle = placeholder_lifecycle.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = parent_cancel.cancelled() => linked_lifecycle.mark_disconnected(),
                        _ = base_cancel.cancelled() => linked_lifecycle.mark_disconnected(),
                    }
                });
                Ok((handle, placeholder_lifecycle, linked_cancel))
            }
            TransportKind::CloudflareAccessWs { hostname, auth } => {
                let lifecycle = Arc::new(SessionLifecycle::new(base_cancel.clone()));
                let stream = match auth {
                    CloudflareAuthMode::ServiceToken {
                        client_id,
                        secret_ref,
                    } => {
                        let secret = self.deps.secrets.get(secret_ref).await?;
                        let headers = build_service_token_headers(client_id, &secret);
                        connect_cloudflare_ws(
                            hostname,
                            &headers,
                            self.deps.connect_timeout,
                            connect_cancel.clone(),
                        )
                        .await?
                    }
                    CloudflareAuthMode::InteractiveSso {
                        jwt_ref,
                        jwt_expires_at_ms,
                    } => {
                        let cached = self
                            .lookup_cached_cf_jwt(hostname, jwt_ref.as_ref(), *jwt_expires_at_ms)
                            .await;
                        let used_cached = cached.is_some();
                        let jwt = match cached {
                            Some(token) => token,
                            None => {
                                let bundle = self
                                    .run_interactive_sso(hostname, connect_cancel.clone())
                                    .await?;
                                self.store_cached_cf_jwt(
                                    hostname,
                                    jwt_ref.as_ref(),
                                    bundle.app_token.clone(),
                                    bundle.expires_at_ms,
                                )
                                .await;
                                bundle.app_token
                            }
                        };
                        let headers = build_jwt_headers(&jwt);
                        match connect_cloudflare_ws(
                            hostname,
                            &headers,
                            self.deps.connect_timeout,
                            connect_cancel.clone(),
                        )
                        .await
                        {
                            Ok(ws) => ws,
                            Err(DomainError::CloudflareAuthFailed(_)) if used_cached => {
                                // Cached JWT was rejected by Cloudflare Access; evict and re-auth once.
                                self.evict_cached_cf_jwt(hostname, jwt_ref.as_ref()).await;
                                let bundle = self
                                    .run_interactive_sso(hostname, connect_cancel.clone())
                                    .await?;
                                self.store_cached_cf_jwt(
                                    hostname,
                                    jwt_ref.as_ref(),
                                    bundle.app_token.clone(),
                                    bundle.expires_at_ms,
                                )
                                .await;
                                let retry_headers = build_jwt_headers(&bundle.app_token);
                                connect_cloudflare_ws(
                                    hostname,
                                    &retry_headers,
                                    self.deps.connect_timeout,
                                    connect_cancel.clone(),
                                )
                                .await?
                            }
                            Err(err) => return Err(err),
                        }
                    }
                };
                let handle = handshake_and_auth_with_lifecycle(
                    stream,
                    server,
                    credentials,
                    checker,
                    Some(lifecycle.clone()),
                    self.deps.handshake_timeout,
                    connect_cancel,
                )
                .await?;
                Ok((handle, lifecycle, base_cancel))
            }
        }
    }

    async fn run_interactive_sso(
        &self,
        hostname: &str,
        cancel: CancellationToken,
    ) -> DomainResult<crate::auth::cloudflare_sso::SsoTokenBundle> {
        let launcher = self.deps.url_launcher.as_deref().ok_or_else(|| {
            DomainError::CloudflareAuthFailed(
                "Interactive Browser SSO requires a configured browser launcher".into(),
            )
        })?;
        let sso_config = CloudflareSsoConfig::for_hostname(hostname);
        acquire_sso_token(&sso_config, launcher, cancel).await
    }

    fn build_entry(
        &self,
        server: &ServerProfile,
        handle: Handle<SshClientHandler>,
        lifecycle: Arc<SessionLifecycle>,
        cancel: CancellationToken,
    ) -> Arc<PooledSessionEntry> {
        let entry = Arc::new(PooledSessionEntry {
            server_id: server.id,
            handle,
            lifecycle: lifecycle.clone(),
            cancel: cancel.clone(),
            channel_timeout: self.deps.handshake_timeout,
        });

        let pool_map = self.sessions.clone();
        let monitor_entry = entry.clone();
        let server_id = server.id;

        // Rely on `russh`'s native keepalive + `Handler::disconnected` notification;
        // never duplicate ping loops that can mask dropped transports.
        tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {},
                _ = lifecycle.wait_disconnected() => {},
            }
            lifecycle.mark_disconnected();
            cancel.cancel();

            let mut map = pool_map.write().await;
            if let Some(current) = map.get(&server_id)
                && Arc::ptr_eq(current, &monitor_entry)
            {
                map.remove(&server_id);
            }
            drop(map);

            if !monitor_entry.handle.is_closed() {
                drop(
                    monitor_entry
                        .handle
                        .disconnect(Disconnect::ByApplication, "session closed", "en")
                        .await,
                );
            }
        });

        entry
    }

    /// Explicitly disconnect and evict a cached session, cascading to dependent channels.
    pub async fn disconnect(&self, server_id: ServerId) {
        let removed = self.sessions.write().await.remove(&server_id);
        if let Some(entry) = removed {
            entry.lifecycle.mark_disconnected();
            entry.cancel.cancel();
            if !entry.handle.is_closed() {
                drop(
                    entry
                        .handle
                        .disconnect(Disconnect::ByApplication, "closed by user", "en")
                        .await,
                );
            }
        }
    }

    /// Disconnect all pooled sessions gracefully.
    pub async fn shutdown(&self) {
        let entries: Vec<ServerId> = self.sessions.read().await.keys().copied().collect();
        for server_id in entries {
            self.disconnect(server_id).await;
        }
    }

    /// Return the number of currently cached live sessions.
    pub async fn active_count(&self) -> usize {
        self.sessions
            .read()
            .await
            .values()
            .filter(|entry| entry.lifecycle.is_alive() && !entry.handle.is_closed())
            .count()
    }
}
