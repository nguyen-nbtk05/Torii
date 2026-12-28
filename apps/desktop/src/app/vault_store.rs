//! Switchable persistent secret store backend supporting OS keyring primary
//! storage or opt-in encrypted local vault (`vault.enc`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use domain::model::SecretKeyRef;
use domain::traits::{BoxFuture, SecretStore};
use domain::{DomainResult, SecretString};
use storage::{LocalVaultSecretStore, OsKeyringSecretStore};

/// Current lifecycle status of the opt-in encrypted local secret vault.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VaultUiStatus {
    #[default]
    Disabled,
    Uninitialized,
    Locked,
    Unlocked,
}

/// Persistent secret store that dynamically routes between the native OS keyring
/// and an opt-in Argon2id + XChaCha20-Poly1305 `vault.enc` file.
pub struct SwitchablePersistentStore {
    os_keyring: OsKeyringSecretStore,
    local_vault: LocalVaultSecretStore,
    use_local_vault: AtomicBool,
}

impl SwitchablePersistentStore {
    /// Construct a switchable persistent store bound to `local_vault`.
    pub fn new(
        os_keyring: OsKeyringSecretStore,
        local_vault: LocalVaultSecretStore,
        initial_use_local_vault: bool,
        auto_lock_mins: u16,
    ) -> Self {
        local_vault.set_auto_lock_timeout(auto_lock_duration(auto_lock_mins));
        Self {
            os_keyring,
            local_vault,
            use_local_vault: AtomicBool::new(initial_use_local_vault),
        }
    }

    /// Enable or disable routing secrets through `vault.enc`.
    pub fn set_use_local_vault(&self, enabled: bool) {
        self.use_local_vault.store(enabled, Ordering::Release);
    }

    /// Return whether secrets currently persist into `vault.enc`.
    pub fn uses_local_vault(&self) -> bool {
        self.use_local_vault.load(Ordering::Acquire)
    }

    /// Borrow the native OS keyring secret store handle.
    pub fn os_keyring(&self) -> &OsKeyringSecretStore {
        &self.os_keyring
    }

    /// Borrow the underlying opt-in local vault handle.
    pub fn local_vault(&self) -> &LocalVaultSecretStore {
        &self.local_vault
    }

    /// Inspect `vault.enc` existence and unlock state regardless of whether local vault routing is enabled.
    pub async fn local_vault_flags(&self) -> DomainResult<(bool, bool)> {
        let initialized = self.local_vault.exists().await?;
        let unlocked = if initialized {
            self.local_vault.is_unlocked().await
        } else {
            false
        };
        Ok((initialized, unlocked))
    }

    /// Update the local vault idle auto-lock timeout (`0` disables idle locking).
    pub fn set_auto_lock_mins(&self, mins: u16) {
        self.local_vault
            .set_auto_lock_timeout(auto_lock_duration(mins));
    }

    /// Query the current vault status asynchronously without blocking the UI thread.
    pub async fn status(&self) -> DomainResult<VaultUiStatus> {
        if !self.uses_local_vault() {
            return Ok(VaultUiStatus::Disabled);
        }
        if !self.local_vault.exists().await? {
            return Ok(VaultUiStatus::Uninitialized);
        }
        if self.local_vault.is_unlocked().await {
            Ok(VaultUiStatus::Unlocked)
        } else {
            Ok(VaultUiStatus::Locked)
        }
    }
}

fn auto_lock_duration(mins: u16) -> Option<Duration> {
    if mins == 0 {
        None
    } else {
        Some(Duration::from_secs(u64::from(mins) * 60))
    }
}

impl SecretStore for SwitchablePersistentStore {
    fn get<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<SecretString>> {
        if self.uses_local_vault() {
            self.local_vault.get(reference)
        } else {
            self.os_keyring.get(reference)
        }
    }

    fn set<'a>(
        &'a self,
        reference: &'a SecretKeyRef,
        value: SecretString,
    ) -> BoxFuture<'a, DomainResult<()>> {
        if self.uses_local_vault() {
            self.local_vault.set(reference, value)
        } else {
            self.os_keyring.set(reference, value)
        }
    }

    fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
        if self.uses_local_vault() {
            self.local_vault.delete(reference)
        } else {
            self.os_keyring.delete(reference)
        }
    }

    fn is_persistent(&self) -> bool {
        if self.uses_local_vault() {
            self.local_vault.is_persistent()
        } else {
            OsKeyringSecretStore::is_available()
        }
    }
}

#[cfg(test)]
mod tests {
    use domain::DomainError;
    use domain::model::SecretKind;
    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn switchable_store_tracks_opt_in_vault_lifecycle_and_routes_crud() {
        let dir = tempdir().expect("tempdir");
        let store = SwitchablePersistentStore::new(
            OsKeyringSecretStore::new(),
            LocalVaultSecretStore::in_data_dir(dir.path()),
            false,
            15,
        );
        assert_eq!(store.status().await.unwrap(), VaultUiStatus::Disabled);
        assert_eq!(store.local_vault_flags().await.unwrap(), (false, false));

        store.set_use_local_vault(true);
        assert_eq!(store.status().await.unwrap(), VaultUiStatus::Uninitialized);

        let key = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);
        assert!(matches!(
            store.set(&key, SecretString::new("secret")).await,
            Err(DomainError::VaultLocked)
        ));

        store
            .local_vault()
            .create(SecretString::new("master-pass"))
            .await
            .unwrap();
        assert_eq!(store.status().await.unwrap(), VaultUiStatus::Unlocked);

        store
            .set(&key, SecretString::new("vnc-secret"))
            .await
            .unwrap();
        assert_eq!(store.get(&key).await.unwrap().expose_secret(), "vnc-secret");

        store.local_vault().lock().await;
        assert_eq!(store.status().await.unwrap(), VaultUiStatus::Locked);
        assert!(matches!(
            store.get(&key).await,
            Err(DomainError::VaultLocked)
        ));

        store
            .local_vault()
            .unlock(SecretString::new("master-pass"))
            .await
            .unwrap();
        assert_eq!(store.status().await.unwrap(), VaultUiStatus::Unlocked);
        assert_eq!(store.get(&key).await.unwrap().expose_secret(), "vnc-secret");
    }
}
