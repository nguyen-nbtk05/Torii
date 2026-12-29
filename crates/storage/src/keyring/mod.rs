//! OS keyring persistence, opt-in local encrypted vault, and ephemeral zeroized in-memory
//! session secret cache.

pub mod vault;

pub use vault::{LOCAL_VAULT_FILE_NAME, LocalVaultSecretStore};

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use domain::model::SecretKeyRef;
use domain::traits::{BoxFuture, SecretStore};
use domain::{DomainError, DomainResult, SecretString};
use keyring::{Entry, Error as KeyringError};
use zeroize::{Zeroize, Zeroizing};

/// Service namespace used for all Torii OS keyring entries.
pub const KEYRING_SERVICE_NAME: &str = "torii";

/// Raw-byte chunk size safely below Windows Credential Manager's 2,560-byte
/// `CRED_MAX_CREDENTIAL_BLOB_SIZE` limit so RSA-2048/4096 keys and long JWTs round-trip.
const MAX_KEYRING_CHUNK_BYTES: usize = 2048;

/// Prefix written to the base entry when a secret spans generation-versioned chunk entries.
/// Any short plaintext secret starting with this prefix is also routed through chunked storage
/// so it can never be mistaken for a manifest.
const CHUNK_MANIFEST_PREFIX: &[u8] = b"__torii_chunked__:gen:";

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

/// Abstract raw-byte entry backend enabling deterministic unit tests for chunking
/// and atomic generation swaps without mutating the host OS credential manager.
pub(crate) trait RawKeyringBackend {
    fn read_bytes(&self, key: &str) -> DomainResult<Option<Vec<u8>>>;
    fn write_bytes(&self, key: &str, bytes: &[u8]) -> DomainResult<()>;
    fn delete_key(&self, key: &str) -> DomainResult<()>;
}

struct NativeKeyringBackend;

impl RawKeyringBackend for NativeKeyringBackend {
    fn read_bytes(&self, key: &str) -> DomainResult<Option<Vec<u8>>> {
        let entry = Entry::new(KEYRING_SERVICE_NAME, key).map_err(map_keyring_error)?;
        match entry.get_secret() {
            Ok(bytes) => Ok(Some(bytes)),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(err) => Err(map_keyring_error(err)),
        }
    }

    fn write_bytes(&self, key: &str, bytes: &[u8]) -> DomainResult<()> {
        let entry = Entry::new(KEYRING_SERVICE_NAME, key).map_err(map_keyring_error)?;
        entry.set_secret(bytes).map_err(map_keyring_error)
    }

