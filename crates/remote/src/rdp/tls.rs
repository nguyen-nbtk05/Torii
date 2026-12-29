//! RDP TLS X.509 SHA-256 fingerprint TOFU and mismatch verification.

use domain::model::{TlsCertificateInfo, TlsTrustDecision};
use domain::{DomainError, DomainResult};
use ironrdp_tls::{TlsStream, extract_tls_server_public_key, upgrade};
use ironrdp_tokio::TokioFramed;
use sha2::{Digest as _, Sha256};

use crate::driver::{RemoteByteStream, TlsTrustVerifier};

/// Outcome of verifying the RDP peer's leaf X.509 certificate fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsVerificationOutcome {
    pub presented_fingerprint: String,
    pub should_save: bool,
}

/// Format raw X.509 certificate DER bytes into colon-separated lowercase SHA-256 hex.
pub fn format_sha256_fingerprint(der_cert: &[u8]) -> String {
    let digest = Sha256::digest(der_cert);
    let mut out = String::with_capacity(digest.len() * 3);
    for (idx, byte) in digest.iter().enumerate() {
        if idx > 0 {
            out.push(':');
        }
        use core::fmt::Write as _;
        if let Err(err) = write!(&mut out, "{byte:02x}") {
            tracing::debug!(error = %err, "formatting SHA-256 byte failed");
        }
    }
    out
}

