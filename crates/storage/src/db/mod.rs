//! Dedicated background SQLite worker handle keeping blocking I/O off the UI thread.

pub mod migrations;
pub mod recovery;

use std::path::{Path, PathBuf};
use std::thread;

use domain::{DomainError, DomainResult};
use rusqlite::Connection;
use tokio::sync::{mpsc, oneshot};

pub use recovery::DatabaseRecoveryNotice;

type DbJob = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

const WORKER_QUEUE_CAPACITY: usize = 128;

/// Cloneable async handle communicating with a single dedicated SQLite worker thread.
#[derive(Clone)]
pub struct StorageHandle {
    sender: mpsc::Sender<DbJob>,
    path: Option<PathBuf>,
}

impl StorageHandle {
    /// Open (or create) a file-backed SQLite database, verifying integrity and applying migrations.
    pub fn open(path: impl AsRef<Path>) -> DomainResult<(Self, Option<DatabaseRecoveryNotice>)> {
        let path_buf = path.as_ref().to_path_buf();
        let (connection, notice) = recovery::open_and_verify(&path_buf)?;
        let handle = Self::spawn_worker(connection, Some(path_buf))?;
        Ok((handle, notice))
    }

    /// Open an isolated in-memory SQLite database for deterministic unit tests.
    pub fn open_in_memory() -> DomainResult<Self> {
        let mut connection = Connection::open_in_memory().map_err(|err| {
            DomainError::Storage(format!("failed to open in-memory database: {err}"))
        })?;
        recovery::configure_connection(&connection, false).map_err(|err| {
            DomainError::Storage(format!("failed to configure in-memory database: {err}"))
        })?;
        migrations::run_migrations(&mut connection)?;
        Self::spawn_worker(connection, None)
    }

    fn spawn_worker(mut connection: Connection, path: Option<PathBuf>) -> DomainResult<Self> {
        let (sender, mut receiver) = mpsc::channel::<DbJob>(WORKER_QUEUE_CAPACITY);
        thread::Builder::new()
            .name("torii-storage".into())
            .spawn(move || {
                while let Some(job) = receiver.blocking_recv() {
                    job(&mut connection);
                }
            })
            .map_err(|err| {
                DomainError::Storage(format!("failed to spawn storage worker thread: {err}"))
            })?;
        Ok(Self { sender, path })
    }

    /// Return the database file path, or `None` for in-memory instances.
    pub fn database_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Execute a closure on the dedicated SQLite worker thread and await its result.
    pub async fn with_connection<T, F>(&self, operation: F) -> DomainResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> DomainResult<T> + Send + 'static,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        let job: DbJob = Box::new(move |connection| {
            let outcome = operation(connection);
            drop(reply_tx.send(outcome));
        });
        self.sender
            .send(job)
            .await
            .map_err(|_| DomainError::Storage("storage worker channel closed".into()))?;
        reply_rx
            .await
            .map_err(|_| DomainError::Storage("storage worker dropped response".into()))?
    }
}
