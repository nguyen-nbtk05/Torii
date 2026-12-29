//! Layer 1 deterministic loopback SSH tests using an in-process `russh::server`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::model::{
    AuthMethod, HostKeyDecision, HostKeyId, HostKeyPrompt, HostKeyRecord, HostPatternKind,
    Identity, IdentityId, KeepalivePolicy, SecretKeyRef, SecretKind, ServerId, ServerProfile,
    TransportKind, TrustState,
};
use domain::traits::{
    BoxFuture, HostKeyRepository, HostKeyVerifier, IdentityRepository, SecretStore,
    ServerRepository, SshSessionHandle,
};
use domain::{DomainError, DomainResult, SecretString};
use russh::ChannelId;
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Server as _, Session, VerifiedPublicKey};
use ssh::{
    PoolDependencies, ResolvedAuth, ResolvedCredentials, SessionPool, ShellEvent,
    compute_sha256_fingerprint,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct MemoryStores {
    servers: RwLock<HashMap<ServerId, ServerProfile>>,
    identities: RwLock<HashMap<IdentityId, Identity>>,
    secrets: RwLock<HashMap<String, SecretString>>,
    host_keys: RwLock<Vec<HostKeyRecord>>,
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

impl IdentityRepository for MemoryStores {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<Identity>>> {
        Box::pin(async move { Ok(self.identities.read().await.values().cloned().collect()) })
    }

    fn get<'a>(&'a self, id: IdentityId) -> BoxFuture<'a, DomainResult<Option<Identity>>> {
        Box::pin(async move { Ok(self.identities.read().await.get(&id).cloned()) })
    }

    fn save<'a>(&'a self, identity: &'a Identity) -> BoxFuture<'a, DomainResult<()>> {
        let identity = identity.clone();
        Box::pin(async move {
            self.identities.write().await.insert(identity.id, identity);
            Ok(())
        })
    }

    fn delete<'a>(&'a self, id: IdentityId) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            self.identities.write().await.remove(&id);
            Ok(())
        })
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
        Box::pin(async move { Ok(self.host_keys.read().await.clone()) })
    }

    fn find_exact<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        algorithm: &'a str,
    ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>> {
        let host = host.to_ascii_lowercase();
        let algorithm = algorithm.to_string();
        Box::pin(async move {
            Ok(self
                .host_keys
                .read()
                .await
                .iter()
                .filter(|record| {
                    record.host_pattern_kind == HostPatternKind::Exact
                        && record.host == host
                        && record.port == port
                        && record.algorithm == algorithm
                })
                .cloned()
                .collect())
        })
    }

    fn list_hashed_by_algorithm<'a>(
        &'a self,
        algorithm: &'a str,
    ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>> {
        let algorithm = algorithm.to_string();
        Box::pin(async move {
            Ok(self
                .host_keys
                .read()
                .await
                .iter()
                .filter(|record| {
                    record.host_pattern_kind == HostPatternKind::HashedHmac
                        && record.algorithm == algorithm
                })
                .cloned()
                .collect())
        })
    }

    fn save_trusted<'a>(&'a self, record: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>> {
        let record = record.clone();
        Box::pin(async move {
            self.host_keys.write().await.push(record);
            Ok(())
        })
    }

    fn replace_trusted_for_target<'a>(
        &'a self,
        record: &'a HostKeyRecord,
    ) -> BoxFuture<'a, DomainResult<()>> {
        let record = record.clone();
        Box::pin(async move {
            let canonical = domain::model::canonical_openssh_host(&record.host, record.port);
            let mut guard = self.host_keys.write().await;
            guard.retain(|existing| {
                if existing.trust_state != TrustState::Trusted
                    || existing.algorithm != record.algorithm
                {
                    return true;
                }
                match existing.host_pattern_kind {
                    HostPatternKind::Exact => {
                        !(existing.host == record.host && existing.port == record.port)
                    }
                    HostPatternKind::HashedHmac => {
                        !ssh::matches_hashed_host(&existing.host, &canonical).unwrap_or(false)
                    }
                }
            });
            guard.push(record);
            Ok(())
        })
    }

    fn save_revoked<'a>(&'a self, record: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>> {
        let record = record.clone();
        Box::pin(async move {
            self.host_keys.write().await.push(record);
            Ok(())
        })
    }

    fn delete<'a>(&'a self, id: HostKeyId) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            self.host_keys
                .write()
                .await
                .retain(|record| record.id != id);
            Ok(())
        })
    }
}

struct RecordingVerifier {
    decision: Mutex<HostKeyDecision>,
    prompts: Mutex<Vec<HostKeyPrompt>>,
}

impl RecordingVerifier {
    fn new(decision: HostKeyDecision) -> Arc<Self> {
        Arc::new(Self {
            decision: Mutex::new(decision),
            prompts: Mutex::new(Vec::new()),
        })
    }

