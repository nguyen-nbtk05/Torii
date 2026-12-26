//! Secret store abstraction implemented by OS keyring and in-memory session caches.

use core::future::Future;
use core::pin::Pin;

use crate::error::DomainResult;
use crate::model::ids::SecretKeyRef;
pub use crate::model::ids::SecretKind;
use crate::secret::SecretString;

/// Object-safe boxed future used by cross-crate async traits without pulling in Tokio.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Asynchronous interface for reading and writing credential secrets.
pub trait SecretStore: Send + Sync {
    /// Load a secret by its structured `<secret_kind>:<uuid>` reference.
    fn get<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<SecretString>>;

    /// Persist or cache a secret under the supplied structured reference.
    fn set<'a>(
        &'a self,
        reference: &'a SecretKeyRef,
        value: SecretString,
    ) -> BoxFuture<'a, DomainResult<()>>;

    /// Delete the secret stored under the supplied structured reference.
    fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>>;

    /// Return `true` when secrets survive process restart (e.g., OS keyring).
    fn is_persistent(&self) -> bool;
}
