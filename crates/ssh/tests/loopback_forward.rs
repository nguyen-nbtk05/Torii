//! Layer 1 deterministic loopback tests for -L, -R, -D (SOCKS5), and ForwardManager lifecycle.

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::model::{
    AuthMethod, ForwardKind, HostKeyDecision, HostKeyId, HostKeyPrompt, HostKeyRecord, Identity,
    IdentityId, KeepalivePolicy, PortForwardId, PortForwardRule, SecretKeyRef, SecretKind,
    ServerId, ServerProfile, TransportKind,
};
use domain::traits::{
    BoxFuture, HostKeyRepository, HostKeyVerifier, IdentityRepository, PortForwardRepository,
    SecretStore, ServerRepository,
};
use domain::{DomainError, DomainResult, SecretString};
use russh::ChannelId;
use russh::keys::PrivateKey;
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Server as _, Session};
use ssh::forward::{ForwardManager, ForwardRuntimeState};
use ssh::{PoolDependencies, SessionPool};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct MemoryStores {
    servers: RwLock<HashMap<ServerId, ServerProfile>>,
    secrets: RwLock<HashMap<String, SecretString>>,
    forwards: RwLock<HashMap<PortForwardId, PortForwardRule>>,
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

impl PortForwardRepository for MemoryStores {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<PortForwardRule>>> {
        Box::pin(async move { Ok(self.forwards.read().await.values().cloned().collect()) })
    }
    fn list_by_server<'a>(
        &'a self,
        server_id: ServerId,
    ) -> BoxFuture<'a, DomainResult<Vec<PortForwardRule>>> {
        Box::pin(async move {
            Ok(self
                .forwards
                .read()
                .await
                .values()
                .filter(|rule| rule.server_id == server_id)
                .cloned()
                .collect())
        })
    }
    fn get<'a>(
        &'a self,
        id: PortForwardId,
    ) -> BoxFuture<'a, DomainResult<Option<PortForwardRule>>> {
        Box::pin(async move { Ok(self.forwards.read().await.get(&id).cloned()) })
    }
    fn save<'a>(&'a self, rule: &'a PortForwardRule) -> BoxFuture<'a, DomainResult<()>> {
        let rule = rule.clone();
        Box::pin(async move {
            self.forwards.write().await.insert(rule.id, rule);
            Ok(())
        })
    }
    fn delete<'a>(&'a self, id: PortForwardId) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            self.forwards.write().await.remove(&id);
            Ok(())
        })
    }
}

struct TrustOnceVerifier;

impl HostKeyVerifier for TrustOnceVerifier {
    fn verify<'a>(&'a self, _: HostKeyPrompt) -> BoxFuture<'a, DomainResult<HostKeyDecision>> {
        Box::pin(async { Ok(HostKeyDecision::TrustOnce) })
    }
}

#[derive(Default)]
struct ServerMetrics {
    canceled_forwards: Mutex<Vec<(String, u16)>>,
    unregistered_rejected: Mutex<Option<bool>>,
    domain_echo_port: Mutex<Option<u16>>,
}

#[derive(Clone)]
struct ForwardServer {
    metrics: Arc<ServerMetrics>,
}

struct ForwardHandler {
    metrics: Arc<ServerMetrics>,
    listeners: HashMap<(String, u16), CancellationToken>,
    sessions: HashMap<ChannelId, ()>,
}

impl server::Server for ForwardServer {
    type Handler = ForwardHandler;

    fn new_client(&mut self, _: Option<SocketAddr>) -> Self::Handler {
        ForwardHandler {
            metrics: self.metrics.clone(),
            listeners: HashMap::new(),
            sessions: HashMap::new(),
        }
    }
}

