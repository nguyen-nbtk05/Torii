//! Server profile, transport configuration, and keepalive policy models.

use core::fmt;

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, Visitor},
};

use crate::error::DomainError;
use crate::model::identity::{AuthMethod, validate_auth_refs};
use crate::model::ids::{FolderId, IdentityId, SecretKeyRef, SecretKind, ServerId};

/// Cloudflare Access WebSocket authentication mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "auth_mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum CloudflareAuthMode {
    ServiceToken {
        client_id: String,
        secret_ref: SecretKeyRef,
    },
    InteractiveSso {
        jwt_ref: Option<SecretKeyRef>,
        jwt_expires_at_ms: Option<i64>,
    },
}

impl CloudflareAuthMode {
    /// Validate Cloudflare Access authentication metadata and secret reference kinds.
    pub fn validate(&self) -> Result<(), DomainError> {
        match self {
            Self::ServiceToken {
                client_id,
                secret_ref,
            } => {
                if client_id.trim().is_empty() {
                    return Err(DomainError::Validation(
                        "Cloudflare Access service token client ID must not be empty".into(),
                    ));
                }
                if secret_ref.kind() != SecretKind::CloudflareServiceTokenSecret {
                    return Err(DomainError::Validation(
                        "Cloudflare service token requires a cloudflare_service_token_secret reference"
                            .into(),
                    ));
                }
            }
            Self::InteractiveSso {
                jwt_ref,
                jwt_expires_at_ms,
            } => {
                if jwt_ref.is_some() != jwt_expires_at_ms.is_some() {
                    return Err(DomainError::Validation(
                        "Cloudflare JWT reference and expiry must be set or cleared together"
                            .into(),
                    ));
                }
                if let Some(reference) = jwt_ref
                    && reference.kind() != SecretKind::CloudflareJwt
                {
                    return Err(DomainError::Validation(
                        "Cloudflare Interactive SSO requires a cloudflare_jwt reference".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Transport configuration used to establish an SSH session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TransportKind {
    DirectTcp,
    ProxyJump {
        jump_server_id: ServerId,
    },
    CloudflareAccessWs {
        hostname: String,
        auth: CloudflareAuthMode,
    },
}

impl<'de> Deserialize<'de> for TransportKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct TransportKindVisitor;

        impl<'de> Visitor<'de> for TransportKindVisitor {
            type Value = TransportKind;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a tagged TransportKind object without unknown fields")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut kind: Option<String> = None;
                let mut jump_server_id: Option<ServerId> = None;
                let mut hostname: Option<String> = None;
                let mut auth: Option<CloudflareAuthMode> = None;

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "kind" => {
                            if kind.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("kind"));
                            }
                        }
                        "jump_server_id" => {
                            if jump_server_id.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("jump_server_id"));
                            }
                        }
                        "hostname" => {
                            if hostname.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("hostname"));
                            }
                        }
                        "auth" => {
                            if auth.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("auth"));
                            }
                        }
                        other => {
                            return Err(de::Error::unknown_field(
                                other,
                                &["kind", "jump_server_id", "hostname", "auth"],
                            ));
                        }
                    }
                }

                match kind
                    .as_deref()
                    .ok_or_else(|| de::Error::missing_field("kind"))?
                {
                    "direct_tcp" => {
                        if jump_server_id.is_some() {
                            return Err(de::Error::unknown_field("jump_server_id", &["kind"]));
                        }
                        if hostname.is_some() {
                            return Err(de::Error::unknown_field("hostname", &["kind"]));
                        }
                        if auth.is_some() {
                            return Err(de::Error::unknown_field("auth", &["kind"]));
                        }
                        Ok(TransportKind::DirectTcp)
                    }
                    "proxy_jump" => {
                        if hostname.is_some() {
                            return Err(de::Error::unknown_field(
                                "hostname",
                                &["kind", "jump_server_id"],
                            ));
                        }
                        if auth.is_some() {
                            return Err(de::Error::unknown_field(
                                "auth",
                                &["kind", "jump_server_id"],
                            ));
                        }
                        let jump_server_id = jump_server_id
                            .ok_or_else(|| de::Error::missing_field("jump_server_id"))?;
                        Ok(TransportKind::ProxyJump { jump_server_id })
                    }
                    "cloudflare_access_ws" => {
                        if jump_server_id.is_some() {
                            return Err(de::Error::unknown_field(
                                "jump_server_id",
                                &["kind", "hostname", "auth"],
                            ));
                        }
                        let hostname =
                            hostname.ok_or_else(|| de::Error::missing_field("hostname"))?;
                        let auth = auth.ok_or_else(|| de::Error::missing_field("auth"))?;
                        Ok(TransportKind::CloudflareAccessWs { hostname, auth })
                    }
                    other => Err(de::Error::unknown_variant(
                        other,
                        &["direct_tcp", "proxy_jump", "cloudflare_access_ws"],
                    )),
                }
            }
        }

        deserializer.deserialize_map(TransportKindVisitor)
    }
}

