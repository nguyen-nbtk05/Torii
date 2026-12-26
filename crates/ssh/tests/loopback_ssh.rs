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
            let mut guard = self.host_keys.write().await;
            guard.retain(|existing| {
                !(existing.host == record.host
                    && existing.port == record.port
                    && existing.algorithm == record.algorithm
                    && existing.trust_state == TrustState::Trusted)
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
    allowed_public_key: Option<PublicKey>,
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
            && let Some(expected) = &self.state.allowed_public_key
            && key.public_key.key_data() == expected.key_data()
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
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let last_resize = Arc::new(Mutex::new(None));
    let auth_attempts = Arc::new(Mutex::new(0));
    let cancel = CancellationToken::new();

    let config = Arc::new(server::Config {
        keys: vec![host_key],
        inactivity_timeout: Some(Duration::from_secs(60)),
        ..Default::default()
    });
    let mut mock_server = MockServer {
        allowed_user: "tester".into(),
        allowed_password: "lab-password".into(),
        allowed_public_key,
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
