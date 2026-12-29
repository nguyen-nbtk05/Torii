//! Async E2EE WebDAV sync backend over `reqwest` with conditional ETags and cancellation.

use std::collections::{HashSet, VecDeque};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use domain::model::{PutPrecondition, SyncObject, SyncObjectMeta};
use domain::traits::{BoxFuture, CancellationSignal, SyncBackend};
use domain::{DomainError, DomainResult, SecretString};
use percent_encoding::percent_decode_str;
use reqwest::header::{AUTHORIZATION, ETAG, HeaderMap, HeaderValue};
use reqwest::{Client, Method, StatusCode};
use tokio::sync::Mutex;
use url::Url;
use zeroize::Zeroizing;

use super::{
    http_client_builder_with_loopback_bypass, is_loopback_http_url, normalize_strong_etag,
    parse_http_endpoint, read_response_bytes, read_response_text, run_cancellable,
    validate_put_contents, validate_remote_key,
};

const MAX_COLLECTION_DEPTH: usize = 4;
const MAX_COLLECTIONS: usize = 10_000;

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:propfind xmlns:D="DAV:">
  <D:prop>
    <D:resourcetype/>
    <D:getetag/>
    <D:getcontentlength/>
  </D:prop>
</D:propfind>"#;

/// WebDAV backend storing encrypted `.enc` blobs and `vault.meta.json` under an HTTP(S) base URL.
pub struct WebDavBackend {
    client: Client,
    base_url: Url,
    auth_header: Option<HeaderValue>,
    created_dirs: Mutex<HashSet<String>>,
}

impl WebDavBackend {
    /// Construct a WebDAV backend targeting `endpoint` with optional username and password/token.
    pub fn new(
        endpoint: &str,
        username: Option<&str>,
        secret: Option<SecretString>,
    ) -> DomainResult<Self> {
        let mut base_url = parse_http_endpoint(endpoint, "WebDAV")?;
        if !base_url.path().ends_with('/') {
            let path = format!("{}/", base_url.path());
            base_url.set_path(&path);
        }

        let auth_header = build_auth_header(username, secret.as_ref())?;
        if base_url.scheme() == "http" && auth_header.is_some() && !is_loopback_http_url(&base_url)
        {
            return Err(DomainError::Validation(
                "WebDAV credentials require https:// (cleartext http:// is allowed only for loopback addresses)"
                    .into(),
            ));
        }
        let client = http_client_builder_with_loopback_bypass(is_loopback_http_url(&base_url))
            .build()
            .map_err(|err| DomainError::SyncBackend(format!("build WebDAV HTTP client: {err}")))?;

        Ok(Self {
            client,
            base_url,
            auth_header,
            created_dirs: Mutex::new(HashSet::new()),
        })
    }

    fn url_for_relative(&self, relative: &str) -> DomainResult<Url> {
        let mut url = self.base_url.clone();
        {
            let mut segments = url.path_segments_mut().map_err(|()| {
                DomainError::SyncBackend("WebDAV base URL cannot accept path segments".into())
            })?;
            segments.pop_if_empty();
            for segment in relative.split('/').filter(|seg| !seg.is_empty()) {
                segments.push(segment);
            }
        }
        if relative.ends_with('/') && !url.path().ends_with('/') {
            let with_slash = format!("{}/", url.path());
            url.set_path(&with_slash);
        }
        Ok(url)
    }

    fn apply_auth(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.auth_header {
            Some(header) => builder.header(AUTHORIZATION, header.clone()),
            None => builder,
        }
    }

