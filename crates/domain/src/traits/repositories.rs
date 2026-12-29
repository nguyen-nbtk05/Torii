//! Asynchronous repository traits separating persistence from protocol and UI layers.

use crate::error::DomainResult;
use crate::model::{
    AppSettings, Folder, FolderId, HostKeyRecord, Identity, IdentityId, PortForwardId,
    PortForwardRule, RemoteDesktopId, RemoteDesktopProfile, SecretKeyRef, ServerId, ServerProfile,
    Snippet, SnippetId, SyncState, SyncTombstone, SyncVaultId, TransportKind,
};
use crate::traits::secret_store::BoxFuture;

/// Persistence operations for folder tree nodes.
pub trait FolderRepository: Send + Sync {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<Folder>>>;
    fn get<'a>(&'a self, id: FolderId) -> BoxFuture<'a, DomainResult<Option<Folder>>>;
    fn save<'a>(&'a self, folder: &'a Folder) -> BoxFuture<'a, DomainResult<()>>;
    fn delete<'a>(&'a self, id: FolderId) -> BoxFuture<'a, DomainResult<()>>;
}

/// Persistence operations for reusable SSH identities.
pub trait IdentityRepository: Send + Sync {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<Identity>>>;
    fn get<'a>(&'a self, id: IdentityId) -> BoxFuture<'a, DomainResult<Option<Identity>>>;
    fn save<'a>(&'a self, identity: &'a Identity) -> BoxFuture<'a, DomainResult<()>>;
    fn delete<'a>(&'a self, id: IdentityId) -> BoxFuture<'a, DomainResult<()>>;
}

/// Persistence operations for SSH server profiles.
pub trait ServerRepository: Send + Sync {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<ServerProfile>>>;
    fn get<'a>(&'a self, id: ServerId) -> BoxFuture<'a, DomainResult<Option<ServerProfile>>>;
    fn save<'a>(&'a self, server: &'a ServerProfile) -> BoxFuture<'a, DomainResult<()>>;
    fn delete<'a>(&'a self, id: ServerId) -> BoxFuture<'a, DomainResult<()>>;
    /// Atomically update only SSO JWT metadata when the saved transport still matches.
    /// Returns false if the profile was deleted or its transport changed concurrently.
    fn compare_and_set_cloudflare_jwt<'a>(
        &'a self,
        id: ServerId,
        expected: &'a TransportKind,
        jwt_ref: Option<SecretKeyRef>,
        jwt_expires_at_ms: Option<i64>,
    ) -> BoxFuture<'a, DomainResult<bool>>;
}

/// Persistence operations for trusted and revoked SSH host keys.
pub trait HostKeyRepository: Send + Sync {
    /// List all stored host-key records.
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<HostKeyRecord>>>;

    /// Find exact records matching `(host, port, algorithm)`.
    fn find_exact<'a>(
        &'a self,
        host: &'a str,
        port: u16,
        algorithm: &'a str,
    ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>>;

    /// List hashed HMAC-SHA1 records stored for `algorithm` so callers can match canonical hosts.
    fn list_hashed_by_algorithm<'a>(
        &'a self,
        algorithm: &'a str,
    ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>>;

    /// Save a newly trusted exact host key (failing if a matching key is already revoked).
    fn save_trusted<'a>(&'a self, record: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>>;

    /// Atomically remove all previously `trusted` exact and matching `hashed_hmac_sha1` rows
    /// for `(record.host, record.port, record.algorithm)` before inserting `record`.
    fn replace_trusted_for_target<'a>(
        &'a self,
        record: &'a HostKeyRecord,
    ) -> BoxFuture<'a, DomainResult<()>>;

    /// Record a revoked host key, upgrading any matching trusted row monotonically.
    fn save_revoked<'a>(&'a self, record: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>>;

    /// Remove a host-key record by identifier.
    fn delete<'a>(&'a self, id: crate::model::HostKeyId) -> BoxFuture<'a, DomainResult<()>>;
}

/// Persistence operations for strongly typed application settings.
pub trait SettingsRepository: Send + Sync {
    fn load(&self) -> BoxFuture<'_, DomainResult<AppSettings>>;
    fn save<'a>(&'a self, settings: &'a AppSettings) -> BoxFuture<'a, DomainResult<()>>;
}

/// Persistence operations for saved snippets.
pub trait SnippetRepository: Send + Sync {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<Snippet>>>;
    fn get(&self, id: SnippetId) -> BoxFuture<'_, DomainResult<Option<Snippet>>>;
    fn save<'a>(&'a self, snippet: &'a Snippet) -> BoxFuture<'a, DomainResult<()>>;
    fn delete(&self, id: SnippetId) -> BoxFuture<'_, DomainResult<()>>;
}

/// Persistence operations for SSH port forwarding rules.
pub trait PortForwardRepository: Send + Sync {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<PortForwardRule>>>;
    fn list_by_server(
        &self,
        server_id: ServerId,
    ) -> BoxFuture<'_, DomainResult<Vec<PortForwardRule>>>;
    fn get(&self, id: PortForwardId) -> BoxFuture<'_, DomainResult<Option<PortForwardRule>>>;
    fn save<'a>(&'a self, rule: &'a PortForwardRule) -> BoxFuture<'a, DomainResult<()>>;
    fn delete(&self, id: PortForwardId) -> BoxFuture<'_, DomainResult<()>>;
}

/// Persistence operations for standalone and SSH-linked remote desktop profiles.
pub trait RemoteDesktopRepository: Send + Sync {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<RemoteDesktopProfile>>>;
    fn list_by_server(
        &self,
        server_id: ServerId,
    ) -> BoxFuture<'_, DomainResult<Vec<RemoteDesktopProfile>>>;
    fn get(&self, id: RemoteDesktopId)
    -> BoxFuture<'_, DomainResult<Option<RemoteDesktopProfile>>>;
    fn save<'a>(&'a self, profile: &'a RemoteDesktopProfile) -> BoxFuture<'a, DomainResult<()>>;
    fn delete(&self, id: RemoteDesktopId) -> BoxFuture<'_, DomainResult<()>>;
}

/// Persistence of device-local and reconciled deletion history.
pub trait SyncTombstoneRepository: Send + Sync {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<SyncTombstone>>>;
    fn save<'a>(&'a self, tombstone: &'a SyncTombstone) -> BoxFuture<'a, DomainResult<()>>;
    /// Prune expired tombstones only below the horizon confirmed by this particular remote vault.
    fn prune_before(
        &self,
        vault_id: SyncVaultId,
        cutoff_ms: i64,
    ) -> BoxFuture<'_, DomainResult<usize>>;
}

/// Persistence of the last successful sync and the observed remote vault horizon.
pub trait SyncStateRepository: Send + Sync {
    /// Return fresh progress when the vault differs from the last recorded vault.
    fn load(&self, vault_id: SyncVaultId) -> BoxFuture<'_, DomainResult<SyncState>>;
    /// Save only a horizon already authenticated and published by the identified remote vault.
    fn save<'a>(&'a self, state: &'a SyncState) -> BoxFuture<'a, DomainResult<()>>;
}
