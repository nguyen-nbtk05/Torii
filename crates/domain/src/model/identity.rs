//! Reusable SSH identity metadata (excluding raw secret payloads).

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::DomainError;
use crate::model::ids::{IdentityId, SecretKeyRef, SecretKind};

/// Supported SSH authentication methods for profiles and reusable identities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    Password,
    PrivateKey,
    SshAgent,
}

impl AuthMethod {
    /// Return the canonical database string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::PrivateKey => "private_key",
            Self::SshAgent => "ssh_agent",
        }
    }
}

impl fmt::Display for AuthMethod {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for AuthMethod {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "password" => Ok(Self::Password),
            "private_key" => Ok(Self::PrivateKey),
            "ssh_agent" => Ok(Self::SshAgent),
            other => Err(DomainError::Validation(format!(
                "unknown auth method: {other}"
            ))),
        }
    }
}

/// Reusable username and credential reference bundle shared across servers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub id: IdentityId,
    pub name: String,
    pub username: String,
    pub auth_method: AuthMethod,
    pub secret_ref: Option<SecretKeyRef>,
    pub passphrase_ref: Option<SecretKeyRef>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl Identity {
    /// Validate identity fields and secret reference kinds.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.name.trim().is_empty() {
            return Err(DomainError::Validation(
                "identity name must not be empty".into(),
            ));
        }
        if self.username.trim().is_empty() {
            return Err(DomainError::Validation(
                "identity username must not be empty".into(),
            ));
        }
        validate_auth_refs(self.auth_method, &self.secret_ref, &self.passphrase_ref)
    }
}

/// Ensure secret reference kinds match the selected [`AuthMethod`].
pub fn validate_auth_refs(
    auth_method: AuthMethod,
    secret_ref: &Option<SecretKeyRef>,
    passphrase_ref: &Option<SecretKeyRef>,
) -> Result<(), DomainError> {
    match auth_method {
        AuthMethod::Password => {
            if let Some(reference) = secret_ref
                && reference.kind() != SecretKind::Password
            {
                return Err(DomainError::Validation(
                    "password authentication requires a password secret reference".into(),
                ));
            }
            if passphrase_ref.is_some() {
                return Err(DomainError::Validation(
                    "password authentication does not accept a key passphrase reference".into(),
                ));
            }
        }
        AuthMethod::PrivateKey => {
            if let Some(reference) = secret_ref
                && reference.kind() != SecretKind::PrivateKeyPem
            {
                return Err(DomainError::Validation(
                    "private key authentication requires a private_key_pem secret reference".into(),
                ));
            }
            if let Some(reference) = passphrase_ref
                && reference.kind() != SecretKind::KeyPassphrase
            {
                return Err(DomainError::Validation(
                    "key passphrase must use a key_passphrase secret reference".into(),
                ));
            }
        }
        AuthMethod::SshAgent => {
            if secret_ref.is_some() || passphrase_ref.is_some() {
                return Err(DomainError::Validation(
                    "SSH agent authentication must not store secret or passphrase references"
                        .into(),
                ));
            }
        }
    }
    Ok(())
}
