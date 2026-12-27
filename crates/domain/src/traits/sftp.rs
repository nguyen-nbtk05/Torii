//! Runtime-independent remote file operations shared by SSH and the editor.

use std::path::Path;

use crate::model::{
    RemoteEntry, RemoteFileMetadata, RemotePath, TransferId, TransferProgress, TransferSummary,
};
use crate::traits::BoxFuture;
use crate::{DomainError, DomainResult};

/// Adapter for an explicit cancellation handle owned by the caller's runtime.
pub trait CancellationSignal: Send + Sync {
    fn is_cancelled(&self) -> bool;
    fn cancelled(&self) -> BoxFuture<'_, ()>;

    fn check(&self) -> DomainResult<()> {
        if self.is_cancelled() {
            return Err(DomainError::Cancelled);
        }
        Ok(())
    }
}

/// Receives monotonic transfer progress and can suspend further chunk dispatch.
pub trait TransferObserver: Send + Sync {
    /// Stable identifier allocated when the job enters the transfer queue.
    fn transfer_id(&self) -> TransferId;
    fn progress(&self, update: TransferProgress);
    /// Returns when more chunks may be dispatched, or when the transfer is cancelled.
    fn wait_ready<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>>;
}

/// Borrowed remote file operations; invocation never owns the SSH transport.
pub trait RemoteFileStore: Send + Sync {
    fn list_dir<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Vec<RemoteEntry>>>;
    fn lstat<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<RemoteFileMetadata>>;
    fn stat<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<RemoteFileMetadata>>;
    fn read_file_bytes<'a>(
        &'a self,
        path: &'a RemotePath,
        max_bytes: Option<u64>,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Vec<u8>>>;
    fn write_file_atomic<'a>(
        &'a self,
        path: &'a RemotePath,
        contents: &'a [u8],
        posix_mode: Option<u32>,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>>;
    fn write_file_create_new<'a>(
        &'a self,
        path: &'a RemotePath,
        contents: &'a [u8],
        posix_mode: Option<u32>,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>>;
    fn write_file_in_place<'a>(
        &'a self,
        path: &'a RemotePath,
        contents: &'a [u8],
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>>;
    fn download_file<'a>(
        &'a self,
        remote: &'a RemotePath,
        local: &'a Path,
        observer: &'a dyn TransferObserver,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<TransferSummary>>;
    fn upload_file<'a>(
        &'a self,
        local: &'a Path,
        remote: &'a RemotePath,
        observer: &'a dyn TransferObserver,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<TransferSummary>>;
    fn mkdir<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>>;
    fn rename<'a>(
        &'a self,
        source: &'a RemotePath,
        destination: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>>;
    fn remove_file<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>>;
    fn remove_dir_recursive<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<TransferSummary>>;
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::traits::{PortForwardRepository, SnippetRepository};

    #[test]
    fn shared_traits_are_object_safe() {
        fn assert_send_sync<T: ?Sized + Send + Sync>() {}
        assert_send_sync::<Arc<dyn RemoteFileStore>>();
        assert_send_sync::<Arc<dyn SnippetRepository>>();
        assert_send_sync::<Arc<dyn PortForwardRepository>>();
        assert_send_sync::<Arc<dyn CancellationSignal>>();
        assert_send_sync::<Arc<dyn TransferObserver>>();
    }
}
