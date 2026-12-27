//! Depth-bounded traversal of remote and local files without following symlinks.

use std::path::{Path, PathBuf};

use domain::model::{RemotePath, TransferDirection, TransferSummary};
use domain::traits::{CancellationSignal, TransferObserver};
use domain::{DomainError, DomainResult};
use russh_sftp::protocol::FileType;
use tokio::fs;

use super::SftpFileStore;
use super::pipeline::{TransferContext, guarded_local_path, local_io, target_parent_and_name};

const MAX_RECURSIVE_DEPTH: usize = 64;

fn check_depth(depth: usize) -> DomainResult<()> {
    if depth > MAX_RECURSIVE_DEPTH {
        return Err(DomainError::Validation(format!(
            "directory depth exceeds {MAX_RECURSIVE_DEPTH}"
        )));
    }
    Ok(())
}

async fn create_local_directory(path: &Path) -> DomainResult<()> {
    match fs::create_dir(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let attrs = fs::symlink_metadata(path).await.map_err(local_io)?;
            if !attrs.is_dir() || attrs.file_type().is_symlink() {
                return Err(DomainError::PathTraversalRejected(
                    path.display().to_string(),
                ));
            }
            Ok(())
        }
        Err(error) => Err(local_io(error)),
    }
}

impl SftpFileStore {
    /// Downloads a directory tree to the explicitly selected local destination.
    /// The destination's parent already exists, and symlinks in the tree are skipped.
    pub async fn download_recursive(
        &self,
        remote: &RemotePath,
        local: &Path,
        observer: &dyn TransferObserver,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<TransferSummary> {
        let (root, relative) = target_parent_and_name(local)?;
        let mut context = TransferContext::new(observer, TransferDirection::Download, None);
        let mut pending = vec![(remote.clone(), relative.to_path_buf(), 0)];
        while let Some((remote_path, relative_path, depth)) = pending.pop() {
            check_depth(depth)?;
            context.ready(self, cancel).await?;
            let attrs = self.attributes(&remote_path, cancel).await?;
            if attrs.is_symlink() {
                context.skip_symlink();
                continue;
            }
            let destination = guarded_local_path(root, &relative_path).await?;
            match attrs.file_type() {
                FileType::Dir => {
                    // Validate all untrusted child names against local filename rules before
                    // creating this destination directory or running lstat.
                    let entries = self.list_entries(&remote_path, cancel, true).await?;
                    create_local_directory(&destination).await?;
                    guarded_local_path(root, &relative_path).await?;
                    for entry in entries.into_iter().rev() {
                        pending.push((entry.path, relative_path.join(entry.name), depth + 1));
                    }
                }
                FileType::File => {
                    self.download_into(&remote_path, &destination, &mut context, cancel)
                        .await?
                }
                FileType::Symlink => context.skip_symlink(),
                FileType::Other => {
                    return Err(DomainError::Validation(format!(
                        "unsupported remote file type: {remote_path}"
                    )));
                }
            }
        }
        Ok(context.summary)
    }

    /// Uploads a local file or directory tree, skipping local symbolic links.
    pub async fn upload_recursive(
        &self,
        local: &Path,
        remote: &RemotePath,
        observer: &dyn TransferObserver,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<TransferSummary> {
        let mut context = TransferContext::new(observer, TransferDirection::Upload, None);
        let mut pending = vec![(local.to_path_buf(), remote.clone(), 0)];
        while let Some((local_path, remote_path, depth)) = pending.pop() {
            check_depth(depth)?;
            context.ready(self, cancel).await?;
            let attrs = fs::symlink_metadata(&local_path).await.map_err(local_io)?;
            if attrs.file_type().is_symlink() {
                context.skip_symlink();
                continue;
            }
            if attrs.is_file() {
                self.upload_into(&local_path, &remote_path, &mut context, cancel)
                    .await?;
                continue;
            }
            if !attrs.is_dir() {
                return Err(DomainError::Validation(format!(
                    "unsupported local file type: {}",
                    local_path.display()
                )));
            }
            let mut children = fs::read_dir(&local_path).await.map_err(local_io)?;
            let mut entries: Vec<(PathBuf, RemotePath, usize)> = Vec::new();
            while let Some(child) = children.next_entry().await.map_err(local_io)? {
                cancel.check()?;
                let name = child.file_name().into_string().map_err(|_| {
                    DomainError::PathTraversalRejected("non-UTF-8 local entry".into())
                })?;
                entries.push((child.path(), remote_path.join(&name)?, depth + 1));
            }
            match self.attributes(&remote_path, cancel).await {
                Ok(attrs) if attrs.is_dir() => {}
                Ok(_) => return Err(DomainError::PathTraversalRejected(remote_path.to_string())),
                Err(DomainError::NotFound(_)) => {
                    self.request(cancel, self.session.create_dir(remote_path.as_str()))
                        .await?
                }
                Err(error) => return Err(error),
            }
            pending.extend(entries.into_iter().rev());
        }
        Ok(context.summary)
    }

    pub(super) async fn remove_recursive(
        &self,
        remote: &RemotePath,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<TransferSummary> {
        if remote.file_name().is_none() {
            return Err(DomainError::Validation(
                "refusing to recursively delete the remote root or current directory".into(),
            ));
        }
        enum Visit {
            Enter(RemotePath, usize),
            Leave(RemotePath),
        }
        let mut pending = vec![Visit::Enter(remote.clone(), 0)];
        let mut summary = TransferSummary::default();
        while let Some(visit) = pending.pop() {
            cancel.check()?;
            match visit {
                Visit::Enter(path, depth) => {
                    check_depth(depth)?;
                    let attrs = self.attributes(&path, cancel).await?;
                    if attrs.is_dir() {
                        let children = self.list(&path, cancel).await?;
                        pending.push(Visit::Leave(path));
                        for child in children.into_iter().rev() {
                            pending.push(Visit::Enter(child.path, depth + 1));
                        }
                    } else {
                        self.request(cancel, self.session.remove_file(path.as_str()))
                            .await?;
                        summary.files_completed += 1;
                    }
                }
                Visit::Leave(path) => {
                    let attrs = self.attributes(&path, cancel).await?;
                    if attrs.is_dir() {
                        self.request(cancel, self.session.remove_dir(path.as_str()))
                            .await?;
                    } else {
                        self.request(cancel, self.session.remove_file(path.as_str()))
                            .await?;
                    }
                    summary.files_completed += 1;
                }
            }
        }
        Ok(summary)
    }
}