impl TransportKind {
    /// Replace only Interactive SSO token metadata, preserving the transport hostname.
    pub fn with_cloudflare_jwt(
        &self,
        jwt_ref: Option<SecretKeyRef>,
        jwt_expires_at_ms: Option<i64>,
    ) -> Result<Self, DomainError> {
        let Self::CloudflareAccessWs {
            hostname,
            auth: CloudflareAuthMode::InteractiveSso { .. },
        } = self
        else {
            return Err(DomainError::Validation(
                "JWT metadata requires an Interactive SSO transport".into(),
            ));
        };
        if jwt_ref.is_some() != jwt_expires_at_ms.is_some() {
            return Err(DomainError::Validation(
                "JWT reference and expiry must be set or cleared together".into(),
            ));
        }
        let auth = CloudflareAuthMode::InteractiveSso {
            jwt_ref,
            jwt_expires_at_ms,
        };
        auth.validate()?;
        Ok(Self::CloudflareAccessWs {
            hostname: hostname.clone(),
            auth,
        })
    }

    /// Return the canonical database discriminator stored in `servers.transport_kind`.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::DirectTcp => "direct_tcp",
            Self::ProxyJump { .. } => "proxy_jump",
            Self::CloudflareAccessWs { .. } => "cloudflare_access_ws",
        }
    }

    /// Validate transport-specific invariants against the owning server identifier.
    pub fn validate(&self, owner_id: ServerId) -> Result<(), DomainError> {
        match self {
            Self::DirectTcp => Ok(()),
            Self::ProxyJump { jump_server_id } => {
                if *jump_server_id == owner_id {
                    return Err(DomainError::ProxyJumpCycle(
                        "server cannot use itself as ProxyJump bastion".into(),
                    ));
                }
                Ok(())
            }
            Self::CloudflareAccessWs { hostname, auth } => {
                let trimmed = hostname.trim();
                if trimmed.is_empty()
                    || trimmed.contains("://")
                    || trimmed.contains('/')
                    || trimmed.contains(char::is_whitespace)
                {
                    return Err(DomainError::Validation(
                        "Cloudflare Access hostname must be a bare host name without scheme or path"
                            .into(),
                    ));
                }
                auth.validate()
            }
        }
    }
}

/// Keepalive probe interval and failure threshold for pooled SSH transports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeepalivePolicy {
    pub interval_secs: u32,
    pub max_missed_probes: u32,
}

impl Default for KeepalivePolicy {
    fn default() -> Self {
        Self {
            interval_secs: 30,
            max_missed_probes: 3,
        }
    }
}

impl KeepalivePolicy {
    /// Validate keepalive bounds.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.interval_secs == 0 {
            return Err(DomainError::Validation(
                "keepalive interval must be at least 1 second".into(),
            ));
        }
        if self.max_missed_probes == 0 {
            return Err(DomainError::Validation(
                "keepalive max missed probes must be at least 1".into(),
            ));
        }
        Ok(())
    }
}

/// Stored metadata for an SSH server connection profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerProfile {
    pub id: ServerId,
    pub folder_id: Option<FolderId>,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub identity_id: Option<IdentityId>,
    pub auth_method: Option<AuthMethod>,
    pub secret_ref: Option<SecretKeyRef>,
    pub passphrase_ref: Option<SecretKeyRef>,
    pub transport: TransportKind,
    pub keepalive: KeepalivePolicy,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl ServerProfile {
    /// Omit device-local Cloudflare Interactive SSO session metadata from sync.
    pub fn portable(&self) -> Self {
        let mut profile = self.clone();
        if let TransportKind::CloudflareAccessWs {
            auth:
                CloudflareAuthMode::InteractiveSso {
                    jwt_ref,
                    jwt_expires_at_ms,
                },
            ..
        } = &mut profile.transport
        {
            *jwt_ref = None;
            *jwt_expires_at_ms = None;
        }
        profile
    }

    /// Apply synced metadata while retaining the local SSO token only for the same hostname.
    pub fn with_local_cloudflare_jwt(&self, local: Option<&Self>) -> Self {
        let mut profile = self.portable();
        if let (
            Some(TransportKind::CloudflareAccessWs {
                hostname: local_host,
                auth:
                    CloudflareAuthMode::InteractiveSso {
                        jwt_ref: local_ref,
                        jwt_expires_at_ms: local_expiry,
                    },
            }),
            TransportKind::CloudflareAccessWs {
                hostname,
                auth:
                    CloudflareAuthMode::InteractiveSso {
                        jwt_ref,
                        jwt_expires_at_ms,
                    },
            },
        ) = (
            local.map(|server| &server.transport),
            &mut profile.transport,
        ) && local_host.trim().eq_ignore_ascii_case(hostname.trim())
            && local_ref.is_some() == local_expiry.is_some()
        {
            jwt_ref.clone_from(local_ref);
            *jwt_expires_at_ms = *local_expiry;
        }
        profile
    }

    /// Validate server metadata before saving or opening a transport.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.name.trim().is_empty() {
            return Err(DomainError::Validation(
                "server name must not be empty".into(),
            ));
        }
        if self.host.trim().is_empty() {
            return Err(DomainError::Validation(
                "server host must not be empty".into(),
            ));
        }
        if self.port == 0 {
            return Err(DomainError::Validation(
                "server port must be between 1 and 65535".into(),
            ));
        }
        self.transport.validate(self.id)?;
        self.keepalive.validate()?;
        if let Some(auth_method) = self.auth_method {
            validate_auth_refs(auth_method, &self.secret_ref, &self.passphrase_ref)?;
        } else if self.secret_ref.is_some() || self.passphrase_ref.is_some() {
            return Err(DomainError::Validation(
                "auth_method must be set when inline secret references are provided".into(),
            ));
        }
        Ok(())
    }
}
