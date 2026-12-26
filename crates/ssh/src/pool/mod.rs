//! Shared SSH connection pool with keepalive monitoring, cancellation cascading,
//! and safe borrower handles that never close the underlying transport on drop.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use domain::model::{CloudflareAuthMode, ServerId, ServerProfile, TransportKind};
use domain::traits::{
    BoxFuture, HostKeyRepository, HostKeyVerifier, IdentityRepository, SecretStore,
    ServerRepository, SshSessionHandle, TerminalResize, UrlLauncher,
};
use domain::{DomainError, DomainResult};
use russh::client::{Handle, Msg};
use russh::{Channel, ChannelMsg, Disconnect};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

use crate::auth::cloudflare_sso::{CloudflareSsoConfig, acquire_sso_token};
use crate::auth::host_key::{HostKeyChecker, TrustOnceCache};
use crate::auth::{ResolvedCredentials, resolve_credentials};
use crate::transport::cloudflare_ws::{
    build_jwt_headers, build_service_token_headers, connect_cloudflare_ws,
};
use crate::transport::{
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_HANDSHAKE_TIMEOUT, ToriiClientHandler, connect_direct_tcp,
    handshake_and_auth, proxy_jump,
};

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

impl ShellChannel {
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
    handle: Mutex<Handle<ToriiClientHandler>>,
    alive: Arc<AtomicBool>,
    cancel: CancellationToken,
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
        if !self.is_alive() {
            return Err(DomainError::Transport(
                "SSH session is no longer alive".into(),
            ));
        }
        let guard = self.entry.handle.lock().await;
        let channel = guard.channel_open_session().await.map_err(|err| {
            DomainError::Transport(format!("failed to open session channel: {err}"))
        })?;
        drop(guard);

        channel
            .request_pty(false, term_name, cols as u32, rows as u32, 0, 0, &[])
            .await
            .map_err(|err| DomainError::Transport(format!("failed to allocate PTY: {err}")))?;
        channel
            .request_shell(false)
            .await
            .map_err(|err| DomainError::Transport(format!("failed to start shell: {err}")))?;

        Ok(ShellChannel {
            channel,
            cancel: self.entry.cancel.child_token(),
        })
    }

    /// Open a `direct-tcpip` forwarding channel (used by `ProxyJump` and port forwarding).
    pub async fn open_direct_tcpip(&self, host: &str, port: u16) -> DomainResult<Channel<Msg>> {
        if !self.is_alive() {
            return Err(DomainError::Transport(
                "SSH bastion session is closed".into(),
            ));
        }
        let guard = self.entry.handle.lock().await;
        guard
            .channel_open_direct_tcpip(host, port as u32, "127.0.0.1", 0)
            .await
            .map_err(|err| {
                DomainError::Transport(format!(
                    "failed to open direct-tcpip channel to {host}:{port}: {err}"
                ))
            })
    }
}

impl SshSessionHandle for PooledSession {
    fn server_id(&self) -> ServerId {
        self.entry.server_id
    }

    fn is_alive(&self) -> bool {
        self.entry.alive.load(Ordering::Acquire) && !self.entry.cancel.is_cancelled()
    }
}

/// Shared connection pool caching at most one authenticated SSH transport per [`ServerId`].
#[derive(Clone)]
pub struct SessionPool {
    deps: PoolDependencies,
    sessions: Arc<RwLock<HashMap<ServerId, Arc<PooledSessionEntry>>>>,
}

