//! Layer 1 deterministic loopback Cloudflare Access WebSocket TLS & SSO tests.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use crypto_box::SecretKey as BoxSecretKey;
use domain::model::{
    HostKeyDecision, HostKeyId, HostKeyPrompt, HostKeyRecord, KeepalivePolicy, ServerId,
    ServerProfile, TransportKind,
};
use domain::traits::{BoxFuture, HostKeyRepository, HostKeyVerifier, UrlLauncher};
use domain::{DomainError, DomainResult, SecretString};
use jsonwebtoken::{Algorithm as JwtAlgorithm, EncodingKey, Header, encode};
use russh::ChannelId;
use russh::keys::PrivateKey;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Server as _, Session};
use serde::Serialize;
use serde_json::json;
use ssh::{
    CloudflareSsoConfig, HostKeyChecker, ResolvedAuth, ResolvedCredentials, TrustOnceCache,
    WebSocketStreamAdapter, acquire_sso_token, build_jwt_headers, build_service_token_headers,
    connect_ws_url, encrypt_edge_token_envelope, handshake_and_auth,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_util::sync::CancellationToken;
use url::Url;

#[derive(Default)]
struct MemoryHostKeys {
    records: RwLock<Vec<HostKeyRecord>>,
}

impl HostKeyRepository for MemoryHostKeys {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<HostKeyRecord>>> {
        Box::pin(async move { Ok(self.records.read().await.clone()) })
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
            self.records.write().await.push(record);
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
            self.records.write().await.retain(|item| item.id != id);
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

#[derive(Clone)]
struct EchoSshServer;

struct EchoSshHandler {
    shell_channels: HashSet<ChannelId>,
}

impl server::Server for EchoSshServer {
    type Handler = EchoSshHandler;

    fn new_client(&mut self, _peer_addr: Option<SocketAddr>) -> Self::Handler {
        EchoSshHandler {
            shell_channels: HashSet::new(),
        }
    }
}

impl server::Handler for EchoSshHandler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if user == "cfuser" && password == "cfpass" {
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
        self.shell_channels.insert(channel.id());
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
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

fn generate_ed25519_keypair() -> (Ed25519Keypair, PrivateKey) {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).expect("entropy");
    let keypair = Ed25519Keypair::from_seed(&seed);
    let private_key = PrivateKey::from(keypair.clone());
    (keypair, private_key)
}

async fn spawn_ws_ssh_bridge(
    expected_mode: String,
    expected_secret: String,
) -> (SocketAddr, CancellationToken) {
    let (_, host_key) = generate_ed25519_keypair();
    let mut config = server::Config::default();
    config.keys = vec![host_key];
    config.inactivity_timeout = Some(Duration::from_secs(60));
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ws");
    let addr = listener.local_addr().expect("ws local_addr");
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = task_cancel.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, peer_addr)) = accepted else {
                        break;
                    };
                    let mode = expected_mode.clone();
                    let secret = expected_secret.clone();
                    let session_config = config.clone();
                    tokio::spawn(async move {
                        let callback = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
                            let authorized = match mode.as_str() {
                                "service_token" => {
                                    let id_ok = request
                                        .headers()
                                        .get("cf-access-client-id")
                                        .and_then(|value| value.to_str().ok())
                                        == Some("client-id-alpha");
                                    let secret_ok = request
                                        .headers()
                                        .get("cf-access-client-secret")
                                        .and_then(|value| value.to_str().ok())
                                        == Some(secret.as_str());
                                    id_ok && secret_ok
                                }
                                "jwt" => {
                                    let header_ok = request
                                        .headers()
                                        .get("cf-access-token")
                                        .and_then(|value| value.to_str().ok())
                                        == Some(secret.as_str());
                                    let cookie_ok = request
                                        .headers()
                                        .get("cookie")
                                        .and_then(|value| value.to_str().ok())
                                        .is_some_and(|cookie| cookie.contains(&format!("CF_Authorization={secret}")));
                                    header_ok && cookie_ok
                                }
                                _ => false,
                            };
                            if authorized {
                                Ok(response)
                            } else {
                                let denied = http::Response::builder()
                                    .status(http::StatusCode::FORBIDDEN)
                                    .body(Some("forbidden".into()))
                                    .expect("build 403");
                                Err(denied)
                            }
                        };

                        if let Ok(ws) = accept_hdr_async(stream, callback).await {
                            let adapter = WebSocketStreamAdapter::new(ws);
                            let mut server_instance = EchoSshServer;
                            let handler = server_instance.new_client(Some(peer_addr));
                            drop(server::run_stream(session_config, adapter, handler).await);
                        }
                    });
                }
            }
        }
    });

    (addr, cancel)
}

