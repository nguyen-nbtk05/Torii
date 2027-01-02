//! Shared domain models for persisted metadata, session state, and sync.

pub mod backup;
pub mod folder;
pub mod host_key;
pub mod identity;
pub mod ids;
pub mod monitor;
pub mod port_forward;
pub mod pty;
pub mod remote_desktop;
pub mod server;
pub mod settings;
pub mod sftp;
pub mod snippet;
pub mod sync;

pub use backup::{BackupExportOptions, BackupRestoreMode, BackupSummary};
pub use folder::Folder;
pub use host_key::{
    HostKeyCheckResult, HostKeyDecision, HostKeyNaturalKey, HostKeyPrompt, HostKeyRecord,
    HostPatternKind, KnownHostsImportSummary, TrustState, canonical_openssh_host,
    normalize_exact_host,
};
pub use identity::{AuthMethod, Identity, validate_auth_refs};
pub use ids::{
    FolderId, HostKeyId, IdentityId, PortForwardId, RemoteDesktopId, SecretKeyRef, SecretKind,
    ServerId, SnippetId, SyncVaultId, TransferId,
};
pub use monitor::{
    BatteryMetric, BatteryState, CoreUsage, CpuUsage, DiskMount, GpuMetric, GpuStatus, MemoryUsage,
    MonitorHistoryPoint, MonitorPhase, MonitorSample, NetworkInterfaceRate, RemoteOsKind,
    SystemSummary, TopProcess, TopProcesses,
};
pub use port_forward::{DEFAULT_FORWARD_BIND_HOST, ForwardKind, PortForwardRule};
pub use pty::{LocalPtyConfig, LocalShellKind, LocalShellProfile};
pub use remote_desktop::{
    AudioStatus, DisplayGeometry, FramebufferFormat, PointerButton, RemoteDesktopOptions,
    RemoteDesktopPhase, RemoteDesktopProfile, RemoteDesktopProtocol, RemoteDesktopTransport,
    RemoteInputEvent, SharedFolderRule, TlsCertificateInfo, TlsTrustDecision,
};
pub use server::{CloudflareAuthMode, KeepalivePolicy, ServerProfile, TransportKind};
pub use settings::{
    AppSettings, MonitorSettings, Osc52Policy, PortableAppSettings, PortableTerminalSettings,
    TerminalSettings, UiLocale, UiThemeMode,
};
pub use sftp::{
    RemoteEntry, RemoteEntryKind, RemoteFileMetadata, RemotePath, TransferDirection,
    TransferProgress, TransferSummary,
};
pub use snippet::{BatchExecutionStatus, Snippet, extract_placeholders};
pub use sync::{
    PutPrecondition, SyncBackendKind, SyncConfig, SyncEntityKind, SyncObject, SyncObjectMeta,
    SyncPayload, SyncRecord, SyncReport, SyncSettings, SyncSnapshot, SyncState, SyncTombstone,
    TOMBSTONE_RETENTION_MS,
};