    fn set_decision(&self, decision: HostKeyDecision) {
        if let Ok(mut guard) = self.decision.lock() {
            *guard = decision;
        }
    }

    fn prompt_count(&self) -> usize {
        self.prompts.lock().map(|list| list.len()).unwrap_or(0)
    }
}

impl HostKeyVerifier for RecordingVerifier {
    fn verify<'a>(&'a self, prompt: HostKeyPrompt) -> BoxFuture<'a, DomainResult<HostKeyDecision>> {
        let decision = self
            .decision
            .lock()
            .map(|guard| *guard)
            .unwrap_or(HostKeyDecision::Reject);
        if let Ok(mut guard) = self.prompts.lock() {
            guard.push(prompt);
        }
        Box::pin(async move { Ok(decision) })
    }
}

#[derive(Clone)]
struct MockServer {
    allowed_user: String,
    allowed_password: String,
    allowed_public_keys: Vec<PublicKey>,
    last_resize: Arc<Mutex<Option<(u32, u32)>>>,
    auth_attempts: Arc<Mutex<usize>>,
    allow_forwarding: bool,
}

struct MockServerHandler {
    state: MockServer,
    shell_channels: std::collections::HashSet<ChannelId>,
}

impl server::Server for MockServer {
    type Handler = MockServerHandler;

    fn new_client(&mut self, _peer_addr: Option<SocketAddr>) -> Self::Handler {
        MockServerHandler {
            state: self.clone(),
            shell_channels: std::collections::HashSet::new(),
        }
    }
}

impl server::Handler for MockServerHandler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if let Ok(mut guard) = self.state.auth_attempts.lock() {
            *guard += 1;
        }
        if user == self.state.allowed_user && password == self.state.allowed_password {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        if let Ok(mut guard) = self.state.auth_attempts.lock() {
            *guard += 1;
        }
        if user == self.state.allowed_user
            && self
                .state
                .allowed_public_keys
                .iter()
                .any(|expected| key.public_key.key_data() == expected.key_data())
        {
            return Ok(Auth::Accept);
        }
        Ok(Auth::reject())
    }

    async fn channel_open_session(
        &mut self,
        channel: russh::Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.shell_channels.insert(channel.id());
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: russh::Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if !self.state.allow_forwarding {
            return Ok(());
        }
        let target = format!("{host_to_connect}:{port_to_connect}");
        let Ok(mut upstream) = TcpStream::connect(&target).await else {
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            let mut client_stream = channel.into_stream();
            drop(tokio::io::copy_bidirectional(&mut client_stream, &mut upstream).await);
        });
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Ok(mut guard) = self.state.last_resize.lock() {
            *guard = Some((col_width, row_height));
        }
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Ok(mut guard) = self.state.last_resize.lock() {
            *guard = Some((col_width, row_height));
        }
        session.channel_success(channel)
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if data == b"__DISCONNECT__" {
            session.disconnect(
                russh::Disconnect::ByApplication,
                "server initiated disconnect",
                "en",
            )?;
            return Ok(());
        }
        if self.shell_channels.contains(&channel) {
            session.data(channel, data.to_vec())?;
        }
        Ok(())
    }
}

fn generate_ed25519_key() -> PrivateKey {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).expect("os entropy");
    let keypair = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed);
    PrivateKey::from(keypair)
}

async fn spawn_mock_server_with_keys(
    host_key: PrivateKey,
    allowed_public_keys: Vec<PublicKey>,
    allow_forwarding: bool,
) -> (
    SocketAddr,
    Arc<Mutex<Option<(u32, u32)>>>,
    Arc<Mutex<usize>>,
    CancellationToken,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let last_resize = Arc::new(Mutex::new(None));
    let auth_attempts = Arc::new(Mutex::new(0));
    let cancel = CancellationToken::new();

    let mut config = server::Config::default();
    config.keys = vec![host_key];
    config.inactivity_timeout = Some(Duration::from_secs(60));
    let config = Arc::new(config);
    let mut mock_server = MockServer {
        allowed_user: "tester".into(),
        allowed_password: "lab-password".into(),
        allowed_public_keys,
        last_resize: last_resize.clone(),
        auth_attempts: auth_attempts.clone(),
        allow_forwarding,
    };

    let task_cancel = cancel.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = task_cancel.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, peer_addr)) = accepted else {
                        break;
                    };
                    let handler = mock_server.new_client(Some(peer_addr));
                    let session_config = config.clone();
                    tokio::spawn(async move {
                        drop(server::run_stream(session_config, stream, handler).await);
                    });
                }
            }
        }
    });

    (addr, last_resize, auth_attempts, cancel)
}

async fn spawn_mock_server_with_metrics(
    host_key: PrivateKey,
    allowed_public_key: Option<PublicKey>,
    allow_forwarding: bool,
) -> (
    SocketAddr,
    Arc<Mutex<Option<(u32, u32)>>>,
    Arc<Mutex<usize>>,
    CancellationToken,
) {
    spawn_mock_server_with_keys(
        host_key,
        allowed_public_key.into_iter().collect(),
        allow_forwarding,
    )
    .await
}

