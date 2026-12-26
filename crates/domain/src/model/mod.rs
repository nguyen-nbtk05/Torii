//! Shared domain models: servers, folders, identities, host keys, and settings.

pub mod folder;
pub mod host_key;
pub mod identity;
pub mod ids;
pub mod server;
pub mod settings;

pub use folder::Folder;
pub use host_key::{
    HostKeyCheckResult, HostKeyDecision, HostKeyPrompt, HostKeyRecord, HostPatternKind,
    KnownHostsImportSummary, TrustState, canonical_openssh_host,
};
pub use identity::{AuthMethod, Identity, validate_auth_refs};
pub use ids::{FolderId, HostKeyId, IdentityId, SecretKeyRef, SecretKind, ServerId};
pub use server::{CloudflareAuthMode, KeepalivePolicy, ServerProfile, TransportKind};
pub use settings::{AppSettings, Osc52Policy, TerminalSettings, UiLocale, UiThemeMode};
