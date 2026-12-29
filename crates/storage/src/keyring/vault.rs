//! Opt-in encrypted Master Password local vault (`<data_dir>/vault.enc`) for headless Linux
//! environments lacking a Secret Service daemon.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use domain::model::SecretKeyRef;
use domain::traits::{BoxFuture, SecretStore};
use domain::{DomainError, DomainResult, SecretString};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex as AsyncMutex;
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::{
    AtomicWriteCommit, KEY_LEN, KdfMetadata, ParsedAeadEnvelope, SALT_LEN,
    XCHACHA20_POLY1305_CIPHER_ID, XNONCE_LEN, ZeroizedSecretText, atomic_write_private_file,
    derive_argon2id_key, open_xchacha20_poly1305, random_bytes, seal_xchacha20_poly1305,
};

pub const LOCAL_VAULT_FILE_NAME: &str = "vault.enc";
const VAULT_FORMAT_ID: &str = "torii.vault";
const VAULT_SCHEMA_VERSION: u32 = 1;
const MAX_VAULT_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VaultHeader {
    format: String,
    schema_version: u32,
    kdf: KdfMetadata,
    cipher: String,
    nonce_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VaultEnvelope {
    header: VaultHeader,
    ciphertext_base64: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VaultPayload {
    entries: BTreeMap<String, ZeroizedSecretText>,
}

impl Drop for VaultPayload {
    fn drop(&mut self) {
        self.entries.clear();
    }
}

struct UnlockedVault {
    key: Zeroizing<[u8; KEY_LEN]>,
    salt: [u8; SALT_LEN],
    kdf: KdfMetadata,
    entries: BTreeMap<String, ZeroizedSecretText>,
    last_activity: Instant,
}

impl Drop for UnlockedVault {
    fn drop(&mut self) {
        self.key.zeroize();
        self.salt.zeroize();
        self.entries.clear();
    }
}

struct LocalVaultInner {
    vault_path: PathBuf,
    auto_lock_timeout: StdMutex<Option<Duration>>,
    state: Arc<AsyncMutex<Option<UnlockedVault>>>,
    idle_wakeup: StdMutex<Option<SyncSender<()>>>,
}

impl LocalVaultInner {
    fn reschedule_idle_watchdog(self: &Arc<Self>) {
        let mut sender = self
            .idle_wakeup
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = sender.as_ref() {
            match existing.try_send(()) {
                Ok(()) | Err(TrySendError::Full(())) => return,
                Err(TrySendError::Disconnected(())) => {}
            }
        }
        let (wake, receiver) = mpsc::sync_channel(1);
        let weak = Arc::downgrade(self);
        let worker = std::thread::Builder::new()
            .name("vault-idle".into())
            .spawn(move || {
                loop {
                    let remaining = {
                        let Some(inner) = weak.upgrade() else {
                            return;
                        };
                        let mut state = inner.state.blocking_lock();
                        let timeout = *inner
                            .auto_lock_timeout
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        match (state.as_ref(), timeout) {
                            (Some(unlocked), Some(limit)) => {
                                let elapsed = unlocked.last_activity.elapsed();
                                if elapsed >= limit {
                                    drop(state.take());
                                    None
                                } else {
                                    Some(limit.saturating_sub(elapsed))
                                }
                            }
                            _ => None,
                        }
                    };
                    match remaining {
                        Some(duration) => match receiver.recv_timeout(duration) {
                            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                            Err(RecvTimeoutError::Disconnected) => return,
                        },
                        None => {
                            if receiver.recv().is_err() {
                                return;
                            }
                        }
                    }
                }
            });
        match worker {
            Ok(_) => *sender = Some(wake),
            Err(err) => tracing::error!(error = %err, "failed to start local vault idle watchdog"),
        }
    }
}

fn vault_registry() -> &'static StdMutex<HashMap<PathBuf, Weak<LocalVaultInner>>> {
    static REGISTRY: OnceLock<StdMutex<HashMap<PathBuf, Weak<LocalVaultInner>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn normalize_vault_path(path: &Path) -> PathBuf {
    let absolute = match std::path::absolute(path) {
        Ok(absolute) => absolute,
        Err(_) => path.to_path_buf(),
    };
    // Only the longest existing ancestor is canonicalized; the remaining suffix
    // is appended textually. The registry key must be identical before and after
    // the missing directories are created, so resolve `..`/`.` in the suffix
    // lexically instead of trusting how it was spelled when first constructed.
    for ancestor in absolute.ancestors() {
        if let Ok(canonical) = fs::canonicalize(ancestor)
            && let Ok(suffix) = absolute.strip_prefix(ancestor)
        {
            let mut normalized = canonical;
            for component in suffix.components() {
                match component {
                    std::path::Component::CurDir => {}
                    std::path::Component::ParentDir => {
                        normalized.pop();
                    }
                    std::path::Component::Normal(part) => normalized.push(part),
                    std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                        normalized.push(component.as_os_str());
                    }
                }
            }
            return normalized;
        }
    }
    absolute
}

/// Persistent, explicitly opt-in local secret vault sealed under an interactive Master Password.
///
/// Stored at `<data_dir>/vault.enc` with `0o600` owner-only permissions on Unix, using Argon2id
/// key derivation off the UI thread and `XChaCha20-Poly1305` with fresh random 24-byte nonces on
/// every mutation. Locking, dropping the store, or exceeding the configured idle auto-lock timeout
/// zeroizes decrypted entries and derived keys in memory. Assumes single-process ownership per
/// `vault.enc`; handles constructed for the same canonical path inside one process share state.
#[derive(Clone)]
pub struct LocalVaultSecretStore {
    inner: Arc<LocalVaultInner>,
}

impl LocalVaultSecretStore {
    /// Construct a vault handle targeting `<data_dir>/vault.enc`.
    pub fn in_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self::with_path(data_dir.as_ref().join(LOCAL_VAULT_FILE_NAME))
    }

    /// Construct a vault handle targeting an explicit `vault.enc` path, sharing in-process state
    /// across handles that resolve to the same canonical vault file.
    pub fn with_path(vault_path: impl AsRef<Path>) -> Self {
        let raw_path = vault_path.as_ref().to_path_buf();
        let key = normalize_vault_path(&raw_path);
        let mut reg = match vault_registry().lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        reg.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = reg.get(&key).and_then(Weak::upgrade) {
            return Self { inner: existing };
        }
        let inner = Arc::new(LocalVaultInner {
            vault_path: key.clone(),
            auto_lock_timeout: StdMutex::new(None),
            state: Arc::new(AsyncMutex::new(None)),
            idle_wakeup: StdMutex::new(None),
        });
        reg.insert(key, Arc::downgrade(&inner));
        Self { inner }
    }

    /// Configure the idle auto-lock duration (or `None` to disable idle locking).
    pub fn set_auto_lock_timeout(&self, timeout: Option<Duration>) {
        match self.inner.auto_lock_timeout.lock() {
            Ok(mut guard) => *guard = timeout,
            Err(poisoned) => *poisoned.into_inner() = timeout,
        }
        self.inner.reschedule_idle_watchdog();
    }

    /// Return the path to `vault.enc`.
    pub fn vault_path(&self) -> &Path {
        &self.inner.vault_path
    }

    /// Return whether the vault file already exists on disk without blocking the caller thread.
    pub async fn exists(&self) -> DomainResult<bool> {
        let path = self.inner.vault_path.clone();
        tokio::task::spawn_blocking(move || Ok(path.exists()))
            .await
            .map_err(|err| DomainError::Storage(format!("vault stat worker failed: {err}")))?
    }

    /// Return whether the vault is currently unlocked and has not expired due to idle timeout.
    pub async fn is_unlocked(&self) -> bool {
        let mut guard = self.inner.state.lock().await;
        self.check_idle_and_get(&mut guard).is_ok()
    }

    /// Initialize a new encrypted `vault.enc` protected by `master_password` and leave it unlocked.
    pub async fn create(&self, master_password: SecretString) -> DomainResult<()> {
        validate_non_empty_password(&master_password, "local vault master password")?;
        let mut guard = self.inner.state.clone().lock_owned().await;
        let path = self.inner.vault_path.clone();
        let exists = tokio::task::spawn_blocking({
            let path = path.clone();
            move || path.exists()
        })
        .await
        .map_err(|err| DomainError::Storage(format!("vault existence check failed: {err}")))?;
        if exists {
            return Err(DomainError::Conflict(
                "local vault already exists; unlock it instead of creating a new one".into(),
            ));
        }

        let salt: [u8; SALT_LEN] = random_bytes()?;
        let kdf = KdfMetadata::new_default(salt);
        let key = derive_argon2id_key(
            master_password,
            salt,
            kdf.m_cost_kib,
            kdf.t_cost,
            kdf.p_cost,
        )
        .await?;
        let entries = BTreeMap::new();
        let encoded = seal_vault_bytes(&key, &kdf, &entries)?;
        // Keep `OwnedMutexGuard` inside the spawned task so cancellation cannot leave disk and RAM out of sync.
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let commit =
                tokio::task::spawn_blocking(move || atomic_write_private_file(&path, &encoded))
                    .await
                    .map_err(|err| {
                        DomainError::Storage(format!("vault write worker failed: {err}"))
                    })??;
            *guard = Some(UnlockedVault {
                key,
                salt,
                kdf,
                entries,
                last_activity: Instant::now(),
            });
            drop(guard);
            inner.reschedule_idle_watchdog();
            committed_durability(commit, "create local vault")
        })
        .await
        .map_err(|err| DomainError::Storage(format!("vault commit task failed: {err}")))??;

        Ok(())
    }

    /// Decrypt and unlock an existing `vault.enc` into memory using `master_password`.
    pub async fn unlock(&self, master_password: SecretString) -> DomainResult<()> {
        validate_non_empty_password(&master_password, "local vault master password")?;
        let mut guard = self.inner.state.lock().await;
        let path = self.inner.vault_path.clone();
        let raw_bytes = tokio::task::spawn_blocking(move || read_vault_file(&path))
            .await
            .map_err(|err| DomainError::Storage(format!("vault read worker failed: {err}")))??;

        let envelope: VaultEnvelope = serde_json::from_slice(&raw_bytes)
            .map_err(|err| DomainError::Storage(format!("invalid local vault format: {err}")))?;
        let parsed = parse_and_validate_envelope(&envelope)?;

        let key = derive_argon2id_key(
            master_password,
            parsed.salt,
            envelope.header.kdf.m_cost_kib,
            envelope.header.kdf.t_cost,
            envelope.header.kdf.p_cost,
        )
        .await?;

        let plaintext =
            open_xchacha20_poly1305(&key, &parsed.nonce, &parsed.aad, &parsed.ciphertext).map_err(
                |()| {
                    DomainError::AuthFailed(
                        "invalid local vault master password or tampered vault".into(),
                    )
                },
            )?;
        let mut payload: VaultPayload = serde_json::from_slice(&plaintext).map_err(|err| {
            DomainError::Storage(format!(
                "invalid local vault payload schema ({:?}, line {}, column {})",
                err.classify(),
                err.line(),
                err.column()
            ))
        })?;

        *guard = Some(UnlockedVault {
            key,
            salt: parsed.salt,
            kdf: envelope.header.kdf,
            entries: std::mem::take(&mut payload.entries),
            last_activity: Instant::now(),
        });
        drop(guard);
        self.inner.reschedule_idle_watchdog();
        Ok(())
    }

    /// Lock the vault and zeroize all derived key material and cached secrets in memory.
    pub async fn lock(&self) {
        let mut guard = self.inner.state.lock().await;
        drop(guard.take());
        drop(guard);
        self.inner.reschedule_idle_watchdog();
    }

    /// Re-encrypt `vault.enc` under a fresh salt and `new_password` after verifying
    /// `current_password` while unlocked.
    pub async fn change_master_password(
        &self,
        current_password: SecretString,
        new_password: SecretString,
    ) -> DomainResult<()> {
        validate_non_empty_password(&current_password, "current local vault master password")?;
        validate_non_empty_password(&new_password, "new local vault master password")?;

        let mut guard = self.inner.state.clone().lock_owned().await;
        let (current_salt, m_cost_kib, t_cost, p_cost, expected_key, entries_snapshot) = {
            let unlocked = self.check_idle_and_get(&mut guard)?;
            (
                unlocked.salt,
                unlocked.kdf.m_cost_kib,
                unlocked.kdf.t_cost,
                unlocked.kdf.p_cost,
                unlocked.key.clone(),
                unlocked.entries.clone(),
            )
        };

        let candidate_key =
            derive_argon2id_key(current_password, current_salt, m_cost_kib, t_cost, p_cost).await?;
        if !bool::from(candidate_key.as_ref().ct_eq(expected_key.as_ref())) {
            return Err(DomainError::AuthFailed(
                "current local vault master password is incorrect".into(),
            ));
        }

        let new_salt: [u8; SALT_LEN] = random_bytes()?;
        let new_kdf = KdfMetadata::new_default(new_salt);
        let new_key = derive_argon2id_key(
            new_password,
            new_salt,
            new_kdf.m_cost_kib,
            new_kdf.t_cost,
            new_kdf.p_cost,
        )
        .await?;
        let encoded = seal_vault_bytes(&new_key, &new_kdf, &entries_snapshot)?;
        let path = self.inner.vault_path.clone();
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let commit =
                tokio::task::spawn_blocking(move || atomic_write_private_file(&path, &encoded))
                    .await
                    .map_err(|err| {
                        DomainError::Storage(format!("vault write worker failed: {err}"))
                    })??;

            let unlocked = guard.as_mut().ok_or(DomainError::VaultLocked)?;
            unlocked.key = new_key;
            unlocked.salt = new_salt;
            unlocked.kdf = new_kdf;
            unlocked.last_activity = Instant::now();
            drop(guard);
            inner.reschedule_idle_watchdog();
            committed_durability(commit, "rotate vault master password")
        })
        .await
        .map_err(|err| DomainError::Storage(format!("vault rotation task failed: {err}")))??;

        Ok(())
    }

    fn current_timeout(&self) -> Option<Duration> {
        match self.inner.auto_lock_timeout.lock() {
            Ok(guard) => *guard,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }

    fn check_idle_and_get<'a>(
        &self,
        guard: &'a mut Option<UnlockedVault>,
    ) -> DomainResult<&'a mut UnlockedVault> {
        let timeout = self.current_timeout();
        if let Some(unlocked) = guard.as_ref()
            && let Some(limit) = timeout
            && unlocked.last_activity.elapsed() >= limit
        {
            drop(guard.take());
            return Err(DomainError::VaultLocked);
        }
        guard.as_mut().ok_or(DomainError::VaultLocked)
    }
}