async fn spawn_mock_server(
    host_key: PrivateKey,
    allowed_public_key: Option<PublicKey>,
    allow_forwarding: bool,
) -> (
    SocketAddr,
    Arc<Mutex<Option<(u32, u32)>>>,
    CancellationToken,
) {
    let (addr, last_resize, _auth_attempts, cancel) =
        spawn_mock_server_with_metrics(host_key, allowed_public_key, allow_forwarding).await;
    (addr, last_resize, cancel)
}

fn make_password_server(
    host: &str,
    port: u16,
    secret_ref: SecretKeyRef,
    transport: TransportKind,
) -> ServerProfile {
    ServerProfile {
        id: ServerId::generate(),
        folder_id: None,
        name: "Loopback".into(),
        host: host.into(),
        port,
        username: Some("tester".into()),
        identity_id: None,
        auth_method: Some(AuthMethod::Password),
        secret_ref: Some(secret_ref),
        passphrase_ref: None,
        transport,
        keepalive: KeepalivePolicy::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

#[tokio::test]
async fn password_key_auth_shell_echo_resize_and_pool_multiplexing() {
    let host_key = generate_ed25519_key();
    let client_key = generate_ed25519_key();
    let (addr, last_resize, server_cancel) =
        spawn_mock_server(host_key, Some(client_key.public_key().clone()), false).await;

    let stores = Arc::new(MemoryStores::default());
    let password_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&password_ref, SecretString::new("lab-password"))
        .await
        .expect("store password");

    let server = make_password_server(
        "127.0.0.1",
        addr.port(),
        password_ref,
        TransportKind::DirectTcp,
    );
    ServerRepository::save(stores.as_ref(), &server)
        .await
        .expect("save server");

    let verifier = RecordingVerifier::new(HostKeyDecision::TrustAndSave);
    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        verifier.clone(),
    ));

    let session_primary = pool
        .acquire(server.id, CancellationToken::new())
        .await
        .expect("acquire primary");
    let session_secondary = pool
        .acquire(server.id, CancellationToken::new())
        .await
        .expect("acquire secondary");
    assert_eq!(pool.active_count().await, 1);
    assert_eq!(verifier.prompt_count(), 1); // Saved key reused without reprompt.

    let mut shell_primary = session_primary
        .open_shell(80, 24, "xterm-256color")
        .await
        .expect("open primary shell");
    let mut shell_secondary = session_secondary
        .open_shell(100, 30, "xterm-256color")
        .await
        .expect("open secondary shell");

    shell_primary
        .write_input(b"hello torii")
        .await
        .expect("write input");
    assert_eq!(
        shell_primary.read_event().await,
        Some(ShellEvent::Data(b"hello torii".to_vec()))
    );

    shell_primary.resize_pty(132, 42).await.expect("resize pty");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(*last_resize.lock().expect("lock"), Some((132, 42)));

    // Closing one shell channel must leave the shared transport alive for siblings.
    shell_primary.close().await.expect("close primary shell");
    assert!(session_secondary.is_alive());
    shell_secondary
        .write_input(b"still alive")
        .await
        .expect("write secondary");
    assert_eq!(
        shell_secondary.read_event().await,
        Some(ShellEvent::Data(b"still alive".to_vec()))
    );

    // Public-key auth using Ed25519 PEM.
    let pem = client_key
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .expect("encode pem")
        .to_string();
    let key_creds = ResolvedCredentials {
        username: "tester".into(),
        auth: ResolvedAuth::PrivateKey {
            pem: SecretString::new(pem),
            passphrase: None,
        },
    };
    let key_server = ServerProfile {
        id: ServerId::generate(),
        ..server.clone()
    };
    let key_session = pool
        .connect_ephemeral(&key_server, &key_creds, CancellationToken::new())
        .await
        .expect("ed25519 key auth");
    assert!(key_session.is_alive());

    // Wrong password must fail with AuthFailed.
    let bad_creds = ResolvedCredentials {
        username: "tester".into(),
        auth: ResolvedAuth::Password(SecretString::new("wrong-password")),
    };
    let bad_server = ServerProfile {
        id: ServerId::generate(),
        ..server
    };
    let auth_err = pool
        .connect_ephemeral(&bad_server, &bad_creds, CancellationToken::new())
        .await
        .err()
        .expect("wrong password must fail");
    assert!(matches!(auth_err, DomainError::AuthFailed(_)));

    pool.shutdown().await;
    server_cancel.cancel();
}

