//! Layer 2 opt-in OpenSSH interoperability test against `tests/docker/sshd/`.
//!
//! Run explicitly when the local Docker lab is up:
//! `TORII_DOCKER_SSH=1 cargo test --test ssh_docker_lab -- --ignored`

use std::collections::HashMap;
use std::sync::Arc;

use domain::model::{
    AuthMethod, HostKeyDecision, HostKeyId, HostKeyPrompt, HostKeyRecord, Identity, IdentityId,
    KeepalivePolicy, SecretKeyRef, SecretKind, ServerId, ServerProfile, TransportKind,
};
use domain::traits::{
    BoxFuture, HostKeyRepository, HostKeyVerifier, IdentityRepository, SecretStore,
    ServerRepository,
};
use domain::{DomainError, DomainResult, SecretString};
use ssh::{PoolDependencies, SessionPool, ShellEvent};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct LabStores {
    servers: RwLock<HashMap<ServerId, ServerProfile>>,
    secrets: RwLock<HashMap<String, SecretString>>,
    host_keys: RwLock<Vec<HostKeyRecord>>,
}

impl ServerRepository for LabStores {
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

impl IdentityRepository for LabStores {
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

impl SecretStore for LabStores {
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

impl HostKeyRepository for LabStores {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<HostKeyRecord>>> {
        Box::pin(async move { Ok(self.host_keys.read().await.clone()) })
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
        self.save_trusted(record)
    }

    fn save_revoked<'a>(&'a self, record: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>> {
        self.save_trusted(record)
    }

    fn delete<'a>(&'a self, id: HostKeyId) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            self.host_keys.write().await.retain(|item| item.id != id);
            Ok(())
        })
    }
}

struct TrustOnceVerifier;

impl HostKeyVerifier for TrustOnceVerifier {
    fn verify<'a>(
        &'a self,
        _prompt: HostKeyPrompt,
    ) -> BoxFuture<'a, DomainResult<HostKeyDecision>> {
        Box::pin(async { Ok(HostKeyDecision::TrustOnce) })
    }
}

#[tokio::test]
#[ignore = "requires local Docker OpenSSH lab (set TORII_DOCKER_SSH=1)"]
async fn connects_through_docker_bastion_to_target_openssh() {
    if std::env::var("TORII_DOCKER_SSH").as_deref() != Ok("1") {
        return;
    }

    let stores = Arc::new(LabStores::default());
    let password_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&password_ref, SecretString::new("torii-lab-password"))
        .await
        .expect("store lab password");

    let bastion = ServerProfile {
        id: ServerId::generate(),
        folder_id: None,
        name: "Lab Bastion".into(),
        host: "127.0.0.1".into(),
        port: 2221,
        username: Some("labuser".into()),
        identity_id: None,
        auth_method: Some(AuthMethod::Password),
        secret_ref: Some(password_ref.clone()),
        passphrase_ref: None,
        transport: TransportKind::DirectTcp,
        keepalive: KeepalivePolicy::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    let target = ServerProfile {
        id: ServerId::generate(),
        folder_id: None,
        name: "Lab Target".into(),
        host: "target".into(),
        port: 22,
        username: Some("labuser".into()),
        identity_id: None,
        auth_method: Some(AuthMethod::Password),
        secret_ref: Some(password_ref),
        passphrase_ref: None,
        transport: TransportKind::ProxyJump {
            jump_server_id: bastion.id,
        },
        keepalive: KeepalivePolicy::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    ServerRepository::save(stores.as_ref(), &bastion)
        .await
        .expect("save bastion");
    ServerRepository::save(stores.as_ref(), &target)
        .await
        .expect("save target");

    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        Arc::new(TrustOnceVerifier),
    ));

    let session = pool
        .acquire(target.id, CancellationToken::new())
        .await
        .expect("connect to Docker OpenSSH target via bastion");
    let mut shell = session
        .open_shell(80, 24, "xterm-256color")
        .await
        .expect("open remote shell");
    shell
        .write_input(b"echo torii-lab-ok\nexit\n")
        .await
        .expect("run command");

    let mut transcript = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while let Some(event) = shell.read_event().await {
            match event {
                ShellEvent::Data(bytes) => transcript.push_str(&String::from_utf8_lossy(&bytes)),
                ShellEvent::Eof => break,
                ShellEvent::ExitStatus(_) => {}
            }
        }
    })
    .await
    .expect("Docker shell read timed out");
    assert!(transcript.contains("torii-lab-ok"));
    pool.shutdown().await;
}

