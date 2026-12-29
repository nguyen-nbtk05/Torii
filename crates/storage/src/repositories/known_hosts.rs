//! Pure OpenSSH `known_hosts` parser, HMAC-SHA1 matcher, and one-way SQLite importer.

use std::fs;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use domain::model::{
    HostKeyId, HostPatternKind, KnownHostsImportSummary, TrustState, canonical_openssh_host,
};
use domain::{DomainError, DomainResult};
use hmac::{Hmac, KeyInit, Mac};
use rusqlite::{Connection, Transaction, params};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::db::StorageHandle;

const SHA1_DIGEST_LEN: usize = 20;

/// Compute an OpenSSH-formatted SHA-256 fingerprint (`SHA256:<base64_no_pad>`).
pub fn compute_sha256_fingerprint(public_key_blob: &[u8]) -> String {
    let digest = Sha256::digest(public_key_blob);
    format!("SHA256:{}", STANDARD_NO_PAD.encode(digest))
}

/// Parse an OpenSSH HMAC-SHA1 hashed host token (`|1|<base64_salt>|<base64_hmac_sha1>`).
pub fn parse_hashed_host_token(token: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let rest = token.strip_prefix("|1|")?;
    let (salt_base64, hash_base64) = rest.split_once('|')?;
    if hash_base64.contains('|') {
        return None;
    }
    let salt = STANDARD.decode(salt_base64).ok()?;
    let expected_hash = STANDARD.decode(hash_base64).ok()?;
    if salt.is_empty() || expected_hash.len() != SHA1_DIGEST_LEN {
        return None;
    }
    Some((salt, expected_hash))
}

/// Check whether an OpenSSH `|1|` hashed host entry matches `canonical_target`.
pub fn matches_hashed_host(token: &str, canonical_target: &str) -> DomainResult<bool> {
    let (salt, expected_hash) = parse_hashed_host_token(token).ok_or_else(|| {
        DomainError::Validation("invalid OpenSSH HMAC-SHA1 hashed host token".into())
    })?;
    let mut mac = Hmac::<Sha1>::new_from_slice(&salt)
        .map_err(|err| DomainError::Validation(format!("invalid HMAC-SHA1 salt: {err}")))?;
    mac.update(canonical_target.as_bytes());
    Ok(mac.verify_slice(&expected_hash).is_ok())
}

/// Encode a canonical OpenSSH host target into an HMAC-SHA1 `|1|<salt>|<hash>` token.
pub fn encode_hashed_host(canonical_target: &str, salt: &[u8]) -> DomainResult<String> {
    if salt.is_empty() {
        return Err(DomainError::Validation(
            "HMAC-SHA1 host hash salt must not be empty".into(),
        ));
    }
    let mut mac = Hmac::<Sha1>::new_from_slice(salt)
        .map_err(|err| DomainError::Validation(format!("invalid HMAC-SHA1 salt: {err}")))?;
    mac.update(canonical_target.as_bytes());
    let digest = mac.finalize().into_bytes();
    Ok(format!(
        "|1|{}|{}",
        STANDARD.encode(salt),
        STANDARD.encode(digest)
    ))
}

/// Parse a supported cleartext `known_hosts` host token (`host` or `[host]:port`).
fn parse_exact_host_token(token: &str) -> Option<(String, u16)> {
    if token.is_empty()
        || token.starts_with('|')
        || token.contains('*')
        || token.contains('?')
        || token.contains('!')
        || token.contains(char::is_whitespace)
    {
        return None;
    }

    if let Some(after_open) = token.strip_prefix('[') {
        let (host_part, port_part) = after_open.split_once("]:")?;
        let normalized = host_part.trim().to_ascii_lowercase();
        if normalized.is_empty() || normalized.contains('[') || normalized.contains(']') {
            return None;
        }
        let port: u16 = port_part.parse().ok()?;
        if port == 0 {
            return None;
        }
        Some((normalized, port))
    } else {
        if token.contains('[') || token.contains(']') {
            return None;
        }
        let normalized = token.trim().to_ascii_lowercase();
        if normalized.contains(':') {
            // Accept bare IPv6 literals for default port 22 (e.g., `::1`, `2001:db8::1`).
            return normalized
                .parse::<std::net::IpAddr>()
                .ok()
                .filter(std::net::IpAddr::is_ipv6)
                .map(|_| (normalized, 22));
        }
        Some((normalized, 22))
    }
}