#[tokio::test]
async fn host_key_policies_unknown_mismatch_replace_and_revoked() {
    let initial_key = generate_ed25519_key();
    let rotated_key = generate_ed25519_key();
    let (addr_initial, _resize_initial, auth_attempts_initial, cancel_initial) =
        spawn_mock_server_with_metrics(initial_key.clone(), None, false).await;

    let stores = Arc::new(MemoryStores::default());
    let password_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&password_ref, SecretString::new("lab-password"))
        .await
        .expect("set password");
    let server = make_password_server(
        "127.0.0.1",
        addr_initial.port(),
        password_ref.clone(),
        TransportKind::DirectTcp,
    );
    ServerRepository::save(stores.as_ref(), &server)
        .await
        .expect("save server");

    // Reject unknown host key.
    let verifier = RecordingVerifier::new(HostKeyDecision::Reject);
    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        verifier.clone(),
    ));
    let rejected = pool
        .acquire(server.id, CancellationToken::new())
        .await
        .err()
        .expect("reject unknown");
    assert_eq!(rejected, DomainError::HostKeyRejected);
    assert_eq!(
        *auth_attempts_initial.lock().expect("auth counter"),
        0,
        "client must never attempt auth when host key is rejected"
    );

    // TrustOnce caches in memory for this run only (DB stays empty).
    verifier.set_decision(HostKeyDecision::TrustOnce);
    pool.acquire(server.id, CancellationToken::new())
        .await
        .expect("trust once");
    assert!(ServerRepository::list(stores.as_ref()).await.is_ok());
    assert!(
        HostKeyRepository::list(stores.as_ref())
            .await
            .expect("keys")
            .is_empty()
    );

    // Save trusted key explicitly, then simulate rotated key mismatch.
    let blob = initial_key.public_key().to_bytes().expect("blob");
    HostKeyRepository::save_trusted(
        stores.as_ref(),
        &HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: "127.0.0.1".into(),
            port: addr_initial.port(),
            algorithm: initial_key.public_key().algorithm().as_str().to_string(),
            public_key_blob: blob.clone(),
            fingerprint_sha256: compute_sha256_fingerprint(&blob),
            trust_state: TrustState::Trusted,
            first_seen_ms: 0,
            last_seen_ms: 0,
        },
    )
    .await
    .expect("save trusted");

    // Point a new server record on the same port? Spawn rotated server and seed old key for its port.
    let (addr_rotated, _resize_rotated, cancel_rotated) =
        spawn_mock_server(rotated_key.clone(), None, false).await;
    let rotated_server = make_password_server(
        "127.0.0.1",
        addr_rotated.port(),
        password_ref.clone(),
        TransportKind::DirectTcp,
    );
    ServerRepository::save(stores.as_ref(), &rotated_server)
        .await
        .expect("save rotated");
    HostKeyRepository::save_trusted(
        stores.as_ref(),
        &HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: "127.0.0.1".into(),
            port: addr_rotated.port(),
            algorithm: initial_key.public_key().algorithm().as_str().to_string(),
            public_key_blob: blob.clone(),
            fingerprint_sha256: compute_sha256_fingerprint(&blob),
            trust_state: TrustState::Trusted,
            first_seen_ms: 0,
            last_seen_ms: 0,
        },
    )
    .await
    .expect("seed old key");

    verifier.set_decision(HostKeyDecision::TrustAndSave); // Must not bypass mismatch!
    let mismatch_err = pool
        .acquire(rotated_server.id, CancellationToken::new())
        .await
        .err()
        .expect("mismatch must block");
    assert!(matches!(mismatch_err, DomainError::HostKeyMismatch { .. }));

    verifier.set_decision(HostKeyDecision::ReplaceStored);
    pool.acquire(rotated_server.id, CancellationToken::new())
        .await
        .expect("replace stored succeeds");

    // Revoked key is rejected unconditionally without invoking verifier.
    let (addr_revoked, _resize_revoked, cancel_revoked) =
        spawn_mock_server(rotated_key.clone(), None, false).await;
    let revoked_server = make_password_server(
        "127.0.0.1",
        addr_revoked.port(),
        password_ref,
        TransportKind::DirectTcp,
    );
    ServerRepository::save(stores.as_ref(), &revoked_server)
        .await
        .expect("save revoked");
    let rotated_blob = rotated_key.public_key().to_bytes().expect("rotated blob");
    HostKeyRepository::save_revoked(
        stores.as_ref(),
        &HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: "127.0.0.1".into(),
            port: addr_revoked.port(),
            algorithm: rotated_key.public_key().algorithm().as_str().to_string(),
            public_key_blob: rotated_blob.clone(),
            fingerprint_sha256: compute_sha256_fingerprint(&rotated_blob),
            trust_state: TrustState::Revoked,
            first_seen_ms: 0,
            last_seen_ms: 0,
        },
    )
    .await
    .expect("seed revoked key");

    let prompts_before = verifier.prompt_count();
    let revoked_err = pool
        .acquire(revoked_server.id, CancellationToken::new())
        .await
        .err()
        .expect("revoked must block");
    assert_eq!(revoked_err, DomainError::HostKeyRevoked);
    assert_eq!(verifier.prompt_count(), prompts_before);

    pool.shutdown().await;
    cancel_initial.cancel();
    cancel_rotated.cancel();
    cancel_revoked.cancel();
}

