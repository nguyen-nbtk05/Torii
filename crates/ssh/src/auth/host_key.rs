//! Pre-authentication SSH host-key verification with exact, hashed HMAC-SHA1,
//! monotonic revocation, and `TrustOnce` session memory semantics.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use domain::model::{
    HostKeyCheckResult, HostKeyDecision, HostKeyId, HostKeyPrompt, HostKeyRecord, HostPatternKind,
    TrustState, canonical_openssh_host,
};
use domain::traits::{HostKeyRepository, HostKeyVerifier};
use domain::{DomainError, DomainResult};
use hmac::{Hmac, KeyInit, Mac};
use russh::keys::PublicKey;
use sha1::Sha1;
use sha2::{Digest, Sha256};

const SHA1_DIGEST_LEN: usize = 20;

/// Compute an OpenSSH SHA-256 fingerprint (`SHA256:<base64_no_pad>`).
pub fn compute_sha256_fingerprint(public_key_blob: &[u8]) -> String {
    let digest = Sha256::digest(public_key_blob);
    format!("SHA256:{}", STANDARD_NO_PAD.encode(digest))
}

/// Check whether an OpenSSH HMAC-SHA1 hashed host token (`|1|<salt>|<hash>`)
/// matches `canonical_target` (`host` for port 22, `[host]:port` otherwise).
pub fn matches_hashed_host(token: &str, canonical_target: &str) -> DomainResult<bool> {
    let rest = token
        .strip_prefix("|1|")
        .ok_or_else(|| DomainError::Validation("hashed host entry must start with '|1|'".into()))?;
    let (salt_base64, hash_base64) = rest
        .split_once('|')
        .ok_or_else(|| DomainError::Validation("hashed host entry is missing digest".into()))?;
    let salt = STANDARD
        .decode(salt_base64)
        .map_err(|err| DomainError::Validation(format!("invalid hashed host salt: {err}")))?;
    let expected_hash = STANDARD
        .decode(hash_base64)
        .map_err(|err| DomainError::Validation(format!("invalid hashed host digest: {err}")))?;
    if salt.is_empty() || expected_hash.len() != SHA1_DIGEST_LEN {
        return Err(DomainError::Validation(
            "invalid hashed host salt or HMAC-SHA1 digest length".into(),
        ));
    }
    let mut mac = Hmac::<Sha1>::new_from_slice(&salt)
        .map_err(|err| DomainError::Validation(format!("invalid HMAC-SHA1 key: {err}")))?;
    mac.update(canonical_target.as_bytes());
    Ok(mac.verify_slice(&expected_hash).is_ok())
}

type HostKeyTargetKey = (String, u16, String);

/// In-memory cache holding `TrustOnce` fingerprints for the current process run.
#[derive(Debug, Default, Clone)]
pub struct TrustOnceCache {
    entries: Arc<RwLock<HashMap<HostKeyTargetKey, String>>>,
}

impl TrustOnceCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lookup(&self, host: &str, port: u16, algorithm: &str) -> Option<String> {
        let key = (normalize_host(host), port, algorithm.to_string());
        self.entries
            .read()
            .ok()
            .and_then(|map| map.get(&key).cloned())
    }

    pub fn insert(&self, host: &str, port: u16, algorithm: &str, fingerprint: String) {
        let key = (normalize_host(host), port, algorithm.to_string());
        if let Ok(mut map) = self.entries.write() {
            map.insert(key, fingerprint);
        }
    }

    pub fn remove(&self, host: &str, port: u16, algorithm: &str) {
        let key = (normalize_host(host), port, algorithm.to_string());
        if let Ok(mut map) = self.entries.write() {
            map.remove(&key);
        }
    }
}

fn normalize_host(host: &str) -> String {
    let trimmed = host.trim().to_ascii_lowercase();
    trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(&trimmed)
        .to_string()
}

fn current_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Stateful pre-auth host-key verifier invoked inside `russh::client::Handler::check_server_key`.
pub struct HostKeyChecker {
    host: String,
    port: u16,
    repository: Arc<dyn HostKeyRepository>,
    verifier: Arc<dyn HostKeyVerifier>,
    trust_once: TrustOnceCache,
    last_error: Mutex<Option<DomainError>>,
}

impl HostKeyChecker {
    pub fn new(
        host: impl Into<String>,
        port: u16,
        repository: Arc<dyn HostKeyRepository>,
        verifier: Arc<dyn HostKeyVerifier>,
        trust_once: TrustOnceCache,
    ) -> Self {
        Self {
            host: normalize_host(&host.into()),
            port,
            repository,
            verifier,
            trust_once,
            last_error: Mutex::new(None),
        }
    }

    /// Take the detailed [`DomainError`] recorded when key verification rejected the server.
    pub fn take_last_error(&self) -> Option<DomainError> {
        self.last_error
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
    }

    fn record_error(&self, error: DomainError) -> DomainError {
        if let Ok(mut guard) = self.last_error.lock() {
            *guard = Some(error.clone());
        }
        error
    }