    async fn ensure_parent_collections(
        &self,
        key: &str,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        let mut parts: Vec<&str> = key.split('/').collect();
        if parts.len() <= 1 {
            return Ok(());
        }
        parts.pop();

        let mut cumulative = String::new();
        for segment in parts {
            if !cumulative.is_empty() {
                cumulative.push('/');
            }
            cumulative.push_str(segment);
            {
                let cache = self.created_dirs.lock().await;
                if cache.contains(&cumulative) {
                    continue;
                }
            }
            let dir_url = self.url_for_relative(&format!("{cumulative}/"))?;
            let method = Method::from_bytes(b"MKCOL")
                .map_err(|err| DomainError::SyncBackend(format!("invalid MKCOL method: {err}")))?;
            let response = run_cancellable(cancel, async {
                self.apply_auth(self.client.request(method, dir_url))
                    .send()
                    .await
                    .map_err(|err| DomainError::SyncBackend(format!("WebDAV MKCOL failed: {err}")))
            })
            .await?;

            match response.status() {
                StatusCode::OK
                | StatusCode::CREATED
                | StatusCode::NO_CONTENT
                | StatusCode::MOVED_PERMANENTLY
                | StatusCode::METHOD_NOT_ALLOWED => {
                    let mut cache = self.created_dirs.lock().await;
                    cache.insert(cumulative.clone());
                }
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    return Err(DomainError::SyncBackend(format!(
                        "WebDAV authentication failed creating '{cumulative}'"
                    )));
                }
                status => {
                    return Err(DomainError::SyncBackend(format!(
                        "WebDAV MKCOL '{cumulative}' returned HTTP {}",
                        status.as_u16()
                    )));
                }
            }
        }
        Ok(())
    }

    async fn fetch_etag_via_head(
        &self,
        url: Url,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<Option<String>> {
        let response = run_cancellable(cancel, async {
            self.apply_auth(self.client.head(url))
                .send()
                .await
                .map_err(|err| DomainError::SyncBackend(format!("WebDAV HEAD failed: {err}")))
        })
        .await?;
        if response.status().is_success() {
            Ok(extract_etag(response.headers()))
        } else {
            Ok(None)
        }
    }

    async fn propfind_dir(
        &self,
        dir_rel: &str,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<Option<Vec<PropfindItem>>> {
        let target = if dir_rel.is_empty() {
            self.base_url.clone()
        } else {
            let clean = dir_rel.trim_matches('/');
            self.url_for_relative(&format!("{clean}/"))?
        };
        let method = Method::from_bytes(b"PROPFIND")
            .map_err(|err| DomainError::SyncBackend(format!("invalid PROPFIND method: {err}")))?;
        let response = run_cancellable(cancel, async {
            self.apply_auth(self.client.request(method, target.clone()))
                .header("Depth", "1")
                .header("Content-Type", "application/xml; charset=utf-8")
                .body(PROPFIND_BODY)
                .send()
                .await
                .map_err(|err| DomainError::SyncBackend(format!("WebDAV PROPFIND failed: {err}")))
        })
        .await?;

        match response.status() {
            StatusCode::NOT_FOUND => return Ok(None),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(DomainError::SyncBackend(
                    "WebDAV PROPFIND authentication failed".into(),
                ));
            }
            status if status == StatusCode::MULTI_STATUS || status.is_success() => {}
            status => {
                return Err(DomainError::SyncBackend(format!(
                    "WebDAV PROPFIND returned HTTP {}",
                    status.as_u16()
                )));
            }
        }

        let body_text = read_response_text(response, cancel).await?;
        parse_propfind_xml(&self.base_url, &target, &body_text).map(Some)
    }
}

impl SyncBackend for WebDavBackend {
    fn test_connection<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            let method = Method::from_bytes(b"PROPFIND").map_err(|err| {
                DomainError::SyncBackend(format!("invalid PROPFIND method: {err}"))
            })?;
            let response = run_cancellable(cancel, async {
                self.apply_auth(self.client.request(method, self.base_url.clone()))
                    .header("Depth", "0")
                    .header("Content-Type", "application/xml; charset=utf-8")
                    .body(PROPFIND_BODY)
                    .send()
                    .await
                    .map_err(|err| {
                        DomainError::SyncBackend(format!("WebDAV connection test failed: {err}"))
                    })
            })
            .await?;