#[tokio::test]
async fn proxy_jump_forwards_detects_cycles_and_cascades_teardown() {
    let bastion_key = generate_ed25519_key();
    let target_key = generate_ed25519_key();
    let (bastion_addr, _bastion_resize, bastion_cancel) =
        spawn_mock_server(bastion_key, None, true).await;
    let (target_addr, _target_resize, target_cancel) =
        spawn_mock_server(target_key, None, false).await;

    let stores = Arc::new(MemoryStores::default());
    let password_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&password_ref, SecretString::new("lab-password"))
        .await
        .expect("store password");

    let bastion = make_password_server(
        "127.0.0.1",
        bastion_addr.port(),
        password_ref.clone(),
        TransportKind::DirectTcp,
    );
    let target = make_password_server(
        "127.0.0.1",
        target_addr.port(),
        password_ref.clone(),
        TransportKind::ProxyJump {
            jump_server_id: bastion.id,
        },
    );
    ServerRepository::save(stores.as_ref(), &bastion)
        .await
        .expect("save bastion");
    ServerRepository::save(stores.as_ref(), &target)
        .await
        .expect("save target");

    let verifier = RecordingVerifier::new(HostKeyDecision::TrustAndSave);
    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        verifier,
    ));

    let target_session = pool
        .acquire(target.id, CancellationToken::new())
        .await
        .expect("connect via ProxyJump");
    let mut shell = target_session
        .open_shell(80, 24, "xterm-256color")
        .await
        .expect("open jumped shell");
    shell
        .write_input(b"via bastion")
        .await
        .expect("write jumped");
    assert_eq!(
        shell.read_event().await,
        Some(ShellEvent::Data(b"via bastion".to_vec()))
    );

    // Disconnecting the bastion must cascade cancellation to the jumped child session.
    pool.disconnect(bastion.id).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!target_session.is_alive());

    // Mutual two-hop ProxyJump cycle must be rejected cleanly.
    let cycle_alpha_id = ServerId::generate();
    let cycle_beta_id = ServerId::generate();
    let mut cycle_alpha = make_password_server(
        "127.0.0.1",
        bastion_addr.port(),
        password_ref.clone(),
        TransportKind::ProxyJump {
            jump_server_id: cycle_beta_id,
        },
    );
    cycle_alpha.id = cycle_alpha_id;
    let mut cycle_beta = make_password_server(
        "127.0.0.1",
        target_addr.port(),
        password_ref,
        TransportKind::ProxyJump {
            jump_server_id: cycle_alpha_id,
        },
    );
    cycle_beta.id = cycle_beta_id;
    ServerRepository::save(stores.as_ref(), &cycle_alpha)
        .await
        .expect("save cycle alpha");
    ServerRepository::save(stores.as_ref(), &cycle_beta)
        .await
        .expect("save cycle beta");

    let cycle_err = pool
        .acquire(cycle_alpha_id, CancellationToken::new())
        .await
        .err()
        .expect("cycle must fail");
    assert!(matches!(cycle_err, DomainError::ProxyJumpCycle(_)));

    // Cancelled token aborts connect immediately.
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let cancel_err = pool
        .acquire(bastion.id, cancelled)
        .await
        .err()
        .expect("cancelled connect must fail");
    assert_eq!(cancel_err, DomainError::Cancelled);

    pool.shutdown().await;
    bastion_cancel.cancel();
    target_cancel.cancel();
}

