//! Object-safe remote command execution used by the agentless monitor.

use std::time::Duration;

use crate::DomainResult;
use crate::traits::{BoxFuture, CancellationSignal};

/// Bounded captured output of one remote exec channel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: Option<u32>,
    pub truncated: bool,
}

/// Runs short remote commands over a borrowed pooled SSH session.
///
/// Implementations must never close the underlying pooled transport when a
/// single command finishes, times out, or is cancelled.
pub trait CommandRunner: Send + Sync {
    fn run_command<'a>(
        &'a self,
        command: &'a str,
        timeout: Duration,
        max_output_bytes: usize,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<CommandOutput>>;

    fn is_alive(&self) -> bool;
}
