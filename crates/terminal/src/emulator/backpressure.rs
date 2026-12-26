//! Bounded output backpressure queue with coalesced UI render wakeups.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bytes::Bytes;
use domain::{DomainError, DomainResult};
use tokio::sync::{Notify, mpsc};

/// Default chunk bound between SSH output reader and terminal grid processor.
pub const DEFAULT_OUTPUT_QUEUE_CAPACITY: usize = 256;

/// Default queued byte ceiling (4 MiB) before applying backpressure to producers.
pub const DEFAULT_OUTPUT_BYTE_CEILING: usize = 4 * 1024 * 1024;

#[derive(Debug)]
struct ByteBudget {
    queued_bytes: AtomicUsize,
    ceiling: usize,
    freed: Notify,
}

/// Producer handle pushing raw SSH output bytes into the bounded terminal queue.
#[derive(Clone)]
pub struct OutputSender {
    tx: mpsc::Sender<Bytes>,
    budget: Arc<ByteBudget>,
    render_notify: Arc<Notify>,
}

/// Consumer handle draining coalesced output batches onto the terminal grid.
pub struct OutputReceiver {
    rx: mpsc::Receiver<Bytes>,
    budget: Arc<ByteBudget>,
    render_notify: Arc<Notify>,
}

/// Create a bounded output backpressure pair with coalesced render notifications.
pub fn bounded_output_channel(
    chunk_capacity: usize,
    byte_ceiling: usize,
) -> (OutputSender, OutputReceiver) {
    let (tx, rx) = mpsc::channel(chunk_capacity.max(1));
    let budget = Arc::new(ByteBudget {
        queued_bytes: AtomicUsize::new(0),
        ceiling: byte_ceiling.max(1),
        freed: Notify::new(),
    });
    let render_notify = Arc::new(Notify::new());
    (
        OutputSender {
            tx,
            budget: budget.clone(),
            render_notify: render_notify.clone(),
        },
        OutputReceiver {
            rx,
            budget,
            render_notify,
        },
    )
}

struct ReservationGuard<'a> {
    budget: &'a ByteBudget,
    len: usize,
    active: bool,
}

impl Drop for ReservationGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            self.budget
                .queued_bytes
                .fetch_sub(self.len, Ordering::AcqRel);
            self.budget.freed.notify_waiters();
        }
    }
}

impl OutputSender {
    /// Push a chunk while waiting asynchronously whenever the chunk or byte bound is full.
    ///
    /// Registers the wakeup notification before re-checking `queued_bytes` to prevent
    /// lost-wakeup deadlocks when the receiver drains concurrently, uses CAS to keep
    /// concurrent senders within the configured byte ceiling, and refunds reserved bytes
    /// if the caller cancels `send_chunk` mid-flight.
    pub async fn send_chunk(&self, chunk: Bytes) -> DomainResult<()> {
        let len = chunk.len();
        loop {
            let notified = self.budget.freed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if self.tx.is_closed() {
                return Err(DomainError::Terminal(
                    "terminal output channel closed".into(),
                ));
            }

            let mut current = self.budget.queued_bytes.load(Ordering::Acquire);
            let mut reserved = false;
            while current == 0 || current.saturating_add(len) <= self.budget.ceiling {
                match self.budget.queued_bytes.compare_exchange_weak(
                    current,
                    current.saturating_add(len),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        reserved = true;
                        break;
                    }
                    Err(observed) => current = observed,
                }
            }
            if reserved {
                break;
            }
            if self.tx.is_closed() {
                return Err(DomainError::Terminal(
                    "terminal output channel closed".into(),
                ));
            }
            notified.await;
        }

        let mut guard = ReservationGuard {
            budget: &self.budget,
            len,
            active: true,
        };
        if self.tx.send(chunk).await.is_err() {
            return Err(DomainError::Terminal(
                "terminal output channel closed".into(),
            ));
        }
        guard.active = false;
        self.render_notify.notify_one();
        Ok(())
    }

    /// Return the number of bytes currently buffered awaiting terminal ingestion.
    pub fn queued_bytes(&self) -> usize {
        self.budget.queued_bytes.load(Ordering::Acquire)
    }

    /// Return the coalesced wakeup handle observed by the UI layer.
    pub fn render_notify(&self) -> Arc<Notify> {
        self.render_notify.clone()
    }
}

impl Drop for OutputReceiver {
    fn drop(&mut self) {
        // Close the underlying channel before waking waiting producers so woken tasks
        // always observe `is_closed() == true` instead of sleeping forever.
        self.rx.close();
        self.budget.freed.notify_waiters();
    }
}

impl OutputReceiver {
    /// Receive the next chunk and drain any already-buffered siblings into one coalesced batch.
    pub async fn recv_batch(&mut self, max_chunks: usize) -> Option<Vec<Bytes>> {
        let first = self.rx.recv().await?;
        let mut drained_bytes = first.len();
        let mut batch = Vec::with_capacity(max_chunks.clamp(1, 64));
        batch.push(first);

        while batch.len() < max_chunks {
            match self.rx.try_recv() {
                Ok(next) => {
                    drained_bytes += next.len();
                    batch.push(next);
                }
                Err(_) => break,
            }
        }

        self.budget
            .queued_bytes
            .fetch_sub(drained_bytes, Ordering::AcqRel);
        self.budget.freed.notify_waiters();
        Some(batch)
    }

    /// Return the coalesced wakeup handle observed by the UI layer.
    pub fn render_notify(&self) -> Arc<Notify> {
        self.render_notify.clone()
    }
}