            match response.status() {
                StatusCode::MULTI_STATUS | StatusCode::OK | StatusCode::NO_CONTENT => Ok(()),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(DomainError::SyncBackend(
                    "WebDAV authentication rejected".into(),
                )),
                status => Err(DomainError::SyncBackend(format!(
                    "WebDAV server returned HTTP {}",
                    status.as_u16()
                ))),
            }
        })
    }

    fn list_objects<'a>(
        &'a self,
        prefix: &'a str,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Vec<SyncObjectMeta>>> {
        Box::pin(async move {
            let clean_prefix = prefix.trim_matches('/');
            if !clean_prefix.is_empty() {
                validate_remote_key(clean_prefix)?;
            }
            let prefix_boundary = format!("{clean_prefix}/");
            let mut queue = VecDeque::new();
            let mut visited_dirs = HashSet::new();
            queue.push_back(clean_prefix.to_string());

            let mut results = Vec::new();
            while let Some(dir) = queue.pop_front() {
                if !visited_dirs.insert(dir.clone()) {
                    continue;
                }
                if visited_dirs.len() > MAX_COLLECTIONS {
                    return Err(DomainError::SyncBackend(
                        "WebDAV listing exceeded its collection limit".into(),
                    ));
                }
                let Some(items) = self.propfind_dir(&dir, cancel).await? else {
                    continue;
                };
                for item in items {
                    if item.is_collection {
                        let sub = item.relative_key.trim_matches('/').to_string();
                        if sub.split('/').count() > MAX_COLLECTION_DEPTH {
                            return Err(DomainError::SyncBackend(
                                "WebDAV listing exceeded its collection depth".into(),
                            ));
                        }
                        if !sub.is_empty() && !visited_dirs.contains(&sub) {
                            queue.push_back(sub);
                        }
                    } else if clean_prefix.is_empty()
                        || item.relative_key.starts_with(&prefix_boundary)
                    {
                        results.push(SyncObjectMeta {
                            key: item.relative_key,
                            etag: item.etag,
                            size_bytes: item.size_bytes,
                            modified_at_ms: None,
                        });
                    }
                }
            }
            results.sort_by(|a, b| a.key.cmp(&b.key));
            Ok(results)
        })
    }

    fn get_object<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Option<SyncObject>>> {
        Box::pin(async move {
            let clean_key = validate_remote_key(key)?;
            let url = self.url_for_relative(clean_key)?;
            let response = run_cancellable(cancel, async {
                self.apply_auth(self.client.get(url))
                    .send()
                    .await
                    .map_err(|err| DomainError::SyncBackend(format!("WebDAV GET failed: {err}")))
            })
            .await?;

            match response.status() {
                StatusCode::NOT_FOUND => return Ok(None),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    return Err(DomainError::SyncBackend(
                        "WebDAV GET authentication failed".into(),
                    ));
                }
                status if !status.is_success() => {
                    return Err(DomainError::SyncBackend(format!(
                        "WebDAV GET '{clean_key}' returned HTTP {}",
                        status.as_u16()
                    )));
                }
                _ => {}
            }

            let headers = response.headers().clone();
            let contents = read_response_bytes(response, cancel).await?;
            let size_bytes = contents.len() as u64;
            let etag = extract_etag(&headers).unwrap_or_default();

            Ok(Some(SyncObject {
                meta: SyncObjectMeta {
                    key: clean_key.to_string(),
                    etag,
                    size_bytes,
                    modified_at_ms: None,
                },
                contents,
            }))
        })
    }

    fn put_object<'a>(
        &'a self,
        key: &'a str,
        contents: &'a [u8],
        precondition: PutPrecondition,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<SyncObjectMeta>> {
        Box::pin(async move {
            validate_put_contents(contents)?;
            let clean_key = validate_remote_key(key)?;
            let strong_etag = match &precondition {
                PutPrecondition::CreateOnly => None,
                PutPrecondition::IfMatch(etag) => {
                    Some(normalize_strong_etag(etag).ok_or_else(|| {
                        DomainError::SyncBackend(
                            "WebDAV conditional PUT requires a strong ETag".into(),
                        )
                    })?)
                }
            };
            self.ensure_parent_collections(clean_key, cancel).await?;
            let url = self.url_for_relative(clean_key)?;

            let response = run_cancellable(cancel, async {
                let mut req = self.apply_auth(self.client.put(url.clone()));
                req = match &strong_etag {
                    None => req.header("If-None-Match", "*"),
                    Some(etag) => req.header("If-Match", etag.as_str()),
                };
                req.body(contents.to_vec())
                    .send()
                    .await
                    .map_err(|err| DomainError::SyncBackend(format!("WebDAV PUT failed: {err}")))
            })
            .await?;

            match response.status() {
                StatusCode::PRECONDITION_FAILED => {
                    return Err(DomainError::SyncConflict(format!(
                        "WebDAV conditional PUT conflict for '{clean_key}'"
                    )));
                }
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    return Err(DomainError::SyncBackend(
                        "WebDAV PUT authentication failed".into(),
                    ));
                }
                status if !status.is_success() => {
                    return Err(DomainError::SyncBackend(format!(
                        "WebDAV PUT '{clean_key}' returned HTTP {}",
                        status.as_u16()
                    )));
                }
                _ => {}
            }

            let mut etag = extract_etag(response.headers());
            if etag.is_none() {
                etag = self.fetch_etag_via_head(url, cancel).await?;
            }

            Ok(SyncObjectMeta {
                key: clean_key.to_string(),
                etag: etag.unwrap_or_default(),
                size_bytes: contents.len() as u64,
                modified_at_ms: None,
            })
        })
    }

    fn delete_object<'a>(
        &'a self,
        key: &'a str,
        etag: &'a str,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            let clean_key = validate_remote_key(key)?;
            let strong_etag = normalize_strong_etag(etag).ok_or_else(|| {
                DomainError::SyncBackend(format!(
                    "refusing WebDAV conditional DELETE of '{clean_key}' without a strong ETag"
                ))
            })?;
            let url = self.url_for_relative(clean_key)?;
            let response = run_cancellable(cancel, async {
                self.apply_auth(self.client.delete(url))
                    .header("If-Match", &strong_etag)
                    .send()
                    .await
                    .map_err(|err| DomainError::SyncBackend(format!("WebDAV DELETE failed: {err}")))
            })
            .await?;

            match response.status() {
                StatusCode::OK
                | StatusCode::NO_CONTENT
                | StatusCode::ACCEPTED
                | StatusCode::NOT_FOUND => Ok(()),
                StatusCode::PRECONDITION_FAILED => Err(DomainError::SyncConflict(format!(
                    "WebDAV conditional DELETE conflict for '{clean_key}'"
                ))),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(DomainError::SyncBackend(
                    "WebDAV DELETE authentication failed".into(),
                )),
                status => Err(DomainError::SyncBackend(format!(
                    "WebDAV DELETE '{clean_key}' returned HTTP {}",
                    status.as_u16()
                ))),
            }
        })
    }

    fn commit_batch<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move { cancel.check() })
    }
}

