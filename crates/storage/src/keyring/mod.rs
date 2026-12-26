//! OS keyring persistence and ephemeral zeroized in-memory session secret cache.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use domain::model::SecretKeyRef;
use domain::traits::{BoxFuture, SecretStore};
use domain::{DomainError, DomainResult, SecretString};
use keyring::{Entry, Error as KeyringError};

/// Service namespace used for all Torii OS keyring entries.
pub const KEYRING_SERVICE_NAME: &str = "torii";

/// Persistent secret store backed by the native OS credential manager
/// (Windows Credential Manager, Linux Secret Service via pure-Rust `zbus`, macOS Keychain).
#[derive(Debug, Default, Clone)]
pub struct OsKeyringSecretStore;

impl OsKeyringSecretStore {
    /// Construct a handle to the platform OS keyring store.
    pub fn new() -> Self {
        Self
    }

    /// Return whether the platform credential store initialized successfully.
    pub fn is_available() -> bool {
        Entry::store_status().is_ok()
    }
}

fn map_keyring_error(error: KeyringError) -> DomainError {
    match error {
        KeyringError::NoEntry => DomainError::SecretNotFound,
        KeyringError::NoDefaultStore
        | KeyringError::NoStorageAccess(_)
        | KeyringError::PlatformFailure(_)
        | KeyringError::NotSupportedByStore(_) => DomainError::KeyringUnavailable,
        KeyringError::BadEncoding(_) | KeyringError::BadDataFormat(_, _) => {
            DomainError::Storage("stored keyring secret has invalid encoding".into())
        }
        KeyringError::BadStoreFormat(reason) => {
            DomainError::Storage(format!("keyring store format error: {reason}"))
        }
        KeyringError::TooLong(attr, limit) => {
            DomainError::Validation(format!("keyring attribute '{attr}' exceeds limit {limit}"))
        }
        KeyringError::Invalid(attr, reason) => {
            DomainError::Validation(format!("invalid keyring attribute '{attr}': {reason}"))
        }
        KeyringError::Ambiguous(_) => {
            DomainError::Conflict("multiple keyring entries matched the secret reference".into())
        }
        _ => DomainError::KeyringUnavailable,
    }
}

impl SecretStore for OsKeyringSecretStore {
    fn get<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<SecretString>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let entry = Entry::new(KEYRING_SERVICE_NAME, &key).map_err(map_keyring_error)?;
                let value = entry.get_password().map_err(map_keyring_error)?;
                Ok::<SecretString, DomainError>(SecretString::new(value))
            })
            .await
            .map_err(|err| DomainError::Storage(format!("keyring worker task failed: {err}")))?
        })
    }

    fn set<'a>(
        &'a self,
        reference: &'a SecretKeyRef,
        value: SecretString,
    ) -> BoxFuture<'a, DomainResult<()>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let entry = Entry::new(KEYRING_SERVICE_NAME, &key).map_err(map_keyring_error)?;
                entry
                    .set_password(value.expose_secret())
                    .map_err(map_keyring_error)?;
                Ok::<(), DomainError>(())
            })
            .await
            .map_err(|err| DomainError::Storage(format!("keyring worker task failed: {err}")))?
        })
    }

    fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let entry = Entry::new(KEYRING_SERVICE_NAME, &key).map_err(map_keyring_error)?;
                match entry.delete_credential() {
                    Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
                    Err(other) => Err(map_keyring_error(other)),
                }
            })
            .await
            .map_err(|err| DomainError::Storage(format!("keyring worker task failed: {err}")))?
        })
    }

    fn is_persistent(&self) -> bool {
        true
    }
}

/// Process-lifetime, memory-only secret cache whose entries zeroize on drop.
///
/// Used when the user explicitly requests session-only credentials or when the OS
/// keyring daemon is unavailable on minimal/headless Linux environments.
#[derive(Debug, Default, Clone)]
pub struct SessionSecretCache {
    entries: Arc<RwLock<HashMap<String, SecretString>>>,
}

