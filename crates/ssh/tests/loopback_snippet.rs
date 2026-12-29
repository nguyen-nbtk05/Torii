//! Layer 1 loopback tests for concurrent batch snippet execution over SSH exec channels.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use domain::model::{
    AuthMethod, BatchExecutionStatus, HostKeyDecision, HostKeyId, HostKeyPrompt, HostKeyRecord,
    Identity, IdentityId, KeepalivePolicy, SecretKeyRef, SecretKind, ServerId, ServerProfile,
    TransportKind,
};
use domain::traits::{
    BoxFuture, HostKeyRepository, HostKeyVerifier, IdentityRepository, SecretStore,
    ServerRepository,
};
use domain::{DomainError, DomainResult, SecretString};
use russh::ChannelId;
use russh::keys::PrivateKey;
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Server as _, Session};
use ssh::snippet::{
    BatchSnippetEvent, BatchSnippetRunner, MAX_BATCH_OUTPUT_BYTES, SnippetOutputStream,
};
use ssh::{PoolDependencies, SessionPool};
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
                "concurrency" => {
                    let current = metrics.active.fetch_add(1, Ordering::AcqRel) + 1;
                    metrics.max_active.fetch_max(current, Ordering::AcqRel);
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    metrics.active.fetch_sub(1, Ordering::AcqRel);
                    drop(handle.data(channel, b"ok\n".to_vec()).await);
                    if handle.exit_status_request(channel, 0).await.is_err() {
                        return;
                    }
                }
                "big" => {
                    let chunk = vec![b'x'; 32 * 1024];
                    for _ in 0..40 {
                        if handle.data(channel, chunk.clone()).await.is_err() {
                            return;
                        }
                    }
                    drop(handle.extended_data(channel, 1, b"tail-err".to_vec()).await);
                    if handle.exit_status_request(channel, 0).await.is_err() {
                        return;
                    }
                }
                "fail" => {
                    drop(handle.extended_data(channel, 1, b"boom\n".to_vec()).await);
                    if handle.exit_status_request(channel, 42).await.is_err() {
                        return;
                    }
                }
                "slow" => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    if handle.exit_status_request(channel, 0).await.is_err() {
                        return;
                    }
                }
                "medium" => {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    drop(handle.data(channel, b"sibling-ok\n".to_vec()).await);
                    if handle.exit_status_request(channel, 0).await.is_err() {
                        return;
                    }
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
                tracing::debug!("snippet test channel closed before server close");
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

async fn spawn_exec_servers(
    count: usize,
) -> (
    Vec<ServerId>,
    Arc<MemoryStores>,
    SessionPool,
    Arc<ExecMetrics>,
    CancellationToken,
) {
    let stores = Arc::new(MemoryStores::default());
    let secret_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&secret_ref, SecretString::new("lab-password"))
        .await
        .unwrap();
    let metrics = Arc::new(ExecMetrics::default());
    let cancel = CancellationToken::new();
    let mut ids = Vec::with_capacity(count);
    for idx in 0..count {
        let host_key = generate_ed25519_key();
        let mut config = server::Config::default();
        config.keys = vec![host_key];
        config.inactivity_timeout = Some(Duration::from_secs(60));
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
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
            name: format!("Exec {idx}"),
            host: "127.0.0.1".into(),
            port: addr.port(),
            username: Some("tester".into()),
            identity_id: None,
            auth_method: Some(AuthMethod::Password),
            secret_ref: Some(secret_ref.clone()),
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        ServerRepository::save(stores.as_ref(), &profile)
            .await
            .unwrap();
        ids.push(profile.id);
    }
    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        Arc::new(TrustOnceVerifier),
    ));
    (ids, stores, pool, metrics, cancel)
}

