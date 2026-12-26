//! Cross-crate SSH verification, browser launch, and terminal channel traits.

use crate::error::DomainResult;
use crate::model::{HostKeyDecision, HostKeyPrompt, ServerId};
use crate::traits::secret_store::BoxFuture;

/// Callback invoked before authentication when a host key is unknown or mismatched.
pub trait HostKeyVerifier: Send + Sync {
    fn verify<'a>(&'a self, prompt: HostKeyPrompt) -> BoxFuture<'a, DomainResult<HostKeyDecision>>;
}

/// Callback for launching an OS default browser URL during Cloudflare Access SSO.
pub trait UrlLauncher: Send + Sync {
    fn open_url<'a>(&'a self, url: &'a str) -> BoxFuture<'a, DomainResult<()>>;
}

/// Consumer sink receiving decoded SSH terminal output chunks.
pub trait TerminalByteSink: Send + Sync {
    fn on_output<'a>(&'a self, bytes: &'a [u8]) -> BoxFuture<'a, DomainResult<()>>;
}

/// Interface for notifying a remote shell or PTY of viewport dimension changes.
pub trait TerminalResize: Send + Sync {
    fn resize(&self, cols: u16, rows: u16) -> BoxFuture<'_, DomainResult<()>>;
}

/// Borrowed view over a pooled SSH session that never exposes direct transport shutdown.
pub trait SshSessionHandle: Send + Sync {
    fn server_id(&self) -> ServerId;
    fn is_alive(&self) -> bool;
}
