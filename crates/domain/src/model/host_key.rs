//! Host-key persistence records, verification results, and import summaries.

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::DomainError;
use crate::model::ids::HostKeyId;

/// Host pattern encoding stored in the `host_keys` SQLite table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostPatternKind {
    Exact,
    #[serde(rename = "hashed_hmac_sha1")]
    HashedHmac,
}

impl HostPatternKind {
    /// Return the canonical database string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::HashedHmac => "hashed_hmac_sha1",
        }
    }
}

impl fmt::Display for HostPatternKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for HostPatternKind {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "exact" => Ok(Self::Exact),
            "hashed_hmac_sha1" => Ok(Self::HashedHmac),
            other => Err(DomainError::Validation(format!(
                "unknown host pattern kind: {other}"
            ))),
        }
    }
}

/// Trust state of a known host key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustState {
    Trusted,
    Revoked,
}

impl TrustState {
    /// Return the canonical database string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Revoked => "revoked",
        }
    }
}

impl fmt::Display for TrustState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for TrustState {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "trusted" => Ok(Self::Trusted),
            "revoked" => Ok(Self::Revoked),
            other => Err(DomainError::Validation(format!(
                "unknown trust state: {other}"
            ))),
        }
    }
}

/// Persisted SSH server public key record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostKeyRecord {
    pub id: HostKeyId,
    pub host_pattern_kind: HostPatternKind,
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub public_key_blob: Vec<u8>,
    pub fingerprint_sha256: String,
    pub trust_state: TrustState,
    pub first_seen_ms: i64,
    pub last_seen_ms: i64,
}

impl HostKeyRecord {
    /// The security identity used for sync and restore, independent of a device's row ID.
    pub fn natural_key(&self) -> HostKeyNaturalKey {
        HostKeyNaturalKey::new(
            self.host_pattern_kind,
            &self.host,
            self.port,
            &self.algorithm,
            &self.fingerprint_sha256,
        )
    }

    /// Validate host-key record invariants matching the SQLite contract.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.host.trim().is_empty() {
            return Err(DomainError::Validation(
                "host-key host must not be empty".into(),
            ));
        }
        if self.algorithm.trim().is_empty() {
            return Err(DomainError::Validation(
                "host-key algorithm must not be empty".into(),
            ));
        }
        if self.public_key_blob.is_empty() {
            return Err(DomainError::Validation(
                "host-key public key blob must not be empty".into(),
            ));
        }
        if self.fingerprint_sha256.trim().is_empty() {
            return Err(DomainError::Validation(
                "host-key fingerprint must not be empty".into(),
            ));
        }
        match self.host_pattern_kind {
            HostPatternKind::Exact => {
                if self.port == 0 {
                    return Err(DomainError::Validation(
                        "exact host-key record requires a non-zero port".into(),
                    ));
                }
            }
            HostPatternKind::HashedHmac => {
                if self.port != 0 {
                    return Err(DomainError::Validation(
                        "hashed_hmac_sha1 host-key record must store port 0".into(),
                    ));
                }
                if !self.host.starts_with("|1|") {
                    return Err(DomainError::Validation(
                        "hashed_hmac_sha1 host-key record must start with '|1|'".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Canonical identity of a particular SSH host public key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostKeyNaturalKey {
    pub host_pattern_kind: HostPatternKind,
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint_sha256: String,
}

impl HostKeyNaturalKey {
    pub fn new(
        host_pattern_kind: HostPatternKind,
        host: &str,
        port: u16,
        algorithm: &str,
        fingerprint_sha256: &str,
    ) -> Self {
        Self {
            host_pattern_kind,
            host: match host_pattern_kind {
                HostPatternKind::Exact => normalize_exact_host(host),
                HostPatternKind::HashedHmac => host.to_owned(),
            },
            port,
            algorithm: algorithm.to_owned(),
            fingerprint_sha256: fingerprint_sha256.to_owned(),
        }
    }

    /// Stable, path-safe SHA-256 object ID. Length framing makes tuple boundaries unambiguous.
    pub fn sync_entity_id(&self) -> String {
        let mut hasher = Sha256::new();
        let port = self.port.to_be_bytes();
        for value in [
            self.host_pattern_kind.as_str().as_bytes(),
            self.host.as_bytes(),
            port.as_slice(),
            self.algorithm.as_bytes(),
            self.fingerprint_sha256.as_bytes(),
        ] {
            hasher.update((value.len() as u64).to_be_bytes());
            hasher.update(value);
        }
        let mut result = String::with_capacity(64);
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for byte in hasher.finalize() {
            result.push(char::from(HEX[(byte >> 4) as usize]));
            result.push(char::from(HEX[(byte & 0x0f) as usize]));
        }
        result
    }
}

/// Result of comparing a presented SSH server key against stored records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyCheckResult {
    Matched,
    Revoked {
        stored_fingerprint: String,
    },
    Unknown,
    Mismatch {
        stored_fingerprint: String,
        presented_fingerprint: String,
    },
}

/// User decision returned by a [`crate::traits::ssh::HostKeyVerifier`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyDecision {
    TrustAndSave,
    TrustOnce,
    ReplaceStored,
    Reject,
}

impl HostKeyCheckResult {
    /// Return whether a user decision is permitted for this verification result.
    ///
    /// Revoked keys never allow trust or replacement; mismatched keys only allow
    /// explicit replacement or rejection.
    pub fn allows_decision(&self, decision: HostKeyDecision) -> bool {
        match self {
            Self::Matched => true,
            Self::Revoked { .. } => decision == HostKeyDecision::Reject,
            Self::Unknown => matches!(
                decision,
                HostKeyDecision::TrustAndSave
                    | HostKeyDecision::TrustOnce
                    | HostKeyDecision::Reject
            ),
            Self::Mismatch { .. } => {
                matches!(
                    decision,
                    HostKeyDecision::ReplaceStored | HostKeyDecision::Reject
                )
            }
        }
    }
}

/// Prompt payload presented to the UI or verifier callback when checking a host key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyPrompt {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub public_key_blob: Vec<u8>,
    pub fingerprint_sha256: String,
    pub check_result: HostKeyCheckResult,
}

/// Summary counts returned by the one-way OpenSSH `known_hosts` importer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownHostsImportSummary {
    pub imported: usize,
    pub revoked: usize,
    pub skipped_existing: usize,
    pub skipped_comments: usize,
    pub skipped_unsupported: usize,
}

/// Normalize an exact host name, including bracketed address input.
pub fn normalize_exact_host(host: &str) -> String {
    let normalized = host.trim().to_ascii_lowercase();
    normalized
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(&normalized)
        .to_owned()
}

/// Format a canonical OpenSSH host target (`host` for port 22, `[host]:port` otherwise).
pub fn canonical_openssh_host(host: &str, port: u16) -> String {
    let bare = normalize_exact_host(host);
    if port == 22 {
        bare
    } else {
        format!("[{bare}]:{port}")
    }
}
