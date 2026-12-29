//! Shared SSH connection pool with keepalive monitoring, cancellation cascading,
//! and safe borrower handles that never close the underlying transport on drop.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use domain::model::{
    CloudflareAuthMode, SecretKeyRef, SecretKind, ServerId, ServerProfile, TransportKind,
};
use domain::traits::{
    BoxFuture, HostKeyRepository, HostKeyVerifier, IdentityRepository, SecretStore,
    ServerRepository, SshSessionHandle, TerminalResize, UrlLauncher,
};
use domain::{DomainError, DomainResult, SecretString};
use russh::client::{Handle, Msg};
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect};
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::auth::cloudflare_sso::{CloudflareSsoConfig, acquire_sso_token};
use crate::auth::host_key::{HostKeyChecker, TrustOnceCache};
use crate::auth::{ResolvedCredentials, resolve_credentials};
use crate::transport::cloudflare_ws::{
    build_jwt_headers, build_service_token_headers, connect_cloudflare_ws,
};
use crate::transport::{
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_HANDSHAKE_TIMEOUT, ForwardedRouteLease, SessionLifecycle,
    SshClientHandler, connect_direct_tcp, handshake_and_auth_with_lifecycle, proxy_jump,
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
                    Some(ChannelMsg::Failure) => {
                        tracing::warn!("remote SSH shell channel reported request failure");
                        continue;
                    }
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
                    Some(ChannelMsg::Failure) => {
                        tracing::warn!("remote SSH shell channel reported request failure");
                        continue;
                    }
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

async fn await_channel_reply(
    channel: &mut Channel<Msg>,
    deadline: Instant,
    session_cancel: &CancellationToken,
    caller_cancel: &CancellationToken,
    action: &str,
) -> DomainResult<()> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DomainError::Timeout(format!("{action} timed out")));
        }
        tokio::select! {
            _ = caller_cancel.cancelled() => return Err(DomainError::Cancelled),
            _ = session_cancel.cancelled() => {
                return Err(DomainError::Transport("SSH session closed".into()));
            }
            res = tokio::time::timeout(remaining, channel.wait()) => match res {
                Ok(Some(ChannelMsg::Success)) => return Ok(()),
                Ok(Some(ChannelMsg::Failure)) => {
                    return Err(DomainError::Transport(format!("{action} was rejected by server")));
                }
                Ok(Some(ChannelMsg::Close | ChannelMsg::Eof) | None) => {
                    return Err(DomainError::Transport(format!(
                        "SSH channel closed while waiting for {action}"
                    )));
                }
                Ok(Some(_)) => continue,
                Err(_) => return Err(DomainError::Timeout(format!("{action} timed out"))),
            }
        }
    }
}

impl PooledSession {
    /// Return the cancellation token tied to this session's lifetime.
    pub fn cancellation_token(&self) -> CancellationToken {
        self.entry.cancel.clone()
    }

    pub async fn wait_disconnected(&self) {
        self.entry.lifecycle.wait_disconnected().await;
    }

    pub(crate) fn register_forwarded_route(
        &self,
        address: &str,
        port: u16,
        cancel: CancellationToken,
    ) -> DomainResult<(
        ForwardedRouteLease,
        tokio::sync::mpsc::Receiver<Channel<Msg>>,
    )> {
        self.entry
            .lifecycle
            .register_forwarded_route(address, port, cancel)
    }

