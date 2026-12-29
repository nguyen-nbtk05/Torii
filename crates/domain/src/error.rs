//! Typed domain error definitions shared across workspace crates.

use thiserror::Error;

/// Shared result alias returning [`DomainError`].
pub type DomainResult<T> = Result<T, DomainError>;

/// Structured, cross-crate error hierarchy for Torii domain operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DomainError {
    #[error("validation failed: {0}")]
    Validation(String),

    #[error("resource not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("database corrupted and quarantined at {backup_path}")]
    DatabaseCorrupted { backup_path: String },

    #[error("OS keyring is unavailable")]
    KeyringUnavailable,

    #[error("secret not found for reference")]
    SecretNotFound,

    #[error("transport error: {0}")]
    Transport(String),

    #[error("authentication failed: {0}")]
    AuthFailed(String),

    #[error("host key is revoked and connection is blocked")]
    HostKeyRevoked,

    #[error("host key was rejected by user")]
    HostKeyRejected,

    #[error("host key mismatch (stored: {stored_fingerprint}, presented: {presented_fingerprint})")]
    HostKeyMismatch {
        stored_fingerprint: String,
        presented_fingerprint: String,
    },

    #[error("ProxyJump cycle detected: {0}")]
    ProxyJumpCycle(String),

    #[error("Cloudflare Access authentication failed: {0}")]
    CloudflareAuthFailed(String),

    #[error("operation cancelled")]
    Cancelled,

    #[error("operation timed out: {0}")]
    Timeout(String),

    #[error("terminal error: {0}")]
    Terminal(String),

    #[error("path traversal rejected: {0}")]
    PathTraversalRejected(String),

    #[error("SFTP protocol error: {0}")]
    SftpProtocol(String),

    #[error("remote file is {size_bytes} bytes, exceeding the {limit_bytes} byte limit")]
    RemoteFileTooLarge { size_bytes: u64, limit_bytes: u64 },

    #[error("binary files are unsupported by the text editor")]
    BinaryFileUnsupported,

    #[error("remote file changed (expected SHA-256: {expected_sha256}, actual: {actual_sha256})")]
    RemoteConflict {
        expected_sha256: String,
        actual_sha256: String,
    },

    #[error("atomic write unavailable: {reason}")]
    AtomicWriteUnavailable { reason: String },

    #[error("port forwarding bind failed: {0}")]
    PortForwardBindFailed(String),

    #[error("SOCKS5 protocol error: {0}")]
    Socks5Protocol(String),

    #[error("missing snippet placeholder: {0}")]
    SnippetPlaceholderMissing(String),

    #[error("monitor unavailable: {0}")]
    MonitorUnavailable(String),

    #[error("local PTY spawn failed: {0}")]
    PtySpawnFailed(String),

    #[error("local PTY I/O error: {0}")]
    PtyIo(String),

    #[error("remote desktop protocol error: {0}")]
    RemoteDesktopProtocol(String),

    #[error("remote desktop authentication failed: {0}")]
    RemoteDesktopAuthFailed(String),

    #[error(
        "remote desktop TLS certificate mismatch (expected: {expected_fingerprint}, presented: {presented_fingerprint})"
    )]
    RemoteDesktopTlsMismatch {
        expected_fingerprint: String,
        presented_fingerprint: String,
    },

    #[error("invalid backup format: {0}")]
    BackupFormatInvalid(String),

    #[error("backup authentication failed")]
    BackupAuthenticationFailed,

    #[error("local vault is locked")]
    VaultLocked,

    #[error("sync backend error: {0}")]
    SyncBackend(String),

    #[error("sync conflict: {0}")]
    SyncConflict(String),

    #[error(
        "sync requires rebootstrap (last sync: {last_sync_at_ms}, tombstone horizon: {tombstone_horizon_ms})"
    )]
    SyncRebootstrapRequired {
        last_sync_at_ms: i64,
        tombstone_horizon_ms: i64,
    },

    #[error("sync cryptography error: {0}")]
    SyncCrypto(String),
}
