//! Independent end-to-end encrypted (E2EE) multi-device synchronization.

pub mod backends;
pub mod crypto;
pub mod engine;
pub mod merge;

pub use backends::{GitBackend, GitBackendConfig, S3Backend, S3BackendConfig, WebDavBackend};
pub use crypto::{
    EncryptedSentinelCanary, SYNC_OBJECTS_PREFIX, SyncKdfMetadata, SyncObjectPathKind,
    SyncVaultKey, VAULT_META_KEY, VaultMetadata, derive_vault_key, entity_object_key,
    init_vault_metadata, open_sync_record, open_sync_tombstone, open_vault_metadata,
    parse_object_key, seal_sync_record, seal_sync_tombstone, tombstone_object_key,
};
pub use engine::{ApplySyncPlan, SyncEngine};
pub use merge::{
    EntityKey, MergeOutcome, RemoteDeleteCategory, RemotePutAction, merge_snapshots,
    rebootstrap_snapshot, reconcile_remote_desktop_for_local_apply,
};

use domain::traits::{BoxFuture, CancellationSignal};
use tokio_util::sync::CancellationToken;

/// Adapts a Tokio [`CancellationToken`] to the domain [`CancellationSignal`] trait.
#[derive(Clone)]
pub struct SyncCancellation(pub CancellationToken);

impl CancellationSignal for SyncCancellation {
    fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }

    fn cancelled(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.0.cancelled())
    }
}
