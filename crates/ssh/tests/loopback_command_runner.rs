//! Layer 1 loopback tests for `PooledCommandRunner` over pooled SSH exec channels.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use domain::model::{
    AuthMethod, HostKeyDecision, HostKeyId, HostKeyPrompt, HostKeyRecord, Identity, IdentityId,
    SecretKeyRef, SecretKind, ServerId, ServerProfile, TransportKind,
};
use domain::traits::{
    BoxFuture, CancellationSignal, CommandRunner, HostKeyRepository, HostKeyVerifier,
    IdentityRepository, SecretStore, ServerRepository, SshSessionHandle,
};
use domain::{DomainError, DomainResult, SecretString};
use russh::ChannelId;
use russh::keys::PrivateKey;
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Server as _, Session};
use ssh::{PoolDependencies, PooledCommandRunner, SessionPool};
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct MemoryStores {
    servers: RwLock<HashMap<ServerId, ServerProfile>>,
    secrets: RwLock<HashMap<String, SecretString>>,
}

impl ServerRepository for MemoryStores {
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
    fn delete<'a>(&'a self, id: ServerId) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            self.servers.write().await.remove(&id);
            Ok(())
        })
    }
    fn compare_and_set_cloudflare_jwt<'a>(
        &'a self,
        _: ServerId,
        _: &'a TransportKind,
        _: Option<SecretKeyRef>,
        _: Option<i64>,
    ) -> BoxFuture<'a, DomainResult<bool>> {
        Box::pin(async { Ok(false) })
    }
}

impl IdentityRepository for MemoryStores {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<Identity>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn get<'a>(&'a self, _: IdentityId) -> BoxFuture<'a, DomainResult<Option<Identity>>> {
        Box::pin(async { Ok(None) })
    }
    fn save<'a>(&'a self, _: &'a Identity) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn delete<'a>(&'a self, _: IdentityId) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
}

impl SecretStore for MemoryStores {
    fn get<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<SecretString>> {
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
            Ok(())
        })
    }
    fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            self.secrets.write().await.remove(&key);
            Ok(())
        })
    }
    fn is_persistent(&self) -> bool {
        false
    }
}

impl HostKeyRepository for MemoryStores {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<HostKeyRecord>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn find_exact<'a>(
        &'a self,
        _: &'a str,
        _: u16,
        _: &'a str,
    ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn list_hashed_by_algorithm<'a>(
        &'a self,
        _: &'a str,
    ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn save_trusted<'a>(&'a self, _: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn replace_trusted_for_target<'a>(
        &'a self,
        _: &'a HostKeyRecord,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn save_revoked<'a>(&'a self, _: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn delete<'a>(&'a self, _: HostKeyId) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
}

struct TrustOnceVerifier;

impl HostKeyVerifier for TrustOnceVerifier {
    fn verify<'a>(&'a self, _: HostKeyPrompt) -> BoxFuture<'a, DomainResult<HostKeyDecision>> {
        Box::pin(async { Ok(HostKeyDecision::TrustOnce) })
    }
}

#[derive(Default)]
struct ExecMetrics {
    active: AtomicUsize,
    max_active: AtomicUsize,
    eof_channels: tokio::sync::Mutex<HashSet<ChannelId>>,
    eof_notify: tokio::sync::Notify,
}

#[derive(Clone)]
struct ExecServer {
    metrics: Arc<ExecMetrics>,
}

struct ExecHandler {
    metrics: Arc<ExecMetrics>,
}

impl server::Server for ExecServer {
    type Handler = ExecHandler;

    fn new_client(&mut self, _: Option<SocketAddr>) -> Self::Handler {
        ExecHandler {
            metrics: self.metrics.clone(),
        }
    }
}