/// Normalize a SHA-256 fingerprint string into lowercase hex without separators.
pub fn normalize_sha256_fingerprint(raw: &str) -> String {
    raw.chars()
        .filter(|ch| ch.is_ascii_hexdigit())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

/// Constant-time comparison helper for normalized SHA-256 hex strings.
fn fingerprints_equal(left: &str, right: &str) -> bool {
    let a = left.as_bytes();
    let b = right.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Verify the peer's X.509 DER certificate against an optional pinned SHA-256 fingerprint or TOFU verifier.
pub async fn verify_x509_fingerprint(
    der_cert: &[u8],
    host: &str,
    port: u16,
    saved_fingerprint: Option<&str>,
    verifier: Option<&TlsTrustVerifier>,
) -> DomainResult<TlsVerificationOutcome> {
    let presented = format_sha256_fingerprint(der_cert);
    let presented_norm = normalize_sha256_fingerprint(&presented);

    if let Some(expected) = saved_fingerprint.map(str::trim).filter(|fp| !fp.is_empty()) {
        let expected_norm = normalize_sha256_fingerprint(expected);
        if expected_norm.len() == 64 && fingerprints_equal(&expected_norm, &presented_norm) {
            return Ok(TlsVerificationOutcome {
                presented_fingerprint: presented,
                should_save: false,
            });
        }
        return Err(DomainError::RemoteDesktopTlsMismatch {
            expected_fingerprint: expected.to_owned(),
            presented_fingerprint: presented,
        });
    }

    let Some(verifier) = verifier else {
        return Err(DomainError::RemoteDesktopTlsMismatch {
            expected_fingerprint: "untrusted (no pinned fingerprint and no trust verifier)".into(),
            presented_fingerprint: presented,
        });
    };

    let info = TlsCertificateInfo {
        host: host.to_owned(),
        port,
        fingerprint_sha256: presented.clone(),
    };
    match verifier(info).await {
        TlsTrustDecision::TrustAndSave => Ok(TlsVerificationOutcome {
            presented_fingerprint: presented,
            should_save: true,
        }),
        TlsTrustDecision::TrustOnce => Ok(TlsVerificationOutcome {
            presented_fingerprint: presented,
            should_save: false,
        }),
        TlsTrustDecision::Reject => Err(DomainError::RemoteDesktopAuthFailed(
            "RDP server TLS certificate rejected by user".into(),
        )),
    }
}

/// Upgrade an RDP `TokioFramed` stream to TLS and verify its X.509 SHA-256 fingerprint BEFORE NLA/CredSSP.
pub async fn upgrade_rdp_stream_with_tofu(
    framed: TokioFramed<Box<dyn RemoteByteStream>>,
    host: String,
    port: u16,
    saved_fingerprint: Option<String>,
    verifier: Option<TlsTrustVerifier>,
    connect_timeout: std::time::Duration,
) -> DomainResult<(
    TokioFramed<TlsStream<Box<dyn RemoteByteStream>>>,
    Vec<u8>,
    TlsVerificationOutcome,
)> {
    let (stream, leftover) = framed.into_inner();
    let (tls_stream, tls_cert) = tokio::time::timeout(connect_timeout, upgrade(stream, &host))
        .await
        .map_err(|_| DomainError::Timeout("RDP TLS upgrade timed out".into()))?
        .map_err(|err| {
            DomainError::RemoteDesktopProtocol(format!("RDP TLS upgrade failed: {err}"))
        })?;

    let leaf_der = tls_stream
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|certs| certs.first())
        .map(|cert| cert.as_ref().to_vec())
        .ok_or_else(|| {
            DomainError::RemoteDesktopProtocol(
                "RDP server presented no TLS peer certificate".into(),
            )
        })?;

    let verification = verify_x509_fingerprint(
        &leaf_der,
        &host,
        port,
        saved_fingerprint.as_deref(),
        verifier.as_ref(),
    )
    .await?;

    let server_public_key = extract_tls_server_public_key(&tls_cert)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| {
            DomainError::RemoteDesktopProtocol(
                "failed to extract server public key from X.509 certificate".into(),
            )
        })?;

    let tls_framed = TokioFramed::new_with_leftover(tls_stream, leftover);
    Ok((tls_framed, server_public_key, verification))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn static_verifier(decision: TlsTrustDecision) -> TlsTrustVerifier {
        Arc::new(move |_info| Box::pin(async move { decision }))
    }

    #[tokio::test]
    async fn pinned_fingerprint_matches_regardless_of_case_or_colons() {
        let cert = b"torii-synthetic-der-certificate";
        let formatted = format_sha256_fingerprint(cert);
        let compact_upper = formatted.replace(':', "").to_ascii_uppercase();

        let outcome =
            verify_x509_fingerprint(cert, "rdp.example", 3389, Some(&compact_upper), None)
                .await
                .unwrap();
        assert_eq!(outcome.presented_fingerprint, formatted);
        assert!(!outcome.should_save);
    }

    #[tokio::test]
    async fn mismatched_fingerprint_always_fails_with_typed_error_even_with_verifier() {
        let cert = b"actual-server-certificate";
        let verifier = static_verifier(TlsTrustDecision::TrustAndSave);
        let wrong = "00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff";

        let err = verify_x509_fingerprint(cert, "rdp.example", 3389, Some(wrong), Some(&verifier))
            .await
            .unwrap_err();
        match err {
            DomainError::RemoteDesktopTlsMismatch {
                expected_fingerprint,
                presented_fingerprint,
            } => {
                assert_eq!(expected_fingerprint, wrong);
                assert_eq!(presented_fingerprint, format_sha256_fingerprint(cert));
            }
            other => panic!("expected RemoteDesktopTlsMismatch, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn tofu_prompts_when_unset_and_respects_save_once_or_reject() {
        let cert = b"first-seen-certificate";
        let presented = format_sha256_fingerprint(cert);

        let save_verifier = static_verifier(TlsTrustDecision::TrustAndSave);
        let save_outcome = verify_x509_fingerprint(cert, "host", 3389, None, Some(&save_verifier))
            .await
            .unwrap();
        assert_eq!(save_outcome.presented_fingerprint, presented);
        assert!(save_outcome.should_save);

        let once_verifier = static_verifier(TlsTrustDecision::TrustOnce);
        let once_outcome = verify_x509_fingerprint(cert, "host", 3389, None, Some(&once_verifier))
            .await
            .unwrap();
        assert!(!once_outcome.should_save);

        let reject_verifier = static_verifier(TlsTrustDecision::Reject);
        let err = verify_x509_fingerprint(cert, "host", 3389, None, Some(&reject_verifier))
            .await
            .unwrap_err();
        assert!(matches!(err, DomainError::RemoteDesktopAuthFailed(_)));

        // Unpinned without verifier fails closed.
        let no_verifier_err = verify_x509_fingerprint(cert, "host", 3389, None, None)
            .await
            .unwrap_err();
        assert!(matches!(
            no_verifier_err,
            DomainError::RemoteDesktopTlsMismatch { .. }
        ));
    }
}
