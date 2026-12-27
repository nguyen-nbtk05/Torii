//! Concurrent batch snippet execution over borrowed SSH exec channels.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use domain::model::snippet::placeholder_spans;
use domain::model::{BatchExecutionStatus, ServerId};
use domain::traits::SshSessionHandle;
use domain::{DomainError, DomainResult};
use russh::ChannelMsg;
use tokio::sync::{Semaphore, mpsc};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::pool::SessionPool;

pub const DEFAULT_BATCH_CONCURRENCY: usize = 8;
pub const DEFAULT_BATCH_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_BATCH_OUTPUT_BYTES: usize = 1024 * 1024;
const BATCH_EVENT_QUEUE_CAPACITY: usize = 128;

/// Substitute source placeholders exactly once, preserving literal replacement text.
pub fn render_template(command: &str, values: &HashMap<String, String>) -> DomainResult<String> {
    let spans = placeholder_spans(command)?;
    let mut rendered = String::new();
    let mut offset = 0;
    for (span, name) in spans {
        rendered.push_str(&command[offset..span.start]);
        rendered.push_str(
            values
                .get(name)
                .ok_or_else(|| DomainError::SnippetPlaceholderMissing(name.to_owned()))?,
        );
        offset = span.end;
    }
    rendered.push_str(&command[offset..]);
    Ok(rendered)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnippetOutputStream {
    Stdout,
    Stderr,
}

/// Bounded captured output and final state for one selected server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchSnippetResult {
    pub server_id: ServerId,
    pub status: BatchExecutionStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub truncated: bool,
}

impl BatchSnippetResult {
    fn new(server_id: ServerId) -> Self {
        Self {
            server_id,
            status: BatchExecutionStatus::Pending,
            stdout: Vec::new(),
            stderr: Vec::new(),
            truncated: false,
        }
    }