    /// Verify a presented SSH server public key before any credentials are transmitted.
    pub async fn verify_public_key(&self, public_key: &PublicKey) -> DomainResult<()> {
        let algorithm = public_key.algorithm().as_str().to_string();
        let public_key_blob = public_key.to_bytes().map_err(|err| {
            self.record_error(DomainError::Transport(format!("encode host key: {err}")))
        })?;
        let fingerprint = compute_sha256_fingerprint(&public_key_blob);
        let canonical = canonical_openssh_host(&self.host, self.port);

        let exact_rows = self
            .repository
            .find_exact(&self.host, self.port, &algorithm)
            .await
            .map_err(|err| self.record_error(err))?;
        let hashed_candidates = self
            .repository
            .list_hashed_by_algorithm(&algorithm)
            .await
            .map_err(|err| self.record_error(err))?;

        let mut matching_rows = exact_rows;
        for row in hashed_candidates {
            match matches_hashed_host(&row.host, &canonical) {
                Ok(true) => matching_rows.push(row),
                Ok(false) => {}
                Err(err) => return Err(self.record_error(err)),
            }
        }

        // Revoked entries are checked first and rejected unconditionally.
        if matching_rows.iter().any(|row| {
            row.trust_state == TrustState::Revoked && row.fingerprint_sha256 == fingerprint
        }) {
            return Err(self.record_error(DomainError::HostKeyRevoked));
        }

        // Check trusted database records first, then in-memory TrustOnce cache.
        let trusted_rows: Vec<&HostKeyRecord> = matching_rows
            .iter()
            .filter(|row| row.trust_state == TrustState::Trusted)
            .collect();

        if trusted_rows
            .iter()
            .any(|row| row.fingerprint_sha256 == fingerprint)
        {
            return Ok(());
        }

        if let Some(session_fp) = self.trust_once.lookup(&self.host, self.port, &algorithm) {
            if session_fp == fingerprint {
                return Ok(());
            }
            let check_result = HostKeyCheckResult::Mismatch {
                stored_fingerprint: session_fp.clone(),
                presented_fingerprint: fingerprint.clone(),
            };
            return self
                .prompt_and_apply(algorithm, public_key_blob, fingerprint, check_result)
                .await;
        }

        let check_result = if let Some(stored) = trusted_rows.first() {
            HostKeyCheckResult::Mismatch {
                stored_fingerprint: stored.fingerprint_sha256.clone(),
                presented_fingerprint: fingerprint.clone(),
            }
        } else {
            HostKeyCheckResult::Unknown
        };

        self.prompt_and_apply(algorithm, public_key_blob, fingerprint, check_result)
            .await
    }

    async fn prompt_and_apply(
        &self,
        algorithm: String,
        public_key_blob: Vec<u8>,
        fingerprint: String,
        check_result: HostKeyCheckResult,
    ) -> DomainResult<()> {
        let prompt = HostKeyPrompt {
            host: self.host.clone(),
            port: self.port,
            algorithm: algorithm.clone(),
            public_key_blob: public_key_blob.clone(),
            fingerprint_sha256: fingerprint.clone(),
            check_result: check_result.clone(),
        };

        let decision = self
            .verifier
            .verify(prompt)
            .await
            .map_err(|err| self.record_error(err))?;

        if !check_result.allows_decision(decision) {
            return Err(self.record_error(match check_result {
                HostKeyCheckResult::Revoked { .. } => DomainError::HostKeyRevoked,
                HostKeyCheckResult::Mismatch {
                    stored_fingerprint,
                    presented_fingerprint,
                } => DomainError::HostKeyMismatch {
                    stored_fingerprint,
                    presented_fingerprint,
                },
                HostKeyCheckResult::Unknown | HostKeyCheckResult::Matched => {
                    DomainError::HostKeyRejected
                }
            }));
        }

        let now_ms = current_epoch_ms();
        let record = HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: self.host.clone(),
            port: self.port,
            algorithm: algorithm.clone(),
            public_key_blob,
            fingerprint_sha256: fingerprint.clone(),
            trust_state: TrustState::Trusted,
            first_seen_ms: now_ms,
            last_seen_ms: now_ms,
        };

        match decision {
            HostKeyDecision::TrustAndSave => {
                self.repository
                    .save_trusted(&record)
                    .await
                    .map_err(|err| self.record_error(err))?;
                Ok(())
            }
            HostKeyDecision::TrustOnce => {
                self.trust_once
                    .insert(&self.host, self.port, &algorithm, fingerprint);
                Ok(())
            }
            HostKeyDecision::ReplaceStored => {
                self.repository
                    .replace_trusted_for_target(&record)
                    .await
                    .map_err(|err| self.record_error(err))?;
                // Drop any stale TrustOnce entry so deleting the stored key truly untrusts it.
                self.trust_once.remove(&self.host, self.port, &algorithm);
                Ok(())
            }
            HostKeyDecision::Reject => Err(self.record_error(match check_result {
                HostKeyCheckResult::Mismatch {
                    stored_fingerprint,
                    presented_fingerprint,
                } => DomainError::HostKeyMismatch {
                    stored_fingerprint,
                    presented_fingerprint,
                },
                _ => DomainError::HostKeyRejected,
            })),
        }
    }
}
