//! Non-secret sync configuration, typed entity revisions, and backend object metadata.

use core::str::FromStr;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::{
    Folder, HostKeyRecord, Identity, PortForwardRule, PortableAppSettings, RemoteDesktopProfile,
    SecretKeyRef, SecretKind, ServerProfile, Snippet, SyncVaultId,
};
use crate::{DomainError, DomainResult, SecretString};

pub const TOMBSTONE_RETENTION_MS: i64 = 90 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncBackendKind {
    #[serde(rename = "webdav")]
    WebDav,
    S3,
    Git,
}

/// Backend metadata and credential references. Backend credentials are device-local.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SyncConfig {
    #[serde(rename = "webdav")]
    WebDav {
        endpoint: String,
        username: Option<String>,
        secret_ref: Option<SecretKeyRef>,
    },
    S3 {
        endpoint: String,
        region: String,
        bucket: String,
        prefix: Option<String>,
        path_style: bool,
        access_key_id: String,
        secret_ref: SecretKeyRef,
    },
    Git {
        remote_url: String,
        branch: String,
        local_directory: Option<String>,
        secret_ref: Option<SecretKeyRef>,
    },
}

impl SyncConfig {
    pub const fn kind(&self) -> SyncBackendKind {
        match self {
            Self::WebDav { .. } => SyncBackendKind::WebDav,
            Self::S3 { .. } => SyncBackendKind::S3,
            Self::Git { .. } => SyncBackendKind::Git,
        }
    }

    pub fn validate(&self) -> DomainResult<()> {
        let secret_ref = match self {
            Self::WebDav {
                endpoint,
                secret_ref,
                ..
            } => {
                validate_http_endpoint(endpoint)?;
                secret_ref.as_ref()
            }
            Self::S3 {
                endpoint,
                region,
                bucket,
                access_key_id,
                secret_ref,
                ..
            } => {
                validate_http_endpoint(endpoint)?;
                for value in [region, bucket, access_key_id] {
                    if !valid_text(value) {
                        return Err(DomainError::Validation(
                            "S3 region, bucket and access key ID are required".into(),
                        ));
                    }
                }
                Some(secret_ref)
            }
            Self::Git {
                remote_url,
                branch,
                local_directory,
                secret_ref,
            } => {
                if !valid_text(remote_url)
                    || !valid_text(branch)
                    || local_directory
                        .as_ref()
                        .is_some_and(|directory| !valid_text(directory))
                {
                    return Err(DomainError::Validation(
                        "invalid Git sync configuration".into(),
                    ));
                }
                if let Some((scheme, rest)) = remote_url.split_once("://") {
                    let authority = rest.split('/').next().unwrap_or_default();
                    if let Some((userinfo, _)) = authority.rsplit_once('@')
                        && (scheme != "ssh" || userinfo.contains(':'))
                    {
                        return Err(DomainError::Validation(
                            "Git remote URL must not contain credentials".into(),
                        ));
                    }
                    if remote_url.contains(['?', '#']) {
                        return Err(DomainError::Validation(
                            "Git remote URL must not contain query or fragment data".into(),
                        ));
                    }
                }
                secret_ref.as_ref()
            }
        };
        if let Some(reference) = secret_ref
            && reference.kind() != SecretKind::SyncBackendSecret
        {
            return Err(DomainError::Validation(
                "sync backend requires a sync_backend_secret reference".into(),
            ));
        }
        Ok(())
    }
}

fn valid_text(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains('\0')
}

fn validate_http_endpoint(value: &str) -> DomainResult<()> {
    let authority = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
        .and_then(|rest| rest.split('/').next());
    if !valid_text(value)
        || value.contains(['?', '#'])
        || value.contains(char::is_whitespace)
        || authority.is_none_or(|authority| authority.is_empty() || authority.contains('@'))
    {
        return Err(DomainError::Validation(
            "sync endpoint must be an HTTP(S) URL without credentials, query or fragment".into(),
        ));
    }
    Ok(())
}

/// Local setup for a sync vault. Missing values keep legacy settings disabled.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SyncSettings {
    pub enabled: bool,
    pub auto_sync_interval_mins: Option<u16>,
    pub device_id: Option<String>,
    pub backend: Option<SyncConfig>,
    pub passphrase_ref: Option<SecretKeyRef>,
}