    /// Request a remote listener and return its actual bound port.
    /// Once dispatched, the reply is drained even on caller cancellation so a listener
    /// established concurrently with cancellation can be explicitly closed.
    pub async fn tcpip_forward(
        &self,
        address: &str,
        port: u16,
        cancel: CancellationToken,
    ) -> DomainResult<u16> {
        if cancel.is_cancelled() {
            return Err(DomainError::Cancelled);
        }
        if !self.is_alive() {
            return Err(DomainError::Transport("SSH session closed".into()));
        }
        let request = tokio::time::timeout(
            self.entry.channel_timeout,
            self.entry.handle.tcpip_forward(address, u32::from(port)),
        );
        tokio::pin!(request);
        let response = tokio::select! {
            _ = self.entry.cancel.cancelled() => return Err(DomainError::Transport("SSH session closed".into())),
            response = &mut request => response,
            _ = cancel.cancelled() => tokio::select! {
                _ = self.entry.cancel.cancelled() => return Err(DomainError::Cancelled),
                response = &mut request => response,
            },
        };
        match response {
            Ok(Ok(assigned)) => {
                let bound_port = if port == 0 {
                    u16::try_from(assigned)
                        .ok()
                        .filter(|value| *value != 0)
                        .ok_or_else(|| {
                            DomainError::Transport(
                                "server returned an invalid forwarded port".into(),
                            )
                        })?
                } else {
                    port
                };
                if cancel.is_cancelled() {
                    if let Err(error) = self
                        .cancel_tcpip_forward(address, bound_port, CancellationToken::new())
                        .await
                    {
                        tracing::warn!(%error, "failed to cancel remote listener after cancelled forwarding request");
                    }
                    return Err(DomainError::Cancelled);
                }
                Ok(bound_port)
            }
            Ok(Err(error)) if cancel.is_cancelled() => {
                tracing::debug!(%error, "remote forwarding request ended after cancellation");
                Err(DomainError::Cancelled)
            }
            Ok(Err(error)) => Err(DomainError::Transport(format!(
                "remote forwarding request failed: {error}"
            ))),
            Err(_) => {
                // The server may have processed the request without replying. For a fixed port
                // attempt cleanup even when the request itself did not finish in time.
                if port != 0
                    && let Err(error) = self
                        .cancel_tcpip_forward(address, port, CancellationToken::new())
                        .await
                {
                    tracing::warn!(%error, "failed to cancel timed-out remote forwarding request");
                }
                if cancel.is_cancelled() {
                    Err(DomainError::Cancelled)
                } else {
                    Err(DomainError::Timeout(
                        "remote forwarding request timed out".into(),
                    ))
                }
            }
        }
    }

