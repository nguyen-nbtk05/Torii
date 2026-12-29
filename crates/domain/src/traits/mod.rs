//! Cross-crate abstraction traits (secret stores, repositories, SSH hooks, and sessions).

pub mod command;
pub mod repositories;
pub mod secret_store;
pub mod sftp;
pub mod ssh;
pub mod sync;

pub use command::{CommandOutput, CommandRunner};
pub use repositories::{
    FolderRepository, HostKeyRepository, IdentityRepository, PortForwardRepository,
    RemoteDesktopRepository, ServerRepository, SettingsRepository, SnippetRepository,
    SyncStateRepository, SyncTombstoneRepository,
};
pub use secret_store::{BoxFuture, SecretKind, SecretStore};
pub use sftp::{CancellationSignal, RemoteFileStore, TransferObserver};
pub use ssh::{HostKeyVerifier, SshSessionHandle, TerminalByteSink, TerminalResize, UrlLauncher};
pub use sync::SyncBackend;