#[tokio::test]
async fn concurrent_acquire_single_flight_and_hashed_host_key_verification() {
    let host_key = generate_ed25519_key();
    let (addr, _resize, server_cancel) = spawn_mock_server(host_key.clone(), None, false).await;

    let stores = Arc::new(MemoryStores::default());
    let password_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&password_ref, SecretString::new("lab-password"))
        .await
        .expect("store password");
    let server = make_password_server(
        "127.0.0.1",
        addr.port(),
        password_ref,
        TransportKind::DirectTcp,
    );
    ServerRepository::save(stores.as_ref(), &server)
        .await
        .expect("save server");

    // Pre-seed a hashed HMAC-SHA1 trusted host key for `[127.0.0.1]:<port>`.
    let canonical = domain::model::canonical_openssh_host("127.0.0.1", addr.port());
    let hashed_host = {
        use base64::Engine as _;
        use hmac::{Hmac, KeyInit, Mac};
        use sha1::Sha1;
        let salt = b"0123456789abcdef0123";
        let mut mac = Hmac::<Sha1>::new_from_slice(salt).expect("hmac");
        mac.update(canonical.as_bytes());
        format!(
            "|1|{}|{}",
            base64::engine::general_purpose::STANDARD.encode(salt),
            base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
        )
    };
    let blob = host_key.public_key().to_bytes().expect("blob");
    HostKeyRepository::save_trusted(
        stores.as_ref(),
        &HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::HashedHmac,
            host: hashed_host,
            port: 0,
            algorithm: host_key.public_key().algorithm().as_str().to_string(),
            public_key_blob: blob.clone(),
            fingerprint_sha256: compute_sha256_fingerprint(&blob),
            trust_state: TrustState::Trusted,
            first_seen_ms: 0,
            last_seen_ms: 0,
        },
    )
    .await
    .expect("save hashed key");

    let verifier = RecordingVerifier::new(HostKeyDecision::Reject);
    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        verifier.clone(),
    ));

    // Three concurrent acquires must serialize via single-flight and cache a single session.
    let (res_a, res_b, res_c) = tokio::join!(
        pool.acquire(server.id, CancellationToken::new()),
        pool.acquire(server.id, CancellationToken::new()),
        pool.acquire(server.id, CancellationToken::new()),
    );
    let session_a = res_a.expect("acquire a");
    let _session_b = res_b.expect("acquire b");
    let _session_c = res_c.expect("acquire c");
    assert_eq!(pool.active_count().await, 1);
    assert_eq!(verifier.prompt_count(), 0); // Matched hashed trusted entry without prompt!

    // Disconnect evicts and cancels cleanly.
    pool.disconnect(server.id).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!session_a.is_alive());
    assert_eq!(pool.active_count().await, 0);

    // Concurrent acquires on a mutual ProxyJump cycle (A <-> B) must return ProxyJumpCycle
    // without AB-BA deadlock.
    let cycle_a_id = ServerId::generate();
    let cycle_b_id = ServerId::generate();
    let mut cycle_a = server.clone();
    cycle_a.id = cycle_a_id;
    cycle_a.transport = TransportKind::ProxyJump {
        jump_server_id: cycle_b_id,
    };
    let mut cycle_b = server;
    cycle_b.id = cycle_b_id;
    cycle_b.transport = TransportKind::ProxyJump {
        jump_server_id: cycle_a_id,
    };
    ServerRepository::save(stores.as_ref(), &cycle_a)
        .await
        .expect("save cycle a");
    ServerRepository::save(stores.as_ref(), &cycle_b)
        .await
        .expect("save cycle b");

    let (cycle_res_a, cycle_res_b) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            pool.acquire(cycle_a_id, CancellationToken::new()),
            pool.acquire(cycle_b_id, CancellationToken::new()),
        )
    })
    .await
    .expect("concurrent cycle acquires must not deadlock");
    assert!(matches!(cycle_res_a, Err(DomainError::ProxyJumpCycle(_))));
    assert!(matches!(cycle_res_b, Err(DomainError::ProxyJumpCycle(_))));

    server_cancel.cancel();
}

struct TestOsRng;

impl russh::keys::ssh_key::rand_core::TryRng for TestOsRng {
    type Error = core::convert::Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        let mut bytes = [0u8; 4];
        getrandom::fill(&mut bytes).expect("os entropy");
        Ok(u32::from_le_bytes(bytes))
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).expect("os entropy");
        Ok(u64::from_le_bytes(bytes))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        getrandom::fill(dst).expect("os entropy");
        Ok(())
    }
}

impl russh::keys::ssh_key::rand_core::TryCryptoRng for TestOsRng {}

#[derive(Clone)]
struct InMemoryTestAgent;

impl russh::keys::agent::server::Agent for InMemoryTestAgent {
    fn confirm(
        self,
        _pk: Arc<PrivateKey>,
    ) -> Box<dyn std::future::Future<Output = (Self, bool)> + Unpin + Send> {
        Box::new(futures_util::future::ready((self, true)))
    }
}

fn make_hashed_record(
    host: &str,
    port: u16,
    key: &PrivateKey,
    trust_state: TrustState,
) -> HostKeyRecord {
    use base64::Engine as _;
    use hmac::{Hmac, KeyInit, Mac};
    use sha1::Sha1;
    let canonical = domain::model::canonical_openssh_host(host, port);
    let mut salt = [0u8; 20];
    getrandom::fill(&mut salt).expect("salt entropy");
    let mut mac = Hmac::<Sha1>::new_from_slice(&salt).expect("hmac");
    mac.update(canonical.as_bytes());
    let hashed_host = format!(
        "|1|{}|{}",
        base64::engine::general_purpose::STANDARD.encode(salt),
        base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
    );
    let blob = key.public_key().to_bytes().expect("blob");
    HostKeyRecord {
        id: HostKeyId::generate(),
        host_pattern_kind: HostPatternKind::HashedHmac,
        host: hashed_host,
        port: 0,
        algorithm: key.public_key().algorithm().as_str().to_string(),
        public_key_blob: blob.clone(),
        fingerprint_sha256: compute_sha256_fingerprint(&blob),
        trust_state,
        first_seen_ms: 0,
        last_seen_ms: 0,
    }
}