impl SyncSettings {
    pub fn validate(&self) -> DomainResult<()> {
        if self.auto_sync_interval_mins == Some(0) {
            return Err(DomainError::Validation(
                "sync interval must be positive".into(),
            ));
        }
        if self.device_id.as_ref().is_some_and(|id| !valid_text(id)) {
            return Err(DomainError::Validation(
                "sync device ID must not be empty".into(),
            ));
        }
        if let Some(reference) = &self.passphrase_ref
            && reference.kind() != SecretKind::SyncPassphrase
        {
            return Err(DomainError::Validation(
                "sync requires a sync_passphrase reference".into(),
            ));
        }
        if let Some(backend) = &self.backend {
            backend.validate()?;
        }
        if self.enabled
            && (self.device_id.is_none() || self.backend.is_none() || self.passphrase_ref.is_none())
        {
            return Err(DomainError::Validation(
                "enabled sync requires a device ID, backend and passphrase reference".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncEntityKind {
    Folder,
    Identity,
    Server,
    HostKey,
    Snippet,
    PortForward,
    RemoteDesktop,
    Settings,
    SecretBundle,
}

impl SyncEntityKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Identity => "identity",
            Self::Server => "server",
            Self::HostKey => "host_key",
            Self::Snippet => "snippet",
            Self::PortForward => "port_forward",
            Self::RemoteDesktop => "remote_desktop",
            Self::Settings => "settings",
            Self::SecretBundle => "secret_bundle",
        }
    }
}

impl FromStr for SyncEntityKind {
    type Err = DomainError;

    fn from_str(value: &str) -> DomainResult<Self> {
        match value {
            "folder" => Ok(Self::Folder),
            "identity" => Ok(Self::Identity),
            "server" => Ok(Self::Server),
            "host_key" => Ok(Self::HostKey),
            "snippet" => Ok(Self::Snippet),
            "port_forward" => Ok(Self::PortForward),
            "remote_desktop" => Ok(Self::RemoteDesktop),
            "settings" => Ok(Self::Settings),
            "secret_bundle" => Ok(Self::SecretBundle),
            _ => Err(DomainError::Validation("unknown sync entity kind".into())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncTombstone {
    pub entity_kind: SyncEntityKind,
    pub entity_id: String,
    pub deleted_at_ms: i64,
    pub device_id: String,
}

impl SyncTombstone {
    pub fn validate(&self) -> DomainResult<()> {
        let valid_entity_id = match self.entity_kind {
            SyncEntityKind::HostKey => {
                self.entity_id.len() == 64
                    && self
                        .entity_id
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            }
            SyncEntityKind::Settings => self.entity_id == "app_settings",
            _ => Uuid::parse_str(&self.entity_id)
                .is_ok_and(|id| id.hyphenated().to_string() == self.entity_id),
        };
        if !valid_entity_id || !valid_text(&self.device_id) || self.deleted_at_ms < 0 {
            return Err(DomainError::Validation("invalid sync tombstone".into()));
        }
        Ok(())
    }
}

/// Latest locally confirmed remote vault horizon and successful sync timestamp.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncState {
    pub vault_id: SyncVaultId,
    pub last_sync_at_ms: Option<i64>,
    pub tombstone_horizon_ms: i64,
}

impl SyncState {
    pub fn new(vault_id: SyncVaultId) -> Self {
        Self {
            vault_id,
            last_sync_at_ms: None,
            tombstone_horizon_ms: 0,
        }
    }

    pub fn validate(&self) -> DomainResult<()> {
        if self.vault_id.as_uuid().is_nil() {
            return Err(DomainError::Validation(
                "sync vault ID must not be nil".into(),
            ));
        }
        if self.tombstone_horizon_ms < 0 || self.last_sync_at_ms.is_some_and(|time| time < 0) {
            return Err(DomainError::Validation(
                "sync timestamps must be non-negative".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PutPrecondition {
    CreateOnly,
    IfMatch(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncObjectMeta {
    pub key: String,
    pub etag: String,
    pub size_bytes: u64,
    pub modified_at_ms: Option<i64>,
}

/// Bytes returned by a backend and the matching version used for conditional writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncObject {
    pub meta: SyncObjectMeta,
    pub contents: Vec<u8>,
}

/// The typed payload of a sync revision. Secret entries remain redacted and non-serializable
/// here so only the encrypted archive and vault codecs can explicitly expose their contents.
#[derive(Debug, Clone)]
pub enum SyncPayload {
    Folder(Folder),
    Identity(Identity),
    Server(ServerProfile),
    HostKey(HostKeyRecord),
    Snippet(Snippet),
    PortForward(PortForwardRule),
    RemoteDesktop(RemoteDesktopProfile),
    Settings(PortableAppSettings),
    SecretBundle {
        id: Uuid,
        entries: BTreeMap<SecretKeyRef, SecretString>,
    },
}

impl SyncPayload {
    pub const fn entity_kind(&self) -> SyncEntityKind {
        match self {
            Self::Folder(_) => SyncEntityKind::Folder,
            Self::Identity(_) => SyncEntityKind::Identity,
            Self::Server(_) => SyncEntityKind::Server,
            Self::HostKey(_) => SyncEntityKind::HostKey,
            Self::Snippet(_) => SyncEntityKind::Snippet,
            Self::PortForward(_) => SyncEntityKind::PortForward,
            Self::RemoteDesktop(_) => SyncEntityKind::RemoteDesktop,
            Self::Settings(_) => SyncEntityKind::Settings,
            Self::SecretBundle { .. } => SyncEntityKind::SecretBundle,
        }
    }

    pub fn entity_id(&self) -> String {
        match self {
            Self::Folder(folder) => folder.id.as_canonical_string(),
            Self::Identity(identity) => identity.id.as_canonical_string(),
            Self::Server(server) => server.id.as_canonical_string(),
            Self::HostKey(record) => record.natural_key().sync_entity_id(),
            Self::Snippet(snippet) => snippet.id.as_canonical_string(),
            Self::PortForward(rule) => rule.id.as_canonical_string(),
            Self::RemoteDesktop(profile) => profile.id.as_canonical_string(),
            Self::Settings(_) => "app_settings".into(),
            Self::SecretBundle { id, .. } => id.hyphenated().to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SyncRecord {
    pub payload: SyncPayload,
    pub updated_at_ms: i64,
    pub device_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct SyncSnapshot {
    pub records: Vec<SyncRecord>,
    pub tombstones: Vec<SyncTombstone>,
    pub state: Option<SyncState>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub uploaded: usize,
    pub downloaded: usize,
    pub deleted: usize,
    pub conflicts_resolved: usize,
    pub pruned_tombstones: usize,
    pub completed_at_ms: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{HostKeyId, HostPatternKind, TrustState};

    #[test]
    fn backend_configuration_rejects_unknown_fields_and_bad_secret_references() {
        let config = SyncConfig::WebDav {
            endpoint: "https://example.test/dav".into(),
            username: Some("alice".into()),
            secret_ref: Some(SecretKeyRef::generate(SecretKind::SyncBackendSecret)),
        };
        assert!(config.validate().is_ok());
        assert_eq!(
            serde_json::from_str::<SyncConfig>(&serde_json::to_string(&config).unwrap()).unwrap(),
            config
        );
        assert!(serde_json::from_str::<SyncConfig>(r#"{"kind":"webdav","endpoint":"https://example.test","username":null,"secret_ref":null,"password":"raw"}"#).is_err());
        assert!(serde_json::from_str::<SyncSettings>(r#"{"enabled":false,"extra":true}"#).is_err());
        for config in [
            SyncConfig::WebDav {
                endpoint: "https://user:password@example.test".into(),
                username: None,
                secret_ref: None,
            },
            SyncConfig::WebDav {
                endpoint: "https://example.test/dav".into(),
                username: None,
                secret_ref: Some(SecretKeyRef::generate(SecretKind::Password)),
            },
        ] {
            assert!(config.validate().is_err());
        }
    }

    #[test]
    fn host_key_sync_id_ignores_device_uuid_and_canonicalizes_hosts() {
        let record = HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: "Example.Test".into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            public_key_blob: vec![1],
            fingerprint_sha256: "SHA256:fixture".into(),
            trust_state: TrustState::Trusted,
            first_seen_ms: 0,
            last_seen_ms: 0,
        };
        let other = HostKeyRecord {
            id: HostKeyId::generate(),
            host: "[example.test]".into(),
            trust_state: TrustState::Revoked,
            ..record.clone()
        };
        assert_eq!(record.natural_key(), other.natural_key());
        let entity_id = record.natural_key().sync_entity_id();
        assert_eq!(entity_id, other.natural_key().sync_entity_id());
        assert_ne!(
            entity_id,
            HostKeyRecord {
                port: 2222,
                ..record
            }
            .natural_key()
            .sync_entity_id()
        );
        assert!(
            SyncTombstone {
                entity_kind: SyncEntityKind::HostKey,
                entity_id,
                deleted_at_ms: 0,
                device_id: "device".into()
            }
            .validate()
            .is_ok()
        );
    }
}
