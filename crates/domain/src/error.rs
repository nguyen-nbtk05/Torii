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
}
