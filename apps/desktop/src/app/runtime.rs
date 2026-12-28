//! Shared Tokio runtime bridge keeping async I/O off the GPUI UI thread.

use std::future::Future;
use std::sync::Arc;

use domain::{DomainError, DomainResult};
use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;

/// Shared multi-threaded Tokio runtime owned by the desktop composition root.
#[derive(Clone)]
pub struct AsyncRuntime {
    runtime: Arc<Runtime>,
}

impl AsyncRuntime {
    /// Start the background Tokio worker pool.
    pub fn new() -> DomainResult<Self> {
        let runtime = Builder::new_multi_thread()
            .enable_all()
            .thread_name("torii-async")
            .build()
            .map_err(|err| {
                DomainError::Transport(format!("failed to start Tokio runtime: {err}"))
            })?;
        Ok(Self {
            runtime: Arc::new(runtime),
        })
    }

    /// Spawn a background async task on the shared Tokio executor.
    pub fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.runtime.spawn(future)
    }

    /// Borrow the underlying Tokio runtime handle for explicit context entry from foreground
    /// callbacks when timers/watchdogs need spawning onto the background pool.
    pub fn handle(&self) -> &tokio::runtime::Handle {
        self.runtime.handle()
    }

    /// Execute a background task synchronously before opening the main window.
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(future)
    }
}