#[tokio::test]
async fn websocket_service_token_bridges_ssh_and_rejects_unauthorized() {
    let (addr, cancel) =
        spawn_ws_ssh_bridge("service_token".into(), "secret-token-value".into()).await;
    let ws_url = format!("ws://127.0.0.1:{}", addr.port());

    // Missing or invalid headers must surface CloudflareAuthFailed (HTTP 403).
    let bad_err = connect_ws_url(
        &ws_url,
        &[],
        Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .err()
    .expect("missing headers must fail");
    assert!(matches!(bad_err, DomainError::CloudflareAuthFailed(_)));

    // Valid service token headers complete WS upgrade and run SSH shell echo.
    let headers =
        build_service_token_headers("client-id-alpha", &SecretString::new("secret-token-value"));
    let adapter = connect_ws_url(
        &ws_url,
        &headers,
        Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .expect("ws connect");

    let server = ServerProfile {
        id: ServerId::generate(),
        folder_id: None,
        name: "CF Service Token".into(),
        host: "127.0.0.1".into(),
        port: addr.port(),
        username: Some("cfuser".into()),
        identity_id: None,
        auth_method: None,
        secret_ref: None,
        passphrase_ref: None,
        transport: TransportKind::DirectTcp,
        keepalive: KeepalivePolicy::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    let credentials = ResolvedCredentials {
        username: "cfuser".into(),
        auth: ResolvedAuth::Password(SecretString::new("cfpass")),
    };
    let checker = Arc::new(HostKeyChecker::new(
        "127.0.0.1",
        addr.port(),
        Arc::new(MemoryHostKeys::default()),
        Arc::new(TrustOnceVerifier),
        TrustOnceCache::new(),
    ));

    let handle = handshake_and_auth(
        adapter,
        &server,
        &credentials,
        checker,
        Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .expect("ssh over ws");
    let mut channel = handle.channel_open_session().await.expect("open channel");
    channel
        .request_pty(false, "xterm-256color", 80, 24, 0, 0, &[])
        .await
        .expect("pty");
    channel.request_shell(false).await.expect("shell");
    channel.data(&b"cf-ws-ok"[..]).await.expect("send");
    let echoed = channel.wait().await.expect("recv");
    assert!(matches!(echoed, russh::ChannelMsg::Data { data } if data.as_ref() == b"cf-ws-ok"));

    cancel.cancel();
}

#[derive(Serialize)]
struct TestClaims<'a> {
    auth_domain: &'a str,
    iss: &'a str,
    aud: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    iat: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exp: Option<u64>,
}

struct MockLauncher {
    service_secret: BoxSecretKey,
    app_jwt: String,
    transfer_payload: Arc<Mutex<Option<(String, String)>>>,
    launched_url: Arc<Mutex<Option<String>>>,
}

impl UrlLauncher for MockLauncher {
    fn open_url<'a>(&'a self, url: &'a str) -> BoxFuture<'a, DomainResult<()>> {
        let url_owned = url.to_string();
        let parsed = Url::parse(url).expect("valid cli url");
        let client_pub = parsed
            .query_pairs()
            .find(|(key, _)| key == "token")
            .map(|(_, value)| value.into_owned())
            .expect("client pub token param");
        let encrypted = encrypt_edge_token_envelope(
            &self.service_secret,
            &client_pub,
            &self.app_jwt,
            Some("org-token-ignored"),
        )
        .expect("encrypt envelope");
        if let Ok(mut guard) = self.launched_url.lock() {
            *guard = Some(url_owned);
        }
        if let Ok(mut guard) = self.transfer_payload.lock() {
            *guard = Some(encrypted);
        }
        Box::pin(async { Ok(()) })
    }
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    headers: &[(&str, &str)],
    body: &str,
) {
    let mut raw = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        raw.push_str(&format!("{name}: {value}\r\n"));
    }
    raw.push_str("\r\n");
    raw.push_str(body);
    drop(stream.write_all(raw.as_bytes()).await);
}

fn sign_test_jwt(
    encoding_key: &EncodingKey,
    kid: &str,
    auth_domain: &str,
    iss: &str,
    aud: &str,
    iat: Option<u64>,
    exp: Option<u64>,
) -> String {
    let mut header = Header::new(JwtAlgorithm::EdDSA);
    header.kid = Some(kid.to_string());
    let claims = TestClaims {
        auth_domain,
        iss,
        aud,
        iat,
        exp,
    };
    encode(&header, &claims, encoding_key).expect("sign jwt")
}

async fn spawn_sso_mock_server(
    encoding_key: EncodingKey,
    jwks_json: String,
    transfer_payload: Arc<Mutex<Option<(String, String)>>>,
) -> (String, Arc<Mutex<bool>>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind sso");
    let addr = listener.local_addr().expect("sso addr");
    let origin = format!("http://127.0.0.1:{}", addr.port());
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("epoch")
        .as_secs();
    // Real Cloudflare Access metadata JWTs omit `exp` and rely on `iat`.
    let metadata_jwt = sign_test_jwt(
        &encoding_key,
        "torii-test-kid",
        &origin,
        &origin,
        "aud-torii-ssh",
        Some(now_secs),
        None,
    );
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    let poll_count = Arc::new(Mutex::new(0usize));
    let saw_metadata_request_header = Arc::new(Mutex::new(false));
    let saw_flag = saw_metadata_request_header.clone();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = task_cancel.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else {
                        break;
                    };
                    let meta = metadata_jwt.clone();
                    let jwks = jwks_json.clone();
                    let payload = transfer_payload.clone();
                    let counter = poll_count.clone();
                    let saw_header = saw_metadata_request_header.clone();
                    tokio::spawn(async move {
                        let mut buffer = vec![0u8; 4096];
                        let Ok(read_len) = stream.read(&mut buffer).await else {
                            return;
                        };
                        let request = String::from_utf8_lossy(&buffer[..read_len]);
                        let mut parts = request.lines().next().unwrap_or_default().split_whitespace();
                        let method = parts.next().unwrap_or_default();
                        let path = parts.next().unwrap_or_default();
                        if method == "HEAD" && path == "/" {
                            let has_header = request.lines().any(|line| {
                                line.to_ascii_lowercase()
                                    .starts_with("cf-access-metadata-request: true")
                            });
                            if has_header && let Ok(mut guard) = saw_header.lock() {
                                *guard = true;
                            }
                            write_http_response(
                                &mut stream,
                                "200 OK",
                                &[("cf-access-metadata", &meta)],
                                "",
                            )
                            .await;
                        } else if method == "GET" && path == "/cdn-cgi/access/certs" {
                            write_http_response(
                                &mut stream,
                                "200 OK",
                                &[("content-type", "application/json")],
                                &jwks,
                            )
                            .await;
                        } else if method == "GET" && path.starts_with("/transfer/") {
                            let current = {
                                let mut guard = counter.lock().expect("poll lock");
                                *guard += 1;
                                *guard
                            };
                            let maybe_payload = payload.lock().expect("payload lock").clone();
                            if current == 1 {
                                write_http_response(&mut stream, "204 No Content", &[], "").await;
                            } else if current == 2 {
                                write_http_response(&mut stream, "408 Request Timeout", &[], "")
                                    .await;
                            } else if current == 3 {
                                write_http_response(&mut stream, "504 Gateway Timeout", &[], "")
                                    .await;
                            } else if let Some((ciphertext, service_key)) = maybe_payload {
                                write_http_response(
                                    &mut stream,
                                    "200 OK",
                                    &[("service-public-key", &service_key)],
                                    &ciphertext,
                                )
                                .await;
                            } else {
                                write_http_response(&mut stream, "404 Not Found", &[], "").await;
                            }
                        } else {
                            write_http_response(&mut stream, "404 Not Found", &[], "").await;
                        }
                    });
                }
            }
        }
    });

    (origin, saw_flag, cancel)
}