impl SessionSecretCache {
    /// Create an empty session secret cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace an ephemeral credential strictly in memory.
    pub fn insert(&self, reference: &SecretKeyRef, value: SecretString) -> DomainResult<()> {
        let mut guard = self
            .entries
            .write()
            .map_err(|_| DomainError::Storage("session secret cache lock poisoned".into()))?;
        guard.insert(reference.as_key_string(), value);
        Ok(())
    }

    /// Look up an ephemeral credential from memory.
    pub fn lookup(&self, reference: &SecretKeyRef) -> DomainResult<Option<SecretString>> {
        let guard = self
            .entries
            .read()
            .map_err(|_| DomainError::Storage("session secret cache lock poisoned".into()))?;
        Ok(guard.get(&reference.as_key_string()).cloned())
    }

    /// Remove an ephemeral credential from memory.
    pub fn remove(&self, reference: &SecretKeyRef) -> DomainResult<()> {
        let mut guard = self
            .entries
            .write()
            .map_err(|_| DomainError::Storage("session secret cache lock poisoned".into()))?;
        guard.remove(&reference.as_key_string());
        Ok(())
    }
}

impl SecretStore for SessionSecretCache {
    fn get<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<SecretString>> {
        let reference = reference.clone();
        Box::pin(async move { self.lookup(&reference)?.ok_or(DomainError::SecretNotFound) })
    }

    fn set<'a>(
        &'a self,
        reference: &'a SecretKeyRef,
        value: SecretString,
    ) -> BoxFuture<'a, DomainResult<()>> {
        let reference = reference.clone();
        Box::pin(async move { self.insert(&reference, value) })
    }

    fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
        let reference = reference.clone();
        Box::pin(async move { self.remove(&reference) })
    }

    fn is_persistent(&self) -> bool {
        false
    }
}

/// Secret store combining a persistent backend (OS keyring) with an explicit
/// session-only memory cache.
///
/// Persistent saves via [`SecretStore::set`] or [`Self::set_persistent`] never
/// silently downgrade to memory when the OS keyring is unavailable; callers must
/// explicitly invoke [`Self::set_session_only`] after informing the user.
#[derive(Clone)]
pub struct CompositeSecretStore {
    persistent: Arc<dyn SecretStore>,
    session: SessionSecretCache,
}

impl CompositeSecretStore {
    /// Wrap a persistent store and a fresh in-memory session cache.
    pub fn new(persistent: Arc<dyn SecretStore>, session: SessionSecretCache) -> Self {
        Self {
            persistent,
            session,
        }
    }

    /// Store a secret persistently, propagating [`DomainError::KeyringUnavailable`].
    pub async fn set_persistent(
        &self,
        reference: &SecretKeyRef,
        value: SecretString,
    ) -> DomainResult<()> {
        self.persistent.set(reference, value).await
    }

    /// Store a secret strictly for the current process lifetime.
    pub fn set_session_only(
        &self,
        reference: &SecretKeyRef,
        value: SecretString,
    ) -> DomainResult<()> {
        self.session.insert(reference, value)
    }

    /// Access the underlying ephemeral session cache.
    pub fn session_cache(&self) -> &SessionSecretCache {
        &self.session
    }
}

impl SecretStore for CompositeSecretStore {
    fn get<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<SecretString>> {
        let reference = reference.clone();
        Box::pin(async move {
            if let Some(cached) = self.session.lookup(&reference)? {
                return Ok(cached);
            }
            self.persistent.get(&reference).await
        })
    }

    fn set<'a>(
        &'a self,
        reference: &'a SecretKeyRef,
        value: SecretString,
    ) -> BoxFuture<'a, DomainResult<()>> {
        let reference = reference.clone();
        Box::pin(async move { self.persistent.set(&reference, value).await })
    }

    fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
        let reference = reference.clone();
        Box::pin(async move {
            self.session.remove(&reference)?;
            self.persistent.delete(&reference).await
        })
    }

    fn is_persistent(&self) -> bool {
        self.persistent.is_persistent()
    }
}