impl server::Handler for ForwardHandler {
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
        channel: russh::Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.sessions.insert(channel.id(), ());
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
        if data == b"probe-unregistered" {
            let handle = session.handle();
            let metrics = self.metrics.clone();
            tokio::spawn(async move {
                let res = handle
                    .channel_open_forwarded_tcpip("127.0.0.1", 59998, "127.0.0.1", 12345)
                    .await;
                *metrics.unregistered_rejected.lock().expect("rejected") = Some(res.is_err());
            });
        }
        session.exit_status_request(channel, 0)?;
        session.eof(channel)?;
        session.close(channel)?;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: russh::Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        // Resolve the synthetic test hostname remotely to verify SOCKS5 ATYP=DOMAINNAME.
        let resolved_host = if host_to_connect == "echo.internal.test" {
            "127.0.0.1"
        } else {
            host_to_connect
        };
        let resolved_port = if host_to_connect == "echo.internal.test" {
            self.metrics
                .domain_echo_port
                .lock()
                .expect("domain port")
                .unwrap_or(port_to_connect as u16)
        } else {
            port_to_connect as u16
        };
        let target: SocketAddr = format!(
            "{}:{resolved_port}",
            if resolved_host.contains(':') && !resolved_host.starts_with('[') {
                format!("[{resolved_host}]")
            } else {
                resolved_host.to_string()
            }
        )
        .parse()
        .map_err(|_| russh::Error::Disconnect)?;
        let Ok(mut upstream) = TcpStream::connect(target).await else {
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            let mut client_stream = channel.into_stream();
            drop(tokio::io::copy_bidirectional(&mut client_stream, &mut upstream).await);
        });
        Ok(())
    }

    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let Ok(listener) = TcpListener::bind((address, *port as u16)).await else {
            return Ok(false);
        };
        let bound_port = listener.local_addr().map(|addr| addr.port()).unwrap_or(0);
        *port = u32::from(bound_port);
        let cancel = CancellationToken::new();
        self.listeners
            .insert((address.to_owned(), bound_port), cancel.clone());
        let handle = session.handle();
        let addr_owned = address.to_owned();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((mut stream, peer)) = accepted else { break };
                        let handle = handle.clone();
                        let addr_owned = addr_owned.clone();
                        tokio::spawn(async move {
                            if let Ok(channel) = handle
                                .channel_open_forwarded_tcpip(
                                    addr_owned,
                                    u32::from(bound_port),
                                    peer.ip().to_string(),
                                    u32::from(peer.port()),
                                )
                                .await
                            {
                                let mut ch_stream = channel.into_stream();
                                drop(tokio::io::copy_bidirectional(&mut stream, &mut ch_stream).await);
                            }
                        });
                    }
                }
            }
        });
        Ok(true)
    }

    async fn cancel_tcpip_forward(
        &mut self,
        address: &str,
        port: u32,
        _: &mut Session,
    ) -> Result<bool, Self::Error> {
        let key = (address.to_owned(), port as u16);
        if let Some(cancel) = self.listeners.remove(&key) {
            cancel.cancel();
            self.metrics
                .canceled_forwards
                .lock()
                .expect("cancel")
                .push(key);
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

async fn spawn_echo_server(addr: SocketAddr) -> (SocketAddr, CancellationToken) {
    let listener = TcpListener::bind(addr).await.expect("bind echo");
    let bound = listener.local_addr().expect("echo addr");
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = task_cancel.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break };
                    tokio::spawn(async move {
                        let mut buf = [0u8; 1024];
                        while let Ok(n) = stream.read(&mut buf).await {
                            if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    });
                }
            }
        }
    });
    (bound, cancel)
}

async fn free_port(host: &str) -> u16 {
    let listener = TcpListener::bind((host, 0)).await.expect("probe port");
    listener.local_addr().expect("local addr").port()
}

fn generate_ed25519_key() -> PrivateKey {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).expect("entropy");
    PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(
        &seed,
    ))
}