#[derive(Debug, Clone)]
enum ParsedHostTarget {
    Exact { host: String, port: u16 },
    Hashed { token: String },
}

fn parse_host_token(token: &str) -> Option<ParsedHostTarget> {
    if token.starts_with('|') {
        parse_hashed_host_token(token).map(|_| ParsedHostTarget::Hashed {
            token: token.to_string(),
        })
    } else {
        parse_exact_host_token(token).map(|(host, port)| ParsedHostTarget::Exact { host, port })
    }
}

/// Read `~/.ssh/known_hosts` read-only and import supported entries into SQLite.
///
/// This function never modifies or writes back to the source file.
pub async fn import_known_hosts_file(
    handle: &StorageHandle,
    path: &Path,
    now_ms: i64,
) -> DomainResult<KnownHostsImportSummary> {
    let path = path.to_path_buf();
    let content = tokio::task::spawn_blocking(move || {
        fs::read_to_string(&path).map_err(|err| {
            DomainError::Storage(format!(
                "failed to read known_hosts file '{}': {err}",
                path.display()
            ))
        })
    })
    .await
    .map_err(|err| DomainError::Storage(format!("known_hosts reader task failed: {err}")))??;
    import_known_hosts(handle, &content, now_ms).await
}

/// Import `known_hosts` text atomically in a single SQLite transaction.
///
/// Enforces monotonic revocation (`revoked` rows are never downgraded to `trusted`,
/// and `@revoked` upgrades matching `trusted` rows to `revoked`). If any `@revoked`
/// entry contains an unsupported host pattern (wildcard, negated, unrecognized hash,
/// or malformed syntax), the entire transaction rolls back and returns an error.
pub async fn import_known_hosts(
    handle: &StorageHandle,
    content: &str,
    now_ms: i64,
) -> DomainResult<KnownHostsImportSummary> {
    let owned = content.to_string();
    handle
        .with_connection(move |connection| {
            import_known_hosts_on_connection(connection, &owned, now_ms)
        })
        .await
}

pub(crate) fn import_known_hosts_on_connection(
    connection: &mut Connection,
    content: &str,
    now_ms: i64,
) -> DomainResult<KnownHostsImportSummary> {
    let transaction = connection.transaction().map_err(|err| {
        DomainError::Storage(format!(
            "failed to begin known_hosts import transaction: {err}"
        ))
    })?;

    let mut summary = KnownHostsImportSummary::default();

    for (index, raw_line) in content.lines().enumerate() {
        let line_number = index + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            summary.skipped_comments += 1;
            continue;
        }

        let mut fields = line.split_whitespace();
        let Some(first_token) = fields.next() else {
            summary.skipped_comments += 1;
            continue;
        };

        if first_token.eq_ignore_ascii_case("@revoked") {
            let hosts_field = fields.next().ok_or_else(|| {
                DomainError::Validation(format!(
                    "known_hosts line {line_number}: @revoked entry is missing host list"
                ))
            })?;
            let algorithm = fields.next().ok_or_else(|| {
                DomainError::Validation(format!(
                    "known_hosts line {line_number}: @revoked entry is missing key algorithm"
                ))
            })?;
            let key_base64 = fields.next().ok_or_else(|| {
                DomainError::Validation(format!(
                    "known_hosts line {line_number}: @revoked entry is missing public key"
                ))
            })?;
            let blob = STANDARD.decode(key_base64).map_err(|err| {
                DomainError::Validation(format!(
                    "known_hosts line {line_number}: invalid @revoked public key base64: {err}"
                ))
            })?;
            if blob.is_empty() {
                return Err(DomainError::Validation(format!(
                    "known_hosts line {line_number}: @revoked public key blob is empty"
                )));
            }
            let fingerprint = compute_sha256_fingerprint(&blob);

            for host_token in hosts_field.split(',') {
                let target = parse_host_token(host_token).ok_or_else(|| {
                    DomainError::Validation(format!(
                        "known_hosts line {line_number}: unsupported or malformed @revoked host pattern '{host_token}'"
                    ))
                })?;
                let changed = apply_revoked_entry(
                    &transaction,
                    &target,
                    algorithm,
                    &blob,
                    &fingerprint,
                    now_ms,
                )?;
                if changed {
                    summary.revoked += 1;
                } else {
                    summary.skipped_existing += 1;
                }
            }
            continue;
        }

        if first_token.starts_with('@') {
            summary.skipped_unsupported += 1;
            continue;
        }

        let (Some(algorithm), Some(key_base64)) = (fields.next(), fields.next()) else {
            summary.skipped_unsupported += 1;
            continue;
        };
        let Ok(blob) = STANDARD.decode(key_base64) else {
            summary.skipped_unsupported += 1;
            continue;
        };
        if blob.is_empty() {
            summary.skipped_unsupported += 1;
            continue;
        }
        let fingerprint = compute_sha256_fingerprint(&blob);

        let tokens: Vec<&str> = first_token.split(',').collect();
        if tokens.iter().any(|token| token.starts_with('!')) {
            // OpenSSH negated patterns apply to the entire host list on the line;
            // skip the line instead of importing positive siblings as trusted.
            summary.skipped_unsupported += 1;
            continue;
        }

        for host_token in tokens {
            let Some(target) = parse_host_token(host_token) else {
                summary.skipped_unsupported += 1;
                continue;
            };
            let inserted = apply_trusted_entry(
                &transaction,
                &target,
                algorithm,
                &blob,
                &fingerprint,
                now_ms,
            )?;
            if inserted {
                summary.imported += 1;
            } else {
                summary.skipped_existing += 1;
            }
        }
    }

    transaction.commit().map_err(|err| {
        DomainError::Storage(format!(
            "failed to commit known_hosts import transaction: {err}"
        ))
    })?;

    Ok(summary)
}