struct PropfindItem {
    relative_key: String,
    is_collection: bool,
    etag: String,
    size_bytes: u64,
}

fn build_auth_header(
    username: Option<&str>,
    secret: Option<&SecretString>,
) -> DomainResult<Option<HeaderValue>> {
    let raw = match (username, secret) {
        (Some(user), Some(pass)) => {
            let plain = Zeroizing::new(format!("{user}:{}", pass.expose_secret()));
            let encoded = Zeroizing::new(STANDARD.encode(plain.as_bytes()));
            Some(Zeroizing::new(format!("Basic {}", encoded.as_str())))
        }
        (Some(user), None) => {
            let encoded = Zeroizing::new(STANDARD.encode(format!("{user}:")));
            Some(Zeroizing::new(format!("Basic {}", encoded.as_str())))
        }
        (None, Some(token)) => Some(Zeroizing::new(format!("Bearer {}", token.expose_secret()))),
        (None, None) => None,
    };
    let Some(header_str) = raw else {
        return Ok(None);
    };
    let mut val = HeaderValue::from_str(&header_str)
        .map_err(|err| DomainError::Validation(format!("invalid WebDAV auth header: {err}")))?;
    val.set_sensitive(true);
    Ok(Some(val))
}

fn extract_etag(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(ETAG).and_then(|val| val.to_str().ok())?;
    normalize_strong_etag(raw)
}