    /// Cancel a remote listener without disconnecting the shared SSH session.
    pub async fn cancel_tcpip_forward(
        &self,
        address: &str,
        port: u16,
        cancel: CancellationToken,
    ) -> DomainResult<()> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(DomainError::Cancelled),
            _ = self.entry.cancel.cancelled() => Err(DomainError::Transport("SSH session closed".into())),
            result = tokio::time::timeout(self.entry.channel_timeout, self.entry.handle.cancel_tcpip_forward(address, u32::from(port))) => match result {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => Err(DomainError::Transport(format!("failed to cancel remote listener: {error}"))),
                Err(_) => Err(DomainError::Timeout("cancel remote forward timed out".into())),
            },
        }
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

        let deadline = Instant::now() + timeout;
        let mut channel = tokio::select! {
            _ = cancel.cancelled() => return Err(DomainError::Cancelled),
            _ = self.entry.cancel.cancelled() => {
                return Err(DomainError::Transport("SSH session closed".into()));
            }
            res = tokio::time::timeout(
                deadline.saturating_duration_since(Instant::now()),
                self.entry.handle.channel_open_session(),
            ) => match res {
                Ok(Ok(ch)) => ch,
                Ok(Err(err)) => {
                    return Err(DomainError::Transport(format!("failed to open session channel: {err}")));
                }
                Err(_) => return Err(DomainError::Timeout("opening SSH session channel timed out".into())),
            }
        };

        let pty_remaining = deadline.saturating_duration_since(Instant::now());
        tokio::select! {
            _ = cancel.cancelled() => {
                drop(channel.close().await);
                return Err(DomainError::Cancelled);
            }
            _ = self.entry.cancel.cancelled() => {
                return Err(DomainError::Transport("SSH session closed".into()));
            }
            res = tokio::time::timeout(
                pty_remaining,
                channel.request_pty(true, term_name, cols as u32, rows as u32, 0, 0, &[]),
            ) => match res {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    return Err(DomainError::Transport(format!("failed to allocate PTY: {err}")));
                }
                Err(_) => return Err(DomainError::Timeout("PTY allocation timed out".into())),
            }
        }
        await_channel_reply(
            &mut channel,
            deadline,
            &self.entry.cancel,
            &cancel,
            "PTY allocation",
        )
        .await?;

        let shell_remaining = deadline.saturating_duration_since(Instant::now());
        tokio::select! {
            _ = cancel.cancelled() => {
                drop(channel.close().await);
                return Err(DomainError::Cancelled);
            }
            _ = self.entry.cancel.cancelled() => {
                return Err(DomainError::Transport("SSH session closed".into()));
            }
            res = tokio::time::timeout(shell_remaining, channel.request_shell(true)) => match res {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    return Err(DomainError::Transport(format!("failed to start shell: {err}")));
                }
                Err(_) => return Err(DomainError::Timeout("starting remote shell timed out".into())),
            }
        }
        await_channel_reply(
            &mut channel,
            deadline,
            &self.entry.cancel,
            &cancel,
            "shell startup",
        )
        .await?;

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
        let deadline = Instant::now() + timeout;
        let mut channel = tokio::select! {
            _ = cancel.cancelled() => return Err(DomainError::Cancelled),
            _ = self.entry.cancel.cancelled() => {
                return Err(DomainError::Transport("SSH session closed".into()));
            }
            res = tokio::time::timeout(
                deadline.saturating_duration_since(Instant::now()),
                self.entry.handle.channel_open_session(),
            ) => match res {
                Ok(Ok(ch)) => ch,
                Ok(Err(err)) => {
                    return Err(DomainError::Transport(format!("failed to open exec channel: {err}")));
                }
                Err(_) => return Err(DomainError::Timeout("opening exec channel timed out".into())),
            }
        };
        let request = tokio::select! {
            _ = cancel.cancelled() => Err(DomainError::Cancelled),
            _ = self.entry.cancel.cancelled() => Err(DomainError::Transport("SSH session closed".into())),
            res = tokio::time::timeout(
                deadline.saturating_duration_since(Instant::now()),
                channel.exec(true, command),
            ) => match res {
                Ok(Ok(())) => Ok(()),
                Ok(Err(err)) => Err(DomainError::Transport(format!("failed to exec command: {err}"))),
                Err(_) => Err(DomainError::Timeout("remote exec request timed out".into())),
            }
        };
        let result = match request {
            Ok(()) => {
                await_channel_reply(
                    &mut channel,
                    deadline,
                    &self.entry.cancel,
                    &cancel,
                    "remote exec request",
                )
                .await
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => Ok(channel),
            Err(error) => {
                match tokio::time::timeout(Duration::from_secs(2), channel.close()).await {
                    Ok(Ok(())) => {}
                    Ok(Err(cleanup)) => tracing::debug!(%cleanup, "exec channel cleanup failed"),
                    Err(_) => tracing::debug!("exec channel cleanup timed out"),
                }
                Err(error)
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
        let deadline = Instant::now() + timeout;
        let mut channel = tokio::select! {
            _ = cancel.cancelled() => return Err(DomainError::Cancelled),
            _ = self.entry.cancel.cancelled() => {
                return Err(DomainError::Transport("SSH session closed".into()));
            }
            res = tokio::time::timeout(
                deadline.saturating_duration_since(Instant::now()),
                self.entry.handle.channel_open_session(),
            ) => match res {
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
                return Err(DomainError::Cancelled);
            }
            _ = self.entry.cancel.cancelled() => {
                return Err(DomainError::Transport("SSH session closed".into()));
            }
            res = tokio::time::timeout(
                deadline.saturating_duration_since(Instant::now()),
                channel.request_subsystem(true, subsystem),
            ) => match res {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    return Err(DomainError::Transport(format!("failed to request subsystem '{subsystem}': {err}")));
                }
                Err(_) => return Err(DomainError::Timeout(format!("subsystem '{subsystem}' request timed out"))),
            }
        }
        await_channel_reply(
            &mut channel,
            deadline,
            &self.entry.cancel,
            &cancel,
            &format!("subsystem '{subsystem}' request"),
        )
        .await?;
        Ok(channel)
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

    /// Open a `direct-tcpip` bidirectional stream implementing `AsyncRead + AsyncWrite + Unpin + Send + 'static`.
    pub async fn open_direct_tcpip_stream(
        &self,
        host: &str,
        port: u16,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> DomainResult<
        impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + Sync + 'static,
    > {
        self.open_direct_tcpip_with_cancel(host, port, timeout, cancel)
            .await
            .map(Channel::into_stream)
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
    shutting_down: Arc<AtomicBool>,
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
            shutting_down: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Prevent new or pending acquisitions from caching sessions after shutdown begins.
    pub fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
    }

    async fn acquire_dial_guard(
        &self,
        server_id: ServerId,
        cancel: &CancellationToken,
    ) -> DomainResult<OwnedMutexGuard<()>> {
        let lock = {
            let mut locks = self.dial_locks.lock().await;
            locks
                .entry(server_id)
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        tokio::select! {
            _ = cancel.cancelled() => Err(DomainError::Cancelled),
            guard = lock.lock_owned() => Ok(guard),
        }
    }

    async fn release_idle_dial_lock(&self, server_id: ServerId, guard: OwnedMutexGuard<()>) {
        drop(guard);
        let mut locks = self.dial_locks.lock().await;
        if let Some(entry) = locks.get(&server_id)
            && Arc::strong_count(entry) == 1
        {
            locks.remove(&server_id);
        }
    }

    /// Resolve a `ProxyJump` chain iteratively from target up to its root bastion,
    /// returning hops ordered `[root_bastion, ..., target]`. Rejects cycles before
    /// acquiring any per-server dial lock, preventing AB-BA deadlocks under concurrent calls.
    async fn resolve_proxy_chain(&self, target_id: ServerId) -> DomainResult<Vec<ServerProfile>> {
        let mut visited = HashSet::new();
        let mut chain = Vec::new();
        let mut current_id = target_id;
        loop {
            if !visited.insert(current_id) {
                return Err(DomainError::ProxyJumpCycle(format!(
                    "ProxyJump cycle detected involving server '{current_id}'"
                )));
            }
            let profile =
                self.deps.servers.get(current_id).await?.ok_or_else(|| {
                    DomainError::NotFound(format!("server {current_id} not found"))
                })?;
            profile.validate()?;
            let next_jump = match &profile.transport {
                TransportKind::ProxyJump { jump_server_id } => Some(*jump_server_id),
                TransportKind::DirectTcp | TransportKind::CloudflareAccessWs { .. } => None,
            };
            chain.push(profile);
            match next_jump {
                Some(jump_id) => current_id = jump_id,
                None => break,
            }
        }
        chain.reverse();
        Ok(chain)
    }

    /// Borrow an existing healthy session for `server_id`, or establish and cache one.
    pub async fn acquire(
        &self,
        server_id: ServerId,
        cancel: CancellationToken,
    ) -> DomainResult<PooledSession> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(DomainError::Cancelled);
        }
        if cancel.is_cancelled() {
            return Err(DomainError::Cancelled);
        }
        if let Some(existing) = self.live_cached_session(server_id).await {
            return Ok(existing);
        }

        // Pre-validate the full ProxyJump DAG without holding any dial lock, then acquire
        // hops strictly in topological bastion-to-target order so AB-BA deadlock cannot occur.
        let chain = self.resolve_proxy_chain(server_id).await?;
        let mut bastion_session: Option<PooledSession> = None;
        for hop in chain {
            if cancel.is_cancelled() {
                return Err(DomainError::Cancelled);
            }
            let guard = self.acquire_dial_guard(hop.id, &cancel).await?;
            let result = if let Some(existing) = self.live_cached_session(hop.id).await {
                Ok(existing)
            } else {
                let creds_result = resolve_credentials(
                    &hop,
                    self.deps.identities.as_ref(),
                    self.deps.secrets.as_ref(),
                )
                .await;
                match creds_result {
                    Ok(credentials) => {
                        self.connect_single_hop(
                            &hop,
                            &credentials,
                            bastion_session.as_ref(),
                            cancel.clone(),
                        )
                        .await
                    }
                    Err(err) => Err(err),
                }
            };
            self.release_idle_dial_lock(hop.id, guard).await;
            bastion_session = Some(result?);
        }

        bastion_session
            .ok_or_else(|| DomainError::NotFound(format!("server {server_id} not found")))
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
        if self.shutting_down.load(Ordering::Acquire) || cancel.is_cancelled() {
            return Err(DomainError::Cancelled);
        }
        server.validate()?;
        let bastion = match &server.transport {
            TransportKind::ProxyJump { jump_server_id } => {
                Some(self.acquire(*jump_server_id, cancel.clone()).await?)
            }
            TransportKind::DirectTcp | TransportKind::CloudflareAccessWs { .. } => None,
        };
        let guard = self.acquire_dial_guard(server.id, &cancel).await?;
        let result = self
            .connect_single_hop(server, credentials, bastion.as_ref(), cancel)
            .await;
        self.release_idle_dial_lock(server.id, guard).await;
        result
    }

    async fn connect_single_hop(
        &self,
        server: &ServerProfile,
        credentials: &ResolvedCredentials,
        bastion: Option<&PooledSession>,
        cancel: CancellationToken,
    ) -> DomainResult<PooledSession> {
        if self.shutting_down.load(Ordering::Acquire) || cancel.is_cancelled() {
            return Err(DomainError::Cancelled);
        }
        let base_cancel = CancellationToken::new();
        let (handle, lifecycle, session_cancel) = self
            .open_transport(server, credentials, bastion, cancel, base_cancel)
            .await?;
        if self.shutting_down.load(Ordering::Acquire) {
            lifecycle.mark_disconnected();
            session_cancel.cancel();
            if !handle.is_closed() {
                drop(
                    handle
                        .disconnect(Disconnect::ByApplication, "pool shutting down", "en")
                        .await,
                );
            }
            return Err(DomainError::Cancelled);
        }
        let entry = self.build_entry(server, handle, lifecycle, session_cancel);
        let displaced = self.sessions.write().await.insert(server.id, entry.clone());
        // Close again if shutdown raced right between the atomic check and map insertion.
        if self.shutting_down.load(Ordering::Acquire) {
            self.sessions.write().await.remove(&server.id);
            entry.lifecycle.mark_disconnected();
            entry.cancel.cancel();
            if !entry.handle.is_closed() {
                drop(
                    entry
                        .handle
                        .disconnect(Disconnect::ByApplication, "pool shutting down", "en")
                        .await,
                );
            }
            return Err(DomainError::Cancelled);
        }
        if let Some(old) = displaced
            && !Arc::ptr_eq(&old, &entry)
        {
            old.lifecycle.mark_disconnected();
            old.cancel.cancel();
            if !old.handle.is_closed() {
                tokio::spawn(async move {
                    drop(
                        old.handle
                            .disconnect(Disconnect::ByApplication, "replaced by new session", "en")
                            .await,
                    );
                });
            }
        }
        Ok(PooledSession { entry })
    }

    async fn lookup_cached_cf_jwt(
        &self,
        hostname: &str,
        jwt_ref: Option<&SecretKeyRef>,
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
        server_id: ServerId,
        hostname: &str,
        token: SecretString,
        expires_at_ms: i64,
    ) {
        let key = hostname.trim().to_ascii_lowercase();
        self.cf_jwt_cache
            .write()
            .await
            .insert(key, (token.clone(), expires_at_ms));
        // Ephemeral connections use only the memory cache. Resolve persisted metadata
        // before allocating a keyring entry so every new reference has a saved owner.
        let profile = match self.deps.servers.get(server_id).await {
            Ok(Some(profile)) => profile,
            Ok(None) => return,
            Err(err) => {
                tracing::debug!(error = %err, "failed to load server for Cloudflare JWT persistence");
                return;
            }
        };
        let TransportKind::CloudflareAccessWs {
            hostname: stored_hostname,
            auth: CloudflareAuthMode::InteractiveSso { jwt_ref, .. },
        } = &profile.transport
        else {
            return;
        };
        if !stored_hostname.trim().eq_ignore_ascii_case(hostname.trim()) {
            return;
        }
        // Write and atomically publish the new reference BEFORE deleting the old one so a
        // keyring or CAS failure never loses the previous credential.
        let previous = jwt_ref.clone();
        let reference = SecretKeyRef::generate(SecretKind::CloudflareJwt);
        if let Err(err) = self.deps.secrets.set(&reference, token).await {
            tracing::debug!(error = %err, "failed to persist Cloudflare JWT to secret store");
            return;
        }
        match self
            .deps
            .servers
            .compare_and_set_cloudflare_jwt(
                server_id,
                &profile.transport,
                Some(reference.clone()),
                Some(expires_at_ms),
            )
            .await
        {
            Ok(true) => {
                if let Some(old_ref) = previous {
                    self.delete_cached_jwt(&old_ref).await;
                }
            }
            Ok(false) => {
                tracing::debug!("Cloudflare profile changed during JWT refresh");
                self.delete_cached_jwt(&reference).await;
            }
            Err(err) => {
                tracing::debug!(error = %err, "failed to persist Cloudflare JWT metadata");
                self.delete_cached_jwt(&reference).await;
            }
        }
    }

    async fn delete_cached_jwt(&self, reference: &SecretKeyRef) -> bool {
        match self.deps.secrets.delete(reference).await {
            Ok(()) | Err(DomainError::SecretNotFound) => true,
            Err(err) => {
                tracing::debug!(error = %err, "failed to delete cached Cloudflare JWT");
                false
            }
        }
    }

    async fn evict_cached_cf_jwt(
        &self,
        server_id: ServerId,
        hostname: &str,
        existing_jwt_ref: Option<&SecretKeyRef>,
    ) {
        let key = hostname.trim().to_ascii_lowercase();
        self.cf_jwt_cache.write().await.remove(&key);
        let mut persisted_ref = None;
        match self.deps.servers.get(server_id).await {
            Ok(Some(profile)) => {
                if let TransportKind::CloudflareAccessWs {
                    hostname: stored_hostname,
                    auth: CloudflareAuthMode::InteractiveSso { jwt_ref, .. },
                } = &profile.transport
                    && stored_hostname.trim().eq_ignore_ascii_case(hostname.trim())
                {
                    persisted_ref = jwt_ref.clone();
                    // Retain the durable reference if keyring deletion fails, so cleanup can be retried.
                    if let Some(reference) = jwt_ref
                        && self.delete_cached_jwt(reference).await
                    {
                        match self
                            .deps
                            .servers
                            .compare_and_set_cloudflare_jwt(
                                server_id,
                                &profile.transport,
                                None,
                                None,
                            )
                            .await
                        {
                            Ok(true) => {}
                            Ok(false) => {
                                tracing::debug!("Cloudflare profile changed during JWT eviction")
                            }
                            Err(err) => {
                                tracing::debug!(error = %err, "failed to clear evicted Cloudflare JWT metadata")
                            }
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                tracing::debug!(error = %err, "failed to load server for Cloudflare JWT eviction");
            }
        }
        if let Some(reference) = existing_jwt_ref
            && persisted_ref.as_ref() != Some(reference)
        {
            self.delete_cached_jwt(reference).await;
        }
    }

    async fn open_transport(
        &self,
        server: &ServerProfile,
        credentials: &ResolvedCredentials,
        bastion: Option<&PooledSession>,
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
            TransportKind::ProxyJump { .. } => {
                let bastion = bastion.ok_or_else(|| {
                    DomainError::Transport("missing resolved bastion session for ProxyJump".into())
                })?;
                let lifecycle = Arc::new(SessionLifecycle::new(base_cancel.clone()));
                let handle = proxy_jump::connect_over_bastion(
                    bastion,
                    server,
                    credentials,
                    checker,
                    Some(lifecycle.clone()),
                    self.deps.connect_timeout,
                    self.deps.handshake_timeout,
                    connect_cancel,
                )
                .await?;
                let parent_cancel = bastion.cancellation_token();
                let linked_cancel = parent_cancel.child_token();
                let linked_lifecycle = lifecycle.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = parent_cancel.cancelled() => linked_lifecycle.mark_disconnected(),
                        _ = base_cancel.cancelled() => linked_lifecycle.mark_disconnected(),
                    }
                });
                Ok((handle, lifecycle, linked_cancel))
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
                                    server.id,
                                    hostname,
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
                                self.evict_cached_cf_jwt(server.id, hostname, jwt_ref.as_ref())
                                    .await;
                                let bundle = self
                                    .run_interactive_sso(hostname, connect_cancel.clone())
                                    .await?;
                                self.store_cached_cf_jwt(
                                    server.id,
                                    hostname,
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

    /// Disconnect all currently pooled sessions gracefully.
    /// Call [`Self::begin_shutdown`] first during process exit to prevent pending
    /// acquisitions from establishing new sessions.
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

#[cfg(test)]
mod tests {
    use domain::model::{
        HostKeyDecision, HostKeyId, HostKeyPrompt, HostKeyRecord, Identity, IdentityId,
        KeepalivePolicy,
    };

    use super::*;

    #[derive(Default)]
    struct MemoryPoolStores {
        servers: RwLock<HashMap<ServerId, ServerProfile>>,
        secrets: RwLock<HashMap<String, SecretString>>,
        fail_secret_delete: std::sync::atomic::AtomicBool,
        delete_server_on_secret_write: RwLock<Option<ServerId>>,
    }

    impl ServerRepository for MemoryPoolStores {
        fn list(&self) -> BoxFuture<'_, DomainResult<Vec<ServerProfile>>> {
            Box::pin(async move { Ok(self.servers.read().await.values().cloned().collect()) })
        }

        fn get<'a>(&'a self, id: ServerId) -> BoxFuture<'a, DomainResult<Option<ServerProfile>>> {
            Box::pin(async move { Ok(self.servers.read().await.get(&id).cloned()) })
        }

        fn save<'a>(&'a self, server: &'a ServerProfile) -> BoxFuture<'a, DomainResult<()>> {
            let server = server.clone();
            Box::pin(async move {
                self.servers.write().await.insert(server.id, server);
                Ok(())
            })
        }

        fn compare_and_set_cloudflare_jwt<'a>(
            &'a self,
            id: ServerId,
            expected: &'a TransportKind,
            jwt_ref: Option<SecretKeyRef>,
            jwt_expires_at_ms: Option<i64>,
        ) -> BoxFuture<'a, DomainResult<bool>> {
            Box::pin(async move {
                let updated = expected.with_cloudflare_jwt(jwt_ref, jwt_expires_at_ms)?;
                let mut servers = self.servers.write().await;
                let Some(server) = servers.get_mut(&id) else {
                    return Ok(false);
                };
                if server.transport != *expected {
                    return Ok(false);
                }
                server.transport = updated;
                Ok(true)
            })
        }

        fn delete<'a>(&'a self, id: ServerId) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async move {
                self.servers.write().await.remove(&id);
                Ok(())
            })
        }
    }

    impl IdentityRepository for MemoryPoolStores {
        fn list(&self) -> BoxFuture<'_, DomainResult<Vec<Identity>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn get<'a>(&'a self, _id: IdentityId) -> BoxFuture<'a, DomainResult<Option<Identity>>> {
            Box::pin(async { Ok(None) })
        }

        fn save<'a>(&'a self, _identity: &'a Identity) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async { Ok(()) })
        }

        fn delete<'a>(&'a self, _id: IdentityId) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    impl SecretStore for MemoryPoolStores {
        fn get<'a>(
            &'a self,
            reference: &'a SecretKeyRef,
        ) -> BoxFuture<'a, DomainResult<SecretString>> {
            let key = reference.as_key_string();
            Box::pin(async move {
                self.secrets
                    .read()
                    .await
                    .get(&key)
                    .cloned()
                    .ok_or(DomainError::SecretNotFound)
            })
        }

        fn set<'a>(
            &'a self,
            reference: &'a SecretKeyRef,
            value: SecretString,
        ) -> BoxFuture<'a, DomainResult<()>> {
            let key = reference.as_key_string();
            Box::pin(async move {
                self.secrets.write().await.insert(key, value);
                if let Some(id) = self.delete_server_on_secret_write.write().await.take() {
                    self.servers.write().await.remove(&id);
                }
                Ok(())
            })
        }

        fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
            let key = reference.as_key_string();
            Box::pin(async move {
                if self
                    .fail_secret_delete
                    .load(std::sync::atomic::Ordering::Relaxed)
                {
                    return Err(DomainError::KeyringUnavailable);
                }
                self.secrets.write().await.remove(&key);
                Ok(())
            })
        }

        fn is_persistent(&self) -> bool {
            true
        }
    }

    impl HostKeyRepository for MemoryPoolStores {
        fn list(&self) -> BoxFuture<'_, DomainResult<Vec<HostKeyRecord>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn find_exact<'a>(
            &'a self,
            _host: &'a str,
            _port: u16,
            _algorithm: &'a str,
        ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn list_hashed_by_algorithm<'a>(
            &'a self,
            _algorithm: &'a str,
        ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn save_trusted<'a>(
            &'a self,
            _record: &'a HostKeyRecord,
        ) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async { Ok(()) })
        }

        fn replace_trusted_for_target<'a>(
            &'a self,
            _record: &'a HostKeyRecord,
        ) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async { Ok(()) })
        }

        fn save_revoked<'a>(
            &'a self,
            _record: &'a HostKeyRecord,
        ) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async { Ok(()) })
        }

        fn delete<'a>(&'a self, _id: HostKeyId) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct RejectVerifier;

    impl HostKeyVerifier for RejectVerifier {
        fn verify<'a>(
            &'a self,
            _prompt: HostKeyPrompt,
        ) -> BoxFuture<'a, DomainResult<HostKeyDecision>> {
            Box::pin(async { Ok(HostKeyDecision::Reject) })
        }
    }

    fn make_pool(stores: &Arc<MemoryPoolStores>) -> SessionPool {
        SessionPool::new(PoolDependencies::new(
            stores.clone(),
            stores.clone(),
            stores.clone(),
            stores.clone(),
            Arc::new(RejectVerifier),
        ))
    }

    #[tokio::test]
    async fn cloudflare_jwt_persists_across_pool_restart_and_evicts_cleanly() {
        let stores = Arc::new(MemoryPoolStores::default());
        let server_id = ServerId::generate();
        let hostname = "ssh.example.test";
        let server = ServerProfile {
            id: server_id,
            folder_id: None,
            name: "CF SSO Server".into(),
            host: hostname.into(),
            port: 22,
            username: Some("tester".into()),
            identity_id: None,
            auth_method: Some(domain::model::AuthMethod::SshAgent),
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::CloudflareAccessWs {
                hostname: hostname.into(),
                auth: CloudflareAuthMode::InteractiveSso {
                    jwt_ref: None,
                    jwt_expires_at_ms: None,
                },
            },
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        ServerRepository::save(stores.as_ref(), &server)
            .await
            .expect("save server");

        let pool_initial = make_pool(&stores);
        let future_expiry = current_epoch_ms() + 600_000;
        pool_initial
            .store_cached_cf_jwt(
                server_id,
                hostname,
                SecretString::new("jwt-token-alpha"),
                future_expiry,
            )
            .await;

        let reloaded = ServerRepository::get(stores.as_ref(), server_id)
            .await
            .expect("get server")
            .expect("server exists");
        let (persisted_ref, persisted_expiry) = match &reloaded.transport {
            TransportKind::CloudflareAccessWs {
                auth:
                    CloudflareAuthMode::InteractiveSso {
                        jwt_ref: Some(reference),
                        jwt_expires_at_ms: Some(expiry),
                    },
                ..
            } => (reference.clone(), *expiry),
            other => panic!("expected persisted jwt_ref and expiry, got {other:?}"),
        };
        assert_eq!(persisted_expiry, future_expiry);
        assert_eq!(
            SecretStore::get(stores.as_ref(), &persisted_ref)
                .await
                .expect("secret persisted")
                .expose_secret(),
            "jwt-token-alpha"
        );

        // A brand-new pool simulates an application restart with empty in-memory cache.
        let pool_restarted = make_pool(&stores);
        let hit = pool_restarted
            .lookup_cached_cf_jwt(hostname, Some(&persisted_ref), Some(persisted_expiry))
            .await
            .expect("restart must reuse persisted JWT");
        assert_eq!(hit.expose_secret(), "jwt-token-alpha");

        // An expired timestamp must be ignored even if the secret still exists.
        let pool_expired = make_pool(&stores);
        let expired_hit = pool_expired
            .lookup_cached_cf_jwt(
                hostname,
                Some(&persisted_ref),
                Some(current_epoch_ms() - 10_000),
            )
            .await;
        assert!(expired_hit.is_none());

        // An unavailable keyring must retain a durable reference for retry.
        stores
            .fail_secret_delete
            .store(true, std::sync::atomic::Ordering::Relaxed);
        pool_restarted
            .evict_cached_cf_jwt(server_id, hostname, None)
            .await;
        assert_eq!(
            ServerRepository::get(stores.as_ref(), server_id)
                .await
                .unwrap()
                .unwrap()
                .transport,
            reloaded.transport
        );
        assert!(
            SecretStore::get(stores.as_ref(), &persisted_ref)
                .await
                .is_ok()
        );
        stores
            .fail_secret_delete
            .store(false, std::sync::atomic::Ordering::Relaxed);

        // Eviction clears RAM cache, SecretStore entry, and persisted server metadata.
        pool_restarted
            .evict_cached_cf_jwt(server_id, hostname, None)
            .await;
        assert!(
            pool_restarted
                .lookup_cached_cf_jwt(hostname, Some(&persisted_ref), Some(persisted_expiry))
                .await
                .is_none()
        );
        assert_eq!(
            SecretStore::get(stores.as_ref(), &persisted_ref)
                .await
                .err(),
            Some(DomainError::SecretNotFound)
        );
        let after_evict = ServerRepository::get(stores.as_ref(), server_id)
            .await
            .expect("get after evict")
            .expect("server exists");
        assert!(matches!(
            after_evict.transport,
            TransportKind::CloudflareAccessWs {
                auth: CloudflareAuthMode::InteractiveSso {
                    jwt_ref: None,
                    jwt_expires_at_ms: None,
                },
                ..
            }
        ));

        // The server can be removed while a new credential is being written to the keyring.
        *stores.delete_server_on_secret_write.write().await = Some(server_id);
        pool_restarted
            .store_cached_cf_jwt(
                server_id,
                hostname,
                SecretString::new("concurrent-fixture"),
                future_expiry,
            )
            .await;
        assert!(
            ServerRepository::get(stores.as_ref(), server_id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(stores.secrets.read().await.is_empty());
    }

    #[tokio::test]
    async fn ephemeral_cloudflare_jwt_stays_in_memory() {
        let stores = Arc::new(MemoryPoolStores::default());
        let pool = make_pool(&stores);
        let server_id = ServerId::generate();
        let hostname = "temporary.example.test";
        let expires_at_ms = current_epoch_ms() + 600_000;
        pool.store_cached_cf_jwt(
            server_id,
            hostname,
            SecretString::new("ephemeral-fixture"),
            expires_at_ms,
        )
        .await;
        assert!(stores.secrets.read().await.is_empty());
        assert_eq!(
            pool.lookup_cached_cf_jwt(hostname, None, None)
                .await
                .unwrap()
                .expose_secret(),
            "ephemeral-fixture"
        );
        pool.evict_cached_cf_jwt(server_id, hostname, None).await;
        assert!(
            pool.lookup_cached_cf_jwt(hostname, None, None)
                .await
                .is_none()
        );
        assert!(stores.secrets.read().await.is_empty());
    }

    #[tokio::test]
    async fn begin_shutdown_rejects_new_acquisitions() {
        let stores = Arc::new(MemoryPoolStores::default());
        let pool = make_pool(&stores);
        pool.begin_shutdown();
        assert_eq!(
            pool.acquire(ServerId::generate(), CancellationToken::new())
                .await
                .err(),
            Some(DomainError::Cancelled)
        );
    }
}