impl SecretStore for LocalVaultSecretStore {
    fn get<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<SecretString>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            let mut guard = self.inner.state.lock().await;
            let unlocked = self.check_idle_and_get(&mut guard)?;
            unlocked.last_activity = Instant::now();
            let result = unlocked
                .entries
                .get(&key)
                .map(ZeroizedSecretText::to_secret_string)
                .ok_or(DomainError::SecretNotFound);
            drop(guard);
            self.inner.reschedule_idle_watchdog();
            result
        })
    }

    fn set<'a>(
        &'a self,
        reference: &'a SecretKeyRef,
        value: SecretString,
    ) -> BoxFuture<'a, DomainResult<()>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            let mut guard = self.inner.state.clone().lock_owned().await;
            let (vault_key, kdf, mut updated_entries) = {
                let unlocked = self.check_idle_and_get(&mut guard)?;
                (
                    unlocked.key.clone(),
                    unlocked.kdf.clone(),
                    unlocked.entries.clone(),
                )
            };
            updated_entries.insert(key, ZeroizedSecretText::from_secret(&value));
            let encoded = seal_vault_bytes(&vault_key, &kdf, &updated_entries)?;
            let path = self.inner.vault_path.clone();
            let inner = self.inner.clone();
            tokio::spawn(async move {
                let commit =
                    tokio::task::spawn_blocking(move || atomic_write_private_file(&path, &encoded))
                        .await
                        .map_err(|err| {
                            DomainError::Storage(format!("vault write worker failed: {err}"))
                        })??;

                let unlocked = guard.as_mut().ok_or(DomainError::VaultLocked)?;
                unlocked.entries = updated_entries;
                unlocked.last_activity = Instant::now();
                drop(guard);
                inner.reschedule_idle_watchdog();
                committed_durability(commit, "store vault secret")
            })
            .await
            .map_err(|err| DomainError::Storage(format!("vault write task failed: {err}")))??;

            Ok(())
        })
    }

    fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            let mut guard = self.inner.state.clone().lock_owned().await;
            let (vault_key, kdf, mut updated_entries) = {
                let unlocked = self.check_idle_and_get(&mut guard)?;
                if !unlocked.entries.contains_key(&key) {
                    unlocked.last_activity = Instant::now();
                    drop(guard);
                    self.inner.reschedule_idle_watchdog();
                    return Ok(());
                }
                (
                    unlocked.key.clone(),
                    unlocked.kdf.clone(),
                    unlocked.entries.clone(),
                )
            };
            updated_entries.remove(&key);
            let encoded = seal_vault_bytes(&vault_key, &kdf, &updated_entries)?;
            let path = self.inner.vault_path.clone();
            let inner = self.inner.clone();
            tokio::spawn(async move {
                let commit =
                    tokio::task::spawn_blocking(move || atomic_write_private_file(&path, &encoded))
                        .await
                        .map_err(|err| {
                            DomainError::Storage(format!("vault write worker failed: {err}"))
                        })??;

                let unlocked = guard.as_mut().ok_or(DomainError::VaultLocked)?;
                unlocked.entries = updated_entries;
                unlocked.last_activity = Instant::now();
                drop(guard);
                inner.reschedule_idle_watchdog();
                committed_durability(commit, "delete vault secret")
            })
            .await
            .map_err(|err| DomainError::Storage(format!("vault delete task failed: {err}")))??;

            Ok(())
        })
    }

    fn is_persistent(&self) -> bool {
        true
    }
}

