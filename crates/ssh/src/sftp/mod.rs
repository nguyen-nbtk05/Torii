//! Pipelined SFTP operations, progress reporting, cancellation, and path-traversal guards.

mod atomic;
pub mod path_guard;
mod pipeline;
mod queue;
mod recursive;

pub use queue::{TransferEvent, TransferQueue, TransferRequest};

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use domain::model::{
    RemoteEntry, RemoteEntryKind, RemoteFileMetadata, RemotePath, TransferSummary,
};
use domain::traits::{BoxFuture, CancellationSignal, RemoteFileStore, TransferObserver};
use domain::{DomainError, DomainResult};
use russh_sftp::client::{Config, SftpSession, error::Error as SftpError};
use russh_sftp::protocol::{FileAttributes, FileType, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::pool::PooledSession;

pub const SFTP_CHUNK_BYTES: usize = 64 * 1024;
pub const SFTP_MAX_IN_FLIGHT: usize = 32;
const SUBSYSTEM_TIMEOUT: Duration = Duration::from_secs(15);

/// Adapts Tokio cancellation to the runtime-independent domain interface.
#[derive(Clone)]
pub struct SftpCancellation(pub CancellationToken);

impl CancellationSignal for SftpCancellation {
    fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
    fn cancelled(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.0.cancelled())
    }
}

/// A borrowed channel on the authenticated SSH connection. Dropping it closes only SFTP.
#[derive(Clone)]
pub struct SftpFileStore {
    session: Arc<SftpSession>,
    session_cancel: CancellationToken,
}