    fn delete_key(&self, key: &str) -> DomainResult<()> {
        let entry = Entry::new(KEYRING_SERVICE_NAME, key).map_err(map_keyring_error)?;
        match entry.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(err) => Err(map_keyring_error(err)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ChunkManifest {
    generation: String,
    count: usize,
}

fn chunk_entry_key(base_key: &str, generation: &str, index: usize) -> String {
    format!("{base_key}:chunk:{generation}:{index}")
}

fn next_chunk_generation() -> DomainResult<String> {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)
        .map_err(|err| DomainError::Storage(format!("failed to generate chunk tag: {err}")))?;
    let mut hex = String::with_capacity(16);
    for byte in bytes {
        hex.push(HEX_DIGITS[(byte >> 4) as usize] as char);
        hex.push(HEX_DIGITS[(byte & 0x0F) as usize] as char);
    }
    Ok(hex)
}

fn parse_chunk_manifest(bytes: &[u8]) -> DomainResult<Option<ChunkManifest>> {
    let Some(rest) = bytes.strip_prefix(CHUNK_MANIFEST_PREFIX) else {
        return Ok(None);
    };
    let text = std::str::from_utf8(rest)
        .map_err(|_| DomainError::Storage("corrupt keyring chunk manifest encoding".into()))?;
    let (generation, count_text) = text
        .split_once(':')
        .ok_or_else(|| DomainError::Storage("corrupt keyring chunk manifest format".into()))?;
    if generation.is_empty() || !generation.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(DomainError::Storage(
            "corrupt keyring chunk generation tag".into(),
        ));
    }
    let count: usize = count_text
        .parse()
        .map_err(|_| DomainError::Storage("corrupt keyring chunk manifest count".into()))?;
    if count == 0 || count > MAX_KEYRING_CHUNKS {
        return Err(DomainError::Storage(format!(
            "keyring chunk manifest count {count} out of range"
        )));
    }
    Ok(Some(ChunkManifest {
        generation: generation.to_string(),
        count,
    }))
}

fn cleanup_generation_chunks(
    backend: &dyn RawKeyringBackend,
    base_key: &str,
    manifest: &ChunkManifest,
) {
    for index in 0..manifest.count {
        let key = chunk_entry_key(base_key, &manifest.generation, index);
        if let Err(err) = backend.delete_key(&key) {
            tracing::debug!(error = %err, key = %key, "failed to clean keyring chunk");
        }
    }
}

pub(crate) fn write_chunked_secret_with_backend(
    backend: &dyn RawKeyringBackend,
    base_key: &str,
    raw_bytes: Zeroizing<Vec<u8>>,
) -> DomainResult<()> {
    let previous_manifest = match backend.read_bytes(base_key)? {
        Some(mut bytes) => {
            let parsed = parse_chunk_manifest(&bytes).ok().flatten();
            bytes.zeroize();
            parsed
        }
        None => None,
    };

    // Route any secret exceeding chunk size OR colliding with the manifest prefix through
    // generation-versioned chunks so short plaintext values never corrupt manifest decoding.
    let needs_chunking =
        raw_bytes.len() > MAX_KEYRING_CHUNK_BYTES || raw_bytes.starts_with(CHUNK_MANIFEST_PREFIX);
    if !needs_chunking {
        backend.write_bytes(base_key, &raw_bytes)?;
        if let Some(old_manifest) = previous_manifest {
            cleanup_generation_chunks(backend, base_key, &old_manifest);
        }
        return Ok(());
    }

    let chunks: Vec<&[u8]> = raw_bytes.chunks(MAX_KEYRING_CHUNK_BYTES).collect();
    let count = chunks.len();
    if count > MAX_KEYRING_CHUNKS {
        return Err(DomainError::Validation(
            "secret exceeds maximum supported keyring size".into(),
        ));
    }

    let generation = next_chunk_generation()?;
    let new_manifest = ChunkManifest {
        generation: generation.clone(),
        count,
    };
    for (index, chunk) in chunks.iter().enumerate() {
        let chunk_key = chunk_entry_key(base_key, &generation, index);
        if let Err(err) = backend.write_bytes(&chunk_key, chunk) {
            // Only remove the new incomplete generation; keep previous secret intact.
            cleanup_generation_chunks(backend, base_key, &new_manifest);
            return Err(err);
        }
    }

    let manifest_text = format!(
        "{}{}:{}",
        std::str::from_utf8(CHUNK_MANIFEST_PREFIX).unwrap_or("__torii_chunked__:gen:"),
        generation,
        count
    );
    if let Err(err) = backend.write_bytes(base_key, manifest_text.as_bytes()) {
        cleanup_generation_chunks(backend, base_key, &new_manifest);
        return Err(err);
    }

    // Delete the previous generation only after the new manifest commits cleanly.
    if let Some(old_manifest) = previous_manifest {
        cleanup_generation_chunks(backend, base_key, &old_manifest);
    }
    Ok(())
}

pub(crate) fn read_chunked_secret_with_backend(
    backend: &dyn RawKeyringBackend,
    base_key: &str,
) -> DomainResult<SecretString> {
    let base_bytes = Zeroizing::new(
        backend
            .read_bytes(base_key)?
            .ok_or(DomainError::SecretNotFound)?,
    );
    match parse_chunk_manifest(&base_bytes)? {
        None => {
            let text = std::str::from_utf8(&base_bytes).map_err(|_| {
                DomainError::Storage("stored keyring secret is not valid UTF-8".into())
            })?;
            Ok(SecretString::new(text.to_string()))
        }
        Some(manifest) => {
            let mut combined = Zeroizing::new(Vec::new());
            for index in 0..manifest.count {
                let chunk_key = chunk_entry_key(base_key, &manifest.generation, index);
                let part = Zeroizing::new(
                    backend
                        .read_bytes(&chunk_key)?
                        .ok_or(DomainError::SecretNotFound)?,
                );
                combined.extend_from_slice(&part);
            }
            let text = std::str::from_utf8(&combined).map_err(|_| {
                DomainError::Storage("stored keyring secret is not valid UTF-8".into())
            })?;
            Ok(SecretString::new(text.to_string()))
        }
    }
}

fn delete_generation_chunks_checked(
    backend: &dyn RawKeyringBackend,
    base_key: &str,
    manifest: &ChunkManifest,
) -> DomainResult<()> {
    for index in 0..manifest.count {
        let key = chunk_entry_key(base_key, &manifest.generation, index);
        backend.delete_key(&key)?;
    }
    Ok(())
}

pub(crate) fn delete_chunked_secret_with_backend(
    backend: &dyn RawKeyringBackend,
    base_key: &str,
) -> DomainResult<()> {
    let maybe_manifest = match backend.read_bytes(base_key)? {
        Some(mut bytes) => {
            let parsed = parse_chunk_manifest(&bytes).ok().flatten();
            bytes.zeroize();
            parsed
        }
        None => None,
    };
    // Delete every chunk before removing the manifest so a partial failure retains the
    // generation metadata required for a subsequent retry.
    if let Some(manifest) = maybe_manifest {
        delete_generation_chunks_checked(backend, base_key, &manifest)?;
    }
    backend.delete_key(base_key)?;
    Ok(())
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
                read_chunked_secret_with_backend(&NativeKeyringBackend, &key)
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
                let raw_bytes = Zeroizing::new(value.expose_secret().as_bytes().to_vec());
                write_chunked_secret_with_backend(&NativeKeyringBackend, &key, raw_bytes)
            })
            .await
            .map_err(|err| DomainError::Storage(format!("keyring worker task failed: {err}")))?
        })
    }

    fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                delete_chunked_secret_with_backend(&NativeKeyringBackend, &key)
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

    /// Access the underlying persistent store directly, excluding session-only cache entries.
    pub fn persistent(&self) -> &Arc<dyn SecretStore> {
        &self.persistent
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
                Err(DomainError::KeyringUnavailable | DomainError::VaultLocked)
                    if removed_from_session =>
                {
                    Ok(())
                }
                Err(err) => Err(err),
            }
        })
    }

    fn is_persistent(&self) -> bool {
        self.persistent.is_persistent()
    }
}
