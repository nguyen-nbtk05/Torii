//! SSH client, SFTP transfer pipeline, SSH agent, ProxyJump,
//! Cloudflare Access WebSocket TLS tunnel, port forwarding, and connection pooling.

pub mod auth;
pub mod forward;
pub mod pool;
pub mod sftp;
pub mod snippet;
pub mod transport;

pub use auth::host_key::{
    HostKeyChecker, TrustOnceCache, compute_sha256_fingerprint, matches_hashed_host,
};
pub use auth::{ResolvedAuth, ResolvedCredentials, authenticate_session, resolve_credentials};
pub use pool::{PoolDependencies, PooledSession, SessionPool, ShellChannel, ShellEvent};
pub use transport::{
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_KEEPALIVE_INTERVAL,
    DEFAULT_KEEPALIVE_MAX_MISSED, ToriiClientHandler, build_client_config, connect_direct_tcp,
    handshake_and_auth,
};