impl server::Handler for ExecHandler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if user == "tester" && password == "lab-password" {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn channel_open_session(
        &mut self,
        _: russh::Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.metrics.eof_channels.lock().await.insert(channel);
        self.metrics.eof_notify.notify_waiters();
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let command = String::from_utf8_lossy(data).into_owned();
        let handle = session.handle();
        let metrics = self.metrics.clone();
        tokio::spawn(async move {
            match command.as_str() {
                "fast" | "slow" => {
                    let current = metrics.active.fetch_add(1, Ordering::AcqRel) + 1;
                    metrics.max_active.fetch_max(current, Ordering::AcqRel);
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    metrics.active.fetch_sub(1, Ordering::AcqRel);
                    let payload: &[u8] = if command == "fast" {
                        b"fast-ok\n"
                    } else {
                        b"slow-ok\n"
                    };
                    drop(handle.data(channel, payload.to_vec()).await);
                    if handle.exit_status_request(channel, 0).await.is_err() {
                        return;
                    }
                }
                "await_eof" => {
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                    loop {
                        let notified = metrics.eof_notify.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        if metrics.eof_channels.lock().await.contains(&channel) {
                            break;
                        }
                        if tokio::time::timeout_at(deadline, notified).await.is_err() {
                            if handle.exit_status_request(channel, 1).await.is_err() {
                                tracing::debug!("failed to send timeout exit status");
                            }
                            return;
                        }
                    }
                    drop(handle.data(channel, b"eof-ok\n".to_vec()).await);
                    if handle.exit_status_request(channel, 0).await.is_err() {
                        return;
                    }
                }
                "stderr_mix" => {
                    drop(handle.data(channel, b"out-1\n".to_vec()).await);
                    drop(handle.extended_data(channel, 1, b"err-1\n".to_vec()).await);
                    if handle.exit_status_request(channel, 2).await.is_err() {
                        return;
                    }
                }
                "big" | "flood" => {
                    let chunk = vec![b'x'; 32 * 1024];
                    let iterations = if command == "flood" { 10_000 } else { 40 };
                    for _ in 0..iterations {
                        if handle.data(channel, chunk.clone()).await.is_err() {
                            return;
                        }
                        if command == "flood" {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    }
                    if handle.exit_status_request(channel, 0).await.is_err() {
                        return;
                    }
                }
                "hang" => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    if handle.exit_status_request(channel, 0).await.is_err() {
                        return;
                    }
                }
                "disconnect_midstream" => {
                    drop(handle.data(channel, b"partial-".to_vec()).await);
                    drop(
                        handle
                            .disconnect(
                                russh::Disconnect::ByApplication,
                                "midstream disconnect".to_string(),
                                "en".to_string(),
                            )
                            .await,
                    );
                    return;
                }
                "disconnect" => {
                    drop(
                        handle
                            .disconnect(
                                russh::Disconnect::ByApplication,
                                "server initiated disconnect".to_string(),
                                "en".to_string(),
                            )
                            .await,
                    );
                    return;
                }
                _ => {
                    if handle.exit_status_request(channel, 1).await.is_err() {
                        return;
                    }
                }
            }
            if handle.eof(channel).await.is_err() {
                return;
            }
            if handle.close(channel).await.is_err() {
                tracing::debug!("command runner test channel closed before server close");
            }
        });
        Ok(())
    }
}

fn generate_ed25519_key() -> PrivateKey {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).expect("entropy");
    PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(
        &seed,
    ))
}

#[derive(Clone)]
struct TokenSignal(CancellationToken);

impl CancellationSignal for TokenSignal {
    fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
    fn cancelled(&self) -> BoxFuture<'_, ()> {
        let token = self.0.clone();
        Box::pin(async move { token.cancelled().await })
    }
}