impl SessionPool {
    pub fn new(deps: PoolDependencies) -> Self {
        Self {
            deps,
            sessions: Arc::new(RwLock::new(HashMap::new())),
        }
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
            if let Some(existing) = self.sessions.read().await.get(&server_id).cloned()
                && existing.alive.load(Ordering::Acquire)
                && !existing.cancel.is_cancelled()
            {
                return Ok(PooledSession { entry: existing });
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
        let (handle, parent_cancel) = self
            .open_transport(server, credentials, &mut visited, cancel)
            .await?;
        let entry = self.build_entry(server, handle, parent_cancel);
        self.sessions.write().await.insert(server.id, entry.clone());
        Ok(PooledSession { entry })
    }

    async fn connect_and_cache(
        &self,
        server: &ServerProfile,
        credentials: &ResolvedCredentials,
        visited: &mut HashSet<ServerId>,
        cancel: CancellationToken,
    ) -> DomainResult<PooledSession> {
        let (handle, parent_cancel) = self
            .open_transport(server, credentials, visited, cancel)
            .await?;
        let entry = self.build_entry(server, handle, parent_cancel);
        self.sessions.write().await.insert(server.id, entry.clone());
        Ok(PooledSession { entry })
    }

    async fn open_transport(
        &self,
        server: &ServerProfile,
        credentials: &ResolvedCredentials,
        visited: &mut HashSet<ServerId>,
        cancel: CancellationToken,
    ) -> DomainResult<(Handle<ToriiClientHandler>, Option<CancellationToken>)> {
        let checker = Arc::new(HostKeyChecker::new(
            server.host.clone(),
            server.port,
            self.deps.host_keys.clone(),
            self.deps.host_key_verifier.clone(),
            self.deps.trust_once.clone(),
        ));

        match &server.transport {
            TransportKind::DirectTcp => {
                let stream = connect_direct_tcp(
                    &server.host,
                    server.port,
                    self.deps.connect_timeout,
                    cancel.clone(),
                )
                .await?;
                let handle = handshake_and_auth(
                    stream,
                    server,
                    credentials,
                    checker,
                    self.deps.handshake_timeout,
                    cancel,
                )
                .await?;
                Ok((handle, None))
            }
            TransportKind::ProxyJump { jump_server_id } => {
                let request = proxy_jump::ProxyJumpRequest {
                    target: server,
                    jump_server_id: *jump_server_id,
                    credentials,
                    host_key_checker: checker,
                    handshake_timeout: self.deps.handshake_timeout,
                    cancel,
                };
                let (handle, parent_cancel) =
                    proxy_jump::connect_via_proxy_jump(self, request, visited).await?;
                Ok((handle, Some(parent_cancel)))
            }
            TransportKind::CloudflareAccessWs { hostname, auth } => {
                let headers = match auth {
                    CloudflareAuthMode::ServiceToken {
                        client_id,
                        secret_ref,
                    } => {
                        let secret = self.deps.secrets.get(secret_ref).await?;
                        build_service_token_headers(client_id, &secret)
                    }
                    CloudflareAuthMode::InteractiveSso {
                        jwt_ref,
                        jwt_expires_at_ms,
                    } => {
                        let now_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as i64;
                        let cached = match (jwt_ref, jwt_expires_at_ms) {
                            (Some(reference), Some(expiry)) if *expiry > now_ms + 30_000 => {
                                self.deps.secrets.get(reference).await.ok()
                            }
                            _ => None,
                        };
                        let jwt = match cached {
                            Some(token) => token,
                            None => {
                                let launcher = self.deps.url_launcher.as_deref().ok_or_else(|| {
                                    DomainError::CloudflareAuthFailed(
                                        "Interactive Browser SSO requires a configured browser launcher"
                                            .into(),
                                    )
                                })?;
                                let sso_config = CloudflareSsoConfig::for_hostname(hostname);
                                let bundle =
                                    acquire_sso_token(&sso_config, launcher, cancel.clone())
                                        .await?;
                                bundle.app_token
                            }
                        };
                        build_jwt_headers(&jwt)
                    }
                };
                let stream = connect_cloudflare_ws(
                    hostname,
                    &headers,
                    self.deps.connect_timeout,
                    cancel.clone(),
                )
                .await?;
                let handle = handshake_and_auth(
                    stream,
                    server,
                    credentials,
                    checker,
                    self.deps.handshake_timeout,
                    cancel,
                )
                .await?;
                Ok((handle, None))
            }
        }
    }

    fn build_entry(
        &self,
        server: &ServerProfile,
        handle: Handle<ToriiClientHandler>,
        parent_cancel: Option<CancellationToken>,
    ) -> Arc<PooledSessionEntry> {
        let cancel = match parent_cancel {
            Some(parent) => parent.child_token(),
            None => CancellationToken::new(),
        };
        let entry = Arc::new(PooledSessionEntry {
            server_id: server.id,
            handle: Mutex::new(handle),
            alive: Arc::new(AtomicBool::new(true)),
            cancel: cancel.clone(),
        });

        let pool_map = self.sessions.clone();
        let monitor_entry = entry.clone();
        let interval = Duration::from_secs(server.keepalive.interval_secs as u64);
        let max_missed = server.keepalive.max_missed_probes;
        let server_id = server.id;

        tokio::spawn(async move {
            let mut missed = 0u32;
            let mut ticker = tokio::time::interval(interval);
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        monitor_entry.alive.store(false, Ordering::Release);
                        pool_map.write().await.remove(&server_id);
                        break;
                    }
                    _ = ticker.tick() => {
                        let ping_result = {
                            let guard = monitor_entry.handle.lock().await;
                            tokio::time::timeout(Duration::from_secs(10), guard.send_ping()).await
                        };
                        match ping_result {
                            Ok(Ok(())) => {
                                missed = 0;
                            }
                            _ => {
                                missed = missed.saturating_add(1);
                                if missed >= max_missed {
                                    tracing::warn!(
                                        server_id = %server_id,
                                        missed,
                                        "evicting SSH session after missed keepalive replies"
                                    );
                                    monitor_entry.alive.store(false, Ordering::Release);
                                    cancel.cancel();
                                    pool_map.write().await.remove(&server_id);
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        });

        entry
    }

    /// Explicitly disconnect and evict a cached session, cascading to dependent channels.
    pub async fn disconnect(&self, server_id: ServerId) {
        let removed = self.sessions.write().await.remove(&server_id);
        if let Some(entry) = removed {
            entry.alive.store(false, Ordering::Release);
            entry.cancel.cancel();
            let guard = entry.handle.lock().await;
            drop(
                guard
                    .disconnect(Disconnect::ByApplication, "closed by user", "en")
                    .await,
            );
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
            .filter(|entry| entry.alive.load(Ordering::Acquire) && !entry.cancel.is_cancelled())
            .count()
    }
}