#[tokio::test]
async fn batch_runner_enforces_concurrency_cap_truncation_exit_codes_timeout_and_cancel() {
    let (ids, _stores, pool, metrics, cancel) = spawn_exec_servers(6).await;

    // 1) Semaphore enforces max concurrency <= 2 across 6 servers.
    let runner = BatchSnippetRunner::new(pool.clone())
        .with_limits(2, Duration::from_secs(10))
        .unwrap();
    let mut run = runner.run("concurrency".into(), ids.clone()).unwrap();
    let mut finished = Vec::new();
    while let Some(event) = run.events.recv().await {
        if let BatchSnippetEvent::Finished(result) = event {
            finished.push(result);
        }
    }
    assert_eq!(finished.len(), 6);
    assert!(finished.iter().all(|res| {
        res.status == BatchExecutionStatus::Completed { exit_code: Some(0) }
            && res.stdout == b"ok\n"
    }));
    assert!(metrics.max_active.load(Ordering::Acquire) <= 2);

    // 2) > 1 MiB output sets truncated = true and keeps captured memory bounded.
    let mut big_run = runner.run("big".into(), vec![ids[0]]).unwrap();
    let mut big_result = None;
    while let Some(event) = big_run.events.recv().await {
        if let BatchSnippetEvent::Finished(result) = event {
            big_result = Some(result);
        }
    }
    let big_result = big_result.unwrap();
    assert_eq!(
        big_result.status,
        BatchExecutionStatus::Completed { exit_code: Some(0) }
    );
    assert!(big_result.truncated);
    assert_eq!(
        big_result.stdout.len() + big_result.stderr.len(),
        MAX_BATCH_OUTPUT_BYTES
    );

    // 3) Non-zero exit code and stderr capture.
    let mut fail_run = runner.run("fail".into(), vec![ids[0]]).unwrap();
    let mut saw_stderr = false;
    let mut fail_result = None;
    while let Some(event) = fail_run.events.recv().await {
        match event {
            BatchSnippetEvent::Output {
                stream: SnippetOutputStream::Stderr,
                bytes,
                ..
            } if bytes == b"boom\n" => saw_stderr = true,
            BatchSnippetEvent::Finished(result) => fail_result = Some(result),
            _ => {}
        }
    }
    assert!(saw_stderr);
    let fail_result = fail_result.unwrap();
    assert_eq!(
        fail_result.status,
        BatchExecutionStatus::Completed {
            exit_code: Some(42)
        }
    );
    assert_eq!(fail_result.stderr, b"boom\n");

    // 4) Per-server timeout yields TimedOut without hanging.
    let short_runner = BatchSnippetRunner::new(pool.clone())
        .with_limits(2, Duration::from_millis(250))
        .unwrap();
    let mut timeout_run = short_runner.run("slow".into(), vec![ids[0]]).unwrap();
    let mut timeout_result = None;
    while let Some(event) = timeout_run.events.recv().await {
        if let BatchSnippetEvent::Finished(result) = event {
            timeout_result = Some(result);
        }
    }
    assert_eq!(
        timeout_result.unwrap().status,
        BatchExecutionStatus::TimedOut
    );

    // 5a) Cancelling 1 server leaves its sibling to complete independently.
    let long_runner = BatchSnippetRunner::new(pool.clone())
        .with_limits(4, Duration::from_secs(10))
        .unwrap();
    let mut single_cancel_run = long_runner
        .run("medium".into(), vec![ids[0], ids[1]])
        .unwrap();
    single_cancel_run.control.cancel_server(ids[0]);
    let mut single_statuses = HashMap::new();
    while let Some(event) = single_cancel_run.events.recv().await {
        if let BatchSnippetEvent::Finished(result) = event {
            single_statuses.insert(result.server_id, result.status);
        }
    }
    assert_eq!(
        single_statuses.get(&ids[0]),
        Some(&BatchExecutionStatus::Cancelled)
    );
    assert_eq!(
        single_statuses.get(&ids[1]),
        Some(&BatchExecutionStatus::Completed { exit_code: Some(0) })
    );

    // 5b) Batch-wide cancel_all cancels every target in a separate run.
    let mut batch_cancel_run = long_runner
        .run("slow".into(), vec![ids[0], ids[1]])
        .unwrap();
    batch_cancel_run.control.cancel_all();
    let mut batch_statuses = HashMap::new();
    while let Some(event) = batch_cancel_run.events.recv().await {
        if let BatchSnippetEvent::Finished(result) = event {
            batch_statuses.insert(result.server_id, result.status);
        }
    }
    assert_eq!(
        batch_statuses.get(&ids[0]),
        Some(&BatchExecutionStatus::Cancelled)
    );
    assert_eq!(
        batch_statuses.get(&ids[1]),
        Some(&BatchExecutionStatus::Cancelled)
    );

    pool.shutdown().await;
    cancel.cancel();
}
