//! Cross-crate abstraction traits (secret stores, repositories, SSH hooks, and sessions).

pub mod repositories;
pub mod secret_store;
pub mod ssh;

pub use repositories::{
    FolderRepository, HostKeyRepository, IdentityRepository, ServerRepository, SettingsRepository,
};
pub use secret_store::{BoxFuture, SecretKind, SecretStore};
pub use ssh::{HostKeyVerifier, SshSessionHandle, TerminalByteSink, TerminalResize, UrlLauncher};
