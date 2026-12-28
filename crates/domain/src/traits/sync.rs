//! Backend-agnostic encrypted object operations with explicit cancellation.

use crate::DomainResult;
use crate::model::{PutPrecondition, SyncObject, SyncObjectMeta};
use crate::traits::{BoxFuture, CancellationSignal};

/// Stores only encrypted entity objects and the public vault envelope.
pub trait SyncBackend: Send + Sync {
    /// Start a fresh attempt, discarding staged work from abandoned attempts.
    fn begin_batch<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move { cancel.check() })
    }

    /// Release staged attempt state after failure or cancellation, even with a cancelled signal.
    fn abort_batch(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn test_connection<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>>;

    fn list_objects<'a>(
        &'a self,
        prefix: &'a str,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Vec<SyncObjectMeta>>>;

    fn get_object<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Option<SyncObject>>>;

    fn put_object<'a>(
        &'a self,
        key: &'a str,
        contents: &'a [u8],
        precondition: PutPrecondition,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<SyncObjectMeta>>;

    /// Conditional deletion protects against pruning an object changed by a concurrent writer.
    fn delete_object<'a>(
        &'a self,
        key: &'a str,
        etag: &'a str,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>>;

    /// Publish a staged batch on backends that require a commit, such as Git.
    fn commit_batch<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>>;
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::traits::{RemoteDesktopRepository, SyncStateRepository, SyncTombstoneRepository};

    #[test]
    fn sync_traits_are_object_safe() {
        fn assert_send_sync<T: ?Sized + Send + Sync>() {}
        assert_send_sync::<Arc<dyn SyncBackend>>();
        assert_send_sync::<Arc<dyn RemoteDesktopRepository>>();
        assert_send_sync::<Arc<dyn SyncStateRepository>>();
        assert_send_sync::<Arc<dyn SyncTombstoneRepository>>();
    }
}
