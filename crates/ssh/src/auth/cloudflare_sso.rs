//! Cloudflare Access Interactive Browser SSO via the CLI edge token transfer protocol.
//!
//! 1. Sends a no-redirect `HEAD` request with `cf-access-metadata-request: true`.
//! 2. Verifies the `cf-access-metadata` JWT against the Access domain's JWKS (`/cdn-cgi/access/certs`).
//! 3. Generates an ephemeral NaCl box (X25519) keypair in memory and launches the browser.
//! 4. Long-polls the edge transfer endpoint for the base64 ciphertext body and `service-public-key`.
//! 5. Decrypts the JSON envelope (`app_token` / `org_token`), validates `app_token` against JWKS,
//!    checks `aud` and unexpired `exp`, and wraps `app_token` in a redacted `SecretString`.

use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
use crypto_box::aead::Aead;
use crypto_box::{Nonce, PublicKey as BoxPublicKey, SalsaBox, SecretKey as BoxSecretKey};
use domain::traits::UrlLauncher;
use domain::{DomainError, DomainResult, SecretString};
use jsonwebtoken::jwk::{JwkSet, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use url::Url;
use zeroize::{Zeroize, Zeroizing};

use crate::transport::cloudflare_ws::ensure_rustls_ring_provider;

const DEFAULT_TRANSFER_ORIGIN: &str = "https://login.cloudflareaccess.org";
const FEDRAMP_TRANSFER_ORIGIN: &str = "https://login.fed.cloudflareaccess.org";
const NACL_NONCE_LEN: usize = 24;
const NACL_KEY_LEN: usize = 32;
const DEFAULT_SSO_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(1);
const METADATA_MAX_AGE_SECS: u64 = 3_600;
const CLOCK_SKEW_SECS: u64 = 60;
const ALLOWED_ACCESS_DOMAIN_SUFFIXES: &[&str] = &[
    ".cloudflareaccess.com",
    ".cloudflareaccess.us",
    ".fed.cloudflareaccess.org",
];
const ALLOWED_JWT_ALGORITHM_NAMES: &[&str] =
    &["RS256", "RS384", "RS512", "ES256", "ES384", "EdDSA"];

fn allowed_jwt_algorithms() -> Vec<Algorithm> {
    ALLOWED_JWT_ALGORITHM_NAMES
        .iter()
        .filter_map(|name| serde_json::from_value(serde_json::Value::String((*name).into())).ok())
        .collect()
}

/// Configuration overriding endpoints during deterministic loopback testing.
#[derive(Debug, Clone)]
pub struct CloudflareSsoConfig {
    pub target_origin: String,
    pub transfer_origin_override: Option<String>,
    pub allow_insecure_loopback: bool,
    pub timeout: Duration,
    pub poll_interval: Duration,
}

impl CloudflareSsoConfig {
    /// Construct production configuration targeting `https://<hostname>`.
    pub fn for_hostname(hostname: &str) -> Self {
        Self {
            target_origin: format!("https://{}", hostname.trim()),
            transfer_origin_override: None,
            allow_insecure_loopback: false,
            timeout: DEFAULT_SSO_TIMEOUT,
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }
}

/// Validated Cloudflare Access application token returned after Interactive SSO completes.
#[derive(Debug, Clone)]
pub struct SsoTokenBundle {
    pub app_token: SecretString,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, Deserialize)]
struct MetadataClaims {
    #[serde(default)]
    auth_domain: Option<String>,
    #[serde(default)]
    iss: Option<String>,
    #[serde(default)]
    aud: Option<AudienceClaim>,
    #[serde(default)]
    iat: Option<u64>,
    #[serde(default)]
    exp: Option<u64>,
    #[serde(default)]
    is_fedramp: bool,
    #[serde(default)]
    fedramp: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum AudienceClaim {
    Single(String),
    Multiple(Vec<String>),
}

impl AudienceClaim {
    fn first(&self) -> Option<&str> {
        match self {
            Self::Single(value) => (!value.is_empty()).then_some(value.as_str()),
            Self::Multiple(values) => values
                .iter()
                .map(String::as_str)
                .find(|value| !value.is_empty()),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct EdgeTokenEnvelope {
    app_token: String,
    #[serde(default)]
    org_token: Option<String>,
}

impl Drop for EdgeTokenEnvelope {
    fn drop(&mut self) {
        self.app_token.zeroize();
        if let Some(org) = &mut self.org_token {
            org.zeroize();
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct AppTokenClaims {
    #[serde(default)]
    iss: Option<String>,
    #[serde(default)]
    aud: Option<AudienceClaim>,
    exp: u64,
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Execute the full Cloudflare Access CLI edge token transfer SSO workflow.
pub async fn acquire_sso_token(
    config: &CloudflareSsoConfig,
    url_launcher: &dyn UrlLauncher,
    cancel: CancellationToken,
) -> DomainResult<SsoTokenBundle> {
    ensure_rustls_ring_provider();
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|err| DomainError::CloudflareAuthFailed(format!("build HTTP client: {err}")))?;

    tokio::select! {
        _ = cancel.cancelled() => Err(DomainError::Cancelled),
        result = tokio::time::timeout(
            config.timeout,
            run_sso_flow(&client, config, url_launcher, cancel.clone()),
        ) => match result {
            Ok(outcome) => outcome,
            Err(_) => Err(DomainError::Timeout(
                "Cloudflare Access browser SSO timed out".into(),
            )),
        }
    }
}

async fn run_sso_flow(
    client: &reqwest::Client,
    config: &CloudflareSsoConfig,
    url_launcher: &dyn UrlLauncher,
    cancel: CancellationToken,
) -> DomainResult<SsoTokenBundle> {
    let metadata_jwt = fetch_metadata_jwt(client, &config.target_origin).await?;
    let preliminary = decode_unverified_payload::<MetadataClaims>(&metadata_jwt)?;
    let auth_origin = derive_auth_origin(&preliminary, config.allow_insecure_loopback)?;
    let jwks = fetch_jwks(client, &auth_origin).await?;
    let verified_metadata = verify_metadata_jwt(&metadata_jwt, &jwks, &auth_origin)?;

    let expected_aud = verified_metadata
        .aud
        .as_ref()
        .and_then(AudienceClaim::first)
        .map(str::to_string)
        .ok_or_else(|| {
            DomainError::CloudflareAuthFailed("metadata JWT is missing 'aud' claim".into())
        })?;
    let is_fedramp = verified_metadata.is_fedramp || verified_metadata.fedramp;

    // Generate ephemeral NaCl box (X25519) keypair purely in memory.
    let mut secret_bytes = [0u8; NACL_KEY_LEN];
    getrandom::fill(&mut secret_bytes).map_err(|err| {
        DomainError::CloudflareAuthFailed(format!("failed to generate ephemeral keypair: {err}"))
    })?;
    let client_secret = BoxSecretKey::from(secret_bytes);
    secret_bytes.zeroize();
    let client_public = BoxPublicKey::from(&client_secret);
    let client_public_base64url = URL_SAFE_NO_PAD.encode(client_public.as_bytes());

    let cli_url = build_cli_login_url(
        &auth_origin,
        &expected_aud,
        &client_public_base64url,
        &config.target_origin,
    )?;
    url_launcher.open_url(&cli_url).await?;

    let transfer_origin = config
        .transfer_origin_override
        .as_deref()
        .unwrap_or(if is_fedramp {
            FEDRAMP_TRANSFER_ORIGIN
        } else {
            DEFAULT_TRANSFER_ORIGIN
        });
    let transfer_url = format!(
        "{}/transfer/{}",
        transfer_origin.trim_end_matches('/'),
        client_public_base64url
    );

    let (ciphertext_base64, service_public_header) =
        poll_transfer_endpoint(client, &transfer_url, config.poll_interval, cancel).await?;

    let mut decrypted_json =
        decrypt_edge_token_payload(&client_secret, &service_public_header, &ciphertext_base64)?;
    let parse_result =
        serde_json::from_slice::<EdgeTokenEnvelope>(&decrypted_json).map_err(|err| {
            DomainError::CloudflareAuthFailed(format!(
                "invalid decrypted edge token envelope: {err}"
            ))
        });
    decrypted_json.zeroize();
    let mut envelope = parse_result?;
    let app_token = Zeroizing::new(envelope.app_token.trim().to_string());
    envelope.app_token.zeroize();
    if let Some(org) = &mut envelope.org_token {
        org.zeroize();
    }
    if app_token.is_empty() {
        return Err(DomainError::CloudflareAuthFailed(
            "edge token envelope did not contain a non-empty app_token".into(),
        ));
    }

    let claims = verify_app_token(&app_token, &jwks, &auth_origin, &expected_aud)?;
    let expires_at_ms = i64::try_from(claims.exp)
        .ok()
        .and_then(|secs| secs.checked_mul(1_000))
        .ok_or_else(|| DomainError::CloudflareAuthFailed("app_token exp overflows i64".into()))?;

    Ok(SsoTokenBundle {
        app_token: SecretString::new(app_token.as_str()),
        expires_at_ms,
    })
}

async fn fetch_metadata_jwt(client: &reqwest::Client, target_origin: &str) -> DomainResult<String> {
    let response = client
        .head(target_origin)
        .header("cf-access-metadata-request", "true")
        .send()
        .await
        .map_err(|err| {
            DomainError::CloudflareAuthFailed(format!("metadata HEAD request failed: {err}"))
        })?;

    let header_value = response
        .headers()
        .get("cf-access-metadata")
        .ok_or_else(|| {
            DomainError::CloudflareAuthFailed(
                "response is missing 'cf-access-metadata' header".into(),
            )
        })?
        .to_str()
        .map_err(|_| {
            DomainError::CloudflareAuthFailed(
                "'cf-access-metadata' header is not valid ASCII".into(),
            )
        })?;
    let trimmed = header_value.trim();
    if trimmed.is_empty() {
        return Err(DomainError::CloudflareAuthFailed(
            "'cf-access-metadata' header is empty".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn is_allowed_access_domain(host: &str, allow_insecure_loopback: bool) -> bool {
    let lower = host.to_ascii_lowercase();
    if allow_insecure_loopback && is_loopback_host(Some(&lower)) {
        return true;
    }
    ALLOWED_ACCESS_DOMAIN_SUFFIXES
        .iter()
        .any(|suffix| lower.len() > suffix.len() && lower.ends_with(suffix))
}

fn derive_auth_origin(
    claims: &MetadataClaims,
    allow_insecure_loopback: bool,
) -> DomainResult<String> {
    let raw = claims
        .auth_domain
        .as_deref()
        .or(claims.iss.as_deref())
        .ok_or_else(|| {
            DomainError::CloudflareAuthFailed(
                "metadata JWT is missing both 'auth_domain' and 'iss'".into(),
            )
        })?;
    let candidate = if raw.contains("://") {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };
    let parsed = Url::parse(&candidate).map_err(|err| {
        DomainError::CloudflareAuthFailed(format!(
            "invalid Access auth domain '{candidate}': {err}"
        ))
    })?;
    match parsed.scheme() {
        "https" => {}
        "http" if allow_insecure_loopback && is_loopback_host(parsed.host_str()) => {}
        scheme => {
            return Err(DomainError::CloudflareAuthFailed(format!(
                "refusing non-HTTPS Access auth domain scheme '{scheme}'"
            )));
        }
    }
    let host = parsed.host_str().ok_or_else(|| {
        DomainError::CloudflareAuthFailed("Access auth domain is missing host".into())
    })?;
    if !is_allowed_access_domain(host, allow_insecure_loopback) {
        return Err(DomainError::CloudflareAuthFailed(format!(
            "refusing untrusted Access auth domain '{host}'"
        )));
    }
    let mut origin = format!("{}://{host}", parsed.scheme());
    if let Some(port) = parsed.port() {
        origin.push(':');
        origin.push_str(&port.to_string());
    }
    Ok(origin)
}

fn is_loopback_host(host: Option<&str>) -> bool {
    matches!(host, Some("127.0.0.1" | "localhost" | "[::1]" | "::1"))
}

fn origins_match(claim_value: Option<&str>, expected_origin: &str) -> bool {
    let Some(raw) = claim_value else {
        return false;
    };
    let trimmed = raw.trim().trim_end_matches('/');
    let expected = expected_origin.trim().trim_end_matches('/');
    if trimmed.eq_ignore_ascii_case(expected) {
        return true;
    }
    if !trimmed.contains("://") {
        return format!("https://{trimmed}").eq_ignore_ascii_case(expected);
    }
    false
}

async fn fetch_jwks(client: &reqwest::Client, auth_origin: &str) -> DomainResult<JwkSet> {
    let certs_url = format!("{}/cdn-cgi/access/certs", auth_origin.trim_end_matches('/'));
    let response = client.get(&certs_url).send().await.map_err(|err| {
        DomainError::CloudflareAuthFailed(format!("failed to fetch Access JWKS: {err}"))
    })?;
    if !response.status().is_success() {
        return Err(DomainError::CloudflareAuthFailed(format!(
            "Access JWKS endpoint returned HTTP {}",
            response.status()
        )));
    }
    response.json::<JwkSet>().await.map_err(|err| {
        DomainError::CloudflareAuthFailed(format!("failed to parse Access JWKS JSON: {err}"))
    })
}

fn build_cli_login_url(
    auth_origin: &str,
    aud: &str,
    client_public_base64url: &str,
    redirect_origin: &str,
) -> DomainResult<String> {
    let mut url = Url::parse(&format!(
        "{}/cdn-cgi/access/cli",
        auth_origin.trim_end_matches('/')
    ))
    .map_err(|err| DomainError::CloudflareAuthFailed(format!("invalid CLI login URL: {err}")))?;
    url.query_pairs_mut()
        .append_pair("edge_token_transfer", "true")
        .append_pair("send_org_token", "true")
        .append_pair("aud", aud)
        .append_pair("token", client_public_base64url)
        .append_pair("redirect_url", redirect_origin);
    Ok(url.to_string())
}

async fn poll_transfer_endpoint(
    client: &reqwest::Client,
    transfer_url: &str,
    poll_interval: Duration,
    cancel: CancellationToken,
) -> DomainResult<(String, String)> {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return Err(DomainError::Cancelled),
            response = client.get(transfer_url).send() => {
                let response = match response {
                    Ok(resp) => resp,
                    Err(err) if err.is_timeout() => {
                        // Retry per-request long-poll timeouts inside the outer SSO budget.
                        tokio::select! {
                            _ = cancel.cancelled() => return Err(DomainError::Cancelled),
                            _ = tokio::time::sleep(poll_interval) => continue,
                        }
                    }
                    Err(err) => {
                        return Err(DomainError::CloudflareAuthFailed(format!(
                            "edge transfer poll failed: {err}"
                        )));
                    }
                };
                match response.status() {
                    StatusCode::OK => {
                        let service_key = response
                            .headers()
                            .get("service-public-key")
                            .ok_or_else(|| {
                                DomainError::CloudflareAuthFailed(
                                    "transfer response is missing 'service-public-key' header".into(),
                                )
                            })?
                            .to_str()
                            .map_err(|_| {
                                DomainError::CloudflareAuthFailed(
                                    "'service-public-key' header is not valid ASCII".into(),
                                )
                            })?
                            .trim()
                            .to_string();
                        let body = response.text().await.map_err(|err| {
                            DomainError::CloudflareAuthFailed(format!(
                                "failed to read transfer response body: {err}"
                            ))
                        })?;
                        return Ok((body, service_key));
                    }
                    StatusCode::NO_CONTENT
                    | StatusCode::ACCEPTED
                    | StatusCode::NOT_FOUND
                    | StatusCode::REQUEST_TIMEOUT
                    | StatusCode::GATEWAY_TIMEOUT => {
                        tokio::select! {
                            _ = cancel.cancelled() => return Err(DomainError::Cancelled),
                            _ = tokio::time::sleep(poll_interval) => continue,
                        }
                    }
                    other => {
                        return Err(DomainError::CloudflareAuthFailed(format!(
                            "edge token transfer returned unexpected HTTP {other}"
                        )));
                    }
                }
            }
        }
    }
}

/// Decode and decrypt the NaCl box payload returned by Cloudflare's transfer endpoint.
pub fn decrypt_edge_token_payload(
    client_secret: &BoxSecretKey,
    service_public_base64url: &str,
    ciphertext_base64: &str,
) -> DomainResult<Vec<u8>> {
    let service_key_bytes = decode_base64url(service_public_base64url).map_err(|err| {
        DomainError::CloudflareAuthFailed(format!("invalid service-public-key base64url: {err}"))
    })?;
    let service_key_array: [u8; NACL_KEY_LEN] = service_key_bytes.try_into().map_err(|_| {
        DomainError::CloudflareAuthFailed("service-public-key must be exactly 32 bytes".into())
    })?;
    let service_public = BoxPublicKey::from(service_key_array);

    let trimmed_body: String = ciphertext_base64
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    let raw_payload = STANDARD.decode(&trimmed_body).map_err(|err| {
        DomainError::CloudflareAuthFailed(format!("invalid transfer ciphertext base64: {err}"))
    })?;
    if raw_payload.len() <= NACL_NONCE_LEN {
        return Err(DomainError::CloudflareAuthFailed(
            "transfer payload is shorter than the 24-byte NaCl nonce".into(),
        ));
    }

    let (nonce_bytes, ciphertext) = raw_payload.split_at(NACL_NONCE_LEN);
    let nonce = Nonce::from_slice(nonce_bytes);
    let salsa_box = SalsaBox::new(&service_public, client_secret);
    salsa_box.decrypt(nonce, ciphertext).map_err(|_| {
        DomainError::CloudflareAuthFailed("failed to decrypt edge token NaCl box payload".into())
    })
}

/// Encrypt an edge token envelope for deterministic unit and loopback integration tests.
pub fn encrypt_edge_token_envelope(
    service_secret: &BoxSecretKey,
    client_public_base64url: &str,
    app_token: &str,
    org_token: Option<&str>,
) -> DomainResult<(String, String)> {
    let client_key_bytes = decode_base64url(client_public_base64url)
        .map_err(|err| DomainError::Validation(format!("invalid client public key: {err}")))?;
    let client_key_array: [u8; NACL_KEY_LEN] = client_key_bytes
        .try_into()
        .map_err(|_| DomainError::Validation("client public key must be 32 bytes".into()))?;
    let client_public = BoxPublicKey::from(client_key_array);

    let mut nonce_bytes = [0u8; NACL_NONCE_LEN];
    getrandom::fill(&mut nonce_bytes)
        .map_err(|err| DomainError::CloudflareAuthFailed(format!("nonce entropy error: {err}")))?;
    let nonce = Nonce::from_slice(&nonce_bytes);

    let envelope = EdgeTokenEnvelope {
        app_token: app_token.to_string(),
        org_token: org_token.map(ToOwned::to_owned),
    };
    let mut plaintext = serde_json::to_vec(&envelope)
        .map_err(|err| DomainError::CloudflareAuthFailed(format!("serialize envelope: {err}")))?;

    let salsa_box = SalsaBox::new(&client_public, service_secret);
    let ciphertext = salsa_box
        .encrypt(nonce, plaintext.as_slice())
        .map_err(|_| DomainError::CloudflareAuthFailed("encrypt edge token envelope".into()))?;
    plaintext.zeroize();

    let mut combined = Vec::with_capacity(NACL_NONCE_LEN + ciphertext.len());
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(&ciphertext);

    let service_public = BoxPublicKey::from(service_secret);
    Ok((
        STANDARD.encode(combined),
        URL_SAFE_NO_PAD.encode(service_public.as_bytes()),
    ))
}

fn decode_base64url(input: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let trimmed = input.trim();
    if trimmed.contains('=') {
        URL_SAFE.decode(trimmed)
    } else {
        URL_SAFE_NO_PAD.decode(trimmed)
    }
}

fn decode_unverified_payload<T: for<'de> Deserialize<'de>>(jwt: &str) -> DomainResult<T> {
    let mut segments = jwt.split('.');
    let _header = segments.next();
    let payload = segments.next().ok_or_else(|| {
        DomainError::CloudflareAuthFailed("malformed JWT: missing payload segment".into())
    })?;
    let bytes = decode_base64url(payload).map_err(|err| {
        DomainError::CloudflareAuthFailed(format!("malformed JWT payload base64url: {err}"))
    })?;
    serde_json::from_slice(&bytes).map_err(|err| {
        DomainError::CloudflareAuthFailed(format!("malformed JWT payload JSON: {err}"))
    })
}

fn verify_jwt_with_jwks<T: for<'de> Deserialize<'de>>(
    jwt: &str,
    jwks: &JwkSet,
    require_exp: bool,
) -> DomainResult<T> {
    let header = decode_header(jwt)
        .map_err(|err| DomainError::CloudflareAuthFailed(format!("invalid JWT header: {err}")))?;
    let allowed_algs = allowed_jwt_algorithms();
    if !allowed_algs.contains(&header.alg) {
        return Err(DomainError::CloudflareAuthFailed(format!(
            "unsupported JWT signing algorithm '{:?}'",
            header.alg
        )));
    }
    let kid = header
        .kid
        .as_deref()
        .ok_or_else(|| DomainError::CloudflareAuthFailed("JWT header is missing 'kid'".into()))?;
    let jwk = jwks.find(kid).ok_or_else(|| {
        DomainError::CloudflareAuthFailed(format!("matching JWK not found for kid '{kid}'"))
    })?;
    if let Some(key_use) = &jwk.common.public_key_use
        && *key_use != PublicKeyUse::Signature
    {
        return Err(DomainError::CloudflareAuthFailed(format!(
            "JWK '{kid}' is not valid for signature verification"
        )));
    }
    if let Some(key_alg) = jwk.common.key_algorithm {
        let header_alg_name = format!("{:?}", header.alg);
        let jwk_alg_name = format!("{key_alg:?}");
        if header_alg_name != jwk_alg_name {
            return Err(DomainError::CloudflareAuthFailed(format!(
                "JWT alg '{header_alg_name}' does not match JWK alg '{jwk_alg_name}'"
            )));
        }
    }
    let decoding_key = DecodingKey::try_from(jwk).map_err(|err| {
        DomainError::CloudflareAuthFailed(format!("failed to construct decoding key: {err}"))
    })?;
    let mut validation = Validation::new(header.alg);
    // Keep only the verified allowlisted algorithm for this token's key type.
    validation.algorithms = vec![header.alg];
    validation.validate_aud = false;
    validation.validate_nbf = true;
    validation.leeway = CLOCK_SKEW_SECS;
    if require_exp {
        validation.validate_exp = true;
        validation.required_spec_claims = HashSet::from(["exp".to_string()]);
    } else {
        // Cloudflare metadata JWTs may omit `exp` and carry only `iat`.
        validation.validate_exp = false;
        validation.required_spec_claims.clear();
    }
    let token_data = decode::<T>(jwt, &decoding_key, &validation).map_err(|err| {
        DomainError::CloudflareAuthFailed(format!("JWT verification failed: {err}"))
    })?;
    Ok(token_data.claims)
}

fn verify_metadata_jwt(
    jwt: &str,
    jwks: &JwkSet,
    auth_origin: &str,
) -> DomainResult<MetadataClaims> {
    let claims: MetadataClaims = verify_jwt_with_jwks(jwt, jwks, false)?;
    if !origins_match(
        claims.iss.as_deref().or(claims.auth_domain.as_deref()),
        auth_origin,
    ) {
        return Err(DomainError::CloudflareAuthFailed(
            "metadata JWT 'iss'/'auth_domain' does not match verified Access origin".into(),
        ));
    }
    let now = now_epoch_secs();
    if let Some(exp) = claims.exp
        && exp.saturating_add(CLOCK_SKEW_SECS) < now
    {
        return Err(DomainError::CloudflareAuthFailed(
            "metadata JWT is expired".into(),
        ));
    }
    if let Some(iat) = claims.iat {
        if iat > now.saturating_add(CLOCK_SKEW_SECS) {
            return Err(DomainError::CloudflareAuthFailed(
                "metadata JWT 'iat' is in the future".into(),
            ));
        }
        if now.saturating_sub(iat) > METADATA_MAX_AGE_SECS {
            return Err(DomainError::CloudflareAuthFailed(
                "metadata JWT 'iat' is too old".into(),
            ));
        }
    } else if claims.exp.is_none() {
        return Err(DomainError::CloudflareAuthFailed(
            "metadata JWT must include 'iat' or 'exp'".into(),
        ));
    }
    Ok(claims)
}

fn verify_app_token(
    jwt: &str,
    jwks: &JwkSet,
    auth_origin: &str,
    expected_aud: &str,
) -> DomainResult<AppTokenClaims> {
    let claims: AppTokenClaims = verify_jwt_with_jwks(jwt, jwks, true)?;
    if !origins_match(claims.iss.as_deref(), auth_origin) {
        return Err(DomainError::CloudflareAuthFailed(
            "app_token 'iss' claim does not match verified Access origin".into(),
        ));
    }
    let aud_matches = match &claims.aud {
        Some(AudienceClaim::Single(value)) => value == expected_aud,
        Some(AudienceClaim::Multiple(values)) => values.iter().any(|item| item == expected_aud),
        None => false,
    };
    if !aud_matches {
        return Err(DomainError::CloudflareAuthFailed(
            "app_token 'aud' claim does not match Access application".into(),
        ));
    }
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use jsonwebtoken::{Algorithm as JwtAlgorithm, EncodingKey, Header, encode};
    use russh::keys::ssh_key::private::Ed25519Keypair;
    use serde::Serialize;
    use serde_json::json;

    use super::*;

    #[derive(Serialize)]
    struct TestJwtClaims<'a> {
        auth_domain: &'a str,
        iss: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        aud: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        iat: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        nbf: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        exp: Option<u64>,
    }

    fn make_ed25519_signer(kid: &str) -> (EncodingKey, JwkSet) {
        const ED25519_PKCS8_PREFIX: &[u8] = &[
            0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).expect("entropy");
        let keypair = Ed25519Keypair::from_seed(&seed);
        let mut pkcs8_der = Vec::with_capacity(ED25519_PKCS8_PREFIX.len() + 32);
        pkcs8_der.extend_from_slice(ED25519_PKCS8_PREFIX);
        pkcs8_der.extend_from_slice(&keypair.private.to_bytes());
        let encoding_key = EncodingKey::from_ed_der(&pkcs8_der);
        let public_x = URL_SAFE_NO_PAD.encode(keypair.public.as_ref());
        let jwks: JwkSet = serde_json::from_value(json!({
            "keys": [{
                "kty": "OKP",
                "crv": "Ed25519",
                "kid": kid,
                "alg": "EdDSA",
                "use": "sig",
                "x": public_x
            }]
        }))
        .expect("parse jwks");
        (encoding_key, jwks)
    }

    fn sign(encoding_key: &EncodingKey, kid: &str, claims: &TestJwtClaims<'_>) -> String {
        let mut header = Header::new(JwtAlgorithm::EdDSA);
        header.kid = Some(kid.to_string());
        encode(&header, claims, encoding_key).expect("sign jwt")
    }

    #[test]
    fn metadata_jwt_rejects_stale_future_missing_timestamps_and_bad_signature() {
        let (key, jwks) = make_ed25519_signer("meta-kid");
        let origin = "https://team.cloudflareaccess.com";
        let now = now_epoch_secs();

        let stale = sign(
            &key,
            "meta-kid",
            &TestJwtClaims {
                auth_domain: origin,
                iss: origin,
                aud: Some("aud-1"),
                iat: Some(now.saturating_sub(METADATA_MAX_AGE_SECS + 120)),
                nbf: None,
                exp: None,
            },
        );
        assert!(matches!(
            verify_metadata_jwt(&stale, &jwks, origin),
            Err(DomainError::CloudflareAuthFailed(_))
        ));

        let future = sign(
            &key,
            "meta-kid",
            &TestJwtClaims {
                auth_domain: origin,
                iss: origin,
                aud: Some("aud-1"),
                iat: Some(now + CLOCK_SKEW_SECS + 120),
                nbf: None,
                exp: None,
            },
        );
        assert!(matches!(
            verify_metadata_jwt(&future, &jwks, origin),
            Err(DomainError::CloudflareAuthFailed(_))
        ));

        let missing = sign(
            &key,
            "meta-kid",
            &TestJwtClaims {
                auth_domain: origin,
                iss: origin,
                aud: Some("aud-1"),
                iat: None,
                nbf: None,
                exp: None,
            },
        );
        assert!(matches!(
            verify_metadata_jwt(&missing, &jwks, origin),
            Err(DomainError::CloudflareAuthFailed(_))
        ));

        let valid = sign(
            &key,
            "meta-kid",
            &TestJwtClaims {
                auth_domain: origin,
                iss: origin,
                aud: Some("aud-1"),
                iat: Some(now),
                nbf: None,
                exp: None,
            },
        );
        assert!(verify_metadata_jwt(&valid, &jwks, origin).is_ok());

        let mut tampered_chars: Vec<char> = valid.chars().collect();
        if let Some(last) = tampered_chars.last_mut() {
            *last = if *last == 'A' { 'B' } else { 'A' };
        }
        let tampered: String = tampered_chars.into_iter().collect();
        assert!(matches!(
            verify_metadata_jwt(&tampered, &jwks, origin),
            Err(DomainError::CloudflareAuthFailed(_))
        ));
    }

    #[test]
    fn app_token_rejects_wrong_aud_future_nbf_and_bad_nacl_payload() {
        let (key, jwks) = make_ed25519_signer("app-kid");
        let origin = "https://team.cloudflareaccess.com";
        let now = now_epoch_secs();

        let wrong_aud = sign(
            &key,
            "app-kid",
            &TestJwtClaims {
                auth_domain: origin,
                iss: origin,
                aud: Some("aud-other"),
                iat: Some(now),
                nbf: Some(now.saturating_sub(10)),
                exp: Some(now + 600),
            },
        );
        assert!(matches!(
            verify_app_token(&wrong_aud, &jwks, origin, "aud-expected"),
            Err(DomainError::CloudflareAuthFailed(_))
        ));

        let future_nbf = sign(
            &key,
            "app-kid",
            &TestJwtClaims {
                auth_domain: origin,
                iss: origin,
                aud: Some("aud-expected"),
                iat: Some(now),
                nbf: Some(now + CLOCK_SKEW_SECS + 120),
                exp: Some(now + 600),
            },
        );
        assert!(matches!(
            verify_app_token(&future_nbf, &jwks, origin, "aud-expected"),
            Err(DomainError::CloudflareAuthFailed(_))
        ));

        // Corrupted NaCl ciphertext and mismatched service key must fail decryption cleanly.
        let mut client_bytes = [0u8; NACL_KEY_LEN];
        let mut service_bytes = [0u8; NACL_KEY_LEN];
        let mut wrong_service_bytes = [0u8; NACL_KEY_LEN];
        getrandom::fill(&mut client_bytes).expect("entropy");
        getrandom::fill(&mut service_bytes).expect("entropy");
        getrandom::fill(&mut wrong_service_bytes).expect("entropy");
        let client_secret = BoxSecretKey::from(client_bytes);
        let service_secret = BoxSecretKey::from(service_bytes);
        let wrong_service_secret = BoxSecretKey::from(wrong_service_bytes);
        let client_pub = URL_SAFE_NO_PAD.encode(BoxPublicKey::from(&client_secret).as_bytes());
        let (ciphertext, service_pub) =
            encrypt_edge_token_envelope(&service_secret, &client_pub, "token-val", None)
                .expect("encrypt");
        let wrong_pub =
            URL_SAFE_NO_PAD.encode(BoxPublicKey::from(&wrong_service_secret).as_bytes());

        assert!(decrypt_edge_token_payload(&client_secret, &wrong_pub, &ciphertext).is_err());
        assert!(decrypt_edge_token_payload(&client_secret, &service_pub, "AAAA").is_err());
    }
}
