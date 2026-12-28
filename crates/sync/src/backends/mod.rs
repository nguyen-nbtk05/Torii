//! User-chosen E2EE sync backends (`webdav`, `s3`, and `git`).

pub mod git;
pub mod s3;
pub mod webdav;

pub use git::{GitBackend, GitBackendConfig};
pub use s3::{S3Backend, S3BackendConfig};
pub use webdav::WebDavBackend;

use domain::traits::CancellationSignal;
use domain::{DomainError, DomainResult};

pub(crate) async fn run_cancellable<F, T>(
    cancel: &dyn CancellationSignal,
    future: F,
) -> DomainResult<T>
where
    F: std::future::Future<Output = DomainResult<T>>,
{
    cancel.check()?;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(DomainError::Cancelled),
        outcome = future => outcome,
    }
}

pub(crate) fn validate_remote_key(key: &str) -> DomainResult<&str> {
    let trimmed = key.trim_start_matches('/');
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains('\\')
        || trimmed
            .split('/')
            .any(|seg| seg.is_empty() || matches!(seg, "." | ".." | ".git"))
    {
        return Err(DomainError::Validation(format!(
            "invalid sync object key '{key}'"
        )));
    }
    Ok(trimmed)
}

pub(crate) fn is_loopback_http_url(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

pub(crate) fn normalize_strong_etag(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("W/") || trimmed.starts_with("w/") {
        return None;
    }
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        return Some(trimmed.to_string());
    }
    // Preserve strong tags in RFC 9110 quoted wire form for conditional `If-Match` requests.
    if !trimmed.contains('"') {
        return Some(format!("\"{trimmed}\""));
    }
    None
}