#[tokio::test]
#[ignore = "requires local Docker OpenSSH lab with authorized key (set TORII_DOCKER_SSH=1 and TORII_DOCKER_SSH_KEY_FILE)"]
async fn authenticates_to_docker_openssh_with_public_key() {
    if std::env::var("TORII_DOCKER_SSH").as_deref() != Ok("1") {
        return;
    }
    let Ok(key_path) = std::env::var("TORII_DOCKER_SSH_KEY_FILE") else {
        eprintln!("skipping public-key Docker check: TORII_DOCKER_SSH_KEY_FILE not set");
        return;
    };
    let pem = std::fs::read_to_string(&key_path).expect("read lab private key file");
    let passphrase = std::env::var("TORII_DOCKER_SSH_KEY_PASSPHRASE")
        .ok()
        .filter(|value| !value.is_empty())
        .map(SecretString::new);

    let stores = Arc::new(LabStores::default());
    let key_ref = SecretKeyRef::generate(SecretKind::PrivateKeyPem);
    stores
        .set(&key_ref, SecretString::new(pem))
        .await
        .expect("store lab private key");
    let passphrase_ref = if let Some(secret) = passphrase {
        let reference = SecretKeyRef::generate(SecretKind::KeyPassphrase);
        stores
            .set(&reference, secret)
            .await
            .expect("store lab passphrase");
        Some(reference)
    } else {
        None
    };

    let bastion = ServerProfile {
        id: ServerId::generate(),
        folder_id: None,
        name: "Lab Bastion Key Auth".into(),
        host: "127.0.0.1".into(),
        port: 2221,
        username: Some("labuser".into()),
        identity_id: None,
        auth_method: Some(AuthMethod::PrivateKey),
        secret_ref: Some(key_ref),
        passphrase_ref,
        transport: TransportKind::DirectTcp,
        keepalive: KeepalivePolicy::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    ServerRepository::save(stores.as_ref(), &bastion)
        .await
        .expect("save bastion");

    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        Arc::new(TrustOnceVerifier),
    ));

    let session = pool
        .acquire(bastion.id, CancellationToken::new())
        .await
        .expect("connect to Docker OpenSSH bastion with public key");
    let mut shell = session
        .open_shell(80, 24, "xterm-256color")
        .await
        .expect("open remote shell");
    shell
        .write_input(b"echo torii-lab-key-ok\nexit\n")
        .await
        .expect("run command");

    let mut transcript = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while let Some(event) = shell.read_event().await {
            match event {
                ShellEvent::Data(bytes) => transcript.push_str(&String::from_utf8_lossy(&bytes)),
                ShellEvent::Eof => break,
                ShellEvent::ExitStatus(_) => {}
            }
        }
    })
    .await
    .expect("Docker key-auth shell read timed out");
    assert!(transcript.contains("torii-lab-key-ok"));
    pool.shutdown().await;
}