fn apply_revoked_entry(
    transaction: &Transaction<'_>,
    target: &ParsedHostTarget,
    algorithm: &str,
    blob: &[u8],
    fingerprint: &str,
    now_ms: i64,
) -> DomainResult<bool> {
    let mut upgraded_any = false;
    let (pattern_kind, host, port) = match target {
        ParsedHostTarget::Exact { host, port } => {
            // Upgrade matching exact trusted rows.
            let exact_updated = transaction
                .execute(
                    "UPDATE host_keys SET trust_state = 'revoked', last_seen_ms = ?1
                     WHERE host_pattern_kind = 'exact' AND host = ?2 AND port = ?3
                       AND algorithm = ?4 AND fingerprint_sha256 = ?5 AND trust_state = 'trusted'",
                    params![now_ms, host, *port as i64, algorithm, fingerprint],
                )
                .map_err(|err| {
                    DomainError::Storage(format!("failed to revoke exact key: {err}"))
                })?;
            if exact_updated > 0 {
                upgraded_any = true;
            }

            // Upgrade any matching hashed trusted rows.
            let canonical = canonical_openssh_host(host, *port);
            let hashed_ids = find_matching_hashed_ids(
                transaction,
                algorithm,
                Some(fingerprint),
                Some(TrustState::Trusted),
                &canonical,
            )?;
            for row_id in hashed_ids {
                transaction
                    .execute(
                        "UPDATE host_keys SET trust_state = 'revoked', last_seen_ms = ?1 WHERE id = ?2",
                        params![now_ms, row_id],
                    )
                    .map_err(|err| {
                        DomainError::Storage(format!("failed to revoke hashed key: {err}"))
                    })?;
                upgraded_any = true;
            }
            (HostPatternKind::Exact, host.as_str(), *port)
        }
        ParsedHostTarget::Hashed { token } => {
            // Upgrade matching hashed trusted rows.
            let hashed_updated = transaction
                .execute(
                    "UPDATE host_keys SET trust_state = 'revoked', last_seen_ms = ?1
                     WHERE host_pattern_kind = 'hashed_hmac_sha1' AND host = ?2 AND port = 0
                       AND algorithm = ?3 AND fingerprint_sha256 = ?4 AND trust_state = 'trusted'",
                    params![now_ms, token, algorithm, fingerprint],
                )
                .map_err(|err| {
                    DomainError::Storage(format!("failed to revoke matching hashed key: {err}"))
                })?;
            if hashed_updated > 0 {
                upgraded_any = true;
            }

            // Upgrade any exact trusted rows matched by this hashed revocation token.
            let mut stmt = transaction
                .prepare(
                    "SELECT id, host, port FROM host_keys
                     WHERE host_pattern_kind = 'exact' AND algorithm = ?1
                       AND fingerprint_sha256 = ?2 AND trust_state = 'trusted'",
                )
                .map_err(|err| {
                    DomainError::Storage(format!(
                        "failed to query exact keys for revocation: {err}"
                    ))
                })?;
            let exact_candidates: Vec<(String, String, u16)> = stmt
                .query_map(params![algorithm, fingerprint], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? as u16))
                })
                .map_err(|err| DomainError::Storage(format!("failed to read exact keys: {err}")))?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|err| {
                    DomainError::Storage(format!("failed to collect exact keys: {err}"))
                })?;
            drop(stmt);

            for (row_id, exact_host, exact_port) in exact_candidates {
                let canonical = canonical_openssh_host(&exact_host, exact_port);
                if matches_hashed_host(token, &canonical)? {
                    transaction
                        .execute(
                            "UPDATE host_keys SET trust_state = 'revoked', last_seen_ms = ?1 WHERE id = ?2",
                            params![now_ms, row_id],
                        )
                        .map_err(|err| {
                            DomainError::Storage(format!("failed to upgrade exact key to revoked: {err}"))
                        })?;
                    upgraded_any = true;
                }
            }
            (HostPatternKind::HashedHmac, token.as_str(), 0)
        }
    };

    let already_exists: bool = transaction
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM host_keys
                WHERE host_pattern_kind = ?1 AND host = ?2 AND port = ?3
                  AND algorithm = ?4 AND fingerprint_sha256 = ?5
            )",
            params![
                pattern_kind.as_str(),
                host,
                port as i64,
                algorithm,
                fingerprint
            ],
            |row| row.get(0),
        )
        .map_err(|err| {
            DomainError::Storage(format!("failed to check existing revoked key: {err}"))
        })?;

    if already_exists {
        return Ok(upgraded_any);
    }

    let id = HostKeyId::generate().as_canonical_string();
    transaction
        .execute(
            "INSERT INTO host_keys (
                id, host_pattern_kind, host, port, algorithm,
                public_key_blob, fingerprint_sha256, trust_state, first_seen_ms, last_seen_ms
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'revoked', ?8, ?8)",
            params![
                id,
                pattern_kind.as_str(),
                host,
                port as i64,
                algorithm,
                blob,
                fingerprint,
                now_ms
            ],
        )
        .map_err(|err| DomainError::Storage(format!("failed to insert revoked key: {err}")))?;
    Ok(true)
}

