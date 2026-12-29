//! Pure-Rust AWS Signature Version 4 S3-compatible sync backend over `reqwest`.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use domain::model::sync::validate_s3_prefix;
use domain::model::{PutPrecondition, SyncObject, SyncObjectMeta};
use domain::traits::{BoxFuture, CancellationSignal, SyncBackend};
use domain::{DomainError, DomainResult, SecretString};
use hmac::{Hmac, KeyInit, Mac};
use percent_encoding::percent_decode_str;
use reqwest::header::{AUTHORIZATION, ETAG, HOST, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, StatusCode};
use sha2::{Digest, Sha256};
use url::{Host, Url};
use zeroize::Zeroizing;

use super::{
    http_client_builder_with_loopback_bypass, is_loopback_http_url, normalize_strong_etag,
    parse_http_endpoint, read_response_bytes, read_response_text, run_cancellable,
    validate_put_contents, validate_remote_key,
};

const HEADER_AMZ_DATE: &str = "x-amz-date";
const HEADER_AMZ_CONTENT_SHA256: &str = "x-amz-content-sha256";
const MAX_LIST_PAGES: usize = 10_000;

/// Configuration for S3 and S3-compatible object storage backends.
pub struct S3BackendConfig {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: Option<String>,
    pub path_style: bool,
    pub access_key_id: String,
    pub secret_access_key: SecretString,
}

/// Async S3-compatible storage backend signed with pure-Rust AWS SigV4.
pub struct S3Backend {
    client: Client,
    endpoint: Url,
    region: String,
    bucket: String,
    prefix: String,
    path_style: bool,
    access_key_id: String,
    secret_access_key: SecretString,
}

impl S3Backend {
    /// Construct and validate an S3-compatible backend instance.
    pub fn new(config: S3BackendConfig) -> DomainResult<Self> {
        let endpoint = parse_http_endpoint(&config.endpoint, "S3")?;
        if endpoint.scheme() == "http" && !is_loopback_http_url(&endpoint) {
            return Err(DomainError::Validation(
                "S3 credentials require https:// (cleartext http:// is allowed only for loopback addresses)"
                    .into(),
            ));
        }
        if config.region.trim().is_empty()
            || config.bucket.trim().is_empty()
            || config.access_key_id.trim().is_empty()
            || config.secret_access_key.is_empty()
        {
            return Err(DomainError::Validation(
                "S3 region, bucket, access key ID, and secret key are required".into(),
            ));
        }

        let bucket = config.bucket.trim();
        if !config.path_style
            && (!matches!(endpoint.host(), Some(Host::Domain(_))) || !valid_dns_bucket(bucket))
        {
            return Err(DomainError::Validation(
                "virtual-host S3 requires a DNS endpoint and bucket name".into(),
            ));
        }
        if bucket.contains(['/', '\\'])
            || matches!(bucket, "." | "..")
            || bucket.contains(char::is_control)
        {
            return Err(DomainError::Validation("invalid S3 bucket".into()));
        }
        validate_s3_prefix(config.prefix.as_deref().unwrap_or(""))?;
        let client = http_client_builder_with_loopback_bypass(is_loopback_http_url(&endpoint))
            .build()
            .map_err(|err| DomainError::SyncBackend(format!("build S3 HTTP client: {err}")))?;
        let prefix = config
            .prefix
            .as_deref()
            .unwrap_or("")
            .trim_matches('/')
            .to_string();

        Ok(Self {
            client,
            endpoint,
            region: config.region.trim().to_string(),
            bucket: config.bucket.trim().to_string(),
            prefix,
            path_style: config.path_style,
            access_key_id: config.access_key_id.trim().to_string(),
            secret_access_key: config.secret_access_key,
        })
    }

    fn full_s3_key(&self, key: &str) -> String {
        let clean = key.trim_start_matches('/');
        if self.prefix.is_empty() {
            clean.to_string()
        } else if clean.is_empty() {
            format!("{}/", self.prefix)
        } else {
            format!("{}/{}", self.prefix, clean)
        }
    }

    fn strip_vault_prefix(&self, raw_key: &str) -> Option<String> {
        if self.prefix.is_empty() {
            return Some(raw_key.to_string());
        }
        let with_slash = format!("{}/", self.prefix);
        raw_key.strip_prefix(&with_slash).map(str::to_string)
    }