impl SftpFileStore {
    pub async fn open(pooled: &PooledSession, cancel: CancellationToken) -> DomainResult<Self> {
        let session_cancel = pooled.cancellation_token();
        let channel = pooled
            .open_subsystem("sftp", SUBSYSTEM_TIMEOUT, cancel.clone())
            .await?;
        let config = Config {
            // Keep the default 256 KiB packet ceiling so large OpenSSH directory listings
            // never terminate the SFTP reader task and 64 KiB write chunks stay unsplit.
            max_packet_len: Config::default().max_packet_len,
            max_concurrent_reads: SFTP_MAX_IN_FLIGHT,
            max_concurrent_writes: SFTP_MAX_IN_FLIGHT,
            max_write_packet_len: SFTP_CHUNK_BYTES as u32 + 512,
            ..Config::default()
        };
        let session = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(DomainError::Cancelled),
            _ = session_cancel.cancelled() => return Err(DomainError::Transport("SSH session closed".into())),
            result = SftpSession::new_with_config(channel.into_stream(), config) => result.map_err(map_sftp_error)?,
        };
        Ok(Self {
            session: Arc::new(session),
            session_cancel,
        })
    }

    async fn wait<T>(
        &self,
        cancel: &dyn CancellationSignal,
        future: impl Future<Output = DomainResult<T>>,
    ) -> DomainResult<T> {
        cancel.check()?;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(DomainError::Cancelled),
            _ = self.session_cancel.cancelled() => Err(DomainError::Transport("SSH session closed".into())),
            result = future => result,
        }
    }

    async fn request<T>(
        &self,
        cancel: &dyn CancellationSignal,
        future: impl Future<Output = Result<T, SftpError>>,
    ) -> DomainResult<T> {
        self.wait(cancel, async { future.await.map_err(map_sftp_error) })
            .await
    }

    pub async fn canonical_path(
        &self,
        path: &RemotePath,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<RemotePath> {
        let canonical = self
            .request(cancel, self.session.canonicalize(path.as_str()))
            .await?;
        RemotePath::new(
            canonical.to_str().map_err(|_| {
                DomainError::SftpProtocol("server returned a non-UTF-8 path".into())
            })?,
        )
    }

    /// Resolve the remote user's initial SFTP working/home directory via `SSH_FXP_REALPATH "."`.
    pub async fn home_dir(&self, cancel: &dyn CancellationSignal) -> DomainResult<RemotePath> {
        let canonical = self.request(cancel, self.session.canonicalize(".")).await?;
        RemotePath::new(canonical.to_str().map_err(|_| {
            DomainError::SftpProtocol("server returned a non-UTF-8 home path".into())
        })?)
    }

    async fn list(
        &self,
        path: &RemotePath,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<Vec<RemoteEntry>> {
        self.list_entries(path, cancel, false).await
    }

    pub(super) async fn list_entries(
        &self,
        path: &RemotePath,
        cancel: &dyn CancellationSignal,
        enforce_local_names: bool,
    ) -> DomainResult<Vec<RemoteEntry>> {
        let entries = self
            .request(cancel, self.session.read_dir(path.as_str()))
            .await?;
        let mut result = Vec::new();
        for entry in entries {
            cancel.check()?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| DomainError::PathTraversalRejected("non-UTF-8 remote entry".into()))?;
            if enforce_local_names {
                // Local downloads must reject Windows reserved names and illegal characters
                // before issuing lstat so malicious readdir entries always fail closed.
                path_guard::validate_entry_name(&name)?;
            }
            // Enforce POSIX single-component rules remotely for browsing and deletion.
            let entry_path = path.join(&name)?;
            let attrs = match self.attributes(&entry_path, cancel).await {
                Ok(attrs) => attrs,
                Err(DomainError::NotFound(_)) => continue,
                Err(err) => return Err(err),
            };
            let kind = match attrs.file_type() {
                FileType::File => RemoteEntryKind::File,
                FileType::Dir => RemoteEntryKind::Directory,
                FileType::Symlink => {
                    let target = self
                        .request(cancel, self.session.read_link(entry_path.as_str()))
                        .await
                        .ok()
                        .map(|raw| raw.to_string_lossy().into_owned());
                    RemoteEntryKind::Symlink { target }
                }
                FileType::Other => RemoteEntryKind::Other,
            };
            result.push(RemoteEntry {
                name,
                path: entry_path,
                kind,
                metadata: metadata(attrs)?,
            });
        }
        Ok(result)
    }

    async fn attributes(
        &self,
        path: &RemotePath,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<FileAttributes> {
        self.request(cancel, self.session.symlink_metadata(path.as_str()))
            .await
    }

    async fn read_bytes(
        &self,
        path: &RemotePath,
        max_bytes: Option<u64>,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<Vec<u8>> {
        let attrs = self
            .request(cancel, self.session.metadata(path.as_str()))
            .await?;
        guard_size(attrs.size, max_bytes)?;
        let mut file = self
            .request(cancel, self.session.open(path.as_str()))
            .await?;
        let result = async {
            guard_size(self.request(cancel, file.metadata()).await?.size, max_bytes)?;
            let mut bytes = Vec::new();
            let mut chunk = vec![0; SFTP_CHUNK_BYTES];
            loop {
                let count = self
                    .wait(cancel, async {
                        file.read(&mut chunk).await.map_err(map_io_error)
                    })
                    .await?;
                if count == 0 {
                    break;
                }
                guard_size(Some(bytes.len() as u64 + count as u64), max_bytes)?;
                bytes.extend_from_slice(&chunk[..count]);
            }
            Ok(bytes)
        }
        .await;
        let close = file.close().await.map_err(map_io_error);
        finish_with_cleanup(result, close)
    }

    async fn write_in_place(
        &self,
        path: &RemotePath,
        contents: &[u8],
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        use russh_sftp::protocol::OpenFlags;
        let mut file = self
            .request(
                cancel,
                self.session
                    .open_with_flags(path.as_str(), OpenFlags::WRITE | OpenFlags::TRUNCATE),
            )
            .await?;
        let result = self.write_contents(&mut file, contents, cancel).await;
        let close = file.close().await.map_err(map_io_error);
        finish_with_cleanup(result, close)
    }

    async fn write_contents(
        &self,
        file: &mut russh_sftp::client::fs::File,
        contents: &[u8],
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        for chunk in contents.chunks(SFTP_CHUNK_BYTES) {
            self.wait(cancel, async {
                file.write_all(chunk).await.map_err(map_io_error)
            })
            .await?;
        }
        self.wait(cancel, async { file.flush().await.map_err(map_io_error) })
            .await
    }
}

fn metadata(attrs: FileAttributes) -> DomainResult<RemoteFileMetadata> {
    let size = match attrs.size {
        Some(size) => size,
        None if attrs.file_type().is_file() => {
            return Err(DomainError::SftpProtocol(
                "remote regular file has no size metadata".into(),
            ));
        }
        None => 0,
    };
    Ok(RemoteFileMetadata {
        size,
        mtime_secs: attrs.mtime.map(u64::from),
        posix_mode: attrs.permissions,
        is_symlink: attrs.is_symlink(),
    })
}

fn guard_size(size: Option<u64>, maximum: Option<u64>) -> DomainResult<()> {
    if let Some(limit_bytes) = maximum
        && let Some(size_bytes) = size
        && size_bytes > limit_bytes
    {
        return Err(DomainError::RemoteFileTooLarge {
            size_bytes,
            limit_bytes,
        });
    }
    Ok(())
}

fn map_sftp_error(error: SftpError) -> DomainError {
    match error {
        SftpError::Timeout => DomainError::Timeout("SFTP request".into()),
        SftpError::Status(status) if status.status_code == StatusCode::NoSuchFile => {
            DomainError::NotFound("remote path".into())
        }
        other => DomainError::SftpProtocol(other.to_string()),
    }
}

fn map_io_error(error: std::io::Error) -> DomainError {
    if error.kind() == std::io::ErrorKind::TimedOut {
        DomainError::Timeout("SFTP file operation".into())
    } else {
        DomainError::SftpProtocol(error.to_string())
    }
}

fn finish_with_cleanup<T>(result: DomainResult<T>, cleanup: DomainResult<()>) -> DomainResult<T> {
    match (result, cleanup) {
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(error)) | (Err(error), Ok(())) => Err(error),
        (Err(error), Err(cleanup_error)) => {
            tracing::warn!(error = %cleanup_error, "SFTP cleanup failed");
            Err(error)
        }
    }
}

impl RemoteFileStore for SftpFileStore {
    fn list_dir<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Vec<RemoteEntry>>> {
        Box::pin(self.list(path, cancel))
    }
    fn lstat<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<RemoteFileMetadata>> {
        Box::pin(async move { metadata(self.attributes(path, cancel).await?) })
    }
    fn stat<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<RemoteFileMetadata>> {
        Box::pin(async move {
            metadata(
                self.request(cancel, self.session.metadata(path.as_str()))
                    .await?,
            )
        })
    }
    fn read_file_bytes<'a>(
        &'a self,
        path: &'a RemotePath,
        max_bytes: Option<u64>,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Vec<u8>>> {
        Box::pin(self.read_bytes(path, max_bytes, cancel))
    }
    fn write_file_atomic<'a>(
        &'a self,
        path: &'a RemotePath,
        contents: &'a [u8],
        posix_mode: Option<u32>,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(self.atomic_write(path, contents, posix_mode, cancel))
    }
    fn write_file_create_new<'a>(
        &'a self,
        path: &'a RemotePath,
        contents: &'a [u8],
        posix_mode: Option<u32>,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(self.atomic_create_new(path, contents, posix_mode, cancel))
    }
    fn write_file_in_place<'a>(
        &'a self,
        path: &'a RemotePath,
        contents: &'a [u8],
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(self.write_in_place(path, contents, cancel))
    }
    fn download_file<'a>(
        &'a self,
        remote: &'a RemotePath,
        local: &'a Path,
        observer: &'a dyn TransferObserver,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<TransferSummary>> {
        Box::pin(self.download(remote, local, observer, cancel))
    }
    fn upload_file<'a>(
        &'a self,
        local: &'a Path,
        remote: &'a RemotePath,
        observer: &'a dyn TransferObserver,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<TransferSummary>> {
        Box::pin(self.upload(local, remote, observer, cancel))
    }
    fn mkdir<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(self.request(cancel, self.session.create_dir(path.as_str())))
    }
    fn rename<'a>(
        &'a self,
        source: &'a RemotePath,
        destination: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(self.request(
            cancel,
            self.session.rename(source.as_str(), destination.as_str()),
        ))
    }
    fn remove_file<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(self.request(cancel, self.session.remove_file(path.as_str())))
    }
    fn remove_dir_recursive<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<TransferSummary>> {
        Box::pin(self.remove_recursive(path, cancel))
    }
}