fn apply_trusted_entry(
    transaction: &Transaction<'_>,
    target: &ParsedHostTarget,
    algorithm: &str,
    blob: &[u8],
    fingerprint: &str,
    now_ms: i64,
) -> DomainResult<bool> {
    let (pattern_kind, host, port) = match target {
        ParsedHostTarget::Exact { host, port } => {
            if is_key_revoked_for_exact(transaction, host, *port, algorithm, fingerprint)? {
                return Ok(false);
            }
            (HostPatternKind::Exact, host.as_str(), *port)
        }
        ParsedHostTarget::Hashed { token } => {
            if is_key_revoked_for_hashed(transaction, token, algorithm, fingerprint)? {
                return Ok(false);
            }
            (HostPatternKind::HashedHmac, token.as_str(), 0)
        }
    };

    let exact_or_trusted_exists: bool = transaction
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM host_keys
                WHERE host_pattern_kind = ?1 AND host = ?2 AND port = ?3
                  AND algorithm = ?4 AND (fingerprint_sha256 = ?5 OR trust_state = 'trusted')
            )",
            params![
                pattern_kind.as_str(),
                host,
                port as i64,
                algorithm,
                fingerprint
            ],
            |row| row.get(0),
        )
        .map_err(|err| DomainError::Storage(format!("failed to check existing host key: {err}")))?;

    if exact_or_trusted_exists {
        return Ok(false);
    }

    let id = HostKeyId::generate().as_canonical_string();
    transaction
        .execute(
            "INSERT INTO host_keys (
                id, host_pattern_kind, host, port, algorithm,
                public_key_blob, fingerprint_sha256, trust_state, first_seen_ms, last_seen_ms
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'trusted', ?8, ?8)",
            params![
                id,
                pattern_kind.as_str(),
                host,
                port as i64,
                algorithm,
                blob,
                fingerprint,
                now_ms
            ],
        )
        .map_err(|err| {
            DomainError::Storage(format!("failed to insert imported host key: {err}"))
        })?;
    Ok(true)
}

