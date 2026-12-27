//! `CommandRunner` adapter over a borrowed pooled SSH session for monitor probes.

use std::time::Duration;

use domain::traits::{
    BoxFuture, CancellationSignal, CommandOutput, CommandRunner, SshSessionHandle,
};
use domain::{DomainError, DomainResult};
use russh::{Channel, ChannelMsg};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::pool::PooledSession;

/// Runs remote exec commands on a borrowed [`PooledSession`].
///
/// Dropping this runner or cancelling one command never closes the shared
/// underlying SSH transport; only the individual exec channel is closed.
#[derive(Clone)]
pub struct PooledCommandRunner {
    session: PooledSession,
}

impl PooledCommandRunner {
    pub fn new(session: PooledSession) -> Self {
        Self { session }
    }

    /// Borrow the underlying pooled session handle.
    pub fn session(&self) -> &PooledSession {
        &self.session
    }
}

async fn close_exec_channel(channel: Channel<russh::client::Msg>) {
    match tokio::time::timeout(Duration::from_secs(2), channel.close()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::debug!(%error, "exec channel cleanup failed");
        }
        Err(_) => {
            tracing::debug!("exec channel cleanup timed out");
        }
    }
}

fn append_bounded(output: &mut CommandOutput, is_stderr: bool, bytes: &[u8], max: usize) {
    let used = output.stdout.len() + output.stderr.len();
    let remaining = max.saturating_sub(used);
    let taken = &bytes[..remaining.min(bytes.len())];
    output.truncated |= taken.len() < bytes.len();
    if is_stderr {
        output.stderr.extend_from_slice(taken);
    } else {
        output.stdout.extend_from_slice(taken);
    }
}

impl CommandRunner for PooledCommandRunner {
    fn run_command<'a>(
        &'a self,
        command: &'a str,
        timeout: Duration,
        max_output_bytes: usize,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<CommandOutput>> {
        Box::pin(async move {
            cancel.check()?;
            if !self.session.is_alive() {
                return Err(DomainError::Transport(
                    "SSH session is no longer alive".into(),
                ));
            }
            let deadline = Instant::now() + timeout;
            let session_cancel = self.session.cancellation_token();
            let child = CancellationToken::new();
            let opening = self.session.open_exec(command, timeout, child.clone());
            tokio::pin!(opening);
            let mut channel = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    child.cancel();
                    match tokio::time::timeout(Duration::from_secs(2), &mut opening).await {
                        Ok(Ok(opened)) => close_exec_channel(opened).await,
                        Ok(Err(error)) => {
                            tracing::debug!(%error, "exec open ended after cancellation");
                        }
                        Err(_) => {
                            tracing::debug!("exec open cleanup timed out after cancellation");
                        }
                    }
                    return Err(DomainError::Cancelled);
                }
                _ = session_cancel.cancelled() => {
                    return Err(DomainError::Transport("SSH session closed".into()));
                }
                _ = tokio::time::sleep_until(deadline) => {
                    child.cancel();
                    match tokio::time::timeout(Duration::from_secs(2), &mut opening).await {
                        Ok(Ok(opened)) => close_exec_channel(opened).await,
                        Ok(Err(error)) => {
                            tracing::debug!(%error, "exec open ended after timeout");
                        }
                        Err(_) => {
                            tracing::debug!("exec open cleanup timed out after deadline");
                        }
                    }
                    return Err(DomainError::Timeout("remote command timed out".into()));
                }
                result = &mut opening => result?,
            };

            let execution = async {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(DomainError::Cancelled),
                    _ = session_cancel.cancelled() => Err(DomainError::Transport("SSH session closed".into())),
                    result = tokio::time::timeout_at(deadline, channel.eof()) => match result {
                        Ok(Ok(())) => Ok(()),
                        Ok(Err(err)) => Err(DomainError::Transport(format!("failed to close remote stdin: {err}"))),
                        Err(_) => Err(DomainError::Timeout("remote command timed out".into())),
                    },
                }
            }
            .await;
            if let Err(error) = execution {
                close_exec_channel(channel).await;
                return Err(error);
            }

            let mut output = CommandOutput {
                stdout: Vec::new(),
                stderr: Vec::new(),
                exit_code: None,
                truncated: false,
            };
            let cancel_fut = cancel.cancelled();
            tokio::pin!(cancel_fut);
            let session_closed_fut = session_cancel.cancelled();
            tokio::pin!(session_closed_fut);
            let deadline_sleep = tokio::time::sleep_until(deadline);
            tokio::pin!(deadline_sleep);
            loop {
                let message = tokio::select! {
                    biased;
                    _ = &mut cancel_fut => {
                        close_exec_channel(channel).await;
                        return Err(DomainError::Cancelled);
                    }
                    _ = &mut session_closed_fut => {
                        return Err(DomainError::Transport("SSH session closed".into()));
                    }
                    _ = &mut deadline_sleep => {
                        close_exec_channel(channel).await;
                        return Err(DomainError::Timeout("remote command timed out".into()));
                    }
                    message = channel.wait() => message,
                };
                match message {
                    Some(ChannelMsg::Data { data }) => {
                        append_bounded(&mut output, false, &data, max_output_bytes);
                        if output.truncated {
                            close_exec_channel(channel).await;
                            return Ok(output);
                        }
                    }
                    Some(ChannelMsg::ExtendedData { data, .. }) => {
                        append_bounded(&mut output, true, &data, max_output_bytes);
                        if output.truncated {
                            close_exec_channel(channel).await;
                            return Ok(output);
                        }
                    }
                    Some(ChannelMsg::ExitStatus { exit_status }) => {
                        output.exit_code = Some(exit_status);
                    }
                    Some(ChannelMsg::ExitSignal { .. }) => {
                        close_exec_channel(channel).await;
                        return Err(DomainError::Transport(
                            "remote command terminated by signal".into(),
                        ));
                    }
                    Some(ChannelMsg::Failure) => {
                        close_exec_channel(channel).await;
                        return Err(DomainError::Transport(
                            "remote command request failed".into(),
                        ));
                    }
                    Some(ChannelMsg::Close) => break,
                    Some(ChannelMsg::Eof) => continue,
                    Some(_) => continue,
                    None => {
                        if !self.session.is_alive() || session_cancel.is_cancelled() {
                            return Err(DomainError::Transport(
                                "SSH session disconnected during remote command".into(),
                            ));
                        }
                        break;
                    }
                }
            }
            Ok(output)
        })
    }

    fn is_alive(&self) -> bool {
        self.session.is_alive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::traits::CommandOutput as DomainCommandOutput;

    #[test]
    fn append_bounded_enforces_combined_cap() {
        let mut output = DomainCommandOutput::default();
        append_bounded(&mut output, false, b"abc", 4);
        append_bounded(&mut output, true, b"defgh", 4);
        assert_eq!(output.stdout, b"abc");
        assert_eq!(output.stderr, b"d");
        assert!(output.truncated);
    }
}