async fn spawn_forward_server() -> (SocketAddr, Arc<ServerMetrics>, CancellationToken) {
    let host_key = generate_ed25519_key();
    let mut config = server::Config::default();
    config.keys = vec![host_key];
    config.inactivity_timeout = Some(Duration::from_secs(60));
    let config = Arc::new(config);
    let metrics = Arc::new(ServerMetrics::default());
    let server_impl = ForwardServer {
        metrics: metrics.clone(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ssh");
    let addr = listener.local_addr().expect("ssh addr");
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    tokio::spawn(async move {
        let mut server_impl = server_impl;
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
    (addr, metrics, cancel)
}

async fn setup_env() -> (
    ServerProfile,
    Arc<MemoryStores>,
    SessionPool,
    ForwardManager,
    Arc<ServerMetrics>,
    CancellationToken,
) {
    let (ssh_addr, metrics, server_cancel) = spawn_forward_server().await;
    let stores = Arc::new(MemoryStores::default());
    let secret_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&secret_ref, SecretString::new("lab-password"))
        .await
        .expect("store password");
    let server = ServerProfile {
        id: ServerId::generate(),
        folder_id: None,
        name: "Forward Lab".into(),
        host: "127.0.0.1".into(),
        port: ssh_addr.port(),
        username: Some("tester".into()),
        identity_id: None,
        auth_method: Some(AuthMethod::Password),
        secret_ref: Some(secret_ref),
        passphrase_ref: None,
        transport: TransportKind::DirectTcp,
        keepalive: KeepalivePolicy::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    ServerRepository::save(stores.as_ref(), &server)
        .await
        .expect("save server");
    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        Arc::new(TrustOnceVerifier),
    ));
    let manager = ForwardManager::new(pool.clone(), stores.clone());
    (server, stores, pool, manager, metrics, server_cancel)
}

#[tokio::test]
async fn local_remote_socks5_forwarding_and_unregistered_channel_rejection() {
    let (server, _stores, pool, manager, metrics, server_cancel) = setup_env().await;
    let (echo_ipv4, echo_ipv4_cancel) =
        spawn_echo_server(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await;
    *metrics.domain_echo_port.lock().expect("domain port") = Some(echo_ipv4.port());

    // 1) Unregistered forwarded-tcpip channel must be rejected.
    let session = pool
        .acquire(server.id, CancellationToken::new())
        .await
        .expect("acquire");
    let mut exec_ch = session
        .open_exec(
            "probe-unregistered",
            Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
        .expect("open exec");
    while exec_ch.wait().await.is_some() {}
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if *metrics.unregistered_rejected.lock().expect("rejected") == Some(true) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("unregistered forwarded-tcpip must be rejected");

    // 2) Local (-L) forward echo round-trip and bind failure on occupied port.
    let local_port = free_port("127.0.0.1").await;
    let local_rule = PortForwardRule {
        id: PortForwardId::generate(),
        server_id: server.id,
        name: "Local echo".into(),
        kind: ForwardKind::Local,
        bind_host: "127.0.0.1".into(),
        bind_port: local_port,
        target_host: Some("127.0.0.1".into()),
        target_port: Some(echo_ipv4.port()),
        auto_start_on_connect: false,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    manager
        .start(local_rule.clone(), false, CancellationToken::new())
        .await
        .expect("start -L");
    let mut client = TcpStream::connect(("127.0.0.1", local_port))
        .await
        .expect("connect -L");
    client.write_all(b"local-ok").await.expect("write -L");
    let mut buf = [0u8; 8];
    client.read_exact(&mut buf).await.expect("read -L");
    assert_eq!(&buf, b"local-ok");
    drop(client);

    let conflict_rule = PortForwardRule {
        id: PortForwardId::generate(),
        ..local_rule.clone()
    };
    assert!(matches!(
        manager
            .start(conflict_rule, false, CancellationToken::new())
            .await,
        Err(DomainError::PortForwardBindFailed(_))
    ));
    manager.stop(local_rule.id).await.expect("stop -L");

    // 3) Remote (-R) forward echo round-trip and cancel_tcpip_forward cleanup.
    let remote_port = free_port("127.0.0.1").await;
    let remote_rule = PortForwardRule {
        id: PortForwardId::generate(),
        server_id: server.id,
        name: "Remote echo".into(),
        kind: ForwardKind::Remote,
        bind_host: "127.0.0.1".into(),
        bind_port: remote_port,
        target_host: Some("127.0.0.1".into()),
        target_port: Some(echo_ipv4.port()),
        auto_start_on_connect: false,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    manager
        .start(remote_rule.clone(), false, CancellationToken::new())
        .await
        .expect("start -R");
    let mut rev_client = TcpStream::connect(("127.0.0.1", remote_port))
        .await
        .expect("connect -R");
    rev_client.write_all(b"remote-ok").await.expect("write -R");
    let mut rev_buf = [0u8; 9];
    rev_client.read_exact(&mut rev_buf).await.expect("read -R");
    assert_eq!(&rev_buf, b"remote-ok");
    drop(rev_client);
    manager.stop(remote_rule.id).await.expect("stop -R");
    assert!(
        metrics
            .canceled_forwards
            .lock()
            .expect("cancel")
            .contains(&("127.0.0.1".into(), remote_port))
    );

    // 4) Dynamic SOCKS5 (-D): IPv4, DOMAINNAME remote DNS, optional IPv6, and protocol rejections.
    let socks_port = free_port("127.0.0.1").await;
    let socks_rule = PortForwardRule {
        id: PortForwardId::generate(),
        server_id: server.id,
        name: "SOCKS5".into(),
        kind: ForwardKind::DynamicSocks5,
        bind_host: "127.0.0.1".into(),
        bind_port: socks_port,
        target_host: None,
        target_port: None,
        auto_start_on_connect: false,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    manager
        .start(socks_rule.clone(), false, CancellationToken::new())
        .await
        .expect("start -D");

    // IPv4 CONNECT
    let mut s = TcpStream::connect(("127.0.0.1", socks_port)).await.unwrap();
    s.write_all(&[5, 1, 0]).await.unwrap();
    let mut greeting_reply = [0u8; 2];
    s.read_exact(&mut greeting_reply).await.unwrap();
    assert_eq!(greeting_reply, [5, 0]);
    let mut req = vec![5, 1, 0, 1];
    req.extend_from_slice(&Ipv4Addr::LOCALHOST.octets());
    req.extend_from_slice(&echo_ipv4.port().to_be_bytes());
    s.write_all(&req).await.unwrap();
    let mut connect_reply = [0u8; 10];
    s.read_exact(&mut connect_reply).await.unwrap();
    assert_eq!(connect_reply[1], 0);
    s.write_all(b"v4-ok").await.unwrap();
    let mut short_echo = [0u8; 5];
    s.read_exact(&mut short_echo).await.unwrap();
    assert_eq!(&short_echo, b"v4-ok");

    // DOMAINNAME remote DNS resolution
    let mut sd = TcpStream::connect(("127.0.0.1", socks_port)).await.unwrap();
    sd.write_all(&[5, 1, 0]).await.unwrap();
    sd.read_exact(&mut greeting_reply).await.unwrap();
    let domain = b"echo.internal.test";
    let mut req = vec![5, 1, 0, 3, domain.len() as u8];
    req.extend_from_slice(domain);
    req.extend_from_slice(&9999u16.to_be_bytes());
    sd.write_all(&req).await.unwrap();
    sd.read_exact(&mut connect_reply).await.unwrap();
    assert_eq!(connect_reply[1], 0);
    sd.write_all(b"dns-ok").await.unwrap();
    let mut domain_echo = [0u8; 6];
    sd.read_exact(&mut domain_echo).await.unwrap();
    assert_eq!(&domain_echo, b"dns-ok");

    // IPv6 CONNECT (if loopback IPv6 is enabled on this host)
    if let Ok(listener_ipv6) = TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, 0))).await {
        let port_ipv6 = listener_ipv6.local_addr().unwrap().port();
        let ipv6_cancel = CancellationToken::new();
        let task_cancel = ipv6_cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = task_cancel.cancelled() => break,
                    Ok((mut stream, _)) = listener_ipv6.accept() => {
                        tokio::spawn(async move {
                            let mut buf = [0u8; 16];
                            if let Ok(n) = stream.read(&mut buf).await && n > 0 {
                                drop(stream.write_all(&buf[..n]).await);
                            }
                        });
                    }
                }
            }
        });
        let mut socks_ipv6 = TcpStream::connect(("127.0.0.1", socks_port)).await.unwrap();
        socks_ipv6.write_all(&[5, 1, 0]).await.unwrap();
        socks_ipv6.read_exact(&mut greeting_reply).await.unwrap();
        let mut req = vec![5, 1, 0, 4];
        req.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
        req.extend_from_slice(&port_ipv6.to_be_bytes());
        socks_ipv6.write_all(&req).await.unwrap();
        socks_ipv6.read_exact(&mut connect_reply).await.unwrap();
        assert_eq!(connect_reply[1], 0);
        socks_ipv6.write_all(b"v6-ok").await.unwrap();
        socks_ipv6.read_exact(&mut short_echo).await.unwrap();
        assert_eq!(&short_echo, b"v6-ok");
        ipv6_cancel.cancel();
    }

    // Reject SOCKS4 version
    let mut bad_ver = TcpStream::connect(("127.0.0.1", socks_port)).await.unwrap();
    bad_ver.write_all(&[4, 1, 0]).await.unwrap();
    bad_ver.read_exact(&mut greeting_reply).await.unwrap();
    assert_eq!(greeting_reply, [5, 0xff]);

    // Reject unsupported auth method
    let mut bad_auth = TcpStream::connect(("127.0.0.1", socks_port)).await.unwrap();
    bad_auth.write_all(&[5, 1, 2]).await.unwrap();
    bad_auth.read_exact(&mut greeting_reply).await.unwrap();
    assert_eq!(greeting_reply, [5, 0xff]);

    // Reject unsupported command (BIND = 2)
    let mut bad_cmd = TcpStream::connect(("127.0.0.1", socks_port)).await.unwrap();
    bad_cmd.write_all(&[5, 1, 0]).await.unwrap();
    bad_cmd.read_exact(&mut greeting_reply).await.unwrap();
    bad_cmd
        .write_all(&[5, 2, 0, 1, 127, 0, 0, 1, 0, 80])
        .await
        .unwrap();
    bad_cmd.read_exact(&mut connect_reply).await.unwrap();
    assert_eq!(connect_reply[1], 7);

    manager.shutdown().await.expect("shutdown manager");
    pool.shutdown().await;
    echo_ipv4_cancel.cancel();
    server_cancel.cancel();
}