pub(crate) fn is_key_revoked_for_exact(
    transaction: &Transaction<'_>,
    host: &str,
    port: u16,
    algorithm: &str,
    fingerprint: &str,
) -> DomainResult<bool> {
    let exact_revoked: bool = transaction
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM host_keys
                WHERE host_pattern_kind = 'exact' AND host = ?1 AND port = ?2
                  AND algorithm = ?3 AND fingerprint_sha256 = ?4 AND trust_state = 'revoked'
            )",
            params![host, port as i64, algorithm, fingerprint],
            |row| row.get(0),
        )
        .map_err(|err| DomainError::Storage(format!("failed to check exact revocation: {err}")))?;
    if exact_revoked {
        return Ok(true);
    }
    let canonical = canonical_openssh_host(host, port);
    let hashed_revoked = find_matching_hashed_ids(
        transaction,
        algorithm,
        Some(fingerprint),
        Some(TrustState::Revoked),
        &canonical,
    )?;
    Ok(!hashed_revoked.is_empty())
}

pub(crate) fn is_key_revoked_for_hashed(
    transaction: &Transaction<'_>,
    hashed_token: &str,
    algorithm: &str,
    fingerprint: &str,
) -> DomainResult<bool> {
    let same_revoked: bool = transaction
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM host_keys
                WHERE host_pattern_kind = 'hashed_hmac_sha1' AND host = ?1 AND port = 0
                  AND algorithm = ?2 AND fingerprint_sha256 = ?3 AND trust_state = 'revoked'
            )",
            params![hashed_token, algorithm, fingerprint],
            |row| row.get(0),
        )
        .map_err(|err| DomainError::Storage(format!("failed to check hashed revocation: {err}")))?;
    if same_revoked {
        return Ok(true);
    }

    let mut stmt = transaction
        .prepare(
            "SELECT host, port FROM host_keys
             WHERE host_pattern_kind = 'exact' AND algorithm = ?1
               AND fingerprint_sha256 = ?2 AND trust_state = 'revoked'",
        )
        .map_err(|err| {
            DomainError::Storage(format!("failed to query revoked exact keys: {err}"))
        })?;
    let rows: Vec<(String, u16)> = stmt
        .query_map(params![algorithm, fingerprint], |row| {
            Ok((row.get(0)?, row.get::<_, i64>(1)? as u16))
        })
        .map_err(|err| DomainError::Storage(format!("failed to read revoked exact keys: {err}")))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|err| {
            DomainError::Storage(format!("failed to collect revoked exact keys: {err}"))
        })?;
    drop(stmt);

    for (exact_host, exact_port) in rows {
        let canonical = canonical_openssh_host(&exact_host, exact_port);
        if matches_hashed_host(hashed_token, &canonical)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn find_matching_hashed_ids(
    transaction: &Transaction<'_>,
    algorithm: &str,
    fingerprint_filter: Option<&str>,
    trust_filter: Option<TrustState>,
    canonical_target: &str,
) -> DomainResult<Vec<String>> {
    let mut stmt = transaction
        .prepare(
            "SELECT id, host, fingerprint_sha256, trust_state FROM host_keys
             WHERE host_pattern_kind = 'hashed_hmac_sha1' AND algorithm = ?1",
        )
        .map_err(|err| DomainError::Storage(format!("failed to query hashed host keys: {err}")))?;
    let rows: Vec<(String, String, String, String)> = stmt
        .query_map(params![algorithm], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .map_err(|err| DomainError::Storage(format!("failed to read hashed host keys: {err}")))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|err| {
            DomainError::Storage(format!("failed to collect hashed host keys: {err}"))
        })?;
    drop(stmt);

    let mut matched = Vec::new();
    for (id, hashed_host, fp, state_text) in rows {
        if let Some(expected_fp) = fingerprint_filter
            && fp != expected_fp
        {
            continue;
        }
        if let Some(expected_state) = trust_filter
            && state_text != expected_state.as_str()
        {
            continue;
        }
        if matches_hashed_host(&hashed_host, canonical_target)? {
            matched.push(id);
        }
    }
    Ok(matched)
}
