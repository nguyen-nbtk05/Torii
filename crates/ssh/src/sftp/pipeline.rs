//! Buffered local I/O and bounded SFTP pipelining.

use std::path::{Path, PathBuf};

use domain::model::{RemotePath, TransferDirection, TransferId, TransferProgress, TransferSummary};
use domain::traits::{CancellationSignal, TransferObserver};
use domain::{DomainError, DomainResult};
use russh_sftp::protocol::FileAttributes;
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{SFTP_CHUNK_BYTES, SftpFileStore, finish_with_cleanup, map_io_error, path_guard};

pub(super) struct TransferContext<'a> {
    observer: &'a dyn TransferObserver,
    direction: TransferDirection,
    total_bytes: Option<u64>,
    pub(super) summary: TransferSummary,
}

impl<'a> TransferContext<'a> {
    pub(super) fn new(
        observer: &'a dyn TransferObserver,
        direction: TransferDirection,
        total_bytes: Option<u64>,
    ) -> Self {
        let context = Self {
            observer,
            direction,
            total_bytes,
            summary: TransferSummary::default(),
        };
        context.emit();
        context
    }

    pub(super) async fn ready(
        &self,
        store: &SftpFileStore,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        store.wait(cancel, self.observer.wait_ready(cancel)).await
    }

    fn add_bytes(&mut self, count: usize) {
        self.summary.bytes_transferred += count as u64;
        self.emit();
    }

    fn finish_file(&mut self) {
        self.summary.files_completed += 1;
        self.emit();
    }

    pub(super) fn skip_symlink(&mut self) {
        self.summary.symlinks_skipped += 1;
        self.emit();
    }

    fn emit(&self) {
        self.observer.progress(TransferProgress {
            id: self.observer.transfer_id(),
            direction: self.direction,
            bytes_transferred: self.summary.bytes_transferred,
            total_bytes: self.total_bytes,
            files_completed: self.summary.files_completed,
            symlinks_skipped: self.summary.symlinks_skipped,
        });
    }
}

pub(super) fn local_io(error: std::io::Error) -> DomainError {
    DomainError::Storage(format!("local file transfer: {error}"))
}

pub(super) async fn guarded_local_path(root: &Path, relative: &Path) -> DomainResult<PathBuf> {
    let root = root.to_path_buf();
    let relative = relative.to_path_buf();
    tokio::task::spawn_blocking(move || path_guard::resolve_local_destination(&root, &relative))
        .await
        .map_err(|error| DomainError::Storage(format!("local path validation task: {error}")))?
}

pub(super) fn target_parent_and_name(path: &Path) -> DomainResult<(&Path, &Path)> {
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| DomainError::Validation("local destination must have a file name".into()))?;
    Ok((parent, Path::new(name)))
}

async fn cleanup_local_temp<T>(path: &Path, result: DomainResult<T>) -> DomainResult<T> {
    if result.is_ok() {
        return result;
    }
    let cleanup = match fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(local_io(error)),
    };
    finish_with_cleanup(result, cleanup)
}

