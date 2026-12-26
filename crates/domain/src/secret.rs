//! Zeroized, log-safe wrapper for in-memory secret values.

use core::fmt;
use zeroize::{Zeroize, ZeroizeOnDrop};

/// A secret string that zeroizes its heap buffer on drop, redacts itself in
/// `Debug` and `Display` output, and intentionally does not implement
/// `serde::Serialize` or `serde::Deserialize` to prevent accidental persistence
/// in SQLite, JSON configuration, logs, or telemetry.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SecretString {
    inner: String,
}

impl SecretString {
    /// Wrap a secret value so it will be zeroized when dropped.
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            inner: value.into(),
        }
    }

    /// Borrow the underlying plaintext secret for immediate cryptographic or
    /// authentication use. Never log, print, or serialize the returned slice.
    pub fn expose_secret(&self) -> &str {
        &self.inner
    }

    /// Return `true` when the wrapped secret has zero bytes.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Return the byte length of the wrapped secret.
    pub fn len(&self) -> usize {
        self.inner.len()
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

#[cfg(test)]
mod tests {
    use super::SecretString;

    #[test]
    fn redacts_debug_and_display() {
        let secret = SecretString::new("super-secret-token");
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
        assert_eq!(format!("{secret}"), "[REDACTED]");
        assert_eq!(secret.expose_secret(), "super-secret-token");
        assert_eq!(secret.len(), "super-secret-token".len());
        assert!(!secret.is_empty());
    }

    #[test]
    fn reports_empty_secret() {
        let secret = SecretString::from("");
        assert!(secret.is_empty());
        assert_eq!(secret.len(), 0);
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
    }
}