#[tokio::test]
async fn disconnect_tears_down_listeners_and_auto_start_reports_per_rule_errors() {
    let (server, stores, pool, manager, _metrics, server_cancel) = setup_env().await;
    let occupied = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let occupied_port = occupied.local_addr().unwrap().port();
    let free_auto_port = free_port("127.0.0.1").await;

    let auto_ok = PortForwardRule {
        id: PortForwardId::generate(),
        server_id: server.id,
        name: "Auto OK".into(),
        kind: ForwardKind::DynamicSocks5,
        bind_host: "127.0.0.1".into(),
        bind_port: free_auto_port,
        target_host: None,
        target_port: None,
        auto_start_on_connect: true,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    let auto_busy = PortForwardRule {
        id: PortForwardId::generate(),
        server_id: server.id,
        name: "Auto Busy".into(),
        kind: ForwardKind::DynamicSocks5,
        bind_host: "127.0.0.1".into(),
        bind_port: occupied_port,
        target_host: None,
        target_port: None,
        auto_start_on_connect: true,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    let manual_rule = PortForwardRule {
        id: PortForwardId::generate(),
        server_id: server.id,
        name: "Manual".into(),
        kind: ForwardKind::DynamicSocks5,
        bind_host: "127.0.0.1".into(),
        bind_port: free_port("127.0.0.1").await,
        target_host: None,
        target_port: None,
        auto_start_on_connect: false,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    for rule in [&auto_ok, &auto_busy, &manual_rule] {
        PortForwardRepository::save(stores.as_ref(), rule)
            .await
            .unwrap();
    }

    let outcomes = manager
        .start_auto_forwards_for_server(server.id, CancellationToken::new())
        .await
        .expect("auto start");
    assert_eq!(outcomes.len(), 2);
    assert!(
        outcomes
            .iter()
            .any(|(id, res)| *id == auto_ok.id && res.is_ok())
    );
    assert!(outcomes.iter().any(|(id, res)| *id == auto_busy.id
        && matches!(res, Err(DomainError::PortForwardBindFailed(_)))));
    assert_eq!(
        manager.state(manual_rule.id).await,
        ForwardRuntimeState::Stopped
    );
    assert_eq!(
        manager.state(auto_ok.id).await,
        ForwardRuntimeState::Active {
            active_connections: 0
        }
    );

    // Dropping the SSH transport tears down active listener and sets Disconnected { reason }.
    pool.disconnect(server.id).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if matches!(
                manager.state(auto_ok.id).await,
                ForwardRuntimeState::Disconnected { .. }
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("listener must move to Disconnected on SSH drop");
    assert!(
        TcpStream::connect(("127.0.0.1", free_auto_port))
            .await
            .is_err()
    );

    // Restarting after reconnect brings listener back cleanly.
    manager
        .start(auto_ok.clone(), false, CancellationToken::new())
        .await
        .expect("restart after reconnect");
    assert!(
        TcpStream::connect(("127.0.0.1", free_auto_port))
            .await
            .is_ok()
    );

    manager.shutdown().await.unwrap();
    pool.shutdown().await;
    drop(occupied);
    server_cancel.cancel();
}
