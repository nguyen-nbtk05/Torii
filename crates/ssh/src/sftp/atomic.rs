//! Sibling temporary files and explicitly verified atomic remote replacement.

use domain::model::{RemotePath, TransferId};
use domain::traits::CancellationSignal;
use domain::{DomainError, DomainResult};
use russh_sftp::client::{error::Error as SftpError, fs::File};
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};

use super::{SftpFileStore, finish_with_cleanup, map_io_error, map_sftp_error};

impl SftpFileStore {
    pub(super) async fn create_remote_temp(
        &self,
        destination: &RemotePath,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<(RemotePath, File)> {
        let parent = destination.parent().ok_or_else(|| {
            DomainError::Validation("remote destination must have a file name".into())
        })?;
        let temporary = parent.join(&format!(".torii-tmp-{}", TransferId::generate()))?;
        cancel.check()?;
        // Wait for an exclusive create to settle. Cancelling the request itself could leave an
        // untracked remote temporary file if the server had already created it.
        let opened = self
            .session
            .open_with_flags_and_attributes(
                temporary.as_str(),
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                FileAttributes {
                    permissions: Some(0o600),
                    ..FileAttributes::default()
                },
            )
            .await
            .map_err(|error| match error {
                // Only PermissionDenied implies the parent directory forbids temp-file creation;
                // StatusCode::Failure covers ENOSPC/EDQUOT, where in-place truncate would zero the file.
                SftpError::Status(status) if status.status_code == StatusCode::PermissionDenied => {
                    DomainError::AtomicWriteUnavailable {
                        reason: "remote directory denied creation of a sibling temporary file"
                            .into(),
                    }
                }
                other => map_sftp_error(other),
            });
        let file = match opened {
            Ok(file) => file,
            Err(error @ DomainError::Timeout(_)) => {
                return self.cleanup_remote_temp(&temporary, Err(error)).await;
            }
            Err(error) => return Err(error),
        };
        if let Err(error) = cancel.check() {
            let result = finish_with_cleanup(Err(error), file.close().await.map_err(map_io_error));
            return self.cleanup_remote_temp(&temporary, result).await;
        }
        Ok((temporary, file))
    }

    pub(super) async fn commit_remote_temp(
        &self,
        temporary: &RemotePath,
        destination: &RemotePath,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        let existing = match self.attributes(destination, cancel).await {
            Ok(attrs) => Some(attrs),
            Err(DomainError::NotFound(_)) => None,
            Err(error) => return Err(error),
        };
        cancel.check()?;
        if let Some(attrs) = existing {
            if attrs.is_symlink() || !attrs.file_type().is_file() {
                return Err(DomainError::AtomicWriteUnavailable {
                    reason: "destination is a symbolic link or non-regular file".into(),
                });
            }
            // A cancellation arriving after commit dispatch cannot roll back a successful rename.
            if !self
                .session
                .posix_rename(temporary.as_str(), destination.as_str())
                .await
                .map_err(map_sftp_error)?
            {
                return Err(DomainError::AtomicWriteUnavailable {
                    reason: "server lacks posix-rename@openssh.com".into(),
                });
            }
        } else {
            self.session
                .rename(temporary.as_str(), destination.as_str())
                .await
                .map_err(map_sftp_error)?;
        }
        Ok(())
    }

    pub(super) async fn cleanup_remote_temp<T>(
        &self,
        temporary: &RemotePath,
        result: DomainResult<T>,
    ) -> DomainResult<T> {
        if result.is_ok() {
            return result;
        }
        let cleanup = self
            .session
            .remove_file(temporary.as_str())
            .await
            .map_err(map_sftp_error);
        let cleanup = match cleanup {
            Err(DomainError::NotFound(_)) => Ok(()),
            other => other,
        };
        finish_with_cleanup(result, cleanup)
    }

    pub(super) async fn atomic_write(
        &self,
        path: &RemotePath,
        contents: &[u8],
        posix_mode: Option<u32>,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        match self.attributes(path, cancel).await {
            Ok(attrs) if !attrs.file_type().is_file() => {
                return Err(DomainError::AtomicWriteUnavailable {
                    reason: "destination is a symbolic link or non-regular file".into(),
                });
            }
            Ok(_) | Err(DomainError::NotFound(_)) => {}
            Err(error) => return Err(error),
        }
        let (temporary, mut file) = self.create_remote_temp(path, cancel).await?;
        let result = self.write_contents(&mut file, contents, cancel).await;
        let close = file.close().await.map_err(map_io_error);
        let result = async {
            finish_with_cleanup(result, close)?;
            if let Some(permissions) = posix_mode {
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
            self.commit_remote_temp(&temporary, path, cancel).await
        }
        .await;
        self.cleanup_remote_temp(&temporary, result).await
    }

    pub(super) async fn atomic_create_new(
        &self,
        path: &RemotePath,
        contents: &[u8],
        posix_mode: Option<u32>,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        match self.attributes(path, cancel).await {
            Ok(_) => {
                return Err(DomainError::Conflict(format!(
                    "remote destination '{path}' already exists"
                )));
            }
            Err(DomainError::NotFound(_)) => {}
            Err(error) => return Err(error),
        }
        let (temporary, mut file) = self.create_remote_temp(path, cancel).await?;
        let result = self.write_contents(&mut file, contents, cancel).await;
        let close = file.close().await.map_err(map_io_error);
        let result = async {
            finish_with_cleanup(result, close)?;
            if let Some(permissions) = posix_mode {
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
            cancel.check()?;
            // Standard SSH_FXP_RENAME never overwrites an existing file on OpenSSH sftp-server.
            // If rename fails and the destination now exists, surface a conflict without clobbering it.
            match self
                .session
                .rename(temporary.as_str(), path.as_str())
                .await
                .map_err(map_sftp_error)
            {
                Ok(()) => Ok(()),
                Err(error) => match self.attributes(path, cancel).await {
                    Ok(_) => Err(DomainError::Conflict(format!(
                        "remote destination '{path}' already exists"
                    ))),
                    Err(_) => Err(error),
                },
            }
        }
        .await;
        self.cleanup_remote_temp(&temporary, result).await
    }
}