#[tokio::test]
#[ignore = "requires local Docker OpenSSH lab (set TORII_DOCKER_SSH=1)"]
async fn exercises_sftp_forwarding_and_batch_exec_against_docker_openssh() {
    if std::env::var("TORII_DOCKER_SSH").as_deref() != Ok("1") {
        return;
    }
    use domain::model::{ForwardKind, PortForwardId, PortForwardRule, RemotePath};
    use domain::traits::{PortForwardRepository, RemoteFileStore};
    use ssh::forward::ForwardManager;
    use ssh::sftp::{SftpCancellation, SftpFileStore};
    use ssh::snippet::{BatchSnippetEvent, BatchSnippetRunner};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    struct EmptyForwards;
    impl PortForwardRepository for EmptyForwards {
        fn list(&self) -> BoxFuture<'_, DomainResult<Vec<PortForwardRule>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn list_by_server<'a>(
            &'a self,
            _: ServerId,
        ) -> BoxFuture<'a, DomainResult<Vec<PortForwardRule>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn get<'a>(
            &'a self,
            _: PortForwardId,
        ) -> BoxFuture<'a, DomainResult<Option<PortForwardRule>>> {
            Box::pin(async { Ok(None) })
        }
        fn save<'a>(&'a self, _: &'a PortForwardRule) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async { Ok(()) })
        }
        fn delete<'a>(&'a self, _: PortForwardId) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    let stores = Arc::new(LabStores::default());
    let password_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&password_ref, SecretString::new("torii-lab-password"))
        .await
        .expect("store lab password");
    let bastion = ServerProfile {
        id: ServerId::generate(),
        folder_id: None,
        name: "Lab Bastion M2".into(),
        host: "127.0.0.1".into(),
        port: 2221,
        username: Some("labuser".into()),
        identity_id: None,
        auth_method: Some(AuthMethod::Password),
        secret_ref: Some(password_ref),
        passphrase_ref: None,
        transport: TransportKind::DirectTcp,
        keepalive: KeepalivePolicy::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    ServerRepository::save(stores.as_ref(), &bastion)
        .await
        .expect("save bastion");

    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        Arc::new(TrustOnceVerifier),
    ));
    let session = pool
        .acquire(bastion.id, CancellationToken::new())
        .await
        .expect("connect to Docker bastion");

    // 1) SFTP atomic write + read + remove against OpenSSH internal-sftp using an isolated path.
    let sftp = SftpFileStore::open(&session, CancellationToken::new())
        .await
        .expect("open SFTP subsystem");
    let signal = SftpCancellation(CancellationToken::new());
    let remote_file = RemotePath::new(format!(
        "/tmp/torii-m2-smoke-{}.txt",
        domain::model::TransferId::generate()
    ))
    .expect("valid remote path");
    let sftp_task = sftp.clone();
    let remote_task = remote_file.clone();
    let signal_task = signal.clone();
    let sftp_outcome = tokio::spawn(async move {
        sftp_task
            .write_file_atomic(&remote_task, b"m2-initial", Some(0o640), &signal_task)
            .await
            .expect("create remote file");
        sftp_task
            .write_file_atomic(&remote_task, b"m2-updated", Some(0o640), &signal_task)
            .await
            .expect("atomic replace via posix-rename@openssh.com");
        let read_back = sftp_task
            .read_file_bytes(&remote_task, Some(1024), &signal_task)
            .await
            .expect("read back");
        assert_eq!(read_back, b"m2-updated");
    })
    .await;
    drop(sftp.remove_file(&remote_file, &signal).await);
    sftp_outcome.expect("SFTP smoke assertions failed");

    // 2) Local forwarding (-L) to target:22 SSH banner over bastion.
    let free = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let local_port = free.local_addr().unwrap().port();
    drop(free);
    let forwards = ForwardManager::new(pool.clone(), Arc::new(EmptyForwards));
    let local_rule = PortForwardRule {
        id: PortForwardId::generate(),
        server_id: bastion.id,
        name: "Docker target banner".into(),
        kind: ForwardKind::Local,
        bind_host: "127.0.0.1".into(),
        bind_port: local_port,
        target_host: Some("target".into()),
        target_port: Some(22),
        auto_start_on_connect: false,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    forwards
        .start(local_rule.clone(), false, CancellationToken::new())
        .await
        .expect("start -L to target");
    let mut forwarded = TcpStream::connect(("127.0.0.1", local_port))
        .await
        .expect("connect forwarded port");
    let mut banner = [0u8; 4];
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        forwarded.read_exact(&mut banner),
    )
    .await
    .expect("banner timeout")
    .expect("read SSH banner");
    assert_eq!(&banner, b"SSH-");
    forwards.stop(local_rule.id).await.expect("stop -L");

    // 3) Remote forwarding (-R) from bastion back to a local echo listener.
    let echo_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let echo_port = echo_listener.local_addr().unwrap().port();
    let echo_task = tokio::spawn(async move {
        let (mut socket, _) = echo_listener.accept().await.expect("accept -R peer");
        let mut received = [0u8; 4];
        socket.read_exact(&mut received).await.expect("read ping");
        assert_eq!(&received, b"ping");
        socket
            .write_all(b"torii-remote-ok")
            .await
            .expect("write marker");
        socket.flush().await.expect("flush marker");
        socket.shutdown().await.expect("shutdown marker");
    });
    let remote_port = 28_901u16;
    let remote_rule = PortForwardRule {
        id: PortForwardId::generate(),
        server_id: bastion.id,
        name: "Docker remote echo".into(),
        kind: ForwardKind::Remote,
        bind_host: "127.0.0.1".into(),
        bind_port: remote_port,
        target_host: Some("127.0.0.1".into()),
        target_port: Some(echo_port),
        auto_start_on_connect: false,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    forwards
        .start(remote_rule.clone(), false, CancellationToken::new())
        .await
        .expect("start -R");
    let mut reverse_stream = session
        .open_direct_tcpip("127.0.0.1", remote_port)
        .await
        .expect("dial -R listener through bastion")
        .into_stream();
    reverse_stream
        .write_all(b"ping")
        .await
        .expect("send ping over -R");
    reverse_stream.flush().await.expect("flush ping over -R");
    let mut remote_reply = [0u8; 15];
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        reverse_stream.read_exact(&mut remote_reply),
    )
    .await
    .expect("remote forward reply timeout")
    .expect("read remote forward reply");
    assert_eq!(&remote_reply, b"torii-remote-ok");
    drop(reverse_stream);
    echo_task.await.expect("echo task finished cleanly");
    forwards.stop(remote_rule.id).await.expect("stop -R");

    // 4) Dynamic SOCKS5 (-D) to target:22 SSH banner.
    let free = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let socks_port = free.local_addr().unwrap().port();
    drop(free);
    let socks_rule = PortForwardRule {
        id: PortForwardId::generate(),
        server_id: bastion.id,
        name: "Docker SOCKS5".into(),
        kind: ForwardKind::DynamicSocks5,
        bind_host: "127.0.0.1".into(),
        bind_port: socks_port,
        target_host: None,
        target_port: None,
        auto_start_on_connect: false,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    forwards
        .start(socks_rule.clone(), false, CancellationToken::new())
        .await
        .expect("start -D");
    let mut socks = TcpStream::connect(("127.0.0.1", socks_port))
        .await
        .expect("connect SOCKS5");
    socks.write_all(&[5, 1, 0]).await.unwrap();
    let mut greet = [0u8; 2];
    socks.read_exact(&mut greet).await.unwrap();
    assert_eq!(greet, [5, 0]);
    let mut req = vec![5, 1, 0, 3, 6];
    req.extend_from_slice(b"target");
    req.extend_from_slice(&22u16.to_be_bytes());
    socks.write_all(&req).await.unwrap();
    let mut resp = [0u8; 10];
    socks.read_exact(&mut resp).await.unwrap();
    assert_eq!(resp[1], 0);
    socks.read_exact(&mut banner).await.unwrap();
    assert_eq!(&banner, b"SSH-");
    forwards.shutdown().await.expect("shutdown forwards");

    // 5) Batch snippet exec with bounded timeout.
    let runner = BatchSnippetRunner::new(pool.clone())
        .with_limits(2, std::time::Duration::from_secs(10))
        .expect("limits");
    let mut run = runner
        .run("echo torii-exec-ok".into(), vec![bastion.id])
        .expect("run batch");
    let mut matched = false;
    while let Some(event) = run.events.recv().await {
        if let BatchSnippetEvent::Finished(result) = event {
            matched = String::from_utf8_lossy(&result.stdout).contains("torii-exec-ok");
        }
    }
    assert!(matched);
    pool.shutdown().await;
}