#[tokio::test]
async fn interactive_sso_edge_token_transfer_validates_jwt_and_rejects_expired() {
    let (keypair, _) = generate_ed25519_keypair();
    // RFC 8410 OneAsymmetricKey / PKCS#8 DER prefix for a raw 32-byte Ed25519 seed.
    const ED25519_PKCS8_PREFIX: &[u8] = &[
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    let mut pkcs8_der = Vec::with_capacity(ED25519_PKCS8_PREFIX.len() + 32);
    pkcs8_der.extend_from_slice(ED25519_PKCS8_PREFIX);
    pkcs8_der.extend_from_slice(&keypair.private.to_bytes());
    let encoding_key = EncodingKey::from_ed_der(&pkcs8_der);
    let public_x = URL_SAFE_NO_PAD.encode(keypair.public.as_ref());
    let jwks_json = json!({
        "keys": [{
            "kty": "OKP",
            "crv": "Ed25519",
            "kid": "torii-test-kid",
            "alg": "EdDSA",
            "use": "sig",
            "x": public_x
        }]
    })
    .to_string();

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("epoch")
        .as_secs();

    let mut service_secret_bytes = [0u8; 32];
    getrandom::fill(&mut service_secret_bytes).expect("entropy");
    let service_secret = BoxSecretKey::from(service_secret_bytes);

    let transfer_payload = Arc::new(Mutex::new(None));
    let (origin, saw_metadata_request_header, sso_cancel) =
        spawn_sso_mock_server(encoding_key.clone(), jwks_json, transfer_payload.clone()).await;

    let valid_app_jwt = sign_test_jwt(
        &encoding_key,
        "torii-test-kid",
        &origin,
        &origin,
        "aud-torii-ssh",
        Some(now_secs),
        Some(now_secs + 600),
    );
    let expired_app_jwt = sign_test_jwt(
        &encoding_key,
        "torii-test-kid",
        &origin,
        &origin,
        "aud-torii-ssh",
        Some(now_secs.saturating_sub(300)),
        Some(now_secs.saturating_sub(120)),
    );
    let wrong_iss_app_jwt = sign_test_jwt(
        &encoding_key,
        "torii-test-kid",
        &origin,
        "https://evil.cloudflareaccess.com",
        "aud-torii-ssh",
        Some(now_secs),
        Some(now_secs + 600),
    );

    let launched_url = Arc::new(Mutex::new(None));
    let launcher = MockLauncher {
        service_secret: service_secret.clone(),
        app_jwt: valid_app_jwt.clone(),
        transfer_payload: transfer_payload.clone(),
        launched_url: launched_url.clone(),
    };
    let sso_config = CloudflareSsoConfig {
        target_origin: origin.clone(),
        transfer_origin_override: Some(origin),
        allow_insecure_loopback: true,
        timeout: Duration::from_secs(10),
        poll_interval: Duration::from_millis(20),
    };

    let bundle = acquire_sso_token(&sso_config, &launcher, CancellationToken::new())
        .await
        .expect("sso happy path");
    assert!(*saw_metadata_request_header.lock().expect("header lock"));
    assert_eq!(bundle.app_token.expose_secret(), valid_app_jwt);
    assert!(
        launched_url
            .lock()
            .expect("url lock")
            .as_deref()
            .is_some_and(|url| url.contains("edge_token_transfer=true"))
    );

    // Feed the acquired JWT into the WebSocket-to-SSH bridge and echo over SSH.
    let (ws_addr, ws_cancel) = spawn_ws_ssh_bridge("jwt".into(), valid_app_jwt).await;
    let jwt_headers = build_jwt_headers(&bundle.app_token);
    let adapter = connect_ws_url(
        &format!("ws://127.0.0.1:{}", ws_addr.port()),
        &jwt_headers,
        Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .expect("ws jwt connect");
    let server = ServerProfile {
        id: ServerId::generate(),
        folder_id: None,
        name: "CF SSO".into(),
        host: "127.0.0.1".into(),
        port: ws_addr.port(),
        username: Some("cfuser".into()),
        identity_id: None,
        auth_method: None,
        secret_ref: None,
        passphrase_ref: None,
        transport: TransportKind::DirectTcp,
        keepalive: KeepalivePolicy::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    let credentials = ResolvedCredentials {
        username: "cfuser".into(),
        auth: ResolvedAuth::Password(SecretString::new("cfpass")),
    };
    let checker = Arc::new(HostKeyChecker::new(
        "127.0.0.1",
        ws_addr.port(),
        Arc::new(MemoryHostKeys::default()),
        Arc::new(TrustOnceVerifier),
        TrustOnceCache::new(),
    ));
    let handle = handshake_and_auth(
        adapter,
        &server,
        &credentials,
        checker,
        Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .expect("ssh over sso ws");
    let mut channel = handle.channel_open_session().await.expect("open channel");
    channel
        .request_pty(false, "xterm-256color", 80, 24, 0, 0, &[])
        .await
        .expect("pty");
    channel.request_shell(false).await.expect("shell");
    channel.data(&b"cf-sso-ok"[..]).await.expect("send");
    let echoed = channel.wait().await.expect("recv");
    assert!(matches!(echoed, russh::ChannelMsg::Data { data } if data.as_ref() == b"cf-sso-ok"));
    ws_cancel.cancel();

    // Expired app_token must be rejected.
    let expired_launcher = MockLauncher {
        service_secret: service_secret.clone(),
        app_jwt: expired_app_jwt,
        transfer_payload: transfer_payload.clone(),
        launched_url: Arc::new(Mutex::new(None)),
    };
    let expired_err = acquire_sso_token(&sso_config, &expired_launcher, CancellationToken::new())
        .await
        .expect_err("expired jwt must fail");
    assert!(matches!(expired_err, DomainError::CloudflareAuthFailed(_)));

    // Mismatched app_token issuer must be rejected.
    let wrong_iss_launcher = MockLauncher {
        service_secret: service_secret.clone(),
        app_jwt: wrong_iss_app_jwt,
        transfer_payload,
        launched_url: Arc::new(Mutex::new(None)),
    };
    let wrong_iss_err =
        acquire_sso_token(&sso_config, &wrong_iss_launcher, CancellationToken::new())
            .await
            .expect_err("wrong issuer jwt must fail");
    assert!(matches!(
        wrong_iss_err,
        DomainError::CloudflareAuthFailed(_)
    ));

    // Cancelled token aborts cleanly.
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let cancel_err = acquire_sso_token(&sso_config, &expired_launcher, cancelled)
        .await
        .expect_err("cancelled sso must fail");
    assert_eq!(cancel_err, DomainError::Cancelled);

    sso_cancel.cancel();

    // Untrusted auth_domain (non-Cloudflare suffix) must be rejected before JWKS fetch.
    let evil_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind evil");
    let evil_addr = evil_listener.local_addr().expect("evil addr");
    let evil_origin = format!("http://127.0.0.1:{}", evil_addr.port());
    let evil_meta = sign_test_jwt(
        &encoding_key,
        "torii-test-kid",
        "https://attacker.example",
        "https://attacker.example",
        "aud-torii-ssh",
        Some(now_secs),
        None,
    );
    let evil_task = tokio::spawn(async move {
        if let Ok((mut stream, _)) = evil_listener.accept().await {
            let mut buf = [0u8; 1024];
            drop(stream.read(&mut buf).await);
            write_http_response(
                &mut stream,
                "200 OK",
                &[("cf-access-metadata", &evil_meta)],
                "",
            )
            .await;
        }
    });
    let evil_config = CloudflareSsoConfig {
        target_origin: evil_origin,
        transfer_origin_override: None,
        allow_insecure_loopback: true,
        timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(20),
    };
    let evil_err = acquire_sso_token(&evil_config, &expired_launcher, CancellationToken::new())
        .await
        .expect_err("untrusted auth_domain must fail");
    assert!(matches!(evil_err, DomainError::CloudflareAuthFailed(_)));
    drop(evil_task);

    // HTTP 302 login redirect on WebSocket upgrade must classify as CloudflareAuthFailed.
    let redirect_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind redirect");
    let redirect_addr = redirect_listener.local_addr().expect("redirect addr");
    let redirect_task = tokio::spawn(async move {
        if let Ok((mut stream, _)) = redirect_listener.accept().await {
            let mut buf = [0u8; 1024];
            drop(stream.read(&mut buf).await);
            write_http_response(
                &mut stream,
                "302 Found",
                &[("Location", "https://team.cloudflareaccess.com/login")],
                "",
            )
            .await;
        }
    });
    let redirect_err = connect_ws_url(
        &format!("ws://127.0.0.1:{}", redirect_addr.port()),
        &[],
        Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .err()
    .expect("302 redirect must fail");
    assert!(matches!(redirect_err, DomainError::CloudflareAuthFailed(_)));
    drop(redirect_task);
}