    fn capture(&mut self, stream: SnippetOutputStream, bytes: &[u8]) -> Vec<u8> {
        let remaining =
            MAX_BATCH_OUTPUT_BYTES.saturating_sub(self.stdout.len() + self.stderr.len());
        let captured = &bytes[..remaining.min(bytes.len())];
        self.truncated |= captured.len() < bytes.len();
        match stream {
            SnippetOutputStream::Stdout => self.stdout.extend_from_slice(captured),
            SnippetOutputStream::Stderr => self.stderr.extend_from_slice(captured),
        }
        captured.to_vec()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchSnippetEvent {
    Status {
        server_id: ServerId,
        status: BatchExecutionStatus,
    },
    Output {
        server_id: ServerId,
        stream: SnippetOutputStream,
        bytes: Vec<u8>,
    },
    Finished(BatchSnippetResult),
}

/// Independent cancellation scopes for each server and the whole batch.
#[derive(Clone)]
pub struct BatchSnippetControl {
    batch: CancellationToken,
    servers: Arc<HashMap<ServerId, CancellationToken>>,
}

impl BatchSnippetControl {
    pub fn cancel_server(&self, server_id: ServerId) {
        if let Some(token) = self.servers.get(&server_id) {
            token.cancel();
        }
    }
    pub fn cancel_all(&self) {
        self.batch.cancel();
    }
}

pub struct BatchSnippetRun {
    pub events: mpsc::Receiver<BatchSnippetEvent>,
    pub control: BatchSnippetControl,
}

/// Runs a rendered command on selected servers while limiting concurrent exec channels.
#[derive(Clone)]
pub struct BatchSnippetRunner {
    pool: SessionPool,
    concurrency: usize,
    timeout: Duration,
}

impl BatchSnippetRunner {
    pub fn new(pool: SessionPool) -> Self {
        Self {
            pool,
            concurrency: DEFAULT_BATCH_CONCURRENCY,
            timeout: DEFAULT_BATCH_TIMEOUT,
        }
    }

    pub fn with_limits(mut self, concurrency: usize, timeout: Duration) -> DomainResult<Self> {
        if concurrency == 0 || concurrency > Semaphore::MAX_PERMITS || timeout.is_zero() {
            return Err(DomainError::Validation(
                "invalid batch concurrency or timeout".into(),
            ));
        }
        self.concurrency = concurrency;
        self.timeout = timeout;
        Ok(self)
    }

    /// Start one execution per distinct selected server on the calling Tokio runtime.
    pub fn run(
        &self,
        rendered_command: String,
        servers: Vec<ServerId>,
    ) -> DomainResult<BatchSnippetRun> {
        if rendered_command.trim().is_empty() || servers.is_empty() {
            return Err(DomainError::Validation(
                "batch command and target servers are required".into(),
            ));
        }
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| {
            DomainError::Transport("batch execution requires an asynchronous runtime".into())
        })?;
        let batch = CancellationToken::new();
        let servers: HashMap<_, _> = servers
            .into_iter()
            .map(|id| (id, batch.child_token()))
            .collect();
        let control = BatchSnippetControl {
            batch,
            servers: Arc::new(servers),
        };
        let (events_tx, events) = mpsc::channel(BATCH_EVENT_QUEUE_CAPACITY);
        let semaphore = Arc::new(Semaphore::new(self.concurrency));
        let rendered_command = Arc::new(rendered_command);
        for (&server_id, cancel) in control.servers.iter() {
            let executor = self.clone();
            let command = rendered_command.clone();
            let sender = events_tx.clone();
            let semaphore = semaphore.clone();
            let cancel = cancel.clone();
            runtime.spawn(async move {
                executor
                    .run_target(server_id, command, semaphore, sender, cancel)
                    .await;
            });
        }
        Ok(BatchSnippetRun { events, control })
    }

    async fn run_target(
        &self,
        server_id: ServerId,
        command: Arc<String>,
        semaphore: Arc<Semaphore>,
        events: mpsc::Sender<BatchSnippetEvent>,
        cancel: CancellationToken,
    ) {
        let mut result = BatchSnippetResult::new(server_id);
        if events
            .send(BatchSnippetEvent::Status {
                server_id,
                status: BatchExecutionStatus::Pending,
            })
            .await
            .is_err()
        {
            return;
        }
        let execution = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(DomainError::Cancelled),
            _ = events.closed() => return,
            permit = semaphore.acquire_owned() => match permit {
                Ok(_permit) => self.execute_target(&mut result, &command, &events, &cancel).await,
                Err(_) => Err(DomainError::Transport("batch queue closed".into())),
            }
        };
        result.status = match execution {
            Ok(exit_code) => BatchExecutionStatus::Completed { exit_code },
            Err(DomainError::Cancelled) => BatchExecutionStatus::Cancelled,
            Err(DomainError::Timeout(_)) => BatchExecutionStatus::TimedOut,
            Err(error) => BatchExecutionStatus::Failed { error },
        };
        if events
            .send(BatchSnippetEvent::Finished(result))
            .await
            .is_err()
        {
            tracing::debug!(%server_id, "snippet result consumer closed");
        }
    }