#[tokio::test]
async fn rsa_passphrase_key_and_ssh_agent_auth_succeed() {
    let host_key = generate_ed25519_key();
    let mut rng = TestOsRng;
    let rsa_key = PrivateKey::random(&mut rng, russh::keys::Algorithm::Rsa { hash: None })
        .expect("generate rsa key");
    let encrypted_source = generate_ed25519_key();
    let encrypted_key = encrypted_source
        .encrypt(&mut rng, "torii-passphrase")
        .expect("encrypt ed25519 key");
    let agent_key = generate_ed25519_key();
    let unauthorized_agent_key = generate_ed25519_key();

    let (addr, _resize, _auth_attempts, server_cancel) = spawn_mock_server_with_keys(
        host_key,
        vec![
            rsa_key.public_key().clone(),
            encrypted_source.public_key().clone(),
            agent_key.public_key().clone(),
        ],
        false,
    )
    .await;

    let stores = Arc::new(MemoryStores::default());
    let verifier = RecordingVerifier::new(HostKeyDecision::TrustAndSave);
    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        verifier.clone(),
    ));

    let base_server = ServerProfile {
        id: ServerId::generate(),
        folder_id: None,
        name: "Key Auth Test".into(),
        host: "127.0.0.1".into(),
        port: addr.port(),
        username: Some("tester".into()),
        identity_id: None,
        auth_method: None,
        secret_ref: None,
        passphrase_ref: None,
        transport: TransportKind::DirectTcp,
        keepalive: KeepalivePolicy::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
    };

    // 1) RSA OpenSSH PEM authentication.
    let rsa_pem = rsa_key
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .expect("rsa pem")
        .to_string();
    let rsa_creds = ResolvedCredentials {
        username: "tester".into(),
        auth: ResolvedAuth::PrivateKey {
            pem: SecretString::new(rsa_pem),
            passphrase: None,
        },
    };
    let rsa_session = pool
        .connect_ephemeral(&base_server, &rsa_creds, CancellationToken::new())
        .await
        .expect("rsa key auth must succeed");
    assert!(rsa_session.is_alive());

    // 2) Passphrase-encrypted Ed25519 key: valid passphrase succeeds, wrong passphrase fails.
    let encrypted_pem = encrypted_key
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .expect("encrypted pem")
        .to_string();
    let enc_ok_server = ServerProfile {
        id: ServerId::generate(),
        ..base_server.clone()
    };
    let enc_ok_creds = ResolvedCredentials {
        username: "tester".into(),
        auth: ResolvedAuth::PrivateKey {
            pem: SecretString::new(encrypted_pem.clone()),
            passphrase: Some(SecretString::new("torii-passphrase")),
        },
    };
    let enc_session = pool
        .connect_ephemeral(&enc_ok_server, &enc_ok_creds, CancellationToken::new())
        .await
        .expect("passphrase-protected key auth must succeed");
    assert!(enc_session.is_alive());

    let enc_bad_server = ServerProfile {
        id: ServerId::generate(),
        ..base_server.clone()
    };
    let enc_bad_creds = ResolvedCredentials {
        username: "tester".into(),
        auth: ResolvedAuth::PrivateKey {
            pem: SecretString::new(encrypted_pem),
            passphrase: Some(SecretString::new("wrong-passphrase")),
        },
    };
    let enc_err = pool
        .connect_ephemeral(&enc_bad_server, &enc_bad_creds, CancellationToken::new())
        .await
        .err()
        .expect("wrong passphrase must fail");
    assert!(matches!(enc_err, DomainError::AuthFailed(_)));

    // 3) SSH agent authentication via in-process agent server over duplex stream.
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let agent_server = tokio::spawn(async move {
        let listener = futures_util::stream::iter(std::iter::once(Ok(server_stream)));
        drop(russh::keys::agent::server::serve(listener, InMemoryTestAgent).await);
    });
    let mut agent_client = russh::keys::agent::client::AgentClient::connect(client_stream);
    agent_client
        .add_identity(&unauthorized_agent_key, &[])
        .await
        .expect("load unauthorized key");
    agent_client
        .add_identity(&agent_key, &[])
        .await
        .expect("load authorized key");

    let tcp = ssh::connect_direct_tcp(
        "127.0.0.1",
        addr.port(),
        Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .expect("tcp connect");
    let config = ssh::build_client_config(&base_server);
    let checker = Arc::new(ssh::HostKeyChecker::new(
        "127.0.0.1",
        addr.port(),
        stores.clone(),
        verifier,
        ssh::TrustOnceCache::new(),
    ));
    let handler = ssh::SshClientHandler::new(checker);
    let mut handle = russh::client::connect_stream(config, tcp, handler)
        .await
        .expect("ssh handshake");
    ssh::auth::agent::authenticate_with_agent_client(&mut handle, "tester", &mut agent_client)
        .await
        .expect("ssh agent auth must skip unauthorized key and succeed with authorized key");
    drop(handle);
    drop(agent_client);
    drop(agent_server);

    pool.shutdown().await;
    server_cancel.cancel();
}

