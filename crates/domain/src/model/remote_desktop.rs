//! Runtime-independent remote desktop profiles, display state, and input events.

use core::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize};

use crate::model::{RemoteDesktopId, SecretKeyRef, SecretKind, ServerId};
use crate::{DomainError, DomainResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteDesktopProtocol {
    Vnc,
    Rdp,
}

impl RemoteDesktopProtocol {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vnc => "vnc",
            Self::Rdp => "rdp",
        }
    }
}

impl FromStr for RemoteDesktopProtocol {
    type Err = DomainError;

    fn from_str(value: &str) -> DomainResult<Self> {
        match value {
            "vnc" => Ok(Self::Vnc),
            "rdp" => Ok(Self::Rdp),
            _ => Err(DomainError::Validation(
                "unknown remote desktop protocol".into(),
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteDesktopTransport {
    DirectTcp,
    SshTunnel { server_id: ServerId },
}

impl<'de> Deserialize<'de> for RemoteDesktopTransport {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // An empty struct variant rejects extra fields on the direct transport as well.
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
        enum TransportFields {
            DirectTcp {},
            SshTunnel { server_id: ServerId },
        }

        Ok(match TransportFields::deserialize(deserializer)? {
            TransportFields::DirectTcp {} => Self::DirectTcp,
            TransportFields::SshTunnel { server_id } => Self::SshTunnel { server_id },
        })
    }
}

/// An explicitly enabled, device-local RDP drive share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedFolderRule {
    pub name: String,
    pub local_path: String,
    pub read_only: bool,
}

impl SharedFolderRule {
    pub fn validate(&self) -> DomainResult<()> {
        if self.name.trim().is_empty()
            || self.name.contains(['\0', '/', '\\'])
            || matches!(self.name.trim(), "." | "..")
        {
            return Err(DomainError::Validation(
                "invalid remote desktop share name".into(),
            ));
        }
        if self.local_path.trim().is_empty() || self.local_path.contains('\0') {
            return Err(DomainError::Validation(
                "invalid remote desktop share path".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteDesktopOptions {
    pub enable_clipboard: bool,
    pub enable_audio: bool,
    pub enable_dynamic_resize: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_folders: Vec<SharedFolderRule>,
}

impl RemoteDesktopOptions {
    pub fn validate(&self) -> DomainResult<()> {
        for rule in &self.shared_folders {
            rule.validate()?;
        }
        Ok(())
    }
}

/// Persisted connection metadata. Credentials are represented only by a secret reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteDesktopProfile {
    pub id: RemoteDesktopId,
    pub server_id: Option<ServerId>,
    pub name: String,
    pub protocol: RemoteDesktopProtocol,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub domain: Option<String>,
    pub secret_ref: Option<SecretKeyRef>,
    pub transport: RemoteDesktopTransport,
    pub options: RemoteDesktopOptions,
    pub tls_fingerprint_sha256: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl RemoteDesktopProfile {
    pub fn validate(&self) -> DomainResult<()> {
        if self.name.trim().is_empty() || self.name.contains('\0') {
            return Err(DomainError::Validation(
                "remote desktop name must not be empty or contain NUL".into(),
            ));
        }
        if self.host.trim().is_empty() || self.host.contains('\0') {
            return Err(DomainError::Validation(
                "remote desktop host must not be empty or contain NUL".into(),
            ));
        }
        if self.port == 0 {
            return Err(DomainError::Validation(
                "remote desktop port must be between 1 and 65535".into(),
            ));
        }
        if let Some(reference) = &self.secret_ref
            && reference.kind() != SecretKind::RemoteDesktopPassword
        {
            return Err(DomainError::Validation(
                "remote desktop requires a remote_desktop_password reference".into(),
            ));
        }
        self.options.validate()
    }

    /// Remove device-local drive sharing permissions from a sync payload.
    pub fn portable(&self) -> Self {
        let mut profile = self.clone();
        profile.options.shared_folders.clear();
        profile
    }

    /// Retain local sharing consent only if the portable revision still identifies the same RDP peer.
    pub fn with_local_shared_folders(&self, local: Option<&Self>) -> Self {
        let mut profile = self.portable();
        if let Some(local) = local.filter(|local| self.same_share_target(local)) {
            profile
                .options
                .shared_folders
                .clone_from(&local.options.shared_folders);
        }
        profile
    }

    fn same_share_target(&self, local: &Self) -> bool {
        self.id == local.id
            && self.protocol == RemoteDesktopProtocol::Rdp
            && self.protocol == local.protocol
            && self.server_id == local.server_id
            && self.host == local.host
            && self.port == local.port
            && self.transport == local.transport
            && self.username == local.username
            && self.domain == local.domain
            && self.tls_fingerprint_sha256 == local.tls_fingerprint_sha256
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteDesktopPhase {
    Connecting,
    Authenticating,
    Connected,
    Reconnecting,
    Failed,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FramebufferFormat {
    Bgra8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayGeometry {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteInputEvent {
    Key {
        logical_key: String,
        physical_code: Option<String>,
        pressed: bool,
    },
    Text(String),
    PointerMove {
        x: u32,
        y: u32,
    },
    PointerButton {
        x: u32,
        y: u32,
        button: PointerButton,
        pressed: bool,
    },
    Scroll {
        x: u32,
        y: u32,
        delta_x: i32,
        delta_y: i32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioStatus {
    Playing,
    Muted,
    Unavailable { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsCertificateInfo {
    pub host: String,
    pub port: u16,
    pub fingerprint_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsTrustDecision {
    TrustAndSave,
    TrustOnce,
    Reject,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> RemoteDesktopProfile {
        RemoteDesktopProfile {
            id: RemoteDesktopId::generate(),
            server_id: None,
            name: "Lab".into(),
            protocol: RemoteDesktopProtocol::Rdp,
            host: "localhost".into(),
            port: 3389,
            username: None,
            domain: None,
            secret_ref: None,
            transport: RemoteDesktopTransport::DirectTcp,
            options: RemoteDesktopOptions::default(),
            tls_fingerprint_sha256: None,
            created_at_ms: 1,
            updated_at_ms: 2,
        }
    }

    #[test]
    fn validates_profile_and_secret_reference() {
        let valid = profile();
        assert!(valid.validate().is_ok());
        for invalid in [
            RemoteDesktopProfile {
                name: " ".into(),
                ..valid.clone()
            },
            RemoteDesktopProfile {
                host: "".into(),
                ..valid.clone()
            },
            RemoteDesktopProfile {
                port: 0,
                ..valid.clone()
            },
            RemoteDesktopProfile {
                secret_ref: Some(SecretKeyRef::generate(SecretKind::Password)),
                ..valid.clone()
            },
        ] {
            assert!(invalid.validate().is_err());
        }
        let valid = RemoteDesktopProfile {
            secret_ref: Some(SecretKeyRef::generate(SecretKind::RemoteDesktopPassword)),
            port: u16::MAX,
            ..valid
        };
        assert!(valid.validate().is_ok());
        let json = serde_json::to_string(&valid).unwrap();
        assert_eq!(
            serde_json::from_str::<RemoteDesktopProfile>(&json).unwrap(),
            valid
        );
    }

    #[test]
    fn validates_and_keeps_shares_device_local() {
        let share = SharedFolderRule {
            name: "Work".into(),
            local_path: "C:/Work".into(),
            read_only: true,
        };
        assert!(share.validate().is_ok());
        for name in ["", " ", "a/b", "a\\b", "a\0b", ".", ".."] {
            assert!(
                SharedFolderRule {
                    name: name.into(),
                    ..share.clone()
                }
                .validate()
                .is_err()
            );
        }
        for local_path in ["", "  ", "a\0b"] {
            assert!(
                SharedFolderRule {
                    local_path: local_path.into(),
                    ..share.clone()
                }
                .validate()
                .is_err()
            );
        }
        let mut profile = profile();
        profile.options.shared_folders.push(share);
        assert!(profile.validate().is_ok());
        let portable = profile.portable();
        assert!(
            !serde_json::to_string(&portable)
                .unwrap()
                .contains("shared_folders")
        );
        assert_eq!(portable.with_local_shared_folders(Some(&profile)), profile);
        assert_eq!(profile.with_local_shared_folders(None), portable);
    }

    #[test]
    fn changing_the_rdp_peer_requires_new_local_sharing_consent() {
        let mut local = profile();
        local.tls_fingerprint_sha256 = Some("fixture-fingerprint".into());
        local.options.shared_folders.push(SharedFolderRule {
            name: "Work".into(),
            local_path: "/home/local/work".into(),
            read_only: true,
        });
        let renamed = RemoteDesktopProfile {
            name: "Renamed".into(),
            ..local.portable()
        };
        assert_eq!(
            renamed
                .with_local_shared_folders(Some(&local))
                .options
                .shared_folders,
            local.options.shared_folders
        );
        for retargeted in [
            RemoteDesktopProfile {
                host: "other.test".into(),
                ..local.clone()
            },
            RemoteDesktopProfile {
                port: 3390,
                ..local.clone()
            },
            RemoteDesktopProfile {
                transport: RemoteDesktopTransport::SshTunnel {
                    server_id: ServerId::generate(),
                },
                ..local.clone()
            },
            RemoteDesktopProfile {
                server_id: Some(ServerId::generate()),
                ..local.clone()
            },
            RemoteDesktopProfile {
                tls_fingerprint_sha256: Some("different-fingerprint".into()),
                ..local.clone()
            },
            RemoteDesktopProfile {
                username: Some("other-user".into()),
                ..local.clone()
            },
            RemoteDesktopProfile {
                domain: Some("OTHER".into()),
                ..local.clone()
            },
            RemoteDesktopProfile {
                protocol: RemoteDesktopProtocol::Vnc,
                ..local.clone()
            },
            RemoteDesktopProfile {
                id: RemoteDesktopId::generate(),
                ..local.clone()
            },
        ] {
            assert!(
                retargeted
                    .with_local_shared_folders(Some(&local))
                    .options
                    .shared_folders
                    .is_empty()
            );
        }
    }

    #[test]
    fn rejects_unknown_transport_option_and_share_fields() {
        assert!(
            serde_json::from_str::<RemoteDesktopTransport>(
                r#"{"kind":"direct_tcp","password":"raw"}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<RemoteDesktopTransport>(r#"{"kind":"ssh_tunnel","server_id":"00000000-0000-0000-0000-000000000000","extra":1}"#).is_err());
        assert_eq!(
            serde_json::from_str::<RemoteDesktopTransport>(r#"{"kind":"direct_tcp"}"#).unwrap(),
            RemoteDesktopTransport::DirectTcp
        );
        assert!(serde_json::from_str::<RemoteDesktopOptions>(r#"{"enable_clipboard":false,"enable_audio":false,"enable_dynamic_resize":false,"extra":1}"#).is_err());
        assert!(
            serde_json::from_str::<SharedFolderRule>(
                r#"{"name":"work","local_path":"/tmp","read_only":true,"extra":1}"#
            )
            .is_err()
        );
    }
}