fn parse_propfind_xml(
    base_url: &Url,
    request_dir_url: &Url,
    xml_body: &str,
) -> DomainResult<Vec<PropfindItem>> {
    let doc = roxmltree::Document::parse(xml_body)
        .map_err(|err| DomainError::SyncBackend(format!("invalid WebDAV XML response: {err}")))?;
    let base_path = decode_dav_path(base_url.path())?;
    let request_path = decode_dav_path(request_dir_url.path())?;
    let base_boundary = format!("{}/", base_path.trim_end_matches('/'));
    let request_boundary = format!("{}/", request_path.trim_end_matches('/'));
    let mut items = Vec::new();

    for node in doc.descendants().filter(|n| dav_element(n, "response")) {
        let Some(href) = node
            .children()
            .find(|n| dav_element(n, "href"))
            .and_then(|n| n.text())
        else {
            continue;
        };
        let Ok(url) = request_dir_url.join(href.trim()) else {
            continue;
        };
        if url.origin() != base_url.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            continue;
        }
        let Ok(decoded_path) = decode_dav_path(url.path()) else {
            continue;
        };
        let normalized_path = decoded_path.trim_end_matches('/');
        let Some(child) = normalized_path.strip_prefix(&request_boundary) else {
            continue;
        };
        if child.is_empty() || child.contains('/') {
            continue;
        }
        let Some(relative_key) = normalized_path.strip_prefix(&base_boundary) else {
            continue;
        };
        if validate_remote_key(relative_key).is_err() {
            continue;
        }
        let mut properties = node
            .children()
            .filter(|n| dav_element(n, "propstat"))
            .filter(|stat| {
                stat.children()
                    .find(|n| dav_element(n, "status"))
                    .and_then(|n| n.text())
                    .is_some_and(|status| status.split_whitespace().nth(1) == Some("200"))
            })
            .flat_map(|stat| stat.children().filter(|n| dav_element(n, "prop")))
            .peekable();
        if properties.peek().is_none() {
            continue;
        }
        let properties: Vec<_> = properties.collect();
        let lookup = |name| {
            properties
                .iter()
                .flat_map(|prop| prop.children())
                .find(|n| dav_element(n, name))
        };
        let is_collection = lookup("resourcetype")
            .is_some_and(|value| value.children().any(|n| dav_element(&n, "collection")));
        let etag = lookup("getetag")
            .and_then(|n| n.text())
            .and_then(normalize_strong_etag)
            .unwrap_or_default();
        let size_bytes = lookup("getcontentlength")
            .and_then(|n| n.text())
            .and_then(|txt| txt.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let relative_key = relative_key.to_string();

        items.push(PropfindItem {
            relative_key,
            is_collection,
            etag,
            size_bytes,
        });
    }
    Ok(items)
}

// Decode individual DAV path segments without turning encoded slashes into separators.
fn decode_dav_path(path: &str) -> DomainResult<String> {
    path.split('/')
        .map(|segment| {
            let decoded = percent_decode_str(segment)
                .decode_utf8()
                .map_err(|_| DomainError::SyncBackend("WebDAV href is not UTF-8".into()))?;
            if decoded.contains(['/', '\\', '\0']) || matches!(decoded.as_ref(), "." | "..") {
                return Err(DomainError::SyncBackend(
                    "invalid WebDAV href segment".into(),
                ));
            }
            Ok(decoded.into_owned())
        })
        .collect::<DomainResult<Vec<_>>>()
        .map(|segments| segments.join("/"))
}

