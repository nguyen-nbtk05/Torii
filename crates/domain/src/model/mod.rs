//! Shared domain models: servers, folders, identities, host keys, and settings.

pub mod folder;
pub mod host_key;
pub mod identity;
pub mod ids;
pub mod port_forward;
pub mod server;
pub mod settings;
pub mod sftp;
pub mod snippet;

pub use folder::Folder;
pub use host_key::{
    HostKeyCheckResult, HostKeyDecision, HostKeyPrompt, HostKeyRecord, HostPatternKind,
    KnownHostsImportSummary, TrustState, canonical_openssh_host,
};
pub use identity::{AuthMethod, Identity, validate_auth_refs};
pub use ids::{
    FolderId, HostKeyId, IdentityId, PortForwardId, SecretKeyRef, SecretKind, ServerId, SnippetId,
    TransferId,
};
pub use port_forward::{DEFAULT_FORWARD_BIND_HOST, ForwardKind, PortForwardRule};
pub use server::{CloudflareAuthMode, KeepalivePolicy, ServerProfile, TransportKind};
pub use settings::{AppSettings, Osc52Policy, TerminalSettings, UiLocale, UiThemeMode};
pub use sftp::{
    RemoteEntry, RemoteEntryKind, RemoteFileMetadata, RemotePath, TransferDirection,
    TransferProgress, TransferSummary,
};
pub use snippet::{BatchExecutionStatus, Snippet, extract_placeholders};
