//! Pure domain models, identifiers, redacted secrets, shared traits, and typed errors.

pub mod error;
pub mod model;
pub mod secret;
pub mod traits;

pub use error::{DomainError, DomainResult};
pub use secret::SecretString;

#[cfg(test)]
mod tests {
    use super::DomainError;
    use super::model::{
        AppSettings, AuthMethod, CloudflareAuthMode, Folder, FolderId, HostKeyCheckResult,
        HostKeyDecision, HostKeyId, HostKeyRecord, HostPatternKind, Identity, IdentityId,
        KeepalivePolicy, Osc52Policy, SecretKeyRef, SecretKind, ServerId, ServerProfile,
        TerminalSettings, TransportKind, TrustState, canonical_openssh_host,
    };

    #[test]
    fn secret_key_ref_round_trips_canonical_string() {
        let reference = SecretKeyRef::generate(SecretKind::PrivateKeyPem);
        let serialized = reference.to_string();
        assert!(serialized.starts_with("private_key_pem:"));
        let parsed = SecretKeyRef::parse(&serialized).expect("valid ref");
        assert_eq!(parsed, reference);
        assert!(SecretKeyRef::parse("raw-password").is_err());
        assert!(SecretKeyRef::parse("unknown_kind:00000000-0000-0000-0000-000000000000").is_err());
    }

    #[test]
    fn new_secret_kinds_round_trip() {
        for (kind, prefix) in [
            (SecretKind::RemoteDesktopPassword, "remote_desktop_password"),
            (SecretKind::SyncPassphrase, "sync_passphrase"),
            (SecretKind::SyncBackendSecret, "sync_backend_secret"),
        ] {
            assert_eq!(kind.as_str(), prefix);
            assert_eq!(prefix.parse::<SecretKind>().unwrap(), kind);
            assert_eq!(
                serde_json::from_str::<SecretKind>(&serde_json::to_string(&kind).unwrap()).unwrap(),
                kind
            );
            let reference = SecretKeyRef::generate(kind);
            assert_eq!(
                SecretKeyRef::parse(&reference.as_key_string()).unwrap(),
                reference
            );
        }
        assert!("master_password".parse::<SecretKind>().is_err());
    }

    #[test]
    fn validates_folder_and_server_invariants() {
        let folder_id = FolderId::generate();
        let invalid_folder = Folder {
            id: folder_id,
            name: "Production".into(),
            parent_id: Some(folder_id),
            sort_order: 0,
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        assert!(invalid_folder.validate().is_err());

        let server_id = ServerId::generate();
        let mut server = ServerProfile {
            id: server_id,
            folder_id: Some(folder_id),
            name: "App".into(),
            host: "app.example.internal".into(),
            port: 22,
            username: Some("deploy".into()),
            identity_id: Some(IdentityId::generate()),
            auth_method: Some(AuthMethod::Password),
            secret_ref: Some(SecretKeyRef::generate(SecretKind::Password)),
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        assert!(server.validate().is_ok());

        server.port = 0;
        assert!(server.validate().is_err());

        server.port = 22;
        server.transport = TransportKind::ProxyJump {
            jump_server_id: server_id,
        };
        assert!(matches!(
            server.validate(),
            Err(DomainError::ProxyJumpCycle(_))
        ));

        server.transport = TransportKind::CloudflareAccessWs {
            hostname: "https://ssh.example.com".into(),
            auth: CloudflareAuthMode::InteractiveSso {
                jwt_ref: None,
                jwt_expires_at_ms: None,
            },
        };
        assert!(server.validate().is_err());
    }

    #[test]
    fn transport_json_rejects_unknown_or_secret_fields() {
        let bad_json = r#"{"kind":"direct_tcp","password":"oops"}"#;
        let parsed: Result<TransportKind, _> = serde_json::from_str(bad_json);
        assert!(parsed.is_err());

        let bad_direct_extra =
            r#"{"kind":"direct_tcp","hostname":"should-not-be-here.example.com"}"#;
        assert!(serde_json::from_str::<TransportKind>(bad_direct_extra).is_err());

        let valid_direct: TransportKind =
            serde_json::from_str(r#"{"kind":"direct_tcp"}"#).expect("valid direct_tcp");
        assert_eq!(valid_direct, TransportKind::DirectTcp);

        let bad_jump = r#"{"kind":"proxy_jump","jump_server_id":"00000000-0000-0000-0000-000000000000","hostname":"extra"}"#;
        assert!(serde_json::from_str::<TransportKind>(bad_jump).is_err());

        let bad_cf_json = r#"{"kind":"cloudflare_access_ws","hostname":"ssh.example.com","auth":{"auth_mode":"service_token","client_id":"abc","secret_ref":"cloudflare_service_token_secret:00000000-0000-0000-0000-000000000000","client_secret":"raw"}}"#;
        let parsed_cf: Result<TransportKind, _> = serde_json::from_str(bad_cf_json);
        assert!(parsed_cf.is_err());
    }

    #[test]
    fn validates_host_key_decisions_and_canonical_target() {
        let revoked = HostKeyCheckResult::Revoked {
            stored_fingerprint: "SHA256:rev".into(),
        };
        assert!(revoked.allows_decision(HostKeyDecision::Reject));
        assert!(!revoked.allows_decision(HostKeyDecision::TrustAndSave));
        assert!(!revoked.allows_decision(HostKeyDecision::TrustOnce));
        assert!(!revoked.allows_decision(HostKeyDecision::ReplaceStored));

        let mismatch = HostKeyCheckResult::Mismatch {
            stored_fingerprint: "SHA256:old".into(),
            presented_fingerprint: "SHA256:new".into(),
        };
        assert!(mismatch.allows_decision(HostKeyDecision::ReplaceStored));
        assert!(mismatch.allows_decision(HostKeyDecision::Reject));
        assert!(!mismatch.allows_decision(HostKeyDecision::TrustAndSave));
        assert!(!mismatch.allows_decision(HostKeyDecision::TrustOnce));

        assert_eq!(canonical_openssh_host("Example.COM", 22), "example.com");
        assert_eq!(
            canonical_openssh_host("[Example.COM]", 2222),
            "[example.com]:2222"
        );

        let hashed = HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::HashedHmac,
            host: "|1|salt|hash".into(),
            port: 0,
            algorithm: "ssh-ed25519".into(),
            public_key_blob: vec![1, 2, 3],
            fingerprint_sha256: "SHA256:abc".into(),
            trust_state: TrustState::Trusted,
            first_seen_ms: 0,
            last_seen_ms: 0,
        };
        assert!(hashed.validate().is_ok());
    }

    #[test]
    fn validates_identity_and_settings() {
        let identity = Identity {
            id: IdentityId::generate(),
            name: "Agent".into(),
            username: "root".into(),
            auth_method: AuthMethod::SshAgent,
            secret_ref: Some(SecretKeyRef::generate(SecretKind::Password)),
            passphrase_ref: None,
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        assert!(identity.validate().is_err());

        let settings = AppSettings {
            terminal: TerminalSettings {
                osc52_policy: Osc52Policy::Disabled,
                ..TerminalSettings::default()
            },
            ..AppSettings::default()
        };
        assert!(settings.validate().is_ok());
    }
}
