//! OS keyring persistence and ephemeral zeroized in-memory session secret cache.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use domain::model::SecretKeyRef;
use domain::traits::{BoxFuture, SecretStore};
use domain::{DomainError, DomainResult, SecretString};
use keyring::{Entry, Error as KeyringError};
use zeroize::Zeroize;

/// Service namespace used for all Torii OS keyring entries.
pub const KEYRING_SERVICE_NAME: &str = "torii";

/// Raw-byte chunk size safely below Windows Credential Manager's 2,560-byte
/// `CRED_MAX_CREDENTIAL_BLOB_SIZE` limit so RSA-2048/4096 keys and long JWTs round-trip.
const MAX_KEYRING_CHUNK_BYTES: usize = 2048;

/// Prefix written to the base entry when a secret spans multiple chunk entries.
const CHUNK_MANIFEST_PREFIX: &[u8] = b"__torii_chunked__:";

/// Maximum chunks accepted when reading a manifest to guard against corrupt counts.
const MAX_KEYRING_CHUNKS: usize = 64;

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

fn chunk_entry_key(base_key: &str, index: usize) -> String {
    format!("{base_key}:chunk:{index}")
}

fn parse_chunk_manifest(bytes: &[u8]) -> DomainResult<Option<usize>> {
    let Some(rest) = bytes.strip_prefix(CHUNK_MANIFEST_PREFIX) else {
        return Ok(None);
    };
    let text = std::str::from_utf8(rest)
        .map_err(|_| DomainError::Storage("corrupt keyring chunk manifest encoding".into()))?;
    let count: usize = text
        .parse()
        .map_err(|_| DomainError::Storage("corrupt keyring chunk manifest count".into()))?;
    if count == 0 || count > MAX_KEYRING_CHUNKS {
        return Err(DomainError::Storage(format!(
            "keyring chunk manifest count {count} out of range"
        )));
    }
    Ok(Some(count))
}

fn cleanup_stale_chunks(base_key: &str, start_index: usize) {
    for index in start_index..MAX_KEYRING_CHUNKS {
        let key = chunk_entry_key(base_key, index);
        let Ok(entry) = Entry::new(KEYRING_SERVICE_NAME, &key) else {
            break;
        };
        match entry.delete_credential() {
            Ok(()) => continue,
            Err(KeyringError::NoEntry) => break,
            Err(err) => {
                tracing::debug!(error = %err, key = %key, "failed to clean stale keyring chunk");
                break;
            }
        }
    }
}

fn write_chunked_secret(base_key: &str, mut raw_bytes: Vec<u8>) -> DomainResult<()> {
    let base_entry = Entry::new(KEYRING_SERVICE_NAME, base_key).map_err(map_keyring_error)?;
    let write_result = if raw_bytes.len() <= MAX_KEYRING_CHUNK_BYTES {
        let result = base_entry.set_secret(&raw_bytes).map_err(map_keyring_error);
        if result.is_ok() {
            cleanup_stale_chunks(base_key, 0);
        }
        result
    } else {
        let chunks: Vec<&[u8]> = raw_bytes.chunks(MAX_KEYRING_CHUNK_BYTES).collect();
        let count = chunks.len();
        if count > MAX_KEYRING_CHUNKS {
            raw_bytes.zeroize();
            return Err(DomainError::Validation(
                "secret exceeds maximum supported keyring size".into(),
            ));
        }
        for (index, chunk) in chunks.iter().enumerate() {
            let chunk_key = chunk_entry_key(base_key, index);
            let chunk_entry =
                Entry::new(KEYRING_SERVICE_NAME, &chunk_key).map_err(map_keyring_error)?;
            if let Err(err) = chunk_entry.set_secret(chunk).map_err(map_keyring_error) {
                cleanup_stale_chunks(base_key, 0);
                raw_bytes.zeroize();
                return Err(err);
            }
        }
        let mut manifest = Vec::with_capacity(CHUNK_MANIFEST_PREFIX.len() + 4);
        manifest.extend_from_slice(CHUNK_MANIFEST_PREFIX);
        manifest.extend_from_slice(count.to_string().as_bytes());
        let result = base_entry.set_secret(&manifest).map_err(map_keyring_error);
        if result.is_ok() {
            cleanup_stale_chunks(base_key, count);
        } else {
            cleanup_stale_chunks(base_key, 0);
        }
        result
    };
    raw_bytes.zeroize();
    write_result
}