impl SftpFileStore {
    pub(super) async fn download(
        &self,
        remote: &RemotePath,
        local: &Path,
        observer: &dyn TransferObserver,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<TransferSummary> {
        let attrs = self
            .request(cancel, self.session.metadata(remote.as_str()))
            .await?;
        let mut context = TransferContext::new(observer, TransferDirection::Download, attrs.size);
        self.download_into(remote, local, &mut context, cancel)
            .await?;
        Ok(context.summary)
    }

    pub(super) async fn download_into(
        &self,
        remote: &RemotePath,
        local: &Path,
        context: &mut TransferContext<'_>,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        context.ready(self, cancel).await?;
        let (root, relative) = target_parent_and_name(local)?;
        let destination = guarded_local_path(root, relative).await?;
        let parent = destination.parent().ok_or_else(|| {
            DomainError::Validation("local destination has no parent directory".into())
        })?;
        let temporary = parent.join(format!(".torii-tmp-{}", TransferId::generate()));
        let mut source = self
            .request(cancel, self.session.open(remote.as_str()))
            .await?;
        let mut created = false;
        let outcome = async {
            let attrs = self.request(cancel, source.metadata()).await?;
            if !attrs.file_type().is_file() {
                return Err(DomainError::Validation(
                    "remote download source must be a regular file".into(),
                ));
            }
            cancel.check()?;
            let checked_before_open = guarded_local_path(root, relative).await?;
            if checked_before_open != destination {
                return Err(DomainError::PathTraversalRejected(
                    local.display().to_string(),
                ));
            }
            #[cfg(unix)]
            let existing_mode = match fs::symlink_metadata(&destination).await {
                Ok(meta) if meta.file_type().is_file() => {
                    use std::os::unix::fs::PermissionsExt;
                    Some(meta.permissions().mode() & 0o7777)
                }
                Ok(_) => None,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(local_io(error)),
            };
            let mut open_options = fs::OpenOptions::new();
            open_options.write(true).create_new(true);
            #[cfg(unix)]
            {
                open_options.mode(0o600);
            }
            let mut target = open_options.open(&temporary).await.map_err(local_io)?;
            created = true;
            let mut chunk = vec![0; SFTP_CHUNK_BYTES];
            let mut copied = 0_u64;
            loop {
                context.ready(self, cancel).await?;
                let count = self
                    .wait(cancel, async {
                        source.read(&mut chunk).await.map_err(map_io_error)
                    })
                    .await?;
                if count == 0 {
                    break;
                }
                target.write_all(&chunk[..count]).await.map_err(local_io)?;
                copied += count as u64;
                context.add_bytes(count);
            }
            if attrs.size.is_some_and(|size| size != copied) {
                return Err(DomainError::SftpProtocol(
                    "remote file size changed during download".into(),
                ));
            }
            target.flush().await.map_err(local_io)?;
            target.sync_all().await.map_err(local_io)?;
            #[cfg(unix)]
            if let Some(mode) = existing_mode {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&temporary, std::fs::Permissions::from_mode(mode))
                    .await
                    .map_err(local_io)?;
            }
            Ok(())
        }
        .await;
        let close = source.close().await.map_err(map_io_error);
        let outcome = async {
            finish_with_cleanup(outcome, close)?;
            cancel.check()?;
            let revalidated = guarded_local_path(root, relative).await?;
            if revalidated != destination {
                return Err(DomainError::PathTraversalRejected(
                    local.display().to_string(),
                ));
            }
            cancel.check()?;
            fs::rename(&temporary, &destination).await.map_err(local_io)
        }
        .await;
        if created {
            cleanup_local_temp(&temporary, outcome).await?;
        } else {
            outcome?;
        }
        context.finish_file();
        Ok(())
    }

    pub(super) async fn upload(
        &self,
        local: &Path,
        remote: &RemotePath,
        observer: &dyn TransferObserver,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<TransferSummary> {
        let attrs = fs::symlink_metadata(local).await.map_err(local_io)?;
        let mut context =
            TransferContext::new(observer, TransferDirection::Upload, Some(attrs.len()));
        self.upload_into(local, remote, &mut context, cancel)
            .await?;
        Ok(context.summary)
    }

    pub(super) async fn upload_into(
        &self,
        local: &Path,
        remote: &RemotePath,
        context: &mut TransferContext<'_>,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        context.ready(self, cancel).await?;
        let attrs = fs::symlink_metadata(local).await.map_err(local_io)?;
        if !attrs.is_file() || attrs.file_type().is_symlink() {
            return Err(DomainError::Validation(
                "local upload source must be a regular file".into(),
            ));
        }
        let mut source = fs::File::open(local).await.map_err(local_io)?;
        let mode = match self.attributes(remote, cancel).await {
            Ok(attrs) if attrs.file_type().is_file() => attrs.permissions,
            Ok(_) => {
                return Err(DomainError::AtomicWriteUnavailable {
                    reason: "destination is a symbolic link or non-regular file".into(),
                });
            }
            Err(DomainError::NotFound(_)) => None,
            Err(error) => return Err(error),
        };
        let (temporary, mut target) = self.create_remote_temp(remote, cancel).await?;
        let outcome = async {
            let mut chunk = vec![0; SFTP_CHUNK_BYTES];
            let mut copied = 0_u64;
            loop {
                context.ready(self, cancel).await?;
                let count = source.read(&mut chunk).await.map_err(local_io)?;
                if count == 0 {
                    break;
                }
                self.wait(cancel, async {
                    target
                        .write_all(&chunk[..count])
                        .await
                        .map_err(map_io_error)
                })
                .await?;
                copied += count as u64;
                context.add_bytes(count);
            }
            if attrs.len() != copied {
                return Err(DomainError::Storage(
                    "local file size changed during upload".into(),
                ));
            }
            self.wait(cancel, async { target.flush().await.map_err(map_io_error) })
                .await
        }
        .await;
        let close = target.close().await.map_err(map_io_error);
        let outcome = async {
            finish_with_cleanup(outcome, close)?;
            if let Some(permissions) = mode {
                self.request(
                    cancel,
                    self.session.set_metadata(
                        temporary.as_str(),
                        FileAttributes {
                            permissions: Some(permissions & 0o7777),
                            ..FileAttributes::default()
                        },
                    ),
                )
                .await?;
            }
            self.commit_remote_temp(&temporary, remote, cancel).await
        }
        .await;
        self.cleanup_remote_temp(&temporary, outcome).await?;
        context.finish_file();
        Ok(())
    }
}
