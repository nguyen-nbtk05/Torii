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

pub(crate) fn normalize_etag(raw: &str) -> String {
    let trimmed = raw.trim();
    let no_weak = trimmed.strip_prefix("W/").unwrap_or(trimmed).trim();
    no_weak.trim_matches('"').to_string()
}