fn dav_element(node: &roxmltree::Node<'_, '_>, name: &str) -> bool {
    node.is_element()
        && node.tag_name().namespace() == Some("DAV:")
        && node.tag_name().name() == name
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex as AsyncMutex;
    use tokio_util::sync::CancellationToken;

    use super::*;

    #[test]
    fn propfind_only_accepts_direct_successful_children_of_requested_origin() {
        let base = Url::parse("https://example.invalid/dav/").unwrap();
        let request = base.join("objects/").unwrap();
        let xml = r#"<D:multistatus xmlns:D="DAV:">
            <D:response><D:href>/dav/objects/</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>
            <D:response><D:href>/dav-other/objects/escape.enc</D:href><D:propstat><D:prop><D:getetag>bad</D:getetag></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>
            <D:response><D:href>https://other.invalid/dav/objects/cross.enc</D:href><D:propstat><D:prop><D:getetag>bad</D:getetag></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>
            <D:response><D:href>/dav/objects/nested/deeper.enc</D:href><D:propstat><D:prop><D:getetag>bad</D:getetag></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>
            <D:response><D:href>/dav/objects/encoded%2Fslash.enc</D:href><D:propstat><D:prop><D:getetag>bad</D:getetag></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>
            <D:response><D:href>/dav/objects/a%20b.enc</D:href><D:propstat><D:prop><D:getetag>bad</D:getetag><D:resourcetype><D:collection/></D:resourcetype></D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat><D:propstat><D:prop><D:getetag>good</D:getetag><D:getcontentlength>42</D:getcontentlength><D:resourcetype/></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>
            </D:multistatus>"#;
        let items = parse_propfind_xml(&base, &request, xml).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].relative_key, "objects/a b.enc");
        assert_eq!(items[0].etag, "\"good\"");
        assert_eq!(items[0].size_bytes, 42);
        assert!(!items[0].is_collection);
        assert!(WebDavBackend::new("https://user:pass@example.invalid/dav", None, None).is_err());
    }
    use crate::SyncCancellation;

    #[tokio::test]
    async fn put_object_rejects_oversized_contents_before_network() {
        let state = Arc::new(AsyncMutex::new(MockDavState::default()));
        let endpoint = spawn_mock_webdav(state.clone()).await;
        let backend = WebDavBackend::new(&endpoint, None, None).unwrap();
        let oversized = vec![0u8; 64 * 1024 * 1024 + 1];
        let cancel = SyncCancellation(CancellationToken::new());
        let err = backend
            .put_object(
                "objects/oversized.enc",
                &oversized,
                PutPrecondition::CreateOnly,
                &cancel,
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("exceeds 64 MiB maximum upload size"),
            "expected the specific size-limit rejection, got: {err}"
        );
        assert_eq!(
            state.lock().await.counter,
            0,
            "no PUT may reach the server for oversized contents"
        );
    }

    #[derive(Default)]
    struct MockDavState {
        dirs: HashSet<String>,
        files: HashMap<String, (String, Vec<u8>)>,
        require_auth: Option<String>,
        counter: usize,
    }

    async fn spawn_mock_webdav(state: Arc<AsyncMutex<MockDavState>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let state = state.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    loop {
                        let header_end = loop {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos + 4;
                            }
                            let n = stream.read(&mut tmp).await.unwrap_or(0);
                            if n == 0 {
                                return;
                            }
                            buf.extend_from_slice(&tmp[..n]);
                        };
                        let header_text = String::from_utf8_lossy(&buf[..header_end]).to_string();
                        let mut lines = header_text.lines();
                        let request_line = lines.next().unwrap_or("");
                        let mut parts = request_line.split_whitespace();
                        let method = parts.next().unwrap_or("");
                        let path = parts.next().unwrap_or("/");
                        let mut content_length = 0usize;
                        let mut headers = HashMap::new();
                        for line in lines {
                            if let Some((k, v)) = line.split_once(':') {
                                let kl = k.trim().to_ascii_lowercase();
                                let vv = v.trim().to_string();
                                if kl == "content-length" {
                                    content_length = vv.parse().unwrap_or(0);
                                }
                                headers.insert(kl, vv);
                            }
                        }
                        while buf.len() < header_end + content_length {
                            let n = stream.read(&mut tmp).await.unwrap_or(0);
                            if n == 0 {
                                return;
                            }
                            buf.extend_from_slice(&tmp[..n]);
                        }
                        let body = buf[header_end..header_end + content_length].to_vec();
                        buf.drain(..header_end + content_length);

                        let mut st = state.lock().await;
                        if let Some(expected_auth) = &st.require_auth
                            && headers.get("authorization") != Some(expected_auth)
                        {
                            let _ = stream
                                .write_all(
                                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
                                )
                                .await;
                            continue;
                        }

                        let rel = path.trim_start_matches("/dav/").to_string();
                        match method {
                            "MKCOL" => {
                                let dir = rel.trim_end_matches('/').to_string();
                                let status = if st.dirs.insert(dir) {
                                    "201 Created"
                                } else {
                                    "405 Method Not Allowed"
                                };
                                let _ = stream
                                    .write_all(
                                        format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n")
                                            .as_bytes(),
                                    )
                                    .await;
                            }
                            "PROPFIND" => {
                                let dir = rel.trim_end_matches('/').to_string();
                                if !dir.is_empty() && !st.dirs.contains(&dir) {
                                    let _ = stream
                                        .write_all(
                                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
                                        )
                                        .await;
                                    continue;
                                }
                                let mut xml = String::from(
                                    r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:">"#,
                                );
                                let prefix = if dir.is_empty() {
                                    String::new()
                                } else {
                                    format!("{dir}/")
                                };
                                xml.push_str(&format!(
                                    "<D:response><D:href>/dav/{prefix}</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"
                                ));
                                let mut child_dirs = HashSet::new();
                                for (k, (etag, bytes)) in &st.files {
                                    if let Some(rem) = k.strip_prefix(&prefix) {
                                        if let Some((sub, _)) = rem.split_once('/') {
                                            child_dirs.insert(format!("{prefix}{sub}"));
                                        } else {
                                            xml.push_str(&format!(
                                                "<D:response><D:href>/dav/{k}</D:href><D:propstat><D:prop><D:resourcetype/><D:getetag>{etag}</D:getetag><D:getcontentlength>{}</D:getcontentlength></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>",
                                                bytes.len()
                                            ));
                                        }
                                    }
                                }
                                for d in child_dirs {
                                    xml.push_str(&format!(
                                        "<D:response><D:href>/dav/{d}/</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"
                                    ));
                                }
                                xml.push_str("</D:multistatus>");
                                let resp = format!(
                                    "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\n\r\n{xml}",
                                    xml.len()
                                );
                                let _ = stream.write_all(resp.as_bytes()).await;
                            }
                            "PUT" => {
                                let existing = st.files.get(&rel).map(|(e, _)| e.clone());
                                if headers.get("if-none-match").map(String::as_str) == Some("*")
                                    && existing.is_some()
                                {
                                    let _ = stream
                                        .write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\n\r\n")
                                        .await;
                                    continue;
                                }
                                if let Some(expected_etag) = headers.get("if-match")
                                    && existing.as_deref() != Some(expected_etag.as_str())
                                {
                                    let _ = stream
                                        .write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\n\r\n")
                                        .await;
                                    continue;
                                }
                                st.counter += 1;
                                let new_etag = format!("\"etag-{}\"", st.counter);
                                st.files.insert(rel, (new_etag.clone(), body));
                                let resp = format!(
                                    "HTTP/1.1 201 Created\r\nETag: {new_etag}\r\nContent-Length: 0\r\n\r\n"
                                );
                                let _ = stream.write_all(resp.as_bytes()).await;
                            }
                            "GET" => {
                                if let Some((etag, bytes)) = st.files.get(&rel) {
                                    let head = format!(
                                        "HTTP/1.1 200 OK\r\nETag: {etag}\r\nContent-Length: {}\r\n\r\n",
                                        bytes.len()
                                    );
                                    let _ = stream.write_all(head.as_bytes()).await;
                                    let _ = stream.write_all(bytes).await;
                                } else {
                                    let _ = stream
                                        .write_all(
                                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
                                        )
                                        .await;
                                }
                            }
                            "DELETE" => {
                                let existing = st.files.get(&rel).map(|(e, _)| e.clone());
                                if let Some(expected_etag) = headers.get("if-match")
                                    && existing.as_deref() != Some(expected_etag.as_str())
                                {
                                    let _ = stream
                                        .write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\n\r\n")
                                        .await;
                                    continue;
                                }
                                st.files.remove(&rel);
                                let _ = stream
                                    .write_all(
                                        b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n",
                                    )
                                    .await;
                            }
                            _ => {
                                let _ = stream
                                    .write_all(
                                        b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n",
                                    )
                                    .await;
                            }
                        }
                    }
                });
            }
        });
        format!("http://{addr}/dav")
    }

    #[tokio::test]
    async fn webdav_crud_listing_auth_and_precondition_conflicts() {
        let state = Arc::new(AsyncMutex::new(MockDavState {
            require_auth: Some(format!("Basic {}", STANDARD.encode("alice:dav-secret"))),
            ..MockDavState::default()
        }));
        let endpoint = spawn_mock_webdav(state).await;
        let cancel = SyncCancellation(CancellationToken::new());

        let unauthorized =
            WebDavBackend::new(&endpoint, Some("alice"), Some(SecretString::new("wrong"))).unwrap();
        assert!(matches!(
            unauthorized.test_connection(&cancel).await,
            Err(DomainError::SyncBackend(_))
        ));

        let backend = WebDavBackend::new(
            &endpoint,
            Some("alice"),
            Some(SecretString::new("dav-secret")),
        )
        .unwrap();
        assert_eq!(
            backend
                .url_for_relative("vault.meta.json")
                .unwrap()
                .as_str(),
            format!("{endpoint}/vault.meta.json")
        );
        assert!(
            WebDavBackend::new(
                "http://dav.example.com/dav",
                Some("alice"),
                Some(SecretString::new("dav-secret")),
            )
            .is_err()
        );
        assert_eq!(normalize_strong_etag("W/\"weak-etag\""), None);
        backend.test_connection(&cancel).await.unwrap();
        assert!(
            backend
                .list_objects("objects/", &cancel)
                .await
                .unwrap()
                .is_empty()
        );

        let meta_put = backend
            .put_object(
                "vault.meta.json",
                b"{}",
                PutPrecondition::CreateOnly,
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(meta_put.etag, "\"etag-1\"");
        assert!(matches!(
            backend
                .put_object(
                    "vault.meta.json",
                    b"{}",
                    PutPrecondition::CreateOnly,
                    &cancel
                )
                .await,
            Err(DomainError::SyncConflict(_))
        ));

        let obj_put = backend
            .put_object(
                "objects/folder/alpha.enc",
                b"cipher",
                PutPrecondition::CreateOnly,
                &cancel,
            )
            .await
            .unwrap();
        let listed = backend.list_objects("objects/", &cancel).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].key, "objects/folder/alpha.enc");
        assert_eq!(listed[0].etag, obj_put.etag);

        let fetched = backend
            .get_object("objects/folder/alpha.enc", &cancel)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fetched.contents, b"cipher");

        // Stale ETag update and delete return SyncConflict.
        assert!(matches!(
            backend
                .put_object(
                    "objects/folder/alpha.enc",
                    b"next",
                    PutPrecondition::IfMatch("\"stale\"".into()),
                    &cancel
                )
                .await,
            Err(DomainError::SyncConflict(_))
        ));
        assert!(matches!(
            backend
                .delete_object("objects/folder/alpha.enc", "\"stale\"", &cancel)
                .await,
            Err(DomainError::SyncConflict(_))
        ));

        backend
            .delete_object("objects/folder/alpha.enc", &obj_put.etag, &cancel)
            .await
            .unwrap();
        assert!(
            backend
                .get_object("objects/folder/alpha.enc", &cancel)
                .await
                .unwrap()
                .is_none()
        );

        // End-to-end SyncEngine over loopback HTTP WebDAV handles multi-device convergence.
        use domain::model::{
            Folder, FolderId, SyncEntityKind, SyncPayload, SyncRecord, SyncSnapshot,
        };
        let passphrase = SecretString::new("dav-engine-pass");
        let engine_alpha = crate::engine::SyncEngine::new();
        let engine_bravo = crate::engine::SyncEngine::new();
        let folder_id = FolderId::generate();
        let snap_alpha = SyncSnapshot {
            records: vec![SyncRecord {
                payload: SyncPayload::Folder(Folder {
                    id: folder_id,
                    name: "DavSyncedFolder".into(),
                    parent_id: None,
                    sort_order: 1,
                    created_at_ms: 10,
                    updated_at_ms: 100,
                }),
                updated_at_ms: 100,
                device_id: "dav-alpha".into(),
            }],
            tombstones: vec![],
            state: None,
        };
        // Remove the test's bare `vault.meta.json` so `SyncEngine` initializes a real vault.
        backend
            .delete_object("vault.meta.json", &meta_put.etag, &cancel)
            .await
            .unwrap();
        let plan_alpha = engine_alpha
            .sync_once(&backend, &snap_alpha, &passphrase, 100, &cancel)
            .await
            .unwrap();
        let plan_bravo = engine_bravo
            .sync_once(
                &backend,
                &SyncSnapshot::default(),
                &passphrase,
                200,
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(plan_alpha.state.vault_id, plan_bravo.state.vault_id);
        assert!(plan_bravo.local_upserts.iter().any(|rec| {
            rec.payload.entity_kind() == SyncEntityKind::Folder
                && matches!(&rec.payload, SyncPayload::Folder(f) if f.name == "DavSyncedFolder")
        }));

        // Weak or empty ETags must fail closed rather than issuing an unconditional DELETE.
        assert!(matches!(
            backend
                .delete_object("objects/folder/alpha.enc", "", &cancel)
                .await,
            Err(DomainError::SyncBackend(_))
        ));
        assert!(matches!(
            backend
                .delete_object("objects/folder/alpha.enc", "W/\"weak\"", &cancel)
                .await,
            Err(DomainError::SyncBackend(_))
        ));
    }
}