#[tokio::test]
async fn hashed_host_key_mismatch_replace_and_revoked_block_auth() {
    let old_key = generate_ed25519_key();
    let new_key = generate_ed25519_key();
    let (addr, _resize, auth_attempts, server_cancel) =
        spawn_mock_server_with_metrics(new_key.clone(), None, false).await;

    let stores = Arc::new(MemoryStores::default());
    let password_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&password_ref, SecretString::new("lab-password"))
        .await
        .expect("store password");
    let server = make_password_server(
        "127.0.0.1",
        addr.port(),
        password_ref.clone(),
        TransportKind::DirectTcp,
    );
    ServerRepository::save(stores.as_ref(), &server)
        .await
        .expect("save server");

    // Seed hashed HMAC-SHA1 record for old_key while server presents new_key.
    HostKeyRepository::save_trusted(
        stores.as_ref(),
        &make_hashed_record("127.0.0.1", addr.port(), &old_key, TrustState::Trusted),
    )
    .await
    .expect("seed old hashed key");

    let verifier = RecordingVerifier::new(HostKeyDecision::TrustAndSave);
    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        verifier.clone(),
    ));

    // TrustAndSave must never override a hashed mismatch, and zero auth attempts may occur.
    let mismatch_err = pool
        .acquire(server.id, CancellationToken::new())
        .await
        .err()
        .expect("hashed mismatch must fail");
    assert!(matches!(mismatch_err, DomainError::HostKeyMismatch { .. }));
    assert_eq!(*auth_attempts.lock().expect("auth lock"), 0);

    // ReplaceStored replaces the hashed entry so subsequent connects skip prompts.
    verifier.set_decision(HostKeyDecision::ReplaceStored);
    pool.acquire(server.id, CancellationToken::new())
        .await
        .expect("replace hashed key succeeds");
    pool.disconnect(server.id).await;

    let prompts_after_replace = verifier.prompt_count();
    verifier.set_decision(HostKeyDecision::Reject);
    pool.acquire(server.id, CancellationToken::new())
        .await
        .expect("reused replaced key succeeds without prompt");
    assert_eq!(verifier.prompt_count(), prompts_after_replace);
    pool.shutdown().await;

    // Hashed revoked entry blocks unconditionally before prompt or auth.
    let (revoked_addr, _revoked_resize, revoked_auth_attempts, revoked_cancel) =
        spawn_mock_server_with_metrics(new_key.clone(), None, false).await;
    let revoked_server = make_password_server(
        "127.0.0.1",
        revoked_addr.port(),
        password_ref,
        TransportKind::DirectTcp,
    );
    ServerRepository::save(stores.as_ref(), &revoked_server)
        .await
        .expect("save revoked server");
    HostKeyRepository::save_revoked(
        stores.as_ref(),
        &make_hashed_record(
            "127.0.0.1",
            revoked_addr.port(),
            &new_key,
            TrustState::Revoked,
        ),
    )
    .await
    .expect("seed hashed revoked key");

    let prompts_before_revoked = verifier.prompt_count();
    let revoked_err = pool
        .acquire(revoked_server.id, CancellationToken::new())
        .await
        .err()
        .expect("hashed revoked key must fail");
    assert_eq!(revoked_err, DomainError::HostKeyRevoked);
    assert_eq!(verifier.prompt_count(), prompts_before_revoked);
    assert_eq!(*revoked_auth_attempts.lock().expect("revoked auth lock"), 0);

    server_cancel.cancel();
    revoked_cancel.cancel();
}

#[tokio::test]
async fn server_initiated_disconnect_evicts_pooled_session() {
    let host_key = generate_ed25519_key();
    let (addr, _resize, server_cancel) = spawn_mock_server(host_key, None, false).await;

    let stores = Arc::new(MemoryStores::default());
    let password_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&password_ref, SecretString::new("lab-password"))
        .await
        .expect("store password");
    let server = make_password_server(
        "127.0.0.1",
        addr.port(),
        password_ref,
        TransportKind::DirectTcp,
    );
    ServerRepository::save(stores.as_ref(), &server)
        .await
        .expect("save server");

    let verifier = RecordingVerifier::new(HostKeyDecision::TrustAndSave);
    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        verifier,
    ));

    let session = pool
        .acquire(server.id, CancellationToken::new())
        .await
        .expect("acquire");
    assert_eq!(pool.active_count().await, 1);

    let shell = session
        .open_shell(80, 24, "xterm-256color")
        .await
        .expect("open shell");
    shell
        .write_input(b"__DISCONNECT__")
        .await
        .expect("trigger server disconnect");

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !session.is_alive() && pool.active_count().await == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("server disconnect must mark session dead and evict pool entry");

    server_cancel.cancel();
}