/// A write whose rename and in-memory update already committed must not surface a
/// parent-directory sync failure as an ordinary uncommitted error: callers would
/// roll back (or report failure for) a secret that is in fact live on disk and in
/// RAM. Log the durability warning and report the committed outcome instead.
fn committed_durability(commit: AtomicWriteCommit, operation: &'static str) -> DomainResult<()> {
    match commit.durability {
        Ok(()) => Ok(()),
        Err(err) => {
            tracing::warn!(
                error = %err,
                operation,
                "vault write committed but parent directory sync failed"
            );
            Ok(())
        }
    }
}

fn validate_non_empty_password(password: &SecretString, label: &str) -> DomainResult<()> {
    if password.is_empty() {
        return Err(DomainError::Validation(format!(
            "{label} must not be empty"
        )));
    }
    Ok(())
}

/// Open `path` without blocking on a FIFO/device on Unix, so callers can check
/// `metadata().is_file()` before reading instead of hanging on a mistaken path.
fn open_without_blocking(path: &Path) -> std::io::Result<fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        fs::File::open(path)
    }
}

fn read_vault_file(path: &Path) -> DomainResult<Vec<u8>> {
    let file = open_without_blocking(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            DomainError::NotFound(format!("local vault '{}' does not exist", path.display()))
        } else {
            DomainError::Storage(format!(
                "failed to open local vault '{}': {err}",
                path.display()
            ))
        }
    })?;
    let metadata = file
        .metadata()
        .map_err(|err| DomainError::Storage(format!("failed to inspect local vault: {err}")))?;
    if !metadata.is_file() {
        return Err(DomainError::Storage(format!(
            "local vault '{}' is not a regular file",
            path.display()
        )));
    }
    if metadata.len() > MAX_VAULT_FILE_BYTES {
        return Err(DomainError::Storage(format!(
            "local vault '{}' exceeds maximum supported size",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_VAULT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| DomainError::Storage(format!("failed to read local vault: {err}")))?;
    if bytes.len() as u64 > MAX_VAULT_FILE_BYTES {
        return Err(DomainError::Storage(
            "local vault exceeds maximum supported size".into(),
        ));
    }
    Ok(bytes)
}

fn parse_and_validate_envelope(envelope: &VaultEnvelope) -> DomainResult<ParsedAeadEnvelope> {
    let header = &envelope.header;
    if header.format != VAULT_FORMAT_ID {
        return Err(DomainError::Storage(format!(
            "unsupported local vault format '{}'",
            header.format
        )));
    }
    if header.schema_version != VAULT_SCHEMA_VERSION {
        return Err(DomainError::Storage(format!(
            "unsupported local vault schema version {}",
            header.schema_version
        )));
    }
    if header.cipher != XCHACHA20_POLY1305_CIPHER_ID {
        return Err(DomainError::Storage(format!(
            "unsupported local vault cipher '{}'",
            header.cipher
        )));
    }
    let salt = header
        .kdf
        .validate_and_decode_salt()
        .map_err(DomainError::Storage)?;
    let nonce_bytes = STANDARD
        .decode(&header.nonce_base64)
        .map_err(|err| DomainError::Storage(format!("invalid vault nonce base64: {err}")))?;
    let nonce: [u8; XNONCE_LEN] = nonce_bytes
        .try_into()
        .map_err(|_| DomainError::Storage(format!("vault nonce must be {XNONCE_LEN} bytes")))?;
    let ciphertext = STANDARD
        .decode(&envelope.ciphertext_base64)
        .map_err(|err| DomainError::Storage(format!("invalid vault ciphertext base64: {err}")))?;
    let aad = serde_json::to_vec(header)
        .map_err(|err| DomainError::Storage(format!("serialize vault header: {err}")))?;
    Ok(ParsedAeadEnvelope {
        salt,
        nonce,
        ciphertext,
        aad,
    })
}

fn seal_vault_bytes(
    key: &[u8; KEY_LEN],
    kdf: &KdfMetadata,
    entries: &BTreeMap<String, ZeroizedSecretText>,
) -> DomainResult<Vec<u8>> {
    let nonce: [u8; XNONCE_LEN] = random_bytes()?;
    let header = VaultHeader {
        format: VAULT_FORMAT_ID.into(),
        schema_version: VAULT_SCHEMA_VERSION,
        kdf: kdf.clone(),
        cipher: XCHACHA20_POLY1305_CIPHER_ID.into(),
        nonce_base64: STANDARD.encode(nonce),
    };
    let aad = serde_json::to_vec(&header)
        .map_err(|err| DomainError::Storage(format!("serialize vault header: {err}")))?;
    let payload = VaultPayload {
        entries: entries.clone(),
    };
    let plaintext = Zeroizing::new(
        serde_json::to_vec(&payload)
            .map_err(|err| DomainError::Storage(format!("serialize vault payload: {err}")))?,
    );
    let ciphertext = seal_xchacha20_poly1305(key, &nonce, &aad, &plaintext)?;
    let envelope = VaultEnvelope {
        header,
        ciphertext_base64: STANDARD.encode(ciphertext),
    };
    let encoded = serde_json::to_vec(&envelope)
        .map_err(|err| DomainError::Storage(format!("serialize vault envelope: {err}")))?;
    if encoded.len() as u64 > MAX_VAULT_FILE_BYTES {
        return Err(DomainError::Storage(format!(
            "encrypted vault exceeds maximum file size ({MAX_VAULT_FILE_BYTES} bytes)"
        )));
    }
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use domain::model::SecretKind;
    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn lifecycle_create_unlock_crud_reopen_and_locked_errors() {
        let dir = tempdir().unwrap();
        let vault = LocalVaultSecretStore::in_data_dir(dir.path());
        assert!(!vault.exists().await.unwrap());
        assert!(!vault.is_unlocked().await);

        let key_ref = SecretKeyRef::generate(SecretKind::Password);
        assert_eq!(
            vault.get(&key_ref).await.unwrap_err(),
            DomainError::VaultLocked
        );
        assert_eq!(
            vault
                .set(&key_ref, SecretString::new("secret"))
                .await
                .unwrap_err(),
            DomainError::VaultLocked
        );
        assert_eq!(
            vault.delete(&key_ref).await.unwrap_err(),
            DomainError::VaultLocked
        );

        assert!(matches!(
            vault.create(SecretString::new("")).await,
            Err(DomainError::Validation(_))
        ));

        let master = SecretString::new("correct horse battery staple");
        vault.create(master.clone()).await.unwrap();
        assert!(vault.exists().await.unwrap());
        assert!(vault.is_unlocked().await);
        assert!(vault.is_persistent());

        assert!(matches!(
            vault.create(master.clone()).await,
            Err(DomainError::Conflict(_))
        ));

        vault
            .set(&key_ref, SecretString::new("alpha-secret"))
            .await
            .unwrap();
        let second_ref = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);
        vault
            .set(&second_ref, SecretString::new("rdp-secret"))
            .await
            .unwrap();
        assert_eq!(
            vault.get(&key_ref).await.unwrap().expose_secret(),
            "alpha-secret"
        );
        assert_eq!(
            vault.get(&second_ref).await.unwrap().expose_secret(),
            "rdp-secret"
        );

        // File on disk must not expose plaintext secrets.
        let disk_text = fs::read_to_string(vault.vault_path()).unwrap();
        assert!(!disk_text.contains("alpha-secret"));
        assert!(!disk_text.contains("rdp-secret"));

        // Lock clears memory state cleanly.
        vault.lock().await;
        assert!(!vault.is_unlocked().await);
        assert_eq!(
            vault.get(&key_ref).await.unwrap_err(),
            DomainError::VaultLocked
        );

        // Wrong password fails cleanly.
        assert!(matches!(
            vault.unlock(SecretString::new("wrong-password")).await,
            Err(DomainError::AuthFailed(_))
        ));
        assert!(!vault.is_unlocked().await);

        // Reopen with fresh handle loads persisted secrets.
        let reopened = LocalVaultSecretStore::in_data_dir(dir.path());
        reopened.unlock(master).await.unwrap();
        assert_eq!(
            reopened.get(&key_ref).await.unwrap().expose_secret(),
            "alpha-secret"
        );
        assert_eq!(
            reopened.get(&second_ref).await.unwrap().expose_secret(),
            "rdp-secret"
        );

        reopened.delete(&second_ref).await.unwrap();
        assert_eq!(
            reopened.get(&second_ref).await.unwrap_err(),
            DomainError::SecretNotFound
        );
        // Deleting nonexistent entry is a clean no-op.
        reopened.delete(&second_ref).await.unwrap();
    }

    #[tokio::test]
    async fn password_rotation_idle_auto_lock_and_tamper_detection() {
        let dir = tempdir().unwrap();
        let vault = LocalVaultSecretStore::in_data_dir(dir.path());
        let initial_password = SecretString::new("initial-master-pass");
        let rotated_password = SecretString::new("rotated-master-pass");

        vault.create(initial_password.clone()).await.unwrap();
        let secret_ref = SecretKeyRef::generate(SecretKind::SyncPassphrase);
        vault
            .set(&secret_ref, SecretString::new("sync-passphrase"))
            .await
            .unwrap();

        // Wrong current password must reject rotation and preserve existing vault.
        assert!(matches!(
            vault
                .change_master_password(SecretString::new("wrong"), rotated_password.clone())
                .await,
            Err(DomainError::AuthFailed(_))
        ));

        vault
            .change_master_password(initial_password.clone(), rotated_password.clone())
            .await
            .unwrap();

        // Idle auto-lock clears access cleanly after timeout elapses.
        vault.set_auto_lock_timeout(Some(Duration::from_millis(20)));
        std::thread::sleep(Duration::from_millis(40));
        assert!(!vault.is_unlocked().await);
        assert_eq!(
            vault.get(&secret_ref).await.unwrap_err(),
            DomainError::VaultLocked
        );

        // Old password no longer unlocks; new password succeeds.
        assert!(matches!(
            vault.unlock(initial_password).await,
            Err(DomainError::AuthFailed(_))
        ));
        let fresh = LocalVaultSecretStore::in_data_dir(dir.path());
        fresh.unlock(rotated_password.clone()).await.unwrap();
        assert_eq!(
            fresh.get(&secret_ref).await.unwrap().expose_secret(),
            "sync-passphrase"
        );
        fresh.lock().await;

        // Tampering ciphertext or AAD header triggers AuthFailed.
        let raw = fs::read(vault.vault_path()).unwrap();
        let mut envelope: VaultEnvelope = serde_json::from_slice(&raw).unwrap();
        let mut ct = STANDARD.decode(&envelope.ciphertext_base64).unwrap();
        ct[0] ^= 0xFF;
        envelope.ciphertext_base64 = STANDARD.encode(ct);
        fs::write(vault.vault_path(), serde_json::to_vec(&envelope).unwrap()).unwrap();
        assert!(matches!(
            fresh.unlock(rotated_password.clone()).await,
            Err(DomainError::AuthFailed(_))
        ));

        // Tampering bound AAD KDF parameter (without touching ciphertext) also fails authentication.
        let mut valid_envelope: VaultEnvelope = serde_json::from_slice(&raw).unwrap();
        valid_envelope.header.kdf.t_cost += 1;
        fs::write(
            vault.vault_path(),
            serde_json::to_vec(&valid_envelope).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            fresh.unlock(rotated_password).await,
            Err(DomainError::AuthFailed(_))
        ));
    }

    #[tokio::test]
    async fn background_idle_timer_zeroizes_state_without_lazy_read_and_same_path_shares_state() {
        let dir = tempdir().unwrap();
        let vault_a = LocalVaultSecretStore::in_data_dir(dir.path());
        let vault_b = LocalVaultSecretStore::with_path(dir.path().join(LOCAL_VAULT_FILE_NAME));
        vault_a
            .create(SecretString::new("shared-master"))
            .await
            .unwrap();
        assert!(vault_b.is_unlocked().await);

        let key_ref = SecretKeyRef::generate(SecretKind::Password);
        vault_a
            .set(&key_ref, SecretString::new("top-secret"))
            .await
            .unwrap();
        assert_eq!(
            vault_b.get(&key_ref).await.unwrap().expose_secret(),
            "top-secret"
        );

        // Background timer must drop in-memory UnlockedVault without calling `get`/`is_unlocked`.
        vault_a.set_auto_lock_timeout(Some(Duration::from_millis(30)));
        tokio::time::sleep(Duration::from_millis(120)).await;
        let cleared_in_background = vault_a
            .inner
            .state
            .try_lock()
            .is_ok_and(|guard| guard.is_none());
        assert!(
            cleared_in_background,
            "idle watchdog must zeroize vault in background without polling"
        );
        assert_eq!(
            vault_b.get(&key_ref).await.unwrap_err(),
            DomainError::VaultLocked
        );
    }

    #[test]
    fn missing_parent_canonicalization_and_shortened_idle_timeout_work_outside_runtime() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("missing").join("nested");
        let first = LocalVaultSecretStore::in_data_dir(&path);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime
            .block_on(first.create(SecretString::new("fixture-master")))
            .unwrap();
        let second = LocalVaultSecretStore::in_data_dir(&path);
        assert!(Arc::ptr_eq(&first.inner, &second.inner));
        runtime.block_on(async {
            first
                .inner
                .state
                .lock()
                .await
                .as_mut()
                .unwrap()
                .last_activity = Instant::now() - Duration::from_secs(20);
        });
        drop(runtime);
        first.set_auto_lock_timeout(Some(Duration::from_secs(5)));
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if first
                .inner
                .state
                .try_lock()
                .is_ok_and(|state| state.is_none())
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("shortened timeout must immediately zeroize the expired vault outside Tokio");
    }

    #[tokio::test]
    async fn handles_created_before_and_after_directory_creation_share_state() {
        let dir = tempdir().unwrap();
        let nested = dir.path().join("missing").join("nested");
        let before = LocalVaultSecretStore::in_data_dir(&nested);
        std::fs::create_dir_all(&nested).unwrap();
        let after = LocalVaultSecretStore::in_data_dir(&nested);
        assert!(
            Arc::ptr_eq(&before.inner, &after.inner),
            "handles built before and after directory creation must share one state"
        );
        before
            .create(SecretString::new("shared-master"))
            .await
            .unwrap();
        assert!(after.is_unlocked().await);
    }

    #[cfg(unix)]
    #[test]
    fn read_vault_file_rejects_fifo_without_blocking() {
        let dir = tempdir().unwrap();
        let fifo_path = dir.path().join("vault.fifo");
        let c_path = std::ffi::CString::new(fifo_path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let err = read_vault_file(&fifo_path).unwrap_err();
        assert!(matches!(err, DomainError::Storage(_)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_vault_file_enforces_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let vault = LocalVaultSecretStore::in_data_dir(dir.path());
        vault
            .create(SecretString::new("unix-permissions-test"))
            .await
            .unwrap();
        let mode = fs::metadata(vault.vault_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}