fn read_chunked_secret(base_key: &str) -> DomainResult<SecretString> {
    let base_entry = Entry::new(KEYRING_SERVICE_NAME, base_key).map_err(map_keyring_error)?;
    let mut base_bytes = base_entry.get_secret().map_err(map_keyring_error)?;
    let result = match parse_chunk_manifest(&base_bytes) {
        Ok(None) => String::from_utf8(base_bytes.clone())
            .map(SecretString::new)
            .map_err(|_| DomainError::Storage("stored keyring secret is not valid UTF-8".into())),
        Ok(Some(count)) => {
            let mut combined = Vec::new();
            for index in 0..count {
                let chunk_key = chunk_entry_key(base_key, index);
                let chunk_entry =
                    Entry::new(KEYRING_SERVICE_NAME, &chunk_key).map_err(map_keyring_error)?;
                let mut part = match chunk_entry.get_secret().map_err(map_keyring_error) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        combined.zeroize();
                        base_bytes.zeroize();
                        return Err(err);
                    }
                };
                combined.extend_from_slice(&part);
                part.zeroize();
            }
            let text_result = String::from_utf8(combined.clone())
                .map(SecretString::new)
                .map_err(|_| {
                    DomainError::Storage("stored keyring secret is not valid UTF-8".into())
                });
            combined.zeroize();
            text_result
        }
        Err(err) => Err(err),
    };
    base_bytes.zeroize();
    result
}

fn delete_chunked_secret(base_key: &str) -> DomainResult<()> {
    let base_entry = Entry::new(KEYRING_SERVICE_NAME, base_key).map_err(map_keyring_error)?;
    let maybe_count = match base_entry.get_secret() {
        Ok(mut bytes) => {
            let count = parse_chunk_manifest(&bytes).ok().flatten();
            bytes.zeroize();
            count
        }
        Err(KeyringError::NoEntry) => None,
        Err(other) => return Err(map_keyring_error(other)),
    };
    if let Some(count) = maybe_count {
        for index in 0..count {
            let chunk_key = chunk_entry_key(base_key, index);
            let chunk_entry =
                Entry::new(KEYRING_SERVICE_NAME, &chunk_key).map_err(map_keyring_error)?;
            match chunk_entry.delete_credential() {
                Ok(()) | Err(KeyringError::NoEntry) => {}
                Err(other) => return Err(map_keyring_error(other)),
            }
        }
    }
    match base_entry.delete_credential() {
        Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
        Err(other) => Err(map_keyring_error(other)),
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
            tokio::task::spawn_blocking(move || read_chunked_secret(&key))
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
                let raw_bytes = value.expose_secret().as_bytes().to_vec();
                write_chunked_secret(&key, raw_bytes)
            })
            .await
            .map_err(|err| DomainError::Storage(format!("keyring worker task failed: {err}")))?
        })
    }

    fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || delete_chunked_secret(&key))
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

    /// Remove an ephemeral credential from memory, returning whether one existed.
    pub fn remove(&self, reference: &SecretKeyRef) -> DomainResult<bool> {
        let mut guard = self
            .entries
            .write()
            .map_err(|_| DomainError::Storage("session secret cache lock poisoned".into()))?;
        Ok(guard.remove(&reference.as_key_string()).is_some())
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
        Box::pin(async move {
            let _removed = self.remove(&reference)?;
            Ok(())
        })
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

    /// Store a secret persistently, propagating [`DomainError::KeyringUnavailable`]
    /// and evicting any stale session-only copy on success.
    pub async fn set_persistent(
        &self,
        reference: &SecretKeyRef,
        value: SecretString,
    ) -> DomainResult<()> {
        self.persistent.set(reference, value).await?;
        let _removed = self.session.remove(reference)?;
        Ok(())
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
        Box::pin(async move { self.set_persistent(&reference, value).await })
    }

    fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
        let reference = reference.clone();
        Box::pin(async move {
            let removed_from_session = self.session.remove(&reference)?;
            match self.persistent.delete(&reference).await {
                Ok(()) => Ok(()),
                Err(DomainError::KeyringUnavailable) if removed_from_session => Ok(()),
                Err(err) => Err(err),
            }
        })
    }

    fn is_persistent(&self) -> bool {
        self.persistent.is_persistent()
    }
}