    async fn execute_target(
        &self,
        result: &mut BatchSnippetResult,
        command: &str,
        events: &mpsc::Sender<BatchSnippetEvent>,
        cancel: &CancellationToken,
    ) -> DomainResult<Option<u32>> {
        let deadline = Instant::now() + self.timeout;
        let server_id = result.server_id;
        await_target(deadline, cancel, events, async {
            events
                .send(BatchSnippetEvent::Status {
                    server_id,
                    status: BatchExecutionStatus::Running,
                })
                .await
                .map_err(|_| DomainError::Cancelled)
        })
        .await?;
        let session = await_target(
            deadline,
            cancel,
            events,
            self.pool.acquire(server_id, cancel.clone()),
        )
        .await?;
        let request_cancel = cancel.child_token();
        let opening = session.open_exec(
            command,
            deadline.saturating_duration_since(Instant::now()),
            request_cancel.clone(),
        );
        tokio::pin!(opening);
        let mut channel = tokio::select! {
            result = &mut opening => result?,
            _ = events.closed() => {
                request_cancel.cancel();
                opening.await?
            }
        };
        let session_cancel = session.cancellation_token();
        let execution = async {
            await_target(deadline, cancel, events, async {
                channel.eof().await.map_err(|err| DomainError::Transport(format!("failed to close snippet stdin: {err}")))
            }).await?;
            let mut exit_code = None;
            loop {
                let message = await_target(deadline, cancel, events, async {
                    tokio::select! {
                        _ = session_cancel.cancelled() => Err(DomainError::Transport("SSH session disconnected during snippet".into())),
                        message = channel.wait() => Ok(message),
                    }
                }).await?;
                let (stream, bytes) = match message {
                    Some(ChannelMsg::Data { data }) => (SnippetOutputStream::Stdout, data),
                    Some(ChannelMsg::ExtendedData { data, .. }) => (SnippetOutputStream::Stderr, data),
                    Some(ChannelMsg::ExitStatus { exit_status }) => { exit_code = Some(exit_status); continue; }
                    Some(ChannelMsg::ExitSignal { .. }) => return Err(DomainError::Transport("remote snippet terminated by signal".into())),
                    Some(ChannelMsg::Failure) => return Err(DomainError::Transport("remote snippet request failed".into())),
                    Some(ChannelMsg::Close) => return Ok(exit_code),
                    None => {
                        if !session.is_alive() || session_cancel.is_cancelled() {
                            return Err(DomainError::Transport(
                                "SSH session disconnected during snippet".into(),
                            ));
                        }
                        return Ok(exit_code);
                    }
                    Some(_) => continue,
                };
                let captured = result.capture(stream, &bytes);
                if !captured.is_empty() {
                    await_target(deadline, cancel, events, async {
                        events.send(BatchSnippetEvent::Output { server_id, stream, bytes: captured }).await.map_err(|_| DomainError::Cancelled)
                    }).await?;
                }
            }
        }.await;
        // Cancel or timeout closes only this exec channel, never the pooled SSH transport.
        if execution.is_err() {
            match tokio::time::timeout(Duration::from_secs(2), channel.close()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::debug!(%error, %server_id, "failed to close snippet channel")
                }
                Err(_) => tracing::debug!(%server_id, "snippet channel cleanup timed out"),
            }
        }
        execution
    }
}

async fn await_target<T>(
    deadline: Instant,
    cancel: &CancellationToken,
    events: &mpsc::Sender<BatchSnippetEvent>,
    operation: impl Future<Output = DomainResult<T>>,
) -> DomainResult<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(DomainError::Cancelled),
        _ = events.closed() => Err(DomainError::Cancelled),
        result = tokio::time::timeout_at(deadline, operation) => result.map_err(|_| DomainError::Timeout("snippet execution exceeded its time budget".into()))?,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_substitution_is_single_pass_and_rejects_missing_variables() {
        let values = HashMap::from([
            ("first".into(), "{{second}}".into()),
            ("second".into(), "value".into()),
        ]);
        assert_eq!(
            render_template("echo {{first}} {{second}} {{first}}", &values).unwrap(),
            "echo {{second}} value {{second}}"
        );
        assert!(matches!(
            render_template("{{missing}}", &values),
            Err(DomainError::SnippetPlaceholderMissing(_))
        ));
        assert!(render_template("{{bad-name}}", &values).is_err());
    }

    #[test]
    fn capture_is_bounded_across_stdout_and_stderr() {
        let mut result = BatchSnippetResult::new(ServerId::generate());
        result.capture(
            SnippetOutputStream::Stdout,
            &vec![b'a'; MAX_BATCH_OUTPUT_BYTES - 4],
        );
        assert_eq!(
            result.capture(SnippetOutputStream::Stderr, b"abcdef"),
            b"abcd"
        );
        assert!(result.truncated);
        assert_eq!(
            result.stdout.len() + result.stderr.len(),
            MAX_BATCH_OUTPUT_BYTES
        );
        assert!(
            result
                .capture(SnippetOutputStream::Stdout, b"more")
                .is_empty()
        );
    }
}
