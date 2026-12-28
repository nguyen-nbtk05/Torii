//! Typed identifiers and secret reference keys shared across crates.

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use uuid::{Builder, Uuid};

use crate::error::DomainError;

fn generate_uuid() -> Uuid {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_ok() {
        return Builder::from_random_bytes(bytes).into_uuid();
    }
    Uuid::nil()
}

macro_rules! define_uuid_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(Uuid);

        impl $name {
            /// Generate a random UUID identifier.
            pub fn generate() -> Self {
                Self(generate_uuid())
            }

            /// Wrap an existing UUID.
            pub fn from_uuid(value: Uuid) -> Self {
                Self(value)
            }

            /// Parse a canonical UUID string.
            pub fn parse(value: &str) -> Result<Self, DomainError> {
                Uuid::parse_str(value).map(Self).map_err(|err| {
                    DomainError::Validation(format!("invalid {}: {err}", stringify!($name)))
                })
            }

            /// Borrow the underlying UUID value.
            pub fn as_uuid(&self) -> Uuid {
                self.0
            }

            /// Format as canonical lowercase hyphenated UUID text.
            pub fn as_canonical_string(&self) -> String {
                self.0.hyphenated().to_string()
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "{}({})", stringify!($name), self.0.hyphenated())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0.hyphenated(), formatter)
            }
        }

        impl FromStr for $name {
            type Err = DomainError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::parse(value)
            }
        }

        impl Serialize for $name {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                serializer.serialize_str(&self.as_canonical_string())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let text = String::deserialize(deserializer)?;
                Self::parse(&text).map_err(de::Error::custom)
            }
        }
    };
}

define_uuid_id!(ServerId, "Unique identifier for a server profile.");
define_uuid_id!(FolderId, "Unique identifier for a folder node.");
define_uuid_id!(IdentityId, "Unique identifier for a reusable SSH identity.");
define_uuid_id!(HostKeyId, "Unique identifier for a stored host-key record.");
define_uuid_id!(SnippetId, "Unique identifier for a saved command snippet.");
define_uuid_id!(
    PortForwardId,
    "Unique identifier for a port forwarding rule."
);
define_uuid_id!(TransferId, "Unique identifier for a file transfer.");
define_uuid_id!(
    RemoteDesktopId,
    "Unique identifier for a remote desktop profile."
);
define_uuid_id!(
    SyncVaultId,
    "Unique identifier for an encrypted sync vault."
);

/// Logical category of credential stored in the OS keyring or session cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    Password,
    PrivateKeyPem,
    KeyPassphrase,
    CloudflareServiceTokenSecret,
    CloudflareJwt,
    RemoteDesktopPassword,
    SyncPassphrase,
    SyncBackendSecret,
}

impl SecretKind {
    /// Credential kinds permitted in per-entity E2EE secret bundles.
    pub const fn is_sync_portable(self) -> bool {
        matches!(
            self,
            Self::Password
                | Self::PrivateKeyPem
                | Self::KeyPassphrase
                | Self::CloudflareServiceTokenSecret
                | Self::RemoteDesktopPassword
        )
    }

    /// Return the canonical storage prefix used in `<secret_kind>:<uuid>` keys.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::PrivateKeyPem => "private_key_pem",
            Self::KeyPassphrase => "key_passphrase",
            Self::CloudflareServiceTokenSecret => "cloudflare_service_token_secret",
            Self::CloudflareJwt => "cloudflare_jwt",
            Self::RemoteDesktopPassword => "remote_desktop_password",
            Self::SyncPassphrase => "sync_passphrase",
            Self::SyncBackendSecret => "sync_backend_secret",
        }
    }
}

impl fmt::Display for SecretKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for SecretKind {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "password" => Ok(Self::Password),
            "private_key_pem" => Ok(Self::PrivateKeyPem),
            "key_passphrase" => Ok(Self::KeyPassphrase),
            "cloudflare_service_token_secret" => Ok(Self::CloudflareServiceTokenSecret),
            "cloudflare_jwt" => Ok(Self::CloudflareJwt),
            "remote_desktop_password" => Ok(Self::RemoteDesktopPassword),
            "sync_passphrase" => Ok(Self::SyncPassphrase),
            "sync_backend_secret" => Ok(Self::SyncBackendSecret),
            other => Err(DomainError::Validation(format!(
                "unknown secret kind: {other}"
            ))),
        }
    }
}

/// Non-secret pointer referencing a credential entry formatted as `<secret_kind>:<uuid>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SecretKeyRef {
    kind: SecretKind,
    id: Uuid,
}

impl SecretKeyRef {
    /// Generate a new random secret reference for the requested [`SecretKind`].
    pub fn generate(kind: SecretKind) -> Self {
        Self {
            kind,
            id: generate_uuid(),
        }
    }

    /// Construct a secret reference from an explicit kind and UUID.
    pub fn new(kind: SecretKind, id: Uuid) -> Self {
        Self { kind, id }
    }

    /// Return the secret kind prefix.
    pub fn kind(&self) -> SecretKind {
        self.kind
    }

    /// Return the UUID component.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Return the canonical `<secret_kind>:<uuid>` keyring entry key.
    pub fn as_key_string(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.id.hyphenated())
    }

    /// Parse a canonical `<secret_kind>:<uuid>` string.
    pub fn parse(value: &str) -> Result<Self, DomainError> {
        let (kind_text, uuid_text) = value.split_once(':').ok_or_else(|| {
            DomainError::Validation(
                "secret reference must use '<secret_kind>:<uuid>' format".into(),
            )
        })?;
        let kind = SecretKind::from_str(kind_text)?;
        let id = Uuid::parse_str(uuid_text).map_err(|err| {
            DomainError::Validation(format!("invalid secret reference UUID: {err}"))
        })?;
        Ok(Self { kind, id })
    }
}

impl fmt::Display for SecretKeyRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}", self.kind.as_str(), self.id.hyphenated())
    }
}

impl FromStr for SecretKeyRef {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl Serialize for SecretKeyRef {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.as_key_string())
    }
}

impl<'de> Deserialize<'de> for SecretKeyRef {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(de::Error::custom)
    }
}
