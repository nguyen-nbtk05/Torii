//! Coordination for opening remote files and verified save-back over SFTP.

use domain::model::{RemoteFileMetadata, RemotePath};
use domain::traits::{CancellationSignal, RemoteFileStore};
use domain::{DomainError, DomainResult};
use sha2::{Digest, Sha256};

use crate::buffer::{TextBuffer, validate_file_size};
use crate::highlight::detect_language;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ConflictPolicy {
    #[default]
    Check,
    ForceOverwrite,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WriteMode {
    #[default]
    AtomicDefault,
    InPlaceConfirmed,
}

/// The verified content and relevant metadata most recently loaded from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBaseline {
    pub mtime_secs: Option<u64>,
    pub size: u64,
    pub sha256: String,
    pub posix_mode: Option<u32>,
    pub is_symlink: bool,
}

#[derive(Debug, Clone)]
pub struct RemoteDocumentSession {
    path: RemotePath,
    buffer: TextBuffer,
    baseline: RemoteBaseline,
    language: &'static str,
    max_bytes: Option<u64>,
}

fn digest(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    encoded
}

struct CurrentMetadata {
    link: RemoteFileMetadata,
    target: RemoteFileMetadata,
}

impl CurrentMetadata {
    async fn inspect(
        store: &dyn RemoteFileStore,
        path: &RemotePath,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<Self> {
        cancel.check()?;
        let link = store.lstat(path, cancel).await?;
        let target = store.stat(path, cancel).await?;
        Ok(Self { link, target })
    }

    fn baseline(&self, bytes: &[u8]) -> RemoteBaseline {
        RemoteBaseline {
            mtime_secs: self.target.mtime_secs,
            size: bytes.len() as u64,
            sha256: digest(bytes),
            posix_mode: self.target.posix_mode,
            is_symlink: self.link.is_symlink,
        }
    }

    async fn read(
        &self,
        store: &dyn RemoteFileStore,
        path: &RemotePath,
        max_bytes: Option<u64>,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<Vec<u8>> {
        validate_file_size(self.target.size, max_bytes)?;
        let bytes = store.read_file_bytes(path, max_bytes, cancel).await?;
        // A growing file or faulty implementation cannot bypass the editor guard.
        validate_file_size(bytes.len() as u64, max_bytes)?;
        cancel.check()?;
        Ok(bytes)
    }
}

fn ensure_same_content(expected_sha256: &str, actual_sha256: &str) -> DomainResult<()> {
    if expected_sha256 == actual_sha256 {
        return Ok(());
    }
    Err(DomainError::RemoteConflict {
        expected_sha256: expected_sha256.into(),
        actual_sha256: actual_sha256.into(),
    })
}

impl RemoteDocumentSession {
    /// Open a text document with the caller's chosen size ceiling. Use
    /// `Some(DEFAULT_MAX_OPEN_BYTES)` for normal opens, or `None` after override.
    pub async fn open(
        store: &dyn RemoteFileStore,
        path: RemotePath,
        max_bytes: Option<u64>,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<Self> {
        let metadata = CurrentMetadata::inspect(store, &path, cancel).await?;
        let bytes = metadata.read(store, &path, max_bytes, cancel).await?;
        let baseline = metadata.baseline(&bytes);
        let buffer = TextBuffer::from_bytes(&bytes, max_bytes)?;
        let language = detect_language(&path, buffer.text());
        Ok(Self {
            path,
            buffer,
            baseline,
            language,
            max_bytes,
        })
    }

    pub fn path(&self) -> &RemotePath {
        &self.path
    }

    pub fn buffer(&self) -> &TextBuffer {
        &self.buffer
    }

    pub fn buffer_mut(&mut self) -> &mut TextBuffer {
        &mut self.buffer
    }

    pub fn language(&self) -> &'static str {
        self.language
    }

    pub fn baseline(&self) -> &RemoteBaseline {
        &self.baseline
    }

    fn read_limit_for(&self, size: u64) -> Option<u64> {
        // Local edits may intentionally grow an already opened document beyond
        // the soft opening limit. Verification must still accept that size.
        self.max_bytes.map(|limit| limit.max(size))
    }

    /// Write and verify content. Local changes remain dirty if any remote step fails.
    pub async fn save(
        &mut self,
        store: &dyn RemoteFileStore,
        text: &str,
        conflict_policy: ConflictPolicy,
        write_mode: WriteMode,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        self.buffer.set_text(text)?;
        let current = match CurrentMetadata::inspect(store, &self.path, cancel).await {
            Ok(metadata) => Some(metadata),
            Err(DomainError::NotFound(_)) if conflict_policy == ConflictPolicy::ForceOverwrite => {
                None
            }
            Err(error) => return Err(error),
        };

        if conflict_policy == ConflictPolicy::Check
            && let Some(metadata) = &current
        {
            // SFTP timestamps have one-second granularity. Even matching size
            // and timestamp cannot establish equality, so check the actual bytes.
            let bytes = match metadata
                .read(
                    store,
                    &self.path,
                    self.read_limit_for(self.baseline.size),
                    cancel,
                )
                .await
            {
                Ok(bytes) => bytes,
                Err(DomainError::RemoteFileTooLarge { size_bytes, .. }) => {
                    return Err(DomainError::RemoteConflict {
                        expected_sha256: self.baseline.sha256.clone(),
                        actual_sha256: format!("size-{size_bytes}-exceeds-limit"),
                    });
                }
                Err(error) => return Err(error),
            };
            ensure_same_content(&self.baseline.sha256, &digest(&bytes))?;
        }

        let is_symlink = self.baseline.is_symlink
            || current
                .as_ref()
                .is_some_and(|metadata| metadata.link.is_symlink);
        if is_symlink && write_mode == WriteMode::AtomicDefault {
            return Err(DomainError::AtomicWriteUnavailable {
                reason: "the remote document is a symbolic link".into(),
            });
        }

        // Keep the current target permissions if another process has changed
        // its mode since opening. Save-as or force-recreate can use the baseline.
        let posix_mode = current
            .as_ref()
            .and_then(|metadata| metadata.target.posix_mode)
            .or(self.baseline.posix_mode);
        let bytes = self.buffer.to_bytes();
        cancel.check()?;
        match write_mode {
            WriteMode::AtomicDefault => {
                store
                    .write_file_atomic(&self.path, &bytes, posix_mode, cancel)
                    .await?
            }
            WriteMode::InPlaceConfirmed => {
                store
                    .write_file_in_place(&self.path, &bytes, cancel)
                    .await?
            }
        }
        let baseline = self.verify_save(store, &self.path, &bytes, cancel).await?;
        self.baseline = baseline;
        self.buffer.mark_saved();
        Ok(())
    }

    async fn verify_save(
        &self,
        store: &dyn RemoteFileStore,
        path: &RemotePath,
        expected: &[u8],
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<RemoteBaseline> {
        let metadata = CurrentMetadata::inspect(store, path, cancel).await?;
        let actual = metadata
            .read(
                store,
                path,
                self.read_limit_for(expected.len() as u64),
                cancel,
            )
            .await?;
        let baseline = metadata.baseline(&actual);
        ensure_same_content(&digest(expected), &baseline.sha256)?;
        Ok(baseline)
    }

    /// Replace in-memory content and snapshot only after a complete successful read.
    pub async fn reload(
        &mut self,
        store: &dyn RemoteFileStore,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        let mut reloaded = Self::open(store, self.path.clone(), self.max_bytes, cancel).await?;
        reloaded
            .buffer
            .continue_generation_after(self.buffer.generation());
        *self = reloaded;
        Ok(())
    }

    /// Save to a new remote path and switch the session only after verification.
    /// Existing destinations require their own explicit conflict/overwrite flow.
    pub async fn save_as(
        &mut self,
        store: &dyn RemoteFileStore,
        new_path: RemotePath,
        text: &str,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        self.buffer.set_text(text)?;
        cancel.check()?;
        match store.lstat(&new_path, cancel).await {
            Ok(_) => {
                return Err(DomainError::Conflict(format!(
                    "remote destination '{}' already exists",
                    new_path
                )));
            }
            Err(DomainError::NotFound(_)) => {}
            Err(error) => return Err(error),
        }
        let bytes = self.buffer.to_bytes();
        store
            .write_file_create_new(&new_path, &bytes, self.baseline.posix_mode, cancel)
            .await?;
        let baseline = self.verify_save(store, &new_path, &bytes, cancel).await?;
        self.language = detect_language(&new_path, self.buffer.text());
        self.path = new_path;
        self.baseline = baseline;
        self.buffer.mark_saved();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
