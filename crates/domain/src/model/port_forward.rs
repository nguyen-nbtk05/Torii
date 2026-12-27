//! Persisted SSH port forwarding rules.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::model::{PortForwardId, ServerId};
use crate::{DomainError, DomainResult};

pub const DEFAULT_FORWARD_BIND_HOST: &str = "127.0.0.1";

fn default_bind_host() -> String {
    DEFAULT_FORWARD_BIND_HOST.into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardKind {
    Local,
    Remote,
    DynamicSocks5,
}

impl ForwardKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
            Self::DynamicSocks5 => "dynamic_socks5",
        }
    }
}

impl FromStr for ForwardKind {
    type Err = DomainError;

    fn from_str(value: &str) -> DomainResult<Self> {
        match value {
            "local" => Ok(Self::Local),
            "remote" => Ok(Self::Remote),
            "dynamic_socks5" => Ok(Self::DynamicSocks5),
            _ => Err(DomainError::Validation(
                "unknown port forwarding kind".into(),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortForwardRule {
    pub id: PortForwardId,
    pub server_id: ServerId,
    pub name: String,
    pub kind: ForwardKind,
    #[serde(default = "default_bind_host")]
    pub bind_host: String,
    pub bind_port: u16,
    pub target_host: Option<String>,
    pub target_port: Option<u16>,
    #[serde(default)]
    pub auto_start_on_connect: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl PortForwardRule {
    pub fn validate(&self) -> DomainResult<()> {
        if self.name.trim().is_empty()
            || self.bind_host.trim().is_empty()
            || self.bind_host != self.bind_host.trim()
            || self
                .bind_host
                .chars()
                .any(|c| c.is_control() || matches!(c, '[' | ']'))
            || self.bind_port == 0
        {
            return Err(DomainError::Validation(
                "port forwarding name, clean bind host and nonzero bind port are required".into(),
            ));
        }
        match self.kind {
            ForwardKind::Local | ForwardKind::Remote => {
                if self
                    .target_host
                    .as_deref()
                    .is_none_or(|host| host.trim().is_empty())
                    || self.target_port.is_none_or(|port| port == 0)
                {
                    return Err(DomainError::Validation(
                        "local and remote forwarding require a target host and nonzero target port"
                            .into(),
                    ));
                }
            }
            ForwardKind::DynamicSocks5 => {
                if self.target_host.is_some() || self.target_port.is_some() {
                    return Err(DomainError::Validation(
                        "dynamic SOCKS5 forwarding must not specify a target".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn is_non_loopback_bind(&self) -> bool {
        let host = self.bind_host.trim();
        !(host == "127.0.0.1" || host == "::1" || host.eq_ignore_ascii_case("localhost"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule() -> PortForwardRule {
        PortForwardRule {
            id: PortForwardId::generate(),
            server_id: ServerId::generate(),
            name: "Test".into(),
            kind: ForwardKind::Local,
            bind_host: DEFAULT_FORWARD_BIND_HOST.into(),
            bind_port: 8080,
            target_host: Some("internal".into()),
            target_port: Some(80),
            auto_start_on_connect: false,
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn validates_kind_specific_targets_and_ports() {
        for kind in [ForwardKind::Local, ForwardKind::Remote] {
            let mut rule = rule();
            rule.kind = kind;
            assert!(rule.validate().is_ok());
            rule.target_port = Some(0);
            assert!(rule.validate().is_err());
            rule.target_port = None;
            assert!(rule.validate().is_err());
            rule.target_port = Some(80);
            rule.target_host = None;
            assert!(rule.validate().is_err());
            rule.target_host = Some(" ".into());
            assert!(rule.validate().is_err());
        }
        let mut rule = rule();
        rule.kind = ForwardKind::DynamicSocks5;
        assert!(rule.validate().is_err());
        rule.target_host = None;
        assert!(rule.validate().is_err());
        rule.target_port = None;
        assert!(rule.validate().is_ok());
        rule.bind_port = 0;
        assert!(rule.validate().is_err());
        rule.bind_port = 1080;
        rule.bind_host.clear();
        assert!(rule.validate().is_err());
    }

    #[test]
    fn classifies_bind_addresses_conservatively() {
        let mut rule = rule();
        for host in ["127.0.0.1", "::1", "localhost"] {
            rule.bind_host = host.into();
            assert!(!rule.is_non_loopback_bind());
        }
        for host in ["0.0.0.0", "::", "192.168.1.10", "127.0.0.2"] {
            rule.bind_host = host.into();
            assert!(rule.is_non_loopback_bind());
        }
    }

    #[test]
    fn omitted_bind_host_defaults_to_loopback() {
        let mut value = serde_json::to_value(rule()).unwrap();
        value.as_object_mut().unwrap().remove("bind_host");
        let restored: PortForwardRule = serde_json::from_value(value).unwrap();
        assert_eq!(restored.bind_host, DEFAULT_FORWARD_BIND_HOST);
    }
}
