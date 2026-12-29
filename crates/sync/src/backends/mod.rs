//! User-chosen E2EE sync backends (`webdav`, `s3`, and `git`).

pub mod git;
pub mod s3;
pub mod webdav;

pub use git::{GitBackend, GitBackendConfig};
pub use s3::{S3Backend, S3BackendConfig};
pub use webdav::WebDavBackend;

use domain::traits::CancellationSignal;
use domain::{DomainError, DomainResult};
use std::time::Duration;

const MAX_HTTP_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// Reject objects larger than the download cap before any network I/O so an oversized
/// upload cannot create a remote object that every later download would refuse.
pub(crate) fn validate_put_contents(contents: &[u8]) -> DomainResult<()> {
    if contents.len() > MAX_HTTP_RESPONSE_BYTES {
        return Err(DomainError::SyncBackend(
            "sync object exceeds 64 MiB maximum upload size".into(),
        ));
    }
    Ok(())
}

pub(crate) fn parse_http_endpoint(raw: &str, backend: &str) -> DomainResult<url::Url> {
    let endpoint = url::Url::parse(raw)
        .map_err(|err| DomainError::Validation(format!("invalid {backend} endpoint URL: {err}")))?;
    let userinfo = raw
        .split_once("://")
        .and_then(|(_, rest)| rest.split('/').next())
        .is_some_and(|authority| authority.contains('@'));
    if !matches!(endpoint.scheme(), "http" | "https")
        || endpoint.host_str().is_none()
        || userinfo
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(DomainError::Validation(format!(
            "{backend} endpoint must be an HTTP(S) URL with a host and without credentials, query or fragment"
        )));
    }
    Ok(endpoint)
}

pub(crate) fn http_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
}

/// Build the client for one endpoint, bypassing any proxy for loopback targets.
/// reqwest offers no per-request proxy switch, so the builder is chosen at
/// construction time: loopback endpoints (the supported cleartext setups) get
/// `.no_proxy()` so credentialed requests can never reach a cleartext proxy,
/// while remote endpoints keep the automatic system-proxy behavior.
pub(crate) fn http_client_builder_with_loopback_bypass(
    is_loopback: bool,
) -> reqwest::ClientBuilder {
    let builder = http_client_builder();
    if is_loopback {
        builder.no_proxy()
    } else {
        builder
    }
}

pub(crate) async fn read_response_bytes(
    mut response: reqwest::Response,
    cancel: &dyn CancellationSignal,
) -> DomainResult<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|size| size > MAX_HTTP_RESPONSE_BYTES as u64)
    {
        return Err(DomainError::SyncBackend(
            "HTTP sync response exceeds 64 MiB".into(),
        ));
    }
    run_cancellable(cancel, async {
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|err| DomainError::SyncBackend(format!("read HTTP sync response: {err}")))?
        {
            if chunk.len() > MAX_HTTP_RESPONSE_BYTES.saturating_sub(bytes.len()) {
                return Err(DomainError::SyncBackend(
                    "HTTP sync response exceeds 64 MiB".into(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    })
    .await
}

pub(crate) async fn read_response_text(
    response: reqwest::Response,
    cancel: &dyn CancellationSignal,
) -> DomainResult<String> {
    String::from_utf8(read_response_bytes(response, cancel).await?)
        .map_err(|_| DomainError::SyncBackend("HTTP sync response is not UTF-8".into()))
}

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
    if trimmed.is_empty()
        || trimmed == "*"
        || trimmed.starts_with("W/")
        || trimmed.starts_with("w/")
        || trimmed.contains(char::is_control)
    {
        return None;
    }
    if trimmed.starts_with('"')
        && trimmed.ends_with('"')
        && trimmed.len() >= 2
        && !trimmed[1..trimmed.len() - 1].contains(['"', ' '])
    {
        return Some(trimmed.to_string());
    }
    // Preserve strong tags in RFC 9110 quoted wire form for conditional `If-Match` requests.
    if !trimmed.contains(['"', ',', ' ']) {
        return Some(format!("\"{trimmed}\""));
    }
    None
}