    fn build_target_url_and_host(
        &self,
        s3_key: Option<&str>,
        query: &[(&str, &str)],
    ) -> DomainResult<(Url, String, String)> {
        let base_path = self
            .endpoint
            .path()
            .trim_end_matches('/')
            .split('/')
            .map(|segment| {
                percent_decode_str(segment)
                    .decode_utf8()
                    .map(|value| aws_uri_encode(&value))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| DomainError::Validation("S3 endpoint path is not UTF-8".into()))?
            .join("/");
        let mut url = self.endpoint.clone();
        let mut canonical_uri = base_path;
        if self.path_style {
            canonical_uri.push('/');
            canonical_uri.push_str(&aws_uri_encode(&self.bucket));
        } else {
            let host = self
                .endpoint
                .host_str()
                .ok_or_else(|| DomainError::Validation("S3 endpoint host missing".into()))?;
            let bucket_host = format!("{}.{host}", self.bucket);
            url.set_host(Some(&bucket_host)).map_err(|_| {
                DomainError::Validation("invalid virtual-host S3 bucket endpoint".into())
            })?;
        }
        if let Some(key) = s3_key
            && !key.is_empty()
        {
            canonical_uri.push_str(&encode_s3_canonical_uri(key));
        }
        if canonical_uri.is_empty() {
            canonical_uri.push('/');
        }
        url.set_path(&canonical_uri);
        if url.path() != canonical_uri {
            return Err(DomainError::Validation(
                "S3 URL altered canonical object path".into(),
            ));
        }
        let host_header = format_host_header(&url);
        if query.is_empty() {
            url.set_query(None);
        } else {
            let encoded_query = encode_canonical_query(query);
            url.set_query(Some(&encoded_query));
        }

        Ok((url, host_header, canonical_uri))
    }

    async fn send_signed(
        &self,
        method: Method,
        s3_key: Option<&str>,
        query: &[(&str, &str)],
        extra_headers: &[(&'static str, &str)],
        body: Vec<u8>,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<reqwest::Response> {
        let (amz_date, date_stamp) = format_amz_utc_timestamps(SystemTime::now())?;
        self.send_signed_at(
            method,
            s3_key,
            query,
            extra_headers,
            body,
            &amz_date,
            &date_stamp,
            cancel,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_signed_at(
        &self,
        method: Method,
        s3_key: Option<&str>,
        query: &[(&str, &str)],
        extra_headers: &[(&'static str, &str)],
        body: Vec<u8>,
        amz_date: &str,
        date_stamp: &str,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<reqwest::Response> {
        let (url, host_header, canonical_uri) = self.build_target_url_and_host(s3_key, query)?;
        let payload_sha256 = sha256_hex(&body);
        let canonical_query = encode_canonical_query(query);

        let mut signed_map: BTreeMap<&str, String> = BTreeMap::new();
        signed_map.insert("host", host_header.clone());
        signed_map.insert(HEADER_AMZ_CONTENT_SHA256, payload_sha256.clone());
        signed_map.insert(HEADER_AMZ_DATE, amz_date.to_string());
        for (name, val) in extra_headers {
            signed_map.insert(name, val.trim().to_string());
        }

        let authorization = sign_sigv4_request(
            method.as_str(),
            &canonical_uri,
            &canonical_query,
            &signed_map,
            &payload_sha256,
            amz_date,
            date_stamp,
            &self.region,
            &self.access_key_id,
            &self.secret_access_key,
        )?;

        run_cancellable(cancel, async {
            let mut req = self.client.request(method, url);
            req = req
                .header(HOST, host_header)
                .header(HEADER_AMZ_DATE, amz_date)
                .header(HEADER_AMZ_CONTENT_SHA256, payload_sha256);
            for (name, val) in extra_headers {
                let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|err| {
                    DomainError::SyncBackend(format!("invalid S3 header '{name}': {err}"))
                })?;
                req = req.header(header_name, *val);
            }
            let mut auth_val = HeaderValue::from_str(&authorization)
                .map_err(|err| DomainError::SyncBackend(format!("invalid SigV4 header: {err}")))?;
            auth_val.set_sensitive(true);
            req = req.header(AUTHORIZATION, auth_val);
            if !body.is_empty() {
                req = req.body(body);
            }
            req.send()
                .await
                .map_err(|err| DomainError::SyncBackend(format!("S3 HTTP request failed: {err}")))
        })
        .await
    }
}

impl SyncBackend for S3Backend {
    fn test_connection<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            let prefix_owned = self.prefix.clone();
            let mut query = vec![("list-type", "2"), ("max-keys", "1")];
            if !prefix_owned.is_empty() {
                query.push(("prefix", prefix_owned.as_str()));
            }
            let response = self
                .send_signed(Method::GET, None, &query, &[], Vec::new(), cancel)
                .await?;
            match response.status() {
                StatusCode::OK => Ok(()),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(DomainError::SyncBackend(
                    "S3 authentication or bucket permission denied".into(),
                )),
                status => Err(DomainError::SyncBackend(format!(
                    "S3 connection test returned HTTP {}",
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
            let full_prefix = self.full_s3_key(prefix);
            let mut continuation: Option<String> = None;
            let mut objects = Vec::new();
            let mut tokens = HashSet::new();
            for _ in 0..MAX_LIST_PAGES {
                let mut query: Vec<(&str, &str)> = vec![("list-type", "2")];
                if !full_prefix.is_empty() {
                    query.push(("prefix", full_prefix.as_str()));
                }
                if let Some(token) = &continuation {
                    query.push(("continuation-token", token.as_str()));
                }
                let response = self
                    .send_signed(Method::GET, None, &query, &[], Vec::new(), cancel)
                    .await?;
                match response.status() {
                    StatusCode::OK => {}
                    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                        return Err(DomainError::SyncBackend(
                            "S3 list objects authentication failed".into(),
                        ));
                    }
                    status => {
                        return Err(DomainError::SyncBackend(format!(
                            "S3 ListObjectsV2 returned HTTP {}",
                            status.as_u16()
                        )));
                    }
                }

                let xml_body = read_response_text(response, cancel).await?;
                let page = parse_s3_list_xml(&xml_body)?;
                for item in page.items {
                    if item.key.starts_with(&full_prefix)
                        && let Some(rel_key) = self.strip_vault_prefix(&item.key)
                        && validate_remote_key(&rel_key).ok() == Some(rel_key.as_str())
                    {
                        objects.push(SyncObjectMeta {
                            key: rel_key,
                            etag: item.etag,
                            size_bytes: item.size_bytes,
                            modified_at_ms: None,
                        });
                    }
                }

                if let Some(next_token) = page.next_continuation_token {
                    if !tokens.insert(next_token.clone()) {
                        return Err(DomainError::SyncBackend(
                            "S3 repeated a continuation token".into(),
                        ));
                    }
                    continuation = Some(next_token);
                } else {
                    objects.sort_by(|a, b| a.key.cmp(&b.key));
                    return Ok(objects);
                }
            }
            Err(DomainError::SyncBackend(
                "S3 listing exceeded its page limit".into(),
            ))
        })
    }

    fn get_object<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Option<SyncObject>>> {
        Box::pin(async move {
            let clean_key = validate_remote_key(key)?;
            let s3_key = self.full_s3_key(clean_key);
            let response = self
                .send_signed(Method::GET, Some(&s3_key), &[], &[], Vec::new(), cancel)
                .await?;
            match response.status() {
                StatusCode::NOT_FOUND => return Ok(None),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    return Err(DomainError::SyncBackend(
                        "S3 GET authentication failed".into(),
                    ));
                }
                status if !status.is_success() => {
                    return Err(DomainError::SyncBackend(format!(
                        "S3 GET '{clean_key}' returned HTTP {}",
                        status.as_u16()
                    )));
                }
                _ => {}
            }
            let etag = extract_etag(response.headers()).unwrap_or_default();
            let contents = read_response_bytes(response, cancel).await?;
            Ok(Some(SyncObject {
                meta: SyncObjectMeta {
                    key: clean_key.to_string(),
                    etag,
                    size_bytes: contents.len() as u64,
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
            let s3_key = self.full_s3_key(clean_key);
            let strong_etag;
            let extra_headers = match &precondition {
                PutPrecondition::CreateOnly => vec![("if-none-match", "*")],
                PutPrecondition::IfMatch(etag) => {
                    strong_etag = normalize_strong_etag(etag).ok_or_else(|| {
                        DomainError::SyncBackend("S3 conditional PUT requires a strong ETag".into())
                    })?;
                    vec![("if-match", strong_etag.as_str())]
                }
            };
            let response = self
                .send_signed(
                    Method::PUT,
                    Some(&s3_key),
                    &[],
                    &extra_headers,
                    contents.to_vec(),
                    cancel,
                )
                .await?;
            match response.status() {
                StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT => {
                    return Err(DomainError::SyncConflict(format!(
                        "S3 conditional PUT conflict for '{clean_key}'"
                    )));
                }
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    return Err(DomainError::SyncBackend(
                        "S3 PUT authentication failed".into(),
                    ));
                }
                status if !status.is_success() => {
                    return Err(DomainError::SyncBackend(format!(
                        "S3 PUT '{clean_key}' returned HTTP {}",
                        status.as_u16()
                    )));
                }
                _ => {}
            }
            let etag = extract_etag(response.headers()).unwrap_or_default();
            Ok(SyncObjectMeta {
                key: clean_key.to_string(),
                etag,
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
                    "refusing S3 conditional DELETE of '{clean_key}' without a strong ETag"
                ))
            })?;
            let s3_key = self.full_s3_key(clean_key);
            let extra_headers = [("if-match", strong_etag.as_str())];
            let response = self
                .send_signed(
                    Method::DELETE,
                    Some(&s3_key),
                    &[],
                    &extra_headers,
                    Vec::new(),
                    cancel,
                )
                .await?;
            match response.status() {
                StatusCode::OK
                | StatusCode::NO_CONTENT
                | StatusCode::ACCEPTED
                | StatusCode::NOT_FOUND => Ok(()),
                StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT => {
                    Err(DomainError::SyncConflict(format!(
                        "S3 conditional DELETE conflict for '{clean_key}'"
                    )))
                }
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(DomainError::SyncBackend(
                    "S3 DELETE authentication failed".into(),
                )),
                status => Err(DomainError::SyncBackend(format!(
                    "S3 DELETE '{clean_key}' returned HTTP {}",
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

struct ParsedS3ListPage {
    items: Vec<S3ListEntry>,
    next_continuation_token: Option<String>,
}

struct S3ListEntry {
    key: String,
    etag: String,
    size_bytes: u64,
}

fn parse_s3_list_xml(xml_body: &str) -> DomainResult<ParsedS3ListPage> {
    let doc = roxmltree::Document::parse(xml_body)
        .map_err(|err| DomainError::SyncBackend(format!("invalid S3 XML response: {err}")))?;

    let is_truncated = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "IsTruncated")
        .and_then(|n| n.text())
        .is_some_and(|txt| txt.trim().eq_ignore_ascii_case("true"));

    let next_token = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "NextContinuationToken")
        .and_then(|n| n.text())
        .filter(|txt| !txt.trim().is_empty())
        .map(str::to_string);
    if is_truncated && next_token.is_none() {
        return Err(DomainError::SyncBackend(
            "truncated S3 listing has no continuation token".into(),
        ));
    }

    let mut items = Vec::new();
    for node in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "Contents")
    {
        let key = node
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "Key")
            .and_then(|n| n.text());
        let Some(key) = key else {
            continue;
        };
        let etag = node
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "ETag")
            .and_then(|n| n.text())
            .and_then(normalize_strong_etag)
            .unwrap_or_default();
        let size_bytes = node
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "Size")
            .and_then(|n| n.text())
            .and_then(|txt| txt.trim().parse::<u64>().ok())
            .unwrap_or(0);
        items.push(S3ListEntry {
            key: key.to_string(),
            etag,
            size_bytes,
        });
    }

    Ok(ParsedS3ListPage {
        items,
        next_continuation_token: is_truncated.then_some(next_token).flatten(),
    })
}

fn extract_etag(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(ETAG).and_then(|val| val.to_str().ok())?;
    normalize_strong_etag(raw)
}

fn format_host_header(endpoint: &Url) -> String {
    let host = endpoint.host_str().unwrap_or("");
    match endpoint.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

fn valid_dns_bucket(bucket: &str) -> bool {
    (3..=63).contains(&bucket.len())
        && bucket.parse::<std::net::IpAddr>().is_err()
        && bucket.split('.').all(|label| {
            label
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

fn aws_uri_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn encode_s3_canonical_uri(raw_path: &str) -> String {
    if raw_path.is_empty() || raw_path == "/" {
        return "/".into();
    }
    let encoded: Vec<String> = raw_path.split('/').map(aws_uri_encode).collect();
    let joined = encoded.join("/");
    if joined.starts_with('/') {
        joined
    } else {
        format!("/{joined}")
    }
}

fn encode_canonical_query(pairs: &[(&str, &str)]) -> String {
    let mut encoded: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| (aws_uri_encode(k), aws_uri_encode(v)))
        .collect();
    encoded.sort();
    encoded
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

#[allow(clippy::too_many_arguments)]
fn sign_sigv4_request(
    method: &str,
    canonical_uri: &str,
    canonical_query: &str,
    headers: &BTreeMap<&str, String>,
    payload_sha256: &str,
    amz_date: &str,
    date_stamp: &str,
    region: &str,
    access_key_id: &str,
    secret_access_key: &SecretString,
) -> DomainResult<String> {
    let mut canonical_headers = String::new();
    let mut signed_header_names = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        let _ = writeln!(canonical_headers, "{name}:{}", value.trim());
        signed_header_names.push(*name);
    }
    let signed_headers = signed_header_names.join(";");
    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_sha256}"
    );
    let canonical_request_hash = sha256_hex(canonical_request.as_bytes());
    let credential_scope = format!("{date_stamp}/{region}/s3/aws4_request");
    let string_to_sign =
        format!("AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{canonical_request_hash}");

    let k_secret = Zeroizing::new(format!("AWS4{}", secret_access_key.expose_secret()));
    let k_date = Zeroizing::new(hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes())?);
    let k_region = Zeroizing::new(hmac_sha256(k_date.as_ref(), region.as_bytes())?);
    let k_service = Zeroizing::new(hmac_sha256(k_region.as_ref(), b"s3")?);
    let k_signing = Zeroizing::new(hmac_sha256(k_service.as_ref(), b"aws4_request")?);
    let signature = hex_lower(&hmac_sha256(k_signing.as_ref(), string_to_sign.as_bytes())?);

    Ok(format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}"
    ))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> DomainResult<[u8; 32]> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|err| DomainError::SyncCrypto(format!("invalid HMAC key: {err}")))?;
    mac.update(data);
    Ok(mac.finalize().into_bytes().into())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex_lower(&digest)
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn format_amz_utc_timestamps(time: SystemTime) -> DomainResult<(String, String)> {
    let duration = time
        .duration_since(UNIX_EPOCH)
        .map_err(|err| DomainError::SyncBackend(format!("clock precedes Unix epoch: {err}")))?;
    let total_secs = duration.as_secs() as i64;
    let days = total_secs.div_euclid(86_400);
    let secs = total_secs.rem_euclid(86_400);
    let hour = secs / 3_600;
    let minute = (secs % 3_600) / 60;
    let second = secs % 60;
    let (year, month, day) = civil_from_days(days);
    let amz_date = format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z");
    let date_stamp = format!("{year:04}{month:02}{day:02}");
    Ok((amz_date, date_stamp))
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    if month <= 2 {
        year += 1;
    }
    (year, month as u32, day as u32)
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
    use crate::SyncCancellation;

    fn config(endpoint: &str, path_style: bool) -> S3BackendConfig {
        S3BackendConfig {
            endpoint: endpoint.into(),
            region: "us-east-1".into(),
            bucket: "test-bucket".into(),
            prefix: Some("vault space/é%".into()),
            path_style,
            access_key_id: "fixture-id".into(),
            secret_access_key: SecretString::new("fixture-secret"),
        }
    }

    #[test]
    fn canonical_uri_equals_encoded_request_path_and_rejects_invalid_endpoints() {
        let backend = S3Backend::new(config("http://127.0.0.1:9000/root%20path/", true)).unwrap();
        let key = backend.full_s3_key("objects/folder/a+b.enc");
        let (url, host, canonical) = backend.build_target_url_and_host(Some(&key), &[]).unwrap();
        assert_eq!(
            canonical,
            "/root%20path/test-bucket/vault%20space/%C3%A9%25/objects/folder/a%2Bb.enc"
        );
        assert_eq!(url.path(), canonical);
        assert_eq!(host, "127.0.0.1:9000");
        assert!(S3Backend::new(config("http://127.0.0.1", false)).is_err());
        for endpoint in [
            "https://name:secret@example.invalid",
            "https://example.invalid/?query",
            "https://example.invalid/#fragment",
        ] {
            assert!(S3Backend::new(config(endpoint, true)).is_err());
        }
        let virtual_host = S3Backend::new(config("https://example.invalid/base", false)).unwrap();
        let (url, host, canonical) = virtual_host
            .build_target_url_and_host(Some("a b"), &[])
            .unwrap();
        assert_eq!(host, "test-bucket.example.invalid");
        assert_eq!(url.path(), canonical);
        assert_eq!(canonical, "/base/a%20b");
    }

    #[tokio::test]
    async fn put_object_rejects_oversized_contents_before_network() {
        let state = Arc::new(AsyncMutex::new(MockS3State {
            objects: HashMap::new(),
            counter: 0,
            last_auth_headers: Vec::new(),
            fail_next_put_conflict: false,
            repeat_list_token: false,
        }));
        let endpoint = spawn_mock_s3(state.clone()).await;
        let backend = S3Backend::new(config(&endpoint, true)).unwrap();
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

    #[test]
    fn truncated_listing_without_continuation_is_an_error() {
        assert!(
            parse_s3_list_xml(
                "<ListBucketResult><IsTruncated>true</IsTruncated></ListBucketResult>"
            )
            .is_err()
        );
        assert!(parse_s3_list_xml("<ListBucketResult><IsTruncated>true</IsTruncated><NextContinuationToken> </NextContinuationToken></ListBucketResult>").is_err());
    }

    #[test]
    fn sigv4_signature_matches_deterministic_hmac_sha256_calculation() {
        let mut headers = BTreeMap::new();
        headers.insert("host", "s3.us-east-1.amazonaws.com".into());
        headers.insert(HEADER_AMZ_CONTENT_SHA256, sha256_hex(b""));
        headers.insert(HEADER_AMZ_DATE, "20261227T000000Z".into());

        let auth = sign_sigv4_request(
            "GET",
            "/torii-bucket",
            "list-type=2&prefix=objects%2F",
            &headers,
            &sha256_hex(b""),
            "20261227T000000Z",
            "20261227",
            "us-east-1",
            "AKIAEXAMPLE",
            &SecretString::new("secret-key-fixture"),
        )
        .unwrap();

        assert_eq!(
            auth,
            "AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE/20261227/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=d9f58de6c62683189f562b90174765ac73e1de48033f0f65a7755673afa23504"
        );

        // Changing query or payload SHA alters signature deterministically.
        let altered = sign_sigv4_request(
            "GET",
            "/torii-bucket",
            "list-type=2&prefix=other%2F",
            &headers,
            &sha256_hex(b""),
            "20261227T000000Z",
            "20261227",
            "us-east-1",
            "AKIAEXAMPLE",
            &SecretString::new("secret-key-fixture"),
        )
        .unwrap();
        assert_ne!(auth, altered);
    }

    struct MockS3State {
        objects: HashMap<String, (String, Vec<u8>)>,
        counter: usize,
        last_auth_headers: Vec<(String, String)>,
        fail_next_put_conflict: bool,
        repeat_list_token: bool,
    }

    async fn spawn_mock_s3(state: Arc<AsyncMutex<MockS3State>>) -> String {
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
                        let req_line = lines.next().unwrap_or("");
                        let mut parts = req_line.split_whitespace();
                        let method = parts.next().unwrap_or("");
                        let raw_target = parts.next().unwrap_or("/");
                        let (path, query_str) =
                            raw_target.split_once('?').unwrap_or((raw_target, ""));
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

                        let auth = headers.get("authorization").cloned().unwrap_or_default();
                        let payload_sha = headers
                            .get("x-amz-content-sha256")
                            .cloned()
                            .unwrap_or_default();
                        if !auth.starts_with("AWS4-HMAC-SHA256 ")
                            || payload_sha != sha256_hex(&body)
                        {
                            let _ = stream
                                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                                .await;
                            continue;
                        }

                        let mut st = state.lock().await;
                        st.last_auth_headers.push((auth, payload_sha));

                        let key_path = path.trim_start_matches('/').to_string();
                        let object_key = key_path
                            .strip_prefix("my-bucket/")
                            .unwrap_or("")
                            .to_string();

                        if method == "GET" && object_key.is_empty() {
                            let query_pairs: HashMap<String, String> =
                                url::form_urlencoded::parse(query_str.as_bytes())
                                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                                    .collect();
                            let prefix = query_pairs.get("prefix").cloned().unwrap_or_default();
                            let page_idx: usize = query_pairs
                                .get("continuation-token")
                                .and_then(|t| t.parse().ok())
                                .unwrap_or(0);
                            let mut matching: Vec<(String, String, usize)> = st
                                .objects
                                .iter()
                                .filter(|(k, _)| k.starts_with(&prefix))
                                .map(|(k, (etag, bytes))| (k.clone(), etag.clone(), bytes.len()))
                                .collect();
                            matching.sort_by(|a, b| a.0.cmp(&b.0));

                            // Paginate 1 key per page so pagination is exercised deterministically.
                            let page_slice = if page_idx < matching.len() {
                                &matching[page_idx..=page_idx]
                            } else {
                                &[][..]
                            };
                            let truncated = st.repeat_list_token || page_idx + 1 < matching.len();
                            let mut xml = String::from(
                                r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult>"#,
                            );
                            xml.push_str(&format!("<IsTruncated>{truncated}</IsTruncated>"));
                            if truncated {
                                xml.push_str(&format!(
                                    "<NextContinuationToken>{}</NextContinuationToken>",
                                    if st.repeat_list_token {
                                        1
                                    } else {
                                        page_idx + 1
                                    }
                                ));
                            }
                            for (k, etag, sz) in page_slice {
                                xml.push_str(&format!(
                                    "<Contents><Key>{k}</Key><ETag>{etag}</ETag><Size>{sz}</Size></Contents>"
                                ));
                            }
                            xml.push_str("</ListBucketResult>");
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{xml}",
                                xml.len()
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                        } else if method == "PUT" {
                            if st.fail_next_put_conflict {
                                st.fail_next_put_conflict = false;
                                let _ = stream
                                    .write_all(
                                        b"HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\n\r\n",
                                    )
                                    .await;
                                continue;
                            }
                            let existing = st.objects.get(&object_key).map(|(e, _)| e.clone());
                            if headers.get("if-none-match").map(String::as_str) == Some("*")
                                && existing.is_some()
                            {
                                let _ = stream
                                    .write_all(
                                        b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\n\r\n",
                                    )
                                    .await;
                                continue;
                            }
                            if let Some(expected) = headers.get("if-match")
                                && existing.as_deref() != Some(expected.as_str())
                            {
                                let _ = stream
                                    .write_all(
                                        b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\n\r\n",
                                    )
                                    .await;
                                continue;
                            }
                            st.counter += 1;
                            let etag = format!("\"s3-etag-{}\"", st.counter);
                            st.objects.insert(object_key, (etag.clone(), body));
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nETag: {etag}\r\nContent-Length: 0\r\n\r\n"
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                        } else if method == "GET" {
                            if let Some((etag, bytes)) = st.objects.get(&object_key) {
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
                        } else if method == "DELETE" {
                            let existing = st.objects.get(&object_key).map(|(e, _)| e.clone());
                            if let Some(expected) = headers.get("if-match")
                                && existing.as_deref() != Some(expected.as_str())
                            {
                                let _ = stream
                                    .write_all(
                                        b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\n\r\n",
                                    )
                                    .await;
                                continue;
                            }
                            st.objects.remove(&object_key);
                            let _ = stream
                                .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
                                .await;
                        }
                    }
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn s3_pagination_conditional_put_get_delete_and_sigv4_headers() {
        let state = Arc::new(AsyncMutex::new(MockS3State {
            objects: HashMap::new(),
            counter: 0,
            last_auth_headers: Vec::new(),
            fail_next_put_conflict: false,
            repeat_list_token: false,
        }));
        let endpoint = spawn_mock_s3(state.clone()).await;
        let cancel = SyncCancellation(CancellationToken::new());

        assert!(
            S3Backend::new(S3BackendConfig {
                endpoint: "http://s3.example.com".into(),
                region: "us-west-2".into(),
                bucket: "my-bucket".into(),
                prefix: None,
                path_style: true,
                access_key_id: "AKIA_TEST".into(),
                secret_access_key: SecretString::new("s3-secret-key"),
            })
            .is_err()
        );

        let backend = S3Backend::new(S3BackendConfig {
            endpoint,
            region: "us-west-2".into(),
            bucket: "my-bucket".into(),
            prefix: Some("vault-prefix".into()),
            path_style: true,
            access_key_id: "AKIA_TEST".into(),
            secret_access_key: SecretString::new("s3-secret-key"),
        })
        .unwrap();

        backend.test_connection(&cancel).await.unwrap();
        let first_put = backend
            .put_object(
                "objects/folder/alpha.enc",
                b"alpha-cipher",
                PutPrecondition::CreateOnly,
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(first_put.etag, "\"s3-etag-1\"");
        let second_put = backend
            .put_object(
                "objects/server/bravo.enc",
                b"bravo-cipher",
                PutPrecondition::CreateOnly,
                &cancel,
            )
            .await
            .unwrap();

        // Pagination collects both objects cleanly and strips the configured prefix.
        let listed = backend.list_objects("objects/", &cancel).await.unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].key, "objects/folder/alpha.enc");
        assert_eq!(listed[1].key, "objects/server/bravo.enc");
        state.lock().await.repeat_list_token = true;
        assert!(matches!(
            backend.list_objects("objects/", &cancel).await,
            Err(DomainError::SyncBackend(_))
        ));
        state.lock().await.repeat_list_token = false;

        assert!(matches!(
            backend
                .put_object(
                    "objects/folder/alpha.enc",
                    b"conflict",
                    PutPrecondition::IfMatch("\"wrong-etag\"".into()),
                    &cancel
                )
                .await,
            Err(DomainError::SyncConflict(_))
        ));
        backend
            .put_object(
                "objects/folder/alpha.enc",
                b"updated",
                PutPrecondition::IfMatch(first_put.etag),
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(
            backend
                .get_object("objects/folder/alpha.enc", &cancel)
                .await
                .unwrap()
                .unwrap()
                .contents,
            b"updated"
        );
        backend
            .delete_object("objects/server/bravo.enc", &second_put.etag, &cancel)
            .await
            .unwrap();
        assert!(
            backend
                .get_object("objects/server/bravo.enc", &cancel)
                .await
                .unwrap()
                .is_none()
        );
        assert!(!state.lock().await.last_auth_headers.is_empty());

        // Verify SyncEngine 412 conflict retry against HTTP S3 mock end-to-end.
        let s3_engine_state = Arc::new(AsyncMutex::new(MockS3State {
            objects: HashMap::new(),
            counter: 0,
            last_auth_headers: Vec::new(),
            fail_next_put_conflict: false,
            repeat_list_token: false,
        }));
        let s3_engine_endpoint = spawn_mock_s3(s3_engine_state.clone()).await;
        let s3_backend = S3Backend::new(S3BackendConfig {
            endpoint: s3_engine_endpoint,
            region: "us-west-2".into(),
            bucket: "my-bucket".into(),
            prefix: Some("engine-prefix".into()),
            path_style: true,
            access_key_id: "AKIA_TEST".into(),
            secret_access_key: SecretString::new("s3-secret-key"),
        })
        .unwrap();
        let passphrase = SecretString::new("s3-engine-pass");
        let engine = crate::engine::SyncEngine::new();
        let init_plan = engine
            .sync_once(
                &s3_backend,
                &domain::model::SyncSnapshot::default(),
                &passphrase,
                100,
                &cancel,
            )
            .await
            .unwrap();
        s3_engine_state.lock().await.fail_next_put_conflict = true;
        let folder_id = domain::model::FolderId::generate();
        let next_plan = engine
            .sync_once(
                &s3_backend,
                &domain::model::SyncSnapshot {
                    records: vec![domain::model::SyncRecord {
                        payload: domain::model::SyncPayload::Folder(domain::model::Folder {
                            id: folder_id,
                            name: "RetriedOverS3".into(),
                            parent_id: None,
                            sort_order: 1,
                            created_at_ms: 10,
                            updated_at_ms: 200,
                        }),
                        updated_at_ms: 200,
                        device_id: "s3-dev".into(),
                    }],
                    tombstones: vec![],
                    state: Some(init_plan.state),
                },
                &passphrase,
                200,
                &cancel,
            )
            .await
            .unwrap();
        assert!(next_plan.report.conflicts_resolved >= 1);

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
