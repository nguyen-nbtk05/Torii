//! In-process queue with per-job cancellation, pause/resume, and lossless progress.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use domain::model::{RemotePath, TransferId, TransferProgress, TransferSummary};
use domain::traits::{BoxFuture, CancellationSignal, RemoteFileStore, TransferObserver};
use domain::{DomainError, DomainResult};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio_util::sync::CancellationToken;

use super::{SftpCancellation, SftpFileStore};

const MAX_ACTIVE_TRANSFERS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferRequest {
    Download {
        remote: RemotePath,
        local: PathBuf,
        recursive: bool,
    },
    Upload {
        local: PathBuf,
        remote: RemotePath,
        recursive: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferEvent {
    Queued {
        id: TransferId,
    },
    Running {
        id: TransferId,
    },
    Paused {
        id: TransferId,
    },
    Progress(TransferProgress),
    Completed {
        id: TransferId,
        summary: TransferSummary,
    },
    Failed {
        id: TransferId,
        error: DomainError,
    },
    Cancelled {
        id: TransferId,
    },
}

#[derive(Default)]
struct JobState {
    started: bool,
    paused: bool,
    finished: bool,
}

struct JobControl {
    id: TransferId,
    cancel: CancellationToken,
    paused: watch::Sender<bool>,
    state: Mutex<JobState>,
    events: mpsc::UnboundedSender<TransferEvent>,
}

impl JobControl {
    fn emit(&self, event: TransferEvent) {
        if self.events.send(event).is_err() {
            self.cancel.cancel();
        }
    }

    fn set_paused(&self, paused: bool) -> DomainResult<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| DomainError::Storage("transfer job state poisoned".into()))?;
        if state.finished || self.cancel.is_cancelled() {
            return Err(DomainError::NotFound(format!("transfer {}", self.id)));
        }
        if state.paused == paused {
            return Ok(());
        }
        state.paused = paused;
        self.paused.send_replace(paused);
        if paused {
            self.emit(TransferEvent::Paused { id: self.id });
        } else if state.started {
            self.emit(TransferEvent::Running { id: self.id });
        } else {
            self.emit(TransferEvent::Queued { id: self.id });
        }
        Ok(())
    }

    fn start(&self) -> DomainResult<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| DomainError::Storage("transfer job state poisoned".into()))?;
        state.started = true;
        if !state.paused {
            self.emit(TransferEvent::Running { id: self.id });
        }
        Ok(())
    }

    fn finish(&self, outcome: DomainResult<TransferSummary>) {
        match self.state.lock() {
            Ok(mut state) => state.finished = true,
            Err(_) => {
                tracing::warn!(transfer = %self.id, "transfer job state poisoned at completion")
            }
        }
        self.emit(match outcome {
            Ok(summary) => TransferEvent::Completed {
                id: self.id,
                summary,
            },
            Err(DomainError::Cancelled) => TransferEvent::Cancelled { id: self.id },
            Err(error) => TransferEvent::Failed { id: self.id, error },
        });
    }
}

impl TransferObserver for JobControl {
    fn transfer_id(&self) -> TransferId {
        self.id
    }
    fn progress(&self, update: TransferProgress) {
        self.emit(TransferEvent::Progress(update));
    }
    fn wait_ready<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            let mut paused = self.paused.subscribe();
            loop {
                cancel.check()?;
                if !*paused.borrow_and_update() {
                    return Ok(());
                }
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(DomainError::Cancelled),
                    result = paused.changed() => result.map_err(|_| DomainError::Cancelled)?,
                }
            }
        })
    }
}

/// Shared queue enforcing at most three active file transfers across its clones.
#[derive(Clone)]
pub struct TransferQueue {
    permits: Arc<Semaphore>,
    jobs: Arc<Mutex<HashMap<TransferId, Arc<JobControl>>>>,
}

impl Default for TransferQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl TransferQueue {
    pub fn new() -> Self {
        Self {
            permits: Arc::new(Semaphore::new(MAX_ACTIVE_TRANSFERS)),
            jobs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Submit a job on the current Tokio runtime. The receiver yields every update in order.
    pub fn enqueue(
        &self,
        store: SftpFileStore,
        request: TransferRequest,
    ) -> DomainResult<(TransferId, mpsc::UnboundedReceiver<TransferEvent>)> {
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| DomainError::Storage("transfer queue requires a Tokio runtime".into()))?;
        let id = TransferId::generate();
        let (events, receiver) = mpsc::unbounded_channel();
        let (paused, _) = watch::channel(false);
        let job = Arc::new(JobControl {
            id,
            cancel: CancellationToken::new(),
            paused,
            events,
            state: Mutex::new(JobState::default()),
        });
        self.jobs
            .lock()
            .map_err(|_| DomainError::Storage("transfer queue poisoned".into()))?
            .insert(id, job.clone());
        job.emit(TransferEvent::Queued { id });
        let queue = self.clone();
        runtime.spawn(async move {
            let cancel = SftpCancellation(job.cancel.clone());
            let outcome = async {
                let _permit = tokio::select! {
                    biased;
                    _ = job.cancel.cancelled() => return Err(DomainError::Cancelled),
                    _ = store.session_cancel.cancelled() => return Err(DomainError::Transport("SSH session closed".into())),
                    result = queue.permits.acquire() => result.map_err(|_| DomainError::Cancelled)?,
                };
                job.start()?;
                store.wait(&cancel, job.wait_ready(&cancel)).await?;
                match request {
                    TransferRequest::Download { remote, local, recursive: true } => store.download_recursive(&remote, &local, job.as_ref(), &cancel).await,
                    TransferRequest::Upload { local, remote, recursive: true } => store.upload_recursive(&local, &remote, job.as_ref(), &cancel).await,
                    TransferRequest::Download { remote, local, recursive: false } => store.download_file(&remote, &local, job.as_ref(), &cancel).await,
                    TransferRequest::Upload { local, remote, recursive: false } => store.upload_file(&local, &remote, job.as_ref(), &cancel).await,
                }
            }.await;
            job.finish(outcome);
            match queue.jobs.lock() {
                Ok(mut jobs) => { jobs.remove(&id); }
                Err(_) => tracing::warn!(transfer = %id, "transfer queue poisoned at completion"),
            }
        });
        Ok((id, receiver))
    }

    fn job(&self, id: TransferId) -> DomainResult<Arc<JobControl>> {
        self.jobs
            .lock()
            .map_err(|_| DomainError::Storage("transfer queue poisoned".into()))?
            .get(&id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound(format!("transfer {id}")))
    }

    pub fn pause(&self, id: TransferId) -> DomainResult<()> {
        self.job(id)?.set_paused(true)
    }
    pub fn resume(&self, id: TransferId) -> DomainResult<()> {
        self.job(id)?.set_paused(false)
    }

    pub fn cancel(&self, id: TransferId) -> DomainResult<()> {
        self.job(id)?.cancel.cancel();
        Ok(())
    }
}