#[tokio::test]
async fn pooled_command_runner_concurrent_truncation_cancel_timeout_and_disconnect() {
    let stores = Arc::new(MemoryStores::default());
    let secret_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&secret_ref, SecretString::new("lab-password"))
        .await
        .expect("store secret");
    let metrics = Arc::new(ExecMetrics::default());
    let cancel = CancellationToken::new();
    let host_key = generate_ed25519_key();
    let mut config = server::Config::default();
    config.keys = vec![host_key];
    config.inactivity_timeout = Some(Duration::from_secs(60));
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let task_cancel = cancel.clone();
    let mut server_impl = ExecServer {
        metrics: metrics.clone(),
    };
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = task_cancel.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, peer)) = accepted else { break };
                    let handler = server_impl.new_client(Some(peer));
                    let config = config.clone();
                    tokio::spawn(async move {
                        drop(server::run_stream(config, stream, handler).await);
                    });
                }
            }
        }
    });
    let profile = ServerProfile {
        id: ServerId::generate(),
        folder_id: None,
        name: "Runner".into(),
        host: "127.0.0.1".into(),
        port: addr.port(),
        username: Some("tester".into()),
        identity_id: None,
        auth_method: Some(AuthMethod::Password),
        secret_ref: Some(secret_ref.clone()),
        passphrase_ref: None,
        transport: TransportKind::DirectTcp,
        keepalive: Default::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    ServerRepository::save(stores.as_ref(), &profile)
        .await
        .expect("save profile");
    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        Arc::new(TrustOnceVerifier),
    ));
    let session = pool
        .acquire(profile.id, CancellationToken::new())
        .await
        .expect("acquire session");
    let runner = PooledCommandRunner::new(session.clone());
    let never = TokenSignal(CancellationToken::new());

    // (a) Immediate stdin EOF and two concurrent commands on one pooled session overlap.
    let eof_out = runner
        .run_command("await_eof", Duration::from_secs(5), 4096, &never)
        .await
        .expect("await_eof command");
    assert_eq!(eof_out.stdout, b"eof-ok\n");
    assert_eq!(eof_out.exit_code, Some(0));

    let stderr_out = runner
        .run_command("stderr_mix", Duration::from_secs(5), 4096, &never)
        .await
        .expect("stderr_mix command");
    assert_eq!(stderr_out.stdout, b"out-1\n");
    assert_eq!(stderr_out.stderr, b"err-1\n");
    assert_eq!(stderr_out.exit_code, Some(2));

    let (fast, slow) = tokio::join!(
        runner.run_command("fast", Duration::from_secs(5), 4096, &never),
        runner.run_command("slow", Duration::from_secs(5), 4096, &never),
    );
    let fast = fast.expect("fast command");
    let slow = slow.expect("slow command");
    assert_eq!(fast.stdout, b"fast-ok\n");
    assert_eq!(slow.stdout, b"slow-ok\n");
    assert_eq!(fast.exit_code, Some(0));
    assert!(
        metrics.max_active.load(Ordering::Acquire) >= 2,
        "concurrent commands must overlap"
    );

    // (b) Flooding output is capped, flagged truncated, and closes the exec channel immediately.
    let big = runner
        .run_command("big", Duration::from_secs(10), 4096, &never)
        .await
        .expect("big command");
    assert!(big.truncated);
    assert_eq!(big.stdout.len() + big.stderr.len(), 4096);

    let flood_started = tokio::time::Instant::now();
    let flood = runner
        .run_command("flood", Duration::from_secs(10), 4096, &never)
        .await
        .expect("unbounded flood returns truncated Ok promptly");
    assert!(flood.truncated);
    assert_eq!(flood.stdout.len() + flood.stderr.len(), 4096);
    assert!(
        flood_started.elapsed() < Duration::from_secs(2),
        "flood must close channel early without waiting for 10s timeout: {:?}",
        flood_started.elapsed()
    );

    // Dropping a cloned runner never closes the borrowed pooled SSH session.
    drop(PooledCommandRunner::new(session.clone()));
    assert!(session.is_alive());

    // (c1) Cancellation aborts promptly and leaves session usable.
    let token = CancellationToken::new();
    let signal = TokenSignal(token.clone());
    let runner_for_cancel = runner.clone();
    let cancelling = tokio::spawn(async move {
        runner_for_cancel
            .run_command("hang", Duration::from_secs(10), 4096, &signal)
            .await
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    token.cancel();
    let cancelled = tokio::time::timeout(Duration::from_secs(2), cancelling)
        .await
        .expect("cancel must return promptly")
        .expect("join cancelled command");
    assert!(matches!(cancelled, Err(DomainError::Cancelled)));
    assert!(runner.is_alive());
    let after_cancel = runner
        .run_command("fast", Duration::from_secs(5), 4096, &never)
        .await
        .expect("command after cancel");
    assert_eq!(after_cancel.stdout, b"fast-ok\n");

    // (c2) Timeout aborts promptly and leaves session usable.
    let timed_out = runner
        .run_command("hang", Duration::from_millis(120), 4096, &never)
        .await;
    assert!(matches!(timed_out, Err(DomainError::Timeout(_))));
    assert!(runner.is_alive());
    let after_timeout = runner
        .run_command("slow", Duration::from_secs(5), 4096, &never)
        .await
        .expect("command after timeout");
    assert_eq!(after_timeout.stdout, b"slow-ok\n");

    // (d) Mid-stream server-initiated disconnect surfaces as Transport, not empty/partial Ok.
    let disconnected = runner
        .run_command("disconnect_midstream", Duration::from_secs(5), 4096, &never)
        .await;
    assert!(
        matches!(disconnected, Err(DomainError::Transport(_))),
        "expected Transport, got {disconnected:?}"
    );

    pool.shutdown().await;
    cancel.cancel();
}
