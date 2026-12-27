//! SSH client, SFTP transfer pipeline, SSH agent, ProxyJump,
//! Cloudflare Access WebSocket TLS tunnel, port forwarding, and connection pooling.

pub mod auth;
pub mod forward;
pub mod monitor_runner;
pub mod pool;
pub mod sftp;
pub mod snippet;
pub mod transport;

pub use auth::cloudflare_sso::{
    CloudflareSsoConfig, SsoTokenBundle, acquire_sso_token, decrypt_edge_token_payload,
    encrypt_edge_token_envelope,
};
pub use auth::host_key::{
    HostKeyChecker, TrustOnceCache, compute_sha256_fingerprint, matches_hashed_host,
};
pub use auth::{ResolvedAuth, ResolvedCredentials, authenticate_session, resolve_credentials};
pub use monitor_runner::PooledCommandRunner;
pub use pool::{
    PoolDependencies, PooledSession, SessionPool, ShellChannel, ShellEvent, ShellReader,
    ShellWriter,
};
pub use transport::cloudflare_ws::{
    WebSocketStreamAdapter, build_jwt_headers, build_service_token_headers, connect_cloudflare_ws,
    connect_ws_url, ensure_rustls_ring_provider,
};
pub use transport::{
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_KEEPALIVE_INTERVAL,
    DEFAULT_KEEPALIVE_MAX_MISSED, SessionLifecycle, SshClientHandler, build_client_config,
    connect_direct_tcp, handshake_and_auth, handshake_and_auth_with_lifecycle,
};
