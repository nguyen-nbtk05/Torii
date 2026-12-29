//! Encrypted `.torii-backup` archive export and transactional `Merge` / `Replace` restore.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use domain::model::{
    AppSettings, BackupExportOptions, BackupRestoreMode, BackupSummary, CloudflareAuthMode, Folder,
    FolderId, HostKeyRecord, Identity, PortForwardRule, RemoteDesktopProfile,
    RemoteDesktopTransport, SecretKeyRef, SecretKind, ServerProfile, Snippet, SyncConfig,
    TransportKind,
};
use domain::traits::SecretStore;
use domain::{DomainError, DomainResult, SecretString};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::crypto::{
    KEY_LEN, KdfMetadata, ParsedAeadEnvelope, SALT_LEN, XCHACHA20_POLY1305_CIPHER_ID, XNONCE_LEN,
    ZeroizedSecretText, atomic_write_private_file, derive_argon2id_key, open_xchacha20_poly1305,
    random_bytes, seal_xchacha20_poly1305,
};
use crate::db::StorageHandle;
use crate::db::recovery::format_utc_timestamp;
use crate::repositories::port_forward::read_rule;
use crate::repositories::remote_desktop::read_profile;
use crate::repositories::snippet::read_snippet;
use crate::repositories::{
    APP_SETTINGS_KEY, map_sql_err, normalize_host_key, read_app_settings_entry, read_folder,
    read_host_key, read_identity, read_server, reconcile_backup_host_key,
};

const BACKUP_FORMAT_ID: &str = "torii.backup";
const BACKUP_SCHEMA_VERSION: u32 = 1;
const BACKUP_COMPRESSION_GZIP: &str = "gzip";
const MAX_ARCHIVE_FILE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupHeader {
    format: String,
    schema_version: u32,
    created_at_ms: i64,
    includes_secrets: bool,
    compression: String,
    kdf: KdfMetadata,
    cipher: String,
    nonce_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupArchive {
    header: BackupHeader,
    ciphertext_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupSettingsEntry {
    settings: AppSettings,
    updated_at_ms: i64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupPayload {
    folders: Vec<Folder>,
    identities: Vec<Identity>,
    servers: Vec<ServerProfile>,
    host_keys: Vec<HostKeyRecord>,
    snippets: Vec<Snippet>,
    port_forwards: Vec<PortForwardRule>,
    remote_desktops: Vec<RemoteDesktopProfile>,
    settings: Option<BackupSettingsEntry>,
    secrets: BTreeMap<String, ZeroizedSecretText>,
}

impl Drop for BackupPayload {
    fn drop(&mut self) {
        self.secrets.clear();
    }
}

/// Export all configuration entities (and referenced credentials when `options.include_secrets`
/// is enabled) into an encrypted `.torii-backup` byte archive.
pub async fn export_backup(
    handle: &StorageHandle,
    secret_store: &dyn SecretStore,
    passphrase: &SecretString,
    options: BackupExportOptions,
) -> DomainResult<(Vec<u8>, BackupSummary)> {
    validate_passphrase(passphrase)?;

    if options.include_secrets {
        verify_secret_store_available(secret_store).await?;
    }

    let mut payload = handle.with_connection(read_backup_snapshot).await?;
    // Refuse to seal an archive that restore would reject for dangling transports.
    validate_backup_transports(&payload.servers, &payload.remote_desktops)?;

    let mut warnings = Vec::new();
    if options.include_secrets {
        let refs = collect_referenced_secrets(&payload);
        for (secret_ref, label) in refs {
            match secret_store.get(&secret_ref).await {
                Ok(secret) => {
                    payload.secrets.insert(
                        secret_ref.as_key_string(),
                        ZeroizedSecretText::from_secret(&secret),
                    );
                }
                Err(DomainError::SecretNotFound) => {
                    warnings.push(format!(
                        "referenced credential missing for {label} ({})",
                        secret_ref.kind()
                    ));
                }
                Err(err) => return Err(err),
            }
        }
    }

    let summary = BackupSummary {
        folders: payload.folders.len(),
        identities: payload.identities.len(),
        servers: payload.servers.len(),
        host_keys: payload.host_keys.len(),
        snippets: payload.snippets.len(),
        port_forwards: payload.port_forwards.len(),
        remote_desktops: payload.remote_desktops.len(),
        includes_settings: payload.settings.is_some(),
        secrets: payload.secrets.len(),
        warnings,
    };

    let archive_bytes = seal_backup_archive(passphrase.clone(), options, &payload).await?;
    Ok((archive_bytes, summary))
}

/// Export an encrypted `.torii-backup` archive atomically to `path` (`0o600` on Unix).
pub async fn export_backup_to_file(
    handle: &StorageHandle,
    secret_store: &dyn SecretStore,
    passphrase: &SecretString,
    options: BackupExportOptions,
    path: impl AsRef<Path>,
) -> DomainResult<BackupSummary> {
    let (archive_bytes, summary) = export_backup(handle, secret_store, passphrase, options).await?;
    let target_path = path.as_ref().to_path_buf();
    tokio::task::spawn_blocking(move || atomic_write_private_file(&target_path, &archive_bytes))
        .await
        .map_err(|err| DomainError::Storage(format!("backup file write worker failed: {err}")))??
        .durability?;
    Ok(summary)
}

fn restore_execution_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Decrypt, validate, and restore a `.torii-backup` byte archive into SQLite and `SecretStore`.
pub async fn restore_backup(
    handle: &StorageHandle,
    secret_store: &dyn SecretStore,
    passphrase: &SecretString,
    mode: BackupRestoreMode,
    archive_bytes: &[u8],
) -> DomainResult<BackupSummary> {
    validate_passphrase(passphrase)?;
    let payload = open_and_validate_backup(passphrase.clone(), mode, archive_bytes).await?;
    let _restore_guard = restore_execution_lock().lock().await;
    match mode {
        BackupRestoreMode::Merge => apply_merge_restore(handle, secret_store, payload).await,
        BackupRestoreMode::Replace => apply_replace_restore(handle, secret_store, payload).await,
    }
}

/// Read, decrypt, validate, and restore a `.torii-backup` archive from `path`.
pub async fn restore_backup_from_file(
    handle: &StorageHandle,
    secret_store: &dyn SecretStore,
    passphrase: &SecretString,
    mode: BackupRestoreMode,
    path: impl AsRef<Path>,
) -> DomainResult<BackupSummary> {
    validate_passphrase(passphrase)?;
    let target_path = path.as_ref().to_path_buf();
    let archive_bytes = tokio::task::spawn_blocking(move || read_archive_file(&target_path))
        .await
        .map_err(|err| DomainError::Storage(format!("backup file read worker failed: {err}")))??;
    restore_backup(handle, secret_store, passphrase, mode, &archive_bytes).await
}

fn validate_passphrase(passphrase: &SecretString) -> DomainResult<()> {
    if passphrase.is_empty() {
        return Err(DomainError::Validation(
            "backup passphrase must not be empty".into(),
        ));
    }
    Ok(())
}

async fn verify_secret_store_available(secret_store: &dyn SecretStore) -> DomainResult<()> {
    let probe = SecretKeyRef::generate(SecretKind::Password);
    match secret_store.get(&probe).await {
        Ok(_) | Err(DomainError::SecretNotFound) => Ok(()),
        Err(err) => Err(err),
    }
}

fn current_epoch_ms() -> DomainResult<i64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| DomainError::Storage(format!("system clock precedes Unix epoch: {err}")))?;
    i64::try_from(elapsed.as_millis())
        .map_err(|err| DomainError::Storage(format!("timestamp out of i64 range: {err}")))
}

/// Open `path` without blocking on a FIFO/device on Unix, so callers can check
/// `metadata().is_file()` before reading instead of hanging on a mistaken path.
fn open_without_blocking(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::File::open(path)
    }
}

fn read_archive_file(path: &Path) -> DomainResult<Vec<u8>> {
    let file = open_without_blocking(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            DomainError::NotFound(format!("backup file '{}' does not exist", path.display()))
        } else {
            DomainError::Storage(format!(
                "failed to open backup file '{}': {err}",
                path.display()
            ))
        }
    })?;
    let metadata = file
        .metadata()
        .map_err(|err| DomainError::Storage(format!("failed to inspect backup file: {err}")))?;
    if !metadata.is_file() {
        return Err(DomainError::BackupFormatInvalid(format!(
            "backup path '{}' is not a regular file",
            path.display()
        )));
    }
    if metadata.len() > MAX_ARCHIVE_FILE_BYTES {
        return Err(DomainError::BackupFormatInvalid(
            "backup archive exceeds maximum supported size".into(),
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_ARCHIVE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| DomainError::Storage(format!("failed to read backup file: {err}")))?;
    if bytes.len() as u64 > MAX_ARCHIVE_FILE_BYTES {
        return Err(DomainError::BackupFormatInvalid(
            "backup archive exceeds maximum supported size".into(),
        ));
    }
    Ok(bytes)
}

async fn seal_backup_archive(
    passphrase: SecretString,
    options: BackupExportOptions,
    payload: &BackupPayload,
) -> DomainResult<Vec<u8>> {
    let created_at_ms = current_epoch_ms()?;
    let salt: [u8; SALT_LEN] = random_bytes()?;
    let nonce: [u8; XNONCE_LEN] = random_bytes()?;
    let kdf = KdfMetadata::new_default(salt);
    let header = BackupHeader {
        format: BACKUP_FORMAT_ID.into(),
        schema_version: BACKUP_SCHEMA_VERSION,
        created_at_ms,
        includes_secrets: options.include_secrets,
        compression: BACKUP_COMPRESSION_GZIP.into(),
        kdf: kdf.clone(),
        cipher: XCHACHA20_POLY1305_CIPHER_ID.into(),
        nonce_base64: STANDARD.encode(nonce),
    };
    let aad = serde_json::to_vec(&header)
        .map_err(|err| DomainError::Storage(format!("serialize backup header: {err}")))?;
    let json_bytes = Zeroizing::new(
        serde_json::to_vec(payload)
            .map_err(|err| DomainError::Storage(format!("serialize backup payload: {err}")))?,
    );
    if json_bytes.len() > MAX_DECOMPRESSED_BYTES {
        return Err(DomainError::BackupFormatInvalid(format!(
            "backup payload exceeds maximum uncompressed size ({MAX_DECOMPRESSED_BYTES} bytes)"
        )));
    }
    let compressed = tokio::task::spawn_blocking(move || compress_gzip(&json_bytes))
        .await
        .map_err(|err| {
            DomainError::Storage(format!("backup compression worker failed: {err}"))
        })??;

    let key = derive_argon2id_key(passphrase, salt, kdf.m_cost_kib, kdf.t_cost, kdf.p_cost).await?;
    let ciphertext = seal_xchacha20_poly1305(&key, &nonce, &aad, &compressed)?;
    let archive = BackupArchive {
        header,
        ciphertext_base64: STANDARD.encode(ciphertext),
    };
    let encoded_archive = serde_json::to_vec(&archive)
        .map_err(|err| DomainError::Storage(format!("serialize backup archive: {err}")))?;
    if encoded_archive.len() as u64 > MAX_ARCHIVE_FILE_BYTES {
        return Err(DomainError::BackupFormatInvalid(format!(
            "backup archive exceeds maximum size ({MAX_ARCHIVE_FILE_BYTES} bytes)"
        )));
    }
    Ok(encoded_archive)
}

fn compress_gzip(input: &[u8]) -> DomainResult<Zeroizing<Vec<u8>>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    std::io::Write::write_all(&mut encoder, input)
        .map_err(|err| DomainError::Storage(format!("failed to gzip backup payload: {err}")))?;
    let bytes = encoder
        .finish()
        .map_err(|err| DomainError::Storage(format!("failed to finalize gzip backup: {err}")))?;
    Ok(Zeroizing::new(bytes))
}

async fn open_and_validate_backup(
    passphrase: SecretString,
    mode: BackupRestoreMode,
    archive_bytes: &[u8],
) -> DomainResult<BackupPayload> {
    if archive_bytes.len() as u64 > MAX_ARCHIVE_FILE_BYTES {
        return Err(DomainError::BackupFormatInvalid(
            "backup archive exceeds maximum supported size".into(),
        ));
    }
    let archive: BackupArchive = serde_json::from_slice(archive_bytes)
        .map_err(|err| DomainError::BackupFormatInvalid(format!("invalid archive JSON: {err}")))?;
    let parsed = parse_and_validate_backup_header(&archive)?;

    let key: Zeroizing<[u8; KEY_LEN]> = derive_argon2id_key(
        passphrase,
        parsed.salt,
        archive.header.kdf.m_cost_kib,
        archive.header.kdf.t_cost,
        archive.header.kdf.p_cost,
    )
    .await?;

    let compressed = open_xchacha20_poly1305(&key, &parsed.nonce, &parsed.aad, &parsed.ciphertext)
        .map_err(|()| DomainError::BackupAuthenticationFailed)?;

    let json_bytes = tokio::task::spawn_blocking(move || decompress_gzip_bounded(&compressed))
        .await
        .map_err(|err| {
            DomainError::Storage(format!("backup decompression worker failed: {err}"))
        })??;

    let mut payload: BackupPayload = serde_json::from_slice(&json_bytes).map_err(|err| {
        DomainError::BackupFormatInvalid(format!(
            "invalid decrypted payload schema ({:?}, line {}, column {})",
            err.classify(),
            err.line(),
            err.column()
        ))
    })?;
    validate_and_normalize_payload(&mut payload, archive.header.includes_secrets, mode)?;
    Ok(payload)
}

fn parse_and_validate_backup_header(archive: &BackupArchive) -> DomainResult<ParsedAeadEnvelope> {
    let header = &archive.header;
    if header.format != BACKUP_FORMAT_ID {
        return Err(DomainError::BackupFormatInvalid(format!(
            "unsupported backup format '{}'",
            header.format
        )));
    }
    if header.schema_version != BACKUP_SCHEMA_VERSION {
        return Err(DomainError::BackupFormatInvalid(format!(
            "unsupported backup schema version {}",
            header.schema_version
        )));
    }
    if header.compression != BACKUP_COMPRESSION_GZIP {
        return Err(DomainError::BackupFormatInvalid(format!(
            "unsupported backup compression '{}'",
            header.compression
        )));
    }
    if header.cipher != XCHACHA20_POLY1305_CIPHER_ID {
        return Err(DomainError::BackupFormatInvalid(format!(
            "unsupported backup cipher '{}'",
            header.cipher
        )));
    }
    let salt = header
        .kdf
        .validate_and_decode_salt()
        .map_err(DomainError::BackupFormatInvalid)?;
    let nonce_bytes = STANDARD.decode(&header.nonce_base64).map_err(|err| {
        DomainError::BackupFormatInvalid(format!("invalid backup nonce base64: {err}"))
    })?;
    let nonce: [u8; XNONCE_LEN] = nonce_bytes.try_into().map_err(|_| {
        DomainError::BackupFormatInvalid(format!("backup nonce must be {XNONCE_LEN} bytes"))
    })?;
    let ciphertext = STANDARD.decode(&archive.ciphertext_base64).map_err(|err| {
        DomainError::BackupFormatInvalid(format!("invalid backup ciphertext base64: {err}"))
    })?;
    let aad = serde_json::to_vec(header)
        .map_err(|err| DomainError::Storage(format!("serialize backup header: {err}")))?;
    Ok(ParsedAeadEnvelope {
        salt,
        nonce,
        ciphertext,
        aad,
    })
}

fn decompress_gzip_bounded(compressed: &[u8]) -> DomainResult<Zeroizing<Vec<u8>>> {
    let decoder = GzDecoder::new(compressed);
    let mut bounded = decoder.take((MAX_DECOMPRESSED_BYTES as u64) + 1);
    let mut output = Zeroizing::new(Vec::new());
    bounded.read_to_end(&mut output).map_err(|err| {
        DomainError::BackupFormatInvalid(format!("corrupt gzip stream in backup: {err}"))
    })?;
    if output.len() > MAX_DECOMPRESSED_BYTES {
        return Err(DomainError::BackupFormatInvalid(format!(
            "decompressed backup payload exceeds {MAX_DECOMPRESSED_BYTES} byte limit"
        )));
    }
    Ok(output)
}

fn validate_and_normalize_payload(
    payload: &mut BackupPayload,
    includes_secrets: bool,
    mode: BackupRestoreMode,
) -> DomainResult<()> {
    if !includes_secrets && !payload.secrets.is_empty() {
        return Err(DomainError::BackupFormatInvalid(
            "backup header omits secrets yet archive contains secret entries".into(),
        ));
    }

    for secret_key in payload.secrets.keys() {
        let reference = SecretKeyRef::parse(secret_key).map_err(|_| {
            DomainError::BackupFormatInvalid("invalid backup secret reference".into())
        })?;
        if reference.as_key_string() != *secret_key {
            return Err(DomainError::BackupFormatInvalid(
                "non-canonical backup secret reference".into(),
            ));
        }
    }

    let folder_ids = collect_unique_ids(&payload.folders, |item| item.id, "folder")?;
    for folder in &payload.folders {
        folder
            .validate()
            .map_err(|err| DomainError::BackupFormatInvalid(err.to_string()))?;
    }
    payload.folders = sort_folders_topologically(
        &payload.folders,
        &folder_ids,
        mode == BackupRestoreMode::Replace,
    )?;

    let identity_ids = collect_unique_ids(&payload.identities, |item| item.id, "identity")?;
    for identity in &payload.identities {
        identity
            .validate()
            .map_err(|err| DomainError::BackupFormatInvalid(err.to_string()))?;
    }

    let server_ids = collect_unique_ids(&payload.servers, |item| item.id, "server")?;
    for server in &payload.servers {
        server
            .validate()
            .map_err(|err| DomainError::BackupFormatInvalid(err.to_string()))?;
        if mode == BackupRestoreMode::Replace {
            if let Some(fid) = server.folder_id
                && !folder_ids.contains(&fid)
            {
                return Err(DomainError::BackupFormatInvalid(format!(
                    "server '{}' references missing folder {}",
                    server.name, fid
                )));
            }
            if let Some(iid) = server.identity_id
                && !identity_ids.contains(&iid)
            {
                return Err(DomainError::BackupFormatInvalid(format!(
                    "server '{}' references missing identity {}",
                    server.name, iid
                )));
            }
        }
    }

    collect_unique_ids(&payload.host_keys, |item| item.id, "host_key")?;
    for host_key in &mut payload.host_keys {
        *host_key = normalize_host_key(host_key)
            .map_err(|err| DomainError::BackupFormatInvalid(err.to_string()))?;
    }

    let _snippet_ids = collect_unique_ids(&payload.snippets, |item| item.id, "snippet")?;
    for snippet in &payload.snippets {
        snippet
            .validate()
            .map_err(|err| DomainError::BackupFormatInvalid(err.to_string()))?;
        if mode == BackupRestoreMode::Replace
            && let Some(fid) = snippet.folder_id
            && !folder_ids.contains(&fid)
        {
            return Err(DomainError::BackupFormatInvalid(format!(
                "snippet '{}' references missing folder {}",
                snippet.name, fid
            )));
        }
    }

    let _forward_ids = collect_unique_ids(&payload.port_forwards, |item| item.id, "port_forward")?;
    for rule in &payload.port_forwards {
        rule.validate()
            .map_err(|err| DomainError::BackupFormatInvalid(err.to_string()))?;
        if mode == BackupRestoreMode::Replace && !server_ids.contains(&rule.server_id) {
            return Err(DomainError::BackupFormatInvalid(format!(
                "port forward '{}' references missing server {}",
                rule.name, rule.server_id
            )));
        }
    }

    let _rdp_ids = collect_unique_ids(&payload.remote_desktops, |item| item.id, "remote_desktop")?;
    for profile in &payload.remote_desktops {
        profile
            .validate()
            .map_err(|err| DomainError::BackupFormatInvalid(err.to_string()))?;
        if mode == BackupRestoreMode::Replace
            && let Some(sid) = profile.server_id
            && !server_ids.contains(&sid)
        {
            return Err(DomainError::BackupFormatInvalid(format!(
                "remote desktop '{}' references missing server {}",
                profile.name, sid
            )));
        }
    }

    if mode == BackupRestoreMode::Replace {
        validate_backup_transports(&payload.servers, &payload.remote_desktops)?;
    }

    if let Some(entry) = &payload.settings {
        entry
            .settings
            .validate()
            .map_err(|err| DomainError::BackupFormatInvalid(err.to_string()))?;
    }

    Ok(())
}

fn validate_backup_transports(
    servers: &[ServerProfile],
    desktops: &[RemoteDesktopProfile],
) -> DomainResult<()> {
    let jumps: HashMap<_, _> = servers
        .iter()
        .map(|server| {
            (
                server.id,
                match server.transport {
                    TransportKind::ProxyJump { jump_server_id } => Some(jump_server_id),
                    _ => None,
                },
            )
        })
        .collect();
    let mut checked = HashSet::new();
    for start in jumps.keys().copied() {
        let mut chain = HashSet::new();
        let mut cursor = Some(start);
        while let Some(id) = cursor {
            if checked.contains(&id) {
                break;
            }
            if !chain.insert(id) {
                return Err(DomainError::BackupFormatInvalid(
                    "backup ProxyJump chain contains a cycle".into(),
                ));
            }
            cursor = *jumps.get(&id).ok_or_else(|| {
                DomainError::BackupFormatInvalid(
                    "backup ProxyJump references a missing server".into(),
                )
            })?;
        }
        checked.extend(chain);
    }
    for desktop in desktops {
        if let RemoteDesktopTransport::SshTunnel { server_id } = desktop.transport
            && !jumps.contains_key(&server_id)
        {
            return Err(DomainError::BackupFormatInvalid(
                "backup SSH tunnel references a missing server".into(),
            ));
        }
    }
    Ok(())
}

fn validate_merged_transports(tx: &Transaction<'_>) -> DomainResult<()> {
    let servers = query_snapshot_vec(
        tx,
        "SELECT id, folder_id, name, host, port, username, identity_id, auth_method, secret_ref, passphrase_ref, transport_kind, transport_config_json, keepalive_interval_secs, created_at_ms, updated_at_ms FROM servers",
        "merged servers",
        read_server,
    )?;
    let desktops = query_snapshot_vec(
        tx,
        "SELECT id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms FROM remote_desktops",
        "merged remote desktops",
        read_profile,
    )?;
    validate_backup_transports(&servers, &desktops)
}

fn collect_unique_ids<T, Id: Eq + std::hash::Hash + Copy>(
    items: &[T],
    id_fn: impl Fn(&T) -> Id,
    label: &str,
) -> DomainResult<HashSet<Id>> {
    let mut ids = HashSet::with_capacity(items.len());
    for item in items {
        if !ids.insert(id_fn(item)) {
            return Err(DomainError::BackupFormatInvalid(format!(
                "duplicate {label} ID in backup payload"
            )));
        }
    }
    Ok(ids)
}

fn sort_folders_topologically(
    folders: &[Folder],
    folder_ids: &HashSet<FolderId>,
    require_all_parents: bool,
) -> DomainResult<Vec<Folder>> {
    let mut ordered = Vec::with_capacity(folders.len());
    let mut emitted = HashSet::with_capacity(folders.len());
    let mut remaining: Vec<Folder> = folders.to_vec();

    while !remaining.is_empty() {
        let mut next_remaining = Vec::new();
        let before = ordered.len();
        for folder in remaining {
            let ready = match folder.parent_id {
                None => true,
                Some(parent_id) => {
                    if emitted.contains(&parent_id) {
                        true
                    } else if !folder_ids.contains(&parent_id) {
                        if require_all_parents {
                            return Err(DomainError::BackupFormatInvalid(format!(
                                "folder '{}' references missing parent folder {}",
                                folder.name, parent_id
                            )));
                        }
                        true
                    } else {
                        false
                    }
                }
            };
            if ready {
                emitted.insert(folder.id);
                ordered.push(folder);
            } else {
                next_remaining.push(folder);
            }
        }
        if ordered.len() == before {
            return Err(DomainError::BackupFormatInvalid(
                "folder hierarchy contains a parent cycle".into(),
            ));
        }
        remaining = next_remaining;
    }

    Ok(ordered)
}

fn query_snapshot_vec<T>(
    tx: &Transaction<'_>,
    sql: &str,
    label: &str,
    mapper: fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> DomainResult<Vec<T>> {
    let mut stmt = tx
        .prepare(sql)
        .map_err(|err| map_sql_err(&format!("prepare backup {label} snapshot"), err))?;
    stmt.query_map([], mapper)
        .map_err(|err| map_sql_err(&format!("query backup {label}"), err))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|err| map_sql_err(&format!("read backup {label}"), err))
}

fn read_backup_snapshot(conn: &mut Connection) -> DomainResult<BackupPayload> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(|err| map_sql_err("begin backup snapshot transaction", err))?;

    let folders = query_snapshot_vec(
        &tx,
        "SELECT id, name, parent_id, sort_order, created_at_ms, updated_at_ms
         FROM folders ORDER BY sort_order ASC, name ASC",
        "folders",
        read_folder,
    )?;
    let identities = query_snapshot_vec(
        &tx,
        "SELECT id, name, username, auth_method, secret_ref, passphrase_ref,
                created_at_ms, updated_at_ms
         FROM identities ORDER BY name ASC",
        "identities",
        read_identity,
    )?;
    let servers = query_snapshot_vec(
        &tx,
        "SELECT id, folder_id, name, host, port, username, identity_id,
                auth_method, secret_ref, passphrase_ref, transport_kind,
                transport_config_json, keepalive_interval_secs,
                created_at_ms, updated_at_ms
         FROM servers ORDER BY name ASC",
        "servers",
        read_server,
    )?;
    let host_keys = query_snapshot_vec(
        &tx,
        "SELECT id, host_pattern_kind, host, port, algorithm,
                public_key_blob, fingerprint_sha256, trust_state,
                first_seen_ms, last_seen_ms
         FROM host_keys ORDER BY host_pattern_kind ASC, host ASC, port ASC",
        "host_keys",
        read_host_key,
    )?;
    let snippets = query_snapshot_vec(
        &tx,
        "SELECT id, folder_id, name, description, command, tags_json, created_at_ms, updated_at_ms
         FROM snippets ORDER BY name, id",
        "snippets",
        read_snippet,
    )?;
    let port_forwards = query_snapshot_vec(
        &tx,
        "SELECT id, server_id, name, kind, bind_host, bind_port, target_host, target_port,
                auto_start_on_connect, created_at_ms, updated_at_ms
         FROM port_forwards ORDER BY name, id",
        "port_forwards",
        read_rule,
    )?;
    let remote_desktops = query_snapshot_vec(
        &tx,
        "SELECT id, server_id, name, protocol, host, port, username, domain, secret_ref,
                transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms
         FROM remote_desktops ORDER BY name, id",
        "remote_desktops",
        read_profile,
    )?;

    let settings =
        read_app_settings_entry(&tx)?.map(|(settings, updated_at_ms)| BackupSettingsEntry {
            settings,
            updated_at_ms,
        });

    Ok(BackupPayload {
        folders,
        identities,
        servers,
        host_keys,
        snippets,
        port_forwards,
        remote_desktops,
        settings,
        secrets: BTreeMap::new(),
    })
}

fn collect_referenced_secrets(payload: &BackupPayload) -> BTreeMap<SecretKeyRef, String> {
    let mut refs = BTreeMap::new();
    for identity in &payload.identities {
        if let Some(reference) = &identity.secret_ref {
            refs.insert(reference.clone(), format!("identity '{}'", identity.name));
        }
        if let Some(reference) = &identity.passphrase_ref {
            refs.insert(reference.clone(), format!("identity '{}'", identity.name));
        }
    }
    for server in &payload.servers {
        collect_server_refs(server, |reference| {
            refs.insert(reference.clone(), format!("server '{}'", server.name));
        });
    }
    for profile in &payload.remote_desktops {
        if let Some(reference) = &profile.secret_ref {
            refs.insert(
                reference.clone(),
                format!("remote desktop '{}'", profile.name),
            );
        }
    }
    if let Some(entry) = &payload.settings {
        collect_settings_refs(&entry.settings, |reference| {
            refs.insert(reference.clone(), "application sync settings".into());
        });
    }
    refs
}

fn collect_server_refs(server: &ServerProfile, mut emit: impl FnMut(&SecretKeyRef)) {
    if let Some(reference) = &server.secret_ref {
        emit(reference);
    }
    if let Some(reference) = &server.passphrase_ref {
        emit(reference);
    }
    if let domain::model::TransportKind::CloudflareAccessWs { auth, .. } = &server.transport {
        match auth {
            CloudflareAuthMode::ServiceToken { secret_ref, .. } => emit(secret_ref),
            CloudflareAuthMode::InteractiveSso {
                jwt_ref: Some(reference),
                ..
            } => emit(reference),
            CloudflareAuthMode::InteractiveSso { jwt_ref: None, .. } => {}
        }
    }
}

fn collect_settings_refs(settings: &AppSettings, mut emit: impl FnMut(&SecretKeyRef)) {
    if let Some(reference) = &settings.sync.passphrase_ref {
        emit(reference);
    }
    if let Some(backend) = &settings.sync.backend {
        match backend {
            SyncConfig::WebDav {
                secret_ref: Some(reference),
                ..
            }
            | SyncConfig::Git {
                secret_ref: Some(reference),
                ..
            } => emit(reference),
            SyncConfig::S3 { secret_ref, .. } => emit(secret_ref),
            SyncConfig::WebDav {
                secret_ref: None, ..
            }
            | SyncConfig::Git {
                secret_ref: None, ..
            } => {}
        }
    }
}

pub(crate) fn collect_db_active_refs(conn: &Connection) -> DomainResult<HashSet<SecretKeyRef>> {
    let mut active = HashSet::new();
    {
        let mut stmt = conn
            .prepare("SELECT secret_ref, passphrase_ref FROM identities")
            .map_err(|err| map_sql_err("scan identity secret refs", err))?;
        let mut rows = stmt
            .query([])
            .map_err(|err| map_sql_err("query identity secret refs", err))?;
        while let Some(row) = rows
            .next()
            .map_err(|err| map_sql_err("read identity secret refs", err))?
        {
            for idx in [0usize, 1usize] {
                if let Some(raw) = row
                    .get::<_, Option<String>>(idx)
                    .map_err(|err| map_sql_err("read identity ref column", err))?
                {
                    active.insert(SecretKeyRef::parse(&raw).map_err(|_| {
                        DomainError::Storage("invalid stored identity secret reference".into())
                    })?);
                }
            }
        }
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, folder_id, name, host, port, username, identity_id,
                        auth_method, secret_ref, passphrase_ref, transport_kind,
                        transport_config_json, keepalive_interval_secs,
                        created_at_ms, updated_at_ms
                 FROM servers",
            )
            .map_err(|err| map_sql_err("scan server secret refs", err))?;
        let servers = stmt
            .query_map([], read_server)
            .map_err(|err| map_sql_err("query server secret refs", err))?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|err| map_sql_err("read server secret refs", err))?;
        for server in &servers {
            collect_server_refs(server, |reference| {
                active.insert(reference.clone());
            });
        }
    }
    {
        let mut stmt = conn
            .prepare("SELECT secret_ref FROM remote_desktops")
            .map_err(|err| map_sql_err("scan remote desktop secret refs", err))?;
        let mut rows = stmt
            .query([])
            .map_err(|err| map_sql_err("query remote desktop secret refs", err))?;
        while let Some(row) = rows
            .next()
            .map_err(|err| map_sql_err("read remote desktop secret refs", err))?
        {
            if let Some(raw) = row
                .get::<_, Option<String>>(0)
                .map_err(|err| map_sql_err("read remote desktop ref column", err))?
            {
                active.insert(SecretKeyRef::parse(&raw).map_err(|_| {
                    DomainError::Storage("invalid stored remote desktop secret reference".into())
                })?);
            }
        }
    }
    if let Some((settings, _updated)) = read_app_settings_entry(conn)? {
        collect_settings_refs(&settings, |reference| {
            active.insert(reference.clone());
        });
    }
    Ok(active)
}

async fn stage_secrets(
    secret_store: &dyn SecretStore,
    entries: &BTreeMap<String, ZeroizedSecretText>,
    refs_to_stage: &BTreeSet<SecretKeyRef>,
) -> DomainResult<HashMap<SecretKeyRef, SecretKeyRef>> {
    let mut staged_map = HashMap::new();
    let mut staged_refs = Vec::new();
    for old_ref in refs_to_stage {
        let Some(secret_text) = entries.get(&old_ref.as_key_string()) else {
            continue;
        };
        let new_ref = SecretKeyRef::generate(old_ref.kind());
        // Track the ref before writing so a post-persist durability failure still
        // rolls back the staged secret instead of orphaning it in the store.
        staged_refs.push(new_ref.clone());
        if let Err(err) = secret_store
            .set(&new_ref, secret_text.to_secret_string())
            .await
        {
            rollback_secret_refs(secret_store, &staged_refs).await;
            return Err(err);
        }
        staged_map.insert(old_ref.clone(), new_ref);
    }
    Ok(staged_map)
}

async fn rollback_secret_refs(secret_store: &dyn SecretStore, refs: &[SecretKeyRef]) {
    for reference in refs {
        if let Err(err) = secret_store.delete(reference).await {
            tracing::warn!(
                error = %err,
                kind = %reference.kind(),
                "failed to roll back staged backup credential"
            );
        }
    }
}

async fn cleanup_superseded_refs(
    secret_store: &dyn SecretStore,
    refs: &[SecretKeyRef],
    warnings: &mut Vec<String>,
) {
    for reference in refs {
        if let Err(err) = secret_store.delete(reference).await {
            warnings.push(format!(
                "failed to clean up superseded {} credential: {err}",
                reference.kind()
            ));
        }
    }
}

fn remap_optional_ref(
    slot: &mut Option<SecretKeyRef>,
    staged_map: &HashMap<SecretKeyRef, SecretKeyRef>,
    used_staged: &mut Vec<SecretKeyRef>,
) {
    if let Some(current) = slot
        && let Some(new_ref) = staged_map.get(current)
    {
        used_staged.push(new_ref.clone());
        *current = new_ref.clone();
    }
}

fn remap_required_ref(
    slot: &mut SecretKeyRef,
    staged_map: &HashMap<SecretKeyRef, SecretKeyRef>,
    used_staged: &mut Vec<SecretKeyRef>,
) {
    if let Some(new_ref) = staged_map.get(slot) {
        used_staged.push(new_ref.clone());
        *slot = new_ref.clone();
    }
}

fn remap_identity_refs(
    identity: &mut Identity,
    staged_map: &HashMap<SecretKeyRef, SecretKeyRef>,
) -> Vec<SecretKeyRef> {
    let mut used = Vec::new();
    remap_optional_ref(&mut identity.secret_ref, staged_map, &mut used);
    remap_optional_ref(&mut identity.passphrase_ref, staged_map, &mut used);
    used
}

fn remap_server_refs(
    server: &mut ServerProfile,
    staged_map: &HashMap<SecretKeyRef, SecretKeyRef>,
) -> Vec<SecretKeyRef> {
    let mut used = Vec::new();
    remap_optional_ref(&mut server.secret_ref, staged_map, &mut used);
    remap_optional_ref(&mut server.passphrase_ref, staged_map, &mut used);
    if let domain::model::TransportKind::CloudflareAccessWs { auth, .. } = &mut server.transport {
        match auth {
            CloudflareAuthMode::ServiceToken { secret_ref, .. } => {
                remap_required_ref(secret_ref, staged_map, &mut used);
            }
            CloudflareAuthMode::InteractiveSso { jwt_ref, .. } => {
                remap_optional_ref(jwt_ref, staged_map, &mut used);
            }
        }
    }
    used
}

fn remap_remote_desktop_refs(
    profile: &mut RemoteDesktopProfile,
    staged_map: &HashMap<SecretKeyRef, SecretKeyRef>,
) -> Vec<SecretKeyRef> {
    let mut used = Vec::new();
    remap_optional_ref(&mut profile.secret_ref, staged_map, &mut used);
    used
}

fn remap_settings_refs(
    settings: &mut AppSettings,
    staged_map: &HashMap<SecretKeyRef, SecretKeyRef>,
) -> Vec<SecretKeyRef> {
    let mut used = Vec::new();
    remap_optional_ref(&mut settings.sync.passphrase_ref, staged_map, &mut used);
    if let Some(backend) = &mut settings.sync.backend {
        match backend {
            SyncConfig::WebDav { secret_ref, .. } | SyncConfig::Git { secret_ref, .. } => {
                remap_optional_ref(secret_ref, staged_map, &mut used);
            }
            SyncConfig::S3 { secret_ref, .. } => {
                remap_required_ref(secret_ref, staged_map, &mut used);
            }
        }
    }
    used
}

/// Restored portable preferences applied over this device's own settings, keeping
/// device-local configuration (vault selection, auto-lock, sync setup including
/// device_id and Git local_directory, and local shell program) untouched so secret
/// writes staged under the current routing stay readable after the restore.
fn preserved_device_local_settings(
    restored: &AppSettings,
    local: Option<&AppSettings>,
) -> DomainResult<AppSettings> {
    let base = local.cloned().unwrap_or_default();
    base.with_portable(&restored.portable())
}

/// When the archive carries a reference but no usable secret for it, retain this
/// device's existing reference for the same field when its kind is compatible.
/// Without a compatible local reference, keep the archive reference and warn.
fn preserve_missing_option_ref(
    slot: &mut Option<SecretKeyRef>,
    available: &BTreeMap<String, ZeroizedSecretText>,
    local: Option<SecretKeyRef>,
    label: &str,
    warnings: &mut Vec<String>,
) {
    let Some(current) = slot.clone() else {
        return;
    };
    if available.contains_key(&current.as_key_string()) {
        return;
    }
    match local {
        Some(local_ref) if local_ref.kind() == current.kind() => {
            *slot = Some(local_ref);
        }
        _ => warnings.push(format!(
            "backup archive has no usable credential for {label} ({}); no compatible local credential exists to retain",
            current.kind()
        )),
    }
}

fn preserve_identity_refs(
    identity: &mut Identity,
    local: Option<&Identity>,
    available: &BTreeMap<String, ZeroizedSecretText>,
    warnings: &mut Vec<String>,
) {
    preserve_missing_option_ref(
        &mut identity.secret_ref,
        available,
        local.and_then(|item| item.secret_ref.clone()),
        &format!("identity '{}' secret", identity.name),
        warnings,
    );
    preserve_missing_option_ref(
        &mut identity.passphrase_ref,
        available,
        local.and_then(|item| item.passphrase_ref.clone()),
        &format!("identity '{}' passphrase", identity.name),
        warnings,
    );
}

fn preserve_server_refs(
    server: &mut ServerProfile,
    local: Option<&ServerProfile>,
    available: &BTreeMap<String, ZeroizedSecretText>,
    warnings: &mut Vec<String>,
) {
    preserve_missing_option_ref(
        &mut server.secret_ref,
        available,
        local.and_then(|item| item.secret_ref.clone()),
        &format!("server '{}' secret", server.name),
        warnings,
    );
    preserve_missing_option_ref(
        &mut server.passphrase_ref,
        available,
        local.and_then(|item| item.passphrase_ref.clone()),
        &format!("server '{}' passphrase", server.name),
        warnings,
    );
    // A local service-token secret may only stand in for the archived one when it
    // was issued for the same hostname and client ID; a token for a different
    // Cloudflare application would authenticate against the wrong audience.
    let local_token = local.and_then(|item| match (&item.transport, &server.transport) {
        (
            TransportKind::CloudflareAccessWs {
                hostname: local_hostname,
                auth:
                    CloudflareAuthMode::ServiceToken {
                        client_id: local_client_id,
                        secret_ref,
                    },
            },
            TransportKind::CloudflareAccessWs {
                hostname: archived_hostname,
                auth:
                    CloudflareAuthMode::ServiceToken {
                        client_id: archived_client_id,
                        ..
                    },
            },
        ) if local_hostname == archived_hostname && local_client_id == archived_client_id => {
            Some(secret_ref.clone())
        }
        _ => None,
    });
    // A local JWT may only be retained for the same Cloudflare application:
    // hostnames compared trimmed and ASCII-case-insensitively.
    let jwt_hostname_matches = match (&server.transport, local.map(|item| &item.transport)) {
        (
            TransportKind::CloudflareAccessWs {
                hostname: archived, ..
            },
            Some(TransportKind::CloudflareAccessWs {
                hostname: local, ..
            }),
        ) => archived.trim().eq_ignore_ascii_case(local.trim()),
        _ => false,
    };
    let (local_jwt, local_jwt_expires_at_ms) = if jwt_hostname_matches {
        match local.and_then(|item| match &item.transport {
            TransportKind::CloudflareAccessWs {
                auth:
                    CloudflareAuthMode::InteractiveSso {
                        jwt_ref,
                        jwt_expires_at_ms,
                    },
                ..
            } => Some((jwt_ref.clone(), *jwt_expires_at_ms)),
            _ => None,
        }) {
            Some((jwt_ref, expires_at_ms)) => (jwt_ref, expires_at_ms),
            None => (None, None),
        }
    } else {
        (None, None)
    };
    if let TransportKind::CloudflareAccessWs { auth, .. } = &mut server.transport {
        match auth {
            CloudflareAuthMode::ServiceToken { secret_ref, .. } => {
                if !available.contains_key(&secret_ref.as_key_string()) {
                    match local_token {
                        Some(local_ref) if local_ref.kind() == secret_ref.kind() => {
                            *secret_ref = local_ref;
                        }
                        _ => warnings.push(format!(
                            "backup archive has no usable credential for server '{}' Cloudflare token ({}); no compatible local credential exists to retain",
                            server.name,
                            secret_ref.kind()
                        )),
                    }
                }
            }
            CloudflareAuthMode::InteractiveSso {
                jwt_ref,
                jwt_expires_at_ms,
            } => {
                let archived_ref = jwt_ref.clone();
                preserve_missing_option_ref(
                    jwt_ref,
                    available,
                    local_jwt.clone(),
                    &format!("server '{}' Cloudflare JWT", server.name),
                    warnings,
                );
                if *jwt_ref != archived_ref && *jwt_ref == local_jwt && local_jwt.is_some() {
                    // A retained local JWT must keep its own expiry; pairing it with
                    // the archived expiry would misstate when it stops being valid.
                    *jwt_expires_at_ms = local_jwt_expires_at_ms;
                } else if !jwt_hostname_matches
                    && archived_ref.is_some()
                    && !jwt_ref_kept_available(&archived_ref, available)
                {
                    // Hostname mismatch and no usable archived secret: leave both
                    // JWT fields unset rather than carrying a foreign token.
                    *jwt_ref = None;
                    *jwt_expires_at_ms = None;
                }
            }
        }
    }
}

fn jwt_ref_kept_available(
    archived_ref: &Option<SecretKeyRef>,
    available: &BTreeMap<String, ZeroizedSecretText>,
) -> bool {
    archived_ref
        .as_ref()
        .is_some_and(|reference| available.contains_key(&reference.as_key_string()))
}

fn preserve_remote_desktop_refs(
    profile: &mut RemoteDesktopProfile,
    local: Option<&RemoteDesktopProfile>,
    available: &BTreeMap<String, ZeroizedSecretText>,
    warnings: &mut Vec<String>,
) {
    preserve_missing_option_ref(
        &mut profile.secret_ref,
        available,
        local.and_then(|item| item.secret_ref.clone()),
        &format!("remote desktop '{}' password", profile.name),
        warnings,
    );
}

fn local_identity(conn: &Connection, entity_id: &str) -> DomainResult<Option<Identity>> {
    conn.query_row(
        "SELECT id, name, username, auth_method, secret_ref, passphrase_ref, created_at_ms, updated_at_ms FROM identities WHERE id = ?1",
        [entity_id],
        read_identity,
    )
    .optional()
    .map_err(|err| map_sql_err("load local identity for backup merge", err))
}

fn local_server(conn: &Connection, entity_id: &str) -> DomainResult<Option<ServerProfile>> {
    conn.query_row(
        "SELECT id, folder_id, name, host, port, username, identity_id, auth_method, secret_ref, passphrase_ref, transport_kind, transport_config_json, keepalive_interval_secs, created_at_ms, updated_at_ms FROM servers WHERE id = ?1",
        [entity_id],
        read_server,
    )
    .optional()
    .map_err(|err| map_sql_err("load local server for backup merge", err))
}

fn local_remote_desktop(
    conn: &Connection,
    entity_id: &str,
) -> DomainResult<Option<RemoteDesktopProfile>> {
    conn.query_row(
        "SELECT id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms FROM remote_desktops WHERE id = ?1",
        [entity_id],
        read_profile,
    )
    .optional()
    .map_err(|err| map_sql_err("load local remote desktop for backup merge", err))
}

struct ReplaceDbOutcome {
    summary: BackupSummary,
    superseded_refs: Vec<SecretKeyRef>,
}

async fn apply_replace_restore(
    handle: &StorageHandle,
    secret_store: &dyn SecretStore,
    mut payload: BackupPayload,
) -> DomainResult<BackupSummary> {
    verify_secret_store_available(secret_store).await?;

    if handle.database_path().is_some() {
        create_pre_restore_snapshot(handle).await?;
    }

    // Preserve this device's settings selection and any local credential whose
    // archive counterpart has no usable secret, before staging anything. This
    // keeps staged writes (routed by the current selection) and the final
    // persisted references consistent, and stops superseded-cleanup from
    // deleting a still-referenced local credential.
    let mut preservation_warnings = Vec::new();
    if let Some(entry) = &mut payload.settings {
        let local = handle
            .with_connection(|conn| read_app_settings_entry(conn))
            .await?;
        entry.settings = preserved_device_local_settings(
            &entry.settings,
            local.as_ref().map(|(settings, _)| settings),
        )?;
    }
    {
        use domain::traits::{IdentityRepository, RemoteDesktopRepository, ServerRepository};
        let local_identities = crate::SqliteIdentityRepository::new(handle.clone())
            .list()
            .await?;
        let local_by_id: HashMap<_, _> = local_identities
            .into_iter()
            .map(|item| (item.id, item))
            .collect();
        for identity in &mut payload.identities {
            let local = local_by_id.get(&identity.id);
            preserve_identity_refs(
                identity,
                local,
                &payload.secrets,
                &mut preservation_warnings,
            );
        }
        let local_servers = crate::SqliteServerRepository::new(handle.clone())
            .list()
            .await?;
        let local_by_id: HashMap<_, _> = local_servers
            .into_iter()
            .map(|item| (item.id, item))
            .collect();
        for server in &mut payload.servers {
            let local = local_by_id.get(&server.id);
            preserve_server_refs(server, local, &payload.secrets, &mut preservation_warnings);
        }
        let local_profiles = crate::SqliteRemoteDesktopRepository::new(handle.clone())
            .list()
            .await?;
        let local_by_id: HashMap<_, _> = local_profiles
            .into_iter()
            .map(|item| (item.id, item))
            .collect();
        for profile in &mut payload.remote_desktops {
            let local = local_by_id.get(&profile.id);
            preserve_remote_desktop_refs(
                profile,
                local,
                &payload.secrets,
                &mut preservation_warnings,
            );
        }
    }

    let refs_needed: BTreeSet<SecretKeyRef> = collect_referenced_secrets(&payload)
        .into_keys()
        .filter(|reference| payload.secrets.contains_key(&reference.as_key_string()))
        .collect();

    let staged_map = if refs_needed.is_empty() {
        HashMap::new()
    } else {
        stage_secrets(secret_store, &payload.secrets, &refs_needed).await?
    };

    let all_staged_refs: Vec<SecretKeyRef> = staged_map.values().cloned().collect();
    for identity in &mut payload.identities {
        remap_identity_refs(identity, &staged_map);
    }
    for server in &mut payload.servers {
        remap_server_refs(server, &staged_map);
    }
    for profile in &mut payload.remote_desktops {
        remap_remote_desktop_refs(profile, &staged_map);
    }
    if let Some(entry) = &mut payload.settings {
        remap_settings_refs(&mut entry.settings, &staged_map);
    }
    let staged_map_len = all_staged_refs.len();
    let summary_template = BackupSummary {
        folders: payload.folders.len(),
        identities: payload.identities.len(),
        servers: payload.servers.len(),
        host_keys: payload.host_keys.len(),
        snippets: payload.snippets.len(),
        port_forwards: payload.port_forwards.len(),
        remote_desktops: payload.remote_desktops.len(),
        includes_settings: payload.settings.is_some(),
        secrets: staged_map_len,
        warnings: preservation_warnings,
    };

    let db_result = handle
        .with_connection(move |conn| replace_database_contents(conn, &payload, summary_template))
        .await;

    let mut outcome = match db_result {
        Ok(outcome) => outcome,
        Err(err) => {
            rollback_secret_refs(secret_store, &all_staged_refs).await;
            return Err(err);
        }
    };

    cleanup_superseded_refs(
        secret_store,
        &outcome.superseded_refs,
        &mut outcome.summary.warnings,
    )
    .await;

    Ok(outcome.summary)
}

fn replace_database_contents(
    conn: &mut Connection,
    payload: &BackupPayload,
    summary: BackupSummary,
) -> DomainResult<ReplaceDbOutcome> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|err| map_sql_err("begin replace restore transaction", err))?;
    let old_refs = collect_db_active_refs(&tx)?;
    // An archive without settings must not wipe this device's settings row:
    // keep it aside and reinsert it verbatim after the tables are cleared.
    let preserved_settings = if payload.settings.is_none() {
        read_app_settings_entry(&tx)?
    } else {
        None
    };

    // Delete app_settings first so bulk delete triggers do not synthesize tombstones for local
    // entities, then clear every table while preserving locally revoked host keys.
    for stmt in [
        "DELETE FROM app_settings",
        "DELETE FROM port_forwards",
        "DELETE FROM remote_desktops",
        "DELETE FROM snippets",
        "DELETE FROM servers",
        "DELETE FROM identities",
        "DELETE FROM folders",
        "DELETE FROM host_keys WHERE trust_state <> 'revoked'",
        "DELETE FROM sync_tombstones",
        "DELETE FROM sync_state",
    ] {
        tx.execute(stmt, [])
            .map_err(|err| map_sql_err("clear tables during replace restore", err))?;
    }

    for folder in &payload.folders {
        insert_folder(&tx, folder)?;
    }
    for identity in &payload.identities {
        insert_identity(&tx, identity)?;
    }
    for server in &payload.servers {
        insert_server(&tx, server)?;
    }
    for snippet in &payload.snippets {
        insert_snippet(&tx, snippet)?;
    }
    for rule in &payload.port_forwards {
        insert_port_forward(&tx, rule)?;
    }
    for profile in &payload.remote_desktops {
        insert_remote_desktop(&tx, profile)?;
    }
    for host_key in &payload.host_keys {
        reconcile_backup_host_key(&tx, host_key.clone())?;
    }
    if let Some(entry) = &payload.settings {
        insert_or_replace_settings(&tx, entry)?;
    } else if let Some((settings, updated_at_ms)) = preserved_settings {
        insert_or_replace_settings(
            &tx,
            &BackupSettingsEntry {
                settings,
                updated_at_ms,
            },
        )?;
    }

    let remaining_refs = collect_db_active_refs(&tx)?;
    tx.commit()
        .map_err(|err| map_sql_err("commit replace restore transaction", err))?;

    let superseded_refs: Vec<SecretKeyRef> = old_refs
        .into_iter()
        .filter(|reference| !remaining_refs.contains(reference))
        .collect();

    Ok(ReplaceDbOutcome {
        summary,
        superseded_refs,
    })
}

async fn create_pre_restore_snapshot(handle: &StorageHandle) -> DomainResult<PathBuf> {
    let Some(db_path) = handle.database_path().map(Path::to_path_buf) else {
        return Err(DomainError::Storage(
            "cannot snapshot in-memory database".into(),
        ));
    };
    handle
        .with_connection(move |conn| {
            let snapshot_path = allocate_pre_restore_path(&db_path)?;
            let absolute = std::path::absolute(&snapshot_path).map_err(|err| {
                DomainError::Storage(format!("resolve pre-restore snapshot path: {err}"))
            })?;
            let snapshot_arg = absolute
                .to_str()
                .ok_or_else(|| {
                    DomainError::Storage("pre-restore snapshot path is not valid UTF-8".into())
                })?
                .to_string();
            #[cfg(windows)]
            let snapshot_arg = snapshot_arg.replace('\\', "/");
            const URI_ESCAPES: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS
                .add(b'%')
                .add(b'?')
                .add(b'#')
                .add(b' ');
            let encoded = percent_encoding::utf8_percent_encode(&snapshot_arg, URI_ESCAPES);
            let separator = if snapshot_arg.starts_with('/') {
                ""
            } else {
                "/"
            };
            let uri = format!("file:{separator}{encoded}");
            conn.execute("VACUUM INTO ?1", params![uri])
                .map_err(|err| map_sql_err("create pre-restore SQLite snapshot", err))?;
            Ok(snapshot_path)
        })
        .await
}

fn allocate_pre_restore_path(db_path: &Path) -> DomainResult<PathBuf> {
    let parent = db_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base_name = db_path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("torii.db"));
    let timestamp = format_utc_timestamp(SystemTime::now());

    let mut candidate_name = base_name.clone();
    candidate_name.push(format!(".pre-restore.{timestamp}"));
    let mut candidate = parent.join(candidate_name);
    let mut suffix = 1u32;
    while candidate
        .try_exists()
        .map_err(|err| DomainError::Storage(format!("inspect pre-restore snapshot path: {err}")))?
    {
        let mut alt_name = base_name.clone();
        alt_name.push(format!(".pre-restore.{timestamp}.{suffix}"));
        candidate = parent.join(alt_name);
        suffix = suffix
            .checked_add(1)
            .ok_or_else(|| DomainError::Storage("pre-restore snapshot names exhausted".into()))?;
    }
    Ok(candidate)
}

async fn apply_merge_restore(
    handle: &StorageHandle,
    secret_store: &dyn SecretStore,
    payload: BackupPayload,
) -> DomainResult<BackupSummary> {
    // Validate the exact effective merge before touching the secret store. The transaction rolls back.
    let mut payload = handle
        .with_connection(move |conn| {
            let mut payload = payload;
            merge_database_contents(conn, &mut payload, &HashMap::new(), false)?;
            Ok(payload)
        })
        .await?;
    let refs_to_stage = collect_all_payload_secret_refs(&payload);

    let staged_map = if refs_to_stage.is_empty() {
        HashMap::new()
    } else {
        stage_secrets(secret_store, &payload.secrets, &refs_to_stage).await?
    };
    let all_staged_refs: Vec<SecretKeyRef> = staged_map.values().cloned().collect();

    let db_result = handle
        .with_connection(move |conn| merge_database_contents(conn, &mut payload, &staged_map, true))
        .await;

    let mut outcome = match db_result {
        Ok(outcome) => outcome,
        Err(err) => {
            rollback_secret_refs(secret_store, &all_staged_refs).await;
            return Err(err);
        }
    };

    rollback_secret_refs(secret_store, &outcome.unused_staged_refs).await;
    cleanup_superseded_refs(
        secret_store,
        &outcome.superseded_old_refs,
        &mut outcome.summary.warnings,
    )
    .await;

    Ok(outcome.summary)
}

fn collect_all_payload_secret_refs(payload: &BackupPayload) -> BTreeSet<SecretKeyRef> {
    let mut refs = BTreeSet::new();
    let mut maybe_insert = |reference: &SecretKeyRef| {
        if payload.secrets.contains_key(&reference.as_key_string()) {
            refs.insert(reference.clone());
        }
    };
    for identity in &payload.identities {
        if let Some(reference) = &identity.secret_ref {
            maybe_insert(reference);
        }
        if let Some(reference) = &identity.passphrase_ref {
            maybe_insert(reference);
        }
    }
    for server in &payload.servers {
        collect_server_refs(server, |reference| maybe_insert(reference));
    }
    for profile in &payload.remote_desktops {
        if let Some(reference) = &profile.secret_ref {
            maybe_insert(reference);
        }
    }
    if let Some(entry) = &payload.settings {
        collect_settings_refs(&entry.settings, |reference| maybe_insert(reference));
    }
    refs
}

fn validate_merged_folder_hierarchy(tx: &Transaction<'_>) -> DomainResult<()> {
    let mut stmt = tx
        .prepare("SELECT id, parent_id FROM folders")
        .map_err(|err| map_sql_err("prepare merged folder cycle check", err))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .map_err(|err| map_sql_err("query merged folders for cycle check", err))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|err| map_sql_err("read merged folders for cycle check", err))?;

    let parents: HashMap<String, Option<String>> = rows.into_iter().collect();
    let mut state: HashMap<String, u8> = HashMap::with_capacity(parents.len());

    for start_id in parents.keys() {
        if state.get(start_id).copied() == Some(2) {
            continue;
        }
        let mut chain = Vec::new();
        let mut cursor = Some(start_id.as_str());
        while let Some(node_id) = cursor {
            match state.get(node_id).copied() {
                Some(2) => break,
                Some(1) => {
                    return Err(DomainError::BackupFormatInvalid(
                        "merged folder hierarchy contains a parent cycle".into(),
                    ));
                }
                _ => {
                    state.insert(node_id.to_string(), 1);
                    chain.push(node_id.to_string());
                    cursor = parents.get(node_id).and_then(|parent| parent.as_deref());
                }
            }
        }
        for visited in chain {
            state.insert(visited, 2);
        }
    }
    Ok(())
}

struct MergeDbOutcome {
    summary: BackupSummary,
    unused_staged_refs: Vec<SecretKeyRef>,
    superseded_old_refs: Vec<SecretKeyRef>,
}

fn merge_database_contents(
    conn: &mut Connection,
    payload: &mut BackupPayload,
    staged_map: &HashMap<SecretKeyRef, SecretKeyRef>,
    commit: bool,
) -> DomainResult<MergeDbOutcome> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|err| map_sql_err("begin merge restore transaction", err))?;
    tx.execute_batch("PRAGMA defer_foreign_keys = ON")
        .map_err(|err| map_sql_err("defer merge foreign keys", err))?;
    let refs_before = collect_db_active_refs(&tx)?;

    let mut summary = BackupSummary::default();
    let mut unused_staged = Vec::new();
    let mut applied_secrets = HashSet::new();

    for folder in &payload.folders {
        if upsert_folder_if_newer(&tx, folder)? {
            summary.folders += 1;
        }
    }

    for identity in &mut payload.identities {
        let local = local_identity(&tx, &identity.id.as_canonical_string())?;
        preserve_identity_refs(
            identity,
            local.as_ref(),
            &payload.secrets,
            &mut summary.warnings,
        );
        let mut staged_for_row = remap_identity_refs(identity, staged_map);
        if upsert_identity_if_newer(&tx, identity)? {
            summary.identities += 1;
            applied_secrets.extend(staged_for_row.drain(..));
        } else {
            unused_staged.extend(staged_for_row);
        }
    }

    for server in &mut payload.servers {
        let local = local_server(&tx, &server.id.as_canonical_string())?;
        preserve_server_refs(
            server,
            local.as_ref(),
            &payload.secrets,
            &mut summary.warnings,
        );
        let mut staged_for_row = remap_server_refs(server, staged_map);
        let upserted = upsert_server_if_newer(&tx, server)?;
        if upserted {
            // A restored server that a newer local tombstone deletes would vanish
            // on the next sync despite reporting success; surface the conflict
            // instead of relying on tombstone retention to resolve it later.
            let conflicting_tombstone: Option<i64> = tx
                .query_row(
                    "SELECT deleted_at_ms FROM sync_tombstones WHERE entity_kind = 'server' AND entity_id = ?1",
                    [server.id.as_canonical_string()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|err| map_sql_err("load server tombstone for backup merge", err))?;
            if conflicting_tombstone.is_some_and(|deleted_at| deleted_at >= server.updated_at_ms) {
                return Err(DomainError::SyncConflict(format!(
                    "backup server '{}' conflicts with a newer local deletion tombstone",
                    server.name
                )));
            }
        }
        if upserted {
            summary.servers += 1;
            applied_secrets.extend(staged_for_row.drain(..));
        } else {
            unused_staged.extend(staged_for_row);
        }
    }

    for host_key in &payload.host_keys {
        if reconcile_backup_host_key(&tx, host_key.clone())? {
            summary.host_keys += 1;
        }
    }

    for snippet in &payload.snippets {
        if upsert_snippet_if_newer(&tx, snippet)? {
            let conflicting_tombstone: Option<i64> = tx
                .query_row(
                    "SELECT deleted_at_ms FROM sync_tombstones WHERE entity_kind = 'snippet' AND entity_id = ?1",
                    [snippet.id.as_canonical_string()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|err| map_sql_err("load snippet tombstone for backup merge", err))?;
            if conflicting_tombstone.is_some_and(|deleted_at| deleted_at >= snippet.updated_at_ms) {
                return Err(DomainError::SyncConflict(format!(
                    "backup snippet '{}' conflicts with a newer local deletion tombstone",
                    snippet.name
                )));
            }
            summary.snippets += 1;
        }
    }

    for rule in &payload.port_forwards {
        if upsert_port_forward_if_newer(&tx, rule)? {
            summary.port_forwards += 1;
        }
    }

    for profile in &mut payload.remote_desktops {
        let local = local_remote_desktop(&tx, &profile.id.as_canonical_string())?;
        preserve_remote_desktop_refs(
            profile,
            local.as_ref(),
            &payload.secrets,
            &mut summary.warnings,
        );
        let mut staged_for_row = remap_remote_desktop_refs(profile, staged_map);
        if upsert_remote_desktop_if_newer(&tx, profile)? {
            summary.remote_desktops += 1;
            applied_secrets.extend(staged_for_row.drain(..));
        } else {
            unused_staged.extend(staged_for_row);
        }
    }

    if let Some(entry) = &mut payload.settings {
        let local_settings = read_app_settings_entry(&tx)?.map(|(settings, _)| settings);
        entry.settings = preserved_device_local_settings(&entry.settings, local_settings.as_ref())?;
        let mut staged_for_row = remap_settings_refs(&mut entry.settings, staged_map);
        if upsert_settings_if_newer(&tx, entry)? {
            summary.includes_settings = true;
            applied_secrets.extend(staged_for_row.drain(..));
        } else {
            unused_staged.extend(staged_for_row);
        }
    }

    summary.secrets = applied_secrets.len();
    validate_merged_folder_hierarchy(&tx)?;
    {
        let mut check = tx
            .prepare("PRAGMA foreign_key_check")
            .map_err(|err| map_sql_err("prepare backup relation check", err))?;
        if check
            .query([])
            .map_err(|err| map_sql_err("query backup relation check", err))?
            .next()
            .map_err(|err| map_sql_err("read backup relation check", err))?
            .is_some()
        {
            return Err(DomainError::BackupFormatInvalid(
                "merged backup references a missing entity".into(),
            ));
        }
    }
    validate_merged_transports(&tx)?;
    let refs_after = collect_db_active_refs(&tx)?;
    for staged_ref in staged_map.values() {
        if !refs_after.contains(staged_ref) {
            unused_staged.push(staged_ref.clone());
        }
    }
    if commit {
        tx.commit()
            .map_err(|err| map_sql_err("commit merge restore transaction", err))?;
    } else {
        tx.rollback()
            .map_err(|err| map_sql_err("rollback backup preflight", err))?;
    }

    let superseded_old_refs: Vec<SecretKeyRef> = refs_before
        .into_iter()
        .filter(|reference| !refs_after.contains(reference))
        .collect();
    unused_staged.retain(|reference| !refs_after.contains(reference));
    unused_staged.sort_by_key(SecretKeyRef::as_key_string);
    unused_staged.dedup();

    Ok(MergeDbOutcome {
        summary,
        unused_staged_refs: unused_staged,
        superseded_old_refs,
    })
}

fn insert_folder(tx: &Transaction<'_>, folder: &Folder) -> DomainResult<()> {
    tx.execute(
        "INSERT INTO folders (id, name, parent_id, sort_order, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            folder.id.as_canonical_string(),
            folder.name,
            folder.parent_id.map(|id| id.as_canonical_string()),
            folder.sort_order,
            folder.created_at_ms,
            folder.updated_at_ms,
        ],
    )
    .map_err(|err| map_sql_err("insert backup folder", err))?;
    Ok(())
}

fn upsert_folder_if_newer(tx: &Transaction<'_>, folder: &Folder) -> DomainResult<bool> {
    let changed = tx
        .execute(
            "INSERT INTO folders (id, name, parent_id, sort_order, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 parent_id = excluded.parent_id,
                 sort_order = excluded.sort_order,
                 updated_at_ms = excluded.updated_at_ms
             WHERE excluded.updated_at_ms > folders.updated_at_ms",
            params![
                folder.id.as_canonical_string(),
                folder.name,
                folder.parent_id.map(|id| id.as_canonical_string()),
                folder.sort_order,
                folder.created_at_ms,
                folder.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("merge backup folder", err))?;
    Ok(changed > 0)
}

fn insert_identity(tx: &Transaction<'_>, identity: &Identity) -> DomainResult<()> {
    tx.execute(
        "INSERT INTO identities (id, name, username, auth_method, secret_ref, passphrase_ref, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            identity.id.as_canonical_string(),
            identity.name,
            identity.username,
            identity.auth_method.as_str(),
            identity.secret_ref.as_ref().map(SecretKeyRef::as_key_string),
            identity.passphrase_ref.as_ref().map(SecretKeyRef::as_key_string),
            identity.created_at_ms,
            identity.updated_at_ms,
        ],
    )
    .map_err(|err| map_sql_err("insert backup identity", err))?;
    Ok(())
}

fn upsert_identity_if_newer(tx: &Transaction<'_>, identity: &Identity) -> DomainResult<bool> {
    let changed = tx
        .execute(
            "INSERT INTO identities (id, name, username, auth_method, secret_ref, passphrase_ref, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 username = excluded.username,
                 auth_method = excluded.auth_method,
                 secret_ref = excluded.secret_ref,
                 passphrase_ref = excluded.passphrase_ref,
                 updated_at_ms = excluded.updated_at_ms
             WHERE excluded.updated_at_ms > identities.updated_at_ms",
            params![
                identity.id.as_canonical_string(),
                identity.name,
                identity.username,
                identity.auth_method.as_str(),
                identity.secret_ref.as_ref().map(SecretKeyRef::as_key_string),
                identity.passphrase_ref.as_ref().map(SecretKeyRef::as_key_string),
                identity.created_at_ms,
                identity.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("merge backup identity", err))?;
    Ok(changed > 0)
}

fn insert_server(tx: &Transaction<'_>, server: &ServerProfile) -> DomainResult<()> {
    let transport_json = serde_json::to_string(&server.transport)
        .map_err(|err| DomainError::Storage(format!("serialize backup transport: {err}")))?;
    tx.execute(
        "INSERT INTO servers (id, folder_id, name, host, port, username, identity_id, auth_method, secret_ref, passphrase_ref, transport_kind, transport_config_json, keepalive_interval_secs, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            server.id.as_canonical_string(),
            server.folder_id.map(|id| id.as_canonical_string()),
            server.name,
            server.host,
            server.port as i64,
            server.username,
            server.identity_id.map(|id| id.as_canonical_string()),
            server.auth_method.map(|method| method.as_str()),
            server.secret_ref.as_ref().map(SecretKeyRef::as_key_string),
            server.passphrase_ref.as_ref().map(SecretKeyRef::as_key_string),
            server.transport.as_str(),
            transport_json,
            server.keepalive.interval_secs as i64,
            server.created_at_ms,
            server.updated_at_ms,
        ],
    )
    .map_err(|err| map_sql_err("insert backup server", err))?;
    Ok(())
}

fn upsert_server_if_newer(tx: &Transaction<'_>, server: &ServerProfile) -> DomainResult<bool> {
    let transport_json = serde_json::to_string(&server.transport)
        .map_err(|err| DomainError::Storage(format!("serialize backup transport: {err}")))?;
    let changed = tx
        .execute(
            "INSERT INTO servers (id, folder_id, name, host, port, username, identity_id, auth_method, secret_ref, passphrase_ref, transport_kind, transport_config_json, keepalive_interval_secs, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(id) DO UPDATE SET
                 folder_id = excluded.folder_id,
                 name = excluded.name,
                 host = excluded.host,
                 port = excluded.port,
                 username = excluded.username,
                 identity_id = excluded.identity_id,
                 auth_method = excluded.auth_method,
                 secret_ref = excluded.secret_ref,
                 passphrase_ref = excluded.passphrase_ref,
                 transport_kind = excluded.transport_kind,
                 transport_config_json = excluded.transport_config_json,
                 keepalive_interval_secs = excluded.keepalive_interval_secs,
                 updated_at_ms = excluded.updated_at_ms
             WHERE excluded.updated_at_ms > servers.updated_at_ms",
            params![
                server.id.as_canonical_string(),
                server.folder_id.map(|id| id.as_canonical_string()),
                server.name,
                server.host,
                server.port as i64,
                server.username,
                server.identity_id.map(|id| id.as_canonical_string()),
                server.auth_method.map(|method| method.as_str()),
                server.secret_ref.as_ref().map(SecretKeyRef::as_key_string),
                server.passphrase_ref.as_ref().map(SecretKeyRef::as_key_string),
                server.transport.as_str(),
                transport_json,
                server.keepalive.interval_secs as i64,
                server.created_at_ms,
                server.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("merge backup server", err))?;
    Ok(changed > 0)
}

fn insert_snippet(tx: &Transaction<'_>, snippet: &Snippet) -> DomainResult<()> {
    let tags_json = serde_json::to_string(&snippet.tags)
        .map_err(|err| DomainError::Storage(format!("serialize backup snippet tags: {err}")))?;
    tx.execute(
        "INSERT INTO snippets (id, folder_id, name, description, command, tags_json, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            snippet.id.as_canonical_string(),
            snippet.folder_id.map(|id| id.as_canonical_string()),
            snippet.name,
            snippet.description,
            snippet.command,
            tags_json,
            snippet.created_at_ms,
            snippet.updated_at_ms,
        ],
    )
    .map_err(|err| map_sql_err("insert backup snippet", err))?;
    Ok(())
}

fn upsert_snippet_if_newer(tx: &Transaction<'_>, snippet: &Snippet) -> DomainResult<bool> {
    let tags_json = serde_json::to_string(&snippet.tags)
        .map_err(|err| DomainError::Storage(format!("serialize backup snippet tags: {err}")))?;
    let changed = tx
        .execute(
            "INSERT INTO snippets (id, folder_id, name, description, command, tags_json, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                 folder_id = excluded.folder_id,
                 name = excluded.name,
                 description = excluded.description,
                 command = excluded.command,
                 tags_json = excluded.tags_json,
                 updated_at_ms = excluded.updated_at_ms
             WHERE excluded.updated_at_ms > snippets.updated_at_ms",
            params![
                snippet.id.as_canonical_string(),
                snippet.folder_id.map(|id| id.as_canonical_string()),
                snippet.name,
                snippet.description,
                snippet.command,
                tags_json,
                snippet.created_at_ms,
                snippet.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("merge backup snippet", err))?;
    Ok(changed > 0)
}

fn insert_port_forward(tx: &Transaction<'_>, rule: &PortForwardRule) -> DomainResult<()> {
    tx.execute(
        "INSERT INTO port_forwards (id, server_id, name, kind, bind_host, bind_port, target_host, target_port, auto_start_on_connect, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            rule.id.as_canonical_string(),
            rule.server_id.as_canonical_string(),
            rule.name,
            rule.kind.as_str(),
            rule.bind_host,
            rule.bind_port,
            rule.target_host,
            rule.target_port,
            rule.auto_start_on_connect,
            rule.created_at_ms,
            rule.updated_at_ms,
        ],
    )
    .map_err(|err| map_sql_err("insert backup port forward", err))?;
    Ok(())
}

fn upsert_port_forward_if_newer(
    tx: &Transaction<'_>,
    rule: &PortForwardRule,
) -> DomainResult<bool> {
    let changed = tx
        .execute(
            "INSERT INTO port_forwards (id, server_id, name, kind, bind_host, bind_port, target_host, target_port, auto_start_on_connect, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
                 server_id = excluded.server_id,
                 name = excluded.name,
                 kind = excluded.kind,
                 bind_host = excluded.bind_host,
                 bind_port = excluded.bind_port,
                 target_host = excluded.target_host,
                 target_port = excluded.target_port,
                 auto_start_on_connect = excluded.auto_start_on_connect,
                 updated_at_ms = excluded.updated_at_ms
             WHERE excluded.updated_at_ms > port_forwards.updated_at_ms",
            params![
                rule.id.as_canonical_string(),
                rule.server_id.as_canonical_string(),
                rule.name,
                rule.kind.as_str(),
                rule.bind_host,
                rule.bind_port,
                rule.target_host,
                rule.target_port,
                rule.auto_start_on_connect,
                rule.created_at_ms,
                rule.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("merge backup port forward", err))?;
    Ok(changed > 0)
}

fn insert_remote_desktop(tx: &Transaction<'_>, profile: &RemoteDesktopProfile) -> DomainResult<()> {
    let transport_json = serde_json::to_string(&profile.transport).map_err(|err| {
        DomainError::Storage(format!("serialize backup remote desktop transport: {err}"))
    })?;
    let options_json = serde_json::to_string(&profile.options).map_err(|err| {
        DomainError::Storage(format!("serialize backup remote desktop options: {err}"))
    })?;
    tx.execute(
        "INSERT INTO remote_desktops (id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            profile.id.as_canonical_string(),
            profile.server_id.map(|id| id.as_canonical_string()),
            profile.name,
            profile.protocol.as_str(),
            profile.host,
            profile.port,
            profile.username,
            profile.domain,
            profile.secret_ref.as_ref().map(SecretKeyRef::as_key_string),
            transport_json,
            options_json,
            profile.tls_fingerprint_sha256,
            profile.created_at_ms,
            profile.updated_at_ms,
        ],
    )
    .map_err(|err| map_sql_err("insert backup remote desktop", err))?;
    Ok(())
}

fn upsert_remote_desktop_if_newer(
    tx: &Transaction<'_>,
    profile: &RemoteDesktopProfile,
) -> DomainResult<bool> {
    let transport_json = serde_json::to_string(&profile.transport).map_err(|err| {
        DomainError::Storage(format!("serialize backup remote desktop transport: {err}"))
    })?;
    let options_json = serde_json::to_string(&profile.options).map_err(|err| {
        DomainError::Storage(format!("serialize backup remote desktop options: {err}"))
    })?;
    let changed = tx
        .execute(
            "INSERT INTO remote_desktops (id, server_id, name, protocol, host, port, username, domain, secret_ref, transport_json, options_json, tls_fingerprint_sha256, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(id) DO UPDATE SET
                 server_id = excluded.server_id,
                 name = excluded.name,
                 protocol = excluded.protocol,
                 host = excluded.host,
                 port = excluded.port,
                 username = excluded.username,
                 domain = excluded.domain,
                 secret_ref = excluded.secret_ref,
                 transport_json = excluded.transport_json,
                 options_json = excluded.options_json,
                 tls_fingerprint_sha256 = excluded.tls_fingerprint_sha256,
                 updated_at_ms = excluded.updated_at_ms
             WHERE excluded.updated_at_ms > remote_desktops.updated_at_ms",
            params![
                profile.id.as_canonical_string(),
                profile.server_id.map(|id| id.as_canonical_string()),
                profile.name,
                profile.protocol.as_str(),
                profile.host,
                profile.port,
                profile.username,
                profile.domain,
                profile.secret_ref.as_ref().map(SecretKeyRef::as_key_string),
                transport_json,
                options_json,
                profile.tls_fingerprint_sha256,
                profile.created_at_ms,
                profile.updated_at_ms,
            ],
        )
        .map_err(|err| map_sql_err("merge backup remote desktop", err))?;
    Ok(changed > 0)
}

fn insert_or_replace_settings(
    tx: &Transaction<'_>,
    entry: &BackupSettingsEntry,
) -> DomainResult<()> {
    let json = serde_json::to_string(&entry.settings)
        .map_err(|err| DomainError::Storage(format!("serialize backup app settings: {err}")))?;
    tx.execute(
        "INSERT INTO app_settings (key, value_json, updated_at_ms)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET
             value_json = excluded.value_json,
             updated_at_ms = excluded.updated_at_ms",
        params![APP_SETTINGS_KEY, json, entry.updated_at_ms],
    )
    .map_err(|err| map_sql_err("insert backup app settings", err))?;
    Ok(())
}

fn upsert_settings_if_newer(
    tx: &Transaction<'_>,
    entry: &BackupSettingsEntry,
) -> DomainResult<bool> {
    let json = serde_json::to_string(&entry.settings)
        .map_err(|err| DomainError::Storage(format!("serialize backup app settings: {err}")))?;
    let changed = tx
        .execute(
            "INSERT INTO app_settings (key, value_json, updated_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
                 value_json = excluded.value_json,
                 updated_at_ms = excluded.updated_at_ms
             WHERE excluded.updated_at_ms > app_settings.updated_at_ms",
            params![APP_SETTINGS_KEY, json, entry.updated_at_ms],
        )
        .map_err(|err| map_sql_err("merge backup app settings", err))?;
    Ok(changed > 0)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use domain::model::{
        AuthMethod, DEFAULT_FORWARD_BIND_HOST, ForwardKind, HostKeyId, HostPatternKind, IdentityId,
        KeepalivePolicy, PortForwardId, RemoteDesktopId, RemoteDesktopOptions,
        RemoteDesktopProtocol, RemoteDesktopTransport, ServerId, SnippetId, TransportKind,
        TrustState, UiLocale, UiThemeMode,
    };
    use domain::traits::{
        BoxFuture, FolderRepository, HostKeyRepository, IdentityRepository, PortForwardRepository,
        RemoteDesktopRepository, ServerRepository, SettingsRepository, SnippetRepository,
    };
    use tempfile::tempdir;

    use super::*;
    use crate::{
        SessionSecretCache, SqliteFolderRepository, SqliteHostKeyRepository,
        SqliteIdentityRepository, SqlitePortForwardRepository, SqliteRemoteDesktopRepository,
        SqliteServerRepository, SqliteSettingsRepository, SqliteSnippetRepository,
        compute_sha256_fingerprint,
    };

    #[cfg(unix)]
    #[test]
    fn read_archive_file_rejects_fifo_without_blocking() {
        let dir = tempdir().unwrap();
        let fifo_path = dir.path().join("backup.fifo");
        let c_path = std::ffi::CString::new(fifo_path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let err = read_archive_file(&fifo_path).unwrap_err();
        assert!(matches!(err, DomainError::BackupFormatInvalid(_)));
    }

    struct FaultySecretStore {
        entries: Mutex<HashMap<String, String>>,
        fail_after_sets: Mutex<Option<usize>>,
        unavailable: Mutex<bool>,
    }

    impl FaultySecretStore {
        fn new() -> Self {
            Self {
                entries: Mutex::new(HashMap::new()),
                fail_after_sets: Mutex::new(None),
                unavailable: Mutex::new(false),
            }
        }
    }

    impl SecretStore for FaultySecretStore {
        fn get<'a>(
            &'a self,
            reference: &'a SecretKeyRef,
        ) -> BoxFuture<'a, DomainResult<SecretString>> {
            let key = reference.as_key_string();
            Box::pin(async move {
                if *self.unavailable.lock().unwrap() {
                    return Err(DomainError::VaultLocked);
                }
                self.entries
                    .lock()
                    .unwrap()
                    .get(&key)
                    .map(|val| SecretString::new(val.clone()))
                    .ok_or(DomainError::SecretNotFound)
            })
        }

        fn set<'a>(
            &'a self,
            reference: &'a SecretKeyRef,
            value: SecretString,
        ) -> BoxFuture<'a, DomainResult<()>> {
            let key = reference.as_key_string();
            Box::pin(async move {
                if *self.unavailable.lock().unwrap() {
                    return Err(DomainError::VaultLocked);
                }
                let mut limit = self.fail_after_sets.lock().unwrap();
                if let Some(remaining) = limit.as_mut() {
                    if *remaining == 0 {
                        return Err(DomainError::KeyringUnavailable);
                    }
                    *remaining -= 1;
                }
                self.entries
                    .lock()
                    .unwrap()
                    .insert(key, value.expose_secret().to_string());
                Ok(())
            })
        }

        fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
            let key = reference.as_key_string();
            Box::pin(async move {
                if *self.unavailable.lock().unwrap() {
                    return Err(DomainError::VaultLocked);
                }
                self.entries.lock().unwrap().remove(&key);
                Ok(())
            })
        }

        fn is_persistent(&self) -> bool {
            true
        }
    }

    async fn populate_sample_workspace(
        handle: &StorageHandle,
        secrets: &dyn SecretStore,
        updated_at_ms: i64,
        password: &str,
    ) -> (
        ServerProfile,
        RemoteDesktopProfile,
        SecretKeyRef,
        HostKeyRecord,
    ) {
        let folders = SqliteFolderRepository::new(handle.clone());
        let identities = SqliteIdentityRepository::new(handle.clone());
        let servers = SqliteServerRepository::new(handle.clone());
        let snippets = SqliteSnippetRepository::new(handle.clone());
        let forwards = SqlitePortForwardRepository::new(handle.clone());
        let desktops = SqliteRemoteDesktopRepository::new(handle.clone());
        let settings_repo = SqliteSettingsRepository::new(handle.clone());
        let host_keys = SqliteHostKeyRepository::new(handle.clone());

        let root_folder = Folder {
            id: FolderId::generate(),
            name: "Root".into(),
            parent_id: None,
            sort_order: 0,
            created_at_ms: 10,
            updated_at_ms,
        };
        let child_folder = Folder {
            id: FolderId::generate(),
            name: "Prod".into(),
            parent_id: Some(root_folder.id),
            sort_order: 1,
            created_at_ms: 10,
            updated_at_ms,
        };
        // Save child after root in DB; later tests verify restore orders parent before child.
        folders.save(&root_folder).await.unwrap();
        folders.save(&child_folder).await.unwrap();

        let id_secret = SecretKeyRef::generate(SecretKind::PrivateKeyPem);
        secrets
            .set(&id_secret, SecretString::new("pem-key-payload"))
            .await
            .unwrap();
        let identity = Identity {
            id: IdentityId::generate(),
            name: "Deploy".into(),
            username: "deploy".into(),
            auth_method: AuthMethod::PrivateKey,
            secret_ref: Some(id_secret.clone()),
            passphrase_ref: None,
            created_at_ms: 10,
            updated_at_ms,
        };
        identities.save(&identity).await.unwrap();

        let server_secret = SecretKeyRef::generate(SecretKind::Password);
        secrets
            .set(&server_secret, SecretString::new(password))
            .await
            .unwrap();
        let server = ServerProfile {
            id: ServerId::generate(),
            folder_id: Some(child_folder.id),
            name: "App Node".into(),
            host: "app.internal".into(),
            port: 22,
            username: Some("ops".into()),
            identity_id: Some(identity.id),
            auth_method: Some(AuthMethod::Password),
            secret_ref: Some(server_secret.clone()),
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 10,
            updated_at_ms,
        };
        servers.save(&server).await.unwrap();

        snippets
            .save(&Snippet {
                id: SnippetId::generate(),
                folder_id: Some(child_folder.id),
                name: "Uptime".into(),
                description: "Show uptime".into(),
                command: "uptime".into(),
                tags: vec!["ops".into()],
                created_at_ms: 10,
                updated_at_ms,
            })
            .await
            .unwrap();

        forwards
            .save(&PortForwardRule {
                id: PortForwardId::generate(),
                server_id: server.id,
                name: "Metrics".into(),
                kind: ForwardKind::Local,
                bind_host: DEFAULT_FORWARD_BIND_HOST.into(),
                bind_port: 19090,
                target_host: Some("127.0.0.1".into()),
                target_port: Some(9090),
                auto_start_on_connect: false,
                created_at_ms: 10,
                updated_at_ms,
            })
            .await
            .unwrap();

        let rdp_secret = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);
        secrets
            .set(&rdp_secret, SecretString::new("rdp-secret-val"))
            .await
            .unwrap();
        let desktop = RemoteDesktopProfile {
            id: RemoteDesktopId::generate(),
            server_id: Some(server.id),
            name: "Win Jump".into(),
            protocol: RemoteDesktopProtocol::Rdp,
            host: "rdp.internal".into(),
            port: 3389,
            username: Some("admin".into()),
            domain: None,
            secret_ref: Some(rdp_secret),
            transport: RemoteDesktopTransport::SshTunnel {
                server_id: server.id,
            },
            options: RemoteDesktopOptions {
                enable_clipboard: true,
                enable_audio: true,
                enable_dynamic_resize: true,
                shared_folders: vec![],
            },
            tls_fingerprint_sha256: Some("AA:BB".into()),
            created_at_ms: 10,
            updated_at_ms,
        };
        desktops.save(&desktop).await.unwrap();

        let host_blob = b"trusted-ed25519-key";
        let hk = HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: "app.internal".into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            public_key_blob: host_blob.to_vec(),
            fingerprint_sha256: compute_sha256_fingerprint(host_blob),
            trust_state: TrustState::Trusted,
            first_seen_ms: 10,
            last_seen_ms: updated_at_ms,
        };
        host_keys.save_trusted(&hk).await.unwrap();

        let settings = AppSettings {
            ui_locale: UiLocale::Vi,
            ui_theme: UiThemeMode::Dark,
            ..AppSettings::default()
        };
        settings_repo.save(&settings).await.unwrap();

        (server, desktop, server_secret, hk)
    }

    #[test]
    fn cloudflare_preservation_requires_matching_token_metadata_and_pairs_jwt_expiry() {
        let make_server = |transport: TransportKind| ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "Cloudflare".into(),
            host: "origin.internal".into(),
            port: 22,
            username: None,
            identity_id: None,
            auth_method: None,
            secret_ref: None,
            passphrase_ref: None,
            transport,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 1,
            updated_at_ms: 100,
        };
        let available: BTreeMap<String, ZeroizedSecretText> = BTreeMap::new();
        let archived_token = SecretKeyRef::generate(SecretKind::CloudflareServiceTokenSecret);
        let local_token = SecretKeyRef::generate(SecretKind::CloudflareServiceTokenSecret);
        let token_transport =
            |client_id: &str, secret_ref: SecretKeyRef| TransportKind::CloudflareAccessWs {
                hostname: "access.example".into(),
                auth: CloudflareAuthMode::ServiceToken {
                    client_id: client_id.into(),
                    secret_ref,
                },
            };

        // Same hostname + client ID: local token is retained.
        let mut archived = make_server(token_transport("client-a", archived_token.clone()));
        let local = make_server(token_transport("client-a", local_token.clone()));
        let mut warnings = Vec::new();
        preserve_server_refs(&mut archived, Some(&local), &available, &mut warnings);
        assert!(warnings.is_empty());
        assert!(matches!(
            &archived.transport,
            TransportKind::CloudflareAccessWs {
                auth: CloudflareAuthMode::ServiceToken { secret_ref, .. },
                ..
            } if *secret_ref == local_token
        ));

        // Different client ID: archive reference kept and a warning is raised.
        let mut archived = make_server(token_transport("client-a", archived_token.clone()));
        let local = make_server(token_transport("client-b", local_token.clone()));
        let mut warnings = Vec::new();
        preserve_server_refs(&mut archived, Some(&local), &available, &mut warnings);
        assert_eq!(warnings.len(), 1);
        assert!(matches!(
            &archived.transport,
            TransportKind::CloudflareAccessWs {
                auth: CloudflareAuthMode::ServiceToken { secret_ref, .. },
                ..
            } if *secret_ref == archived_token
        ));

        // JWT: retained local reference carries its own expiry, not the archive's.
        let archived_jwt = SecretKeyRef::generate(SecretKind::CloudflareJwt);
        let local_jwt = SecretKeyRef::generate(SecretKind::CloudflareJwt);
        let jwt_transport = |jwt_ref: Option<SecretKeyRef>, jwt_expires_at_ms: Option<i64>| {
            TransportKind::CloudflareAccessWs {
                hostname: "access.example".into(),
                auth: CloudflareAuthMode::InteractiveSso {
                    jwt_ref,
                    jwt_expires_at_ms,
                },
            }
        };
        let mut archived = make_server(jwt_transport(Some(archived_jwt.clone()), Some(111)));
        let local = make_server(jwt_transport(Some(local_jwt.clone()), Some(222)));
        let mut warnings = Vec::new();
        preserve_server_refs(&mut archived, Some(&local), &available, &mut warnings);
        assert!(warnings.is_empty());
        assert!(matches!(
            &archived.transport,
            TransportKind::CloudflareAccessWs {
                auth: CloudflareAuthMode::InteractiveSso {
                    jwt_ref: Some(reference),
                    jwt_expires_at_ms: Some(222),
                },
                ..
            } if *reference == local_jwt
        ));

        // Case/whitespace-insensitive hostname match still retains.
        let jwt_transport_host =
            |hostname: &str, jwt_ref: Option<SecretKeyRef>, jwt_expires_at_ms: Option<i64>| {
                TransportKind::CloudflareAccessWs {
                    hostname: hostname.into(),
                    auth: CloudflareAuthMode::InteractiveSso {
                        jwt_ref,
                        jwt_expires_at_ms,
                    },
                }
            };
        let mut archived = make_server(jwt_transport_host(
            " ACCESS.example ",
            Some(archived_jwt.clone()),
            Some(111),
        ));
        let local = make_server(jwt_transport_host(
            "access.EXAMPLE",
            Some(local_jwt.clone()),
            Some(333),
        ));
        let mut warnings = Vec::new();
        preserve_server_refs(&mut archived, Some(&local), &available, &mut warnings);
        assert!(matches!(
            &archived.transport,
            TransportKind::CloudflareAccessWs {
                auth: CloudflareAuthMode::InteractiveSso {
                    jwt_ref: Some(reference),
                    jwt_expires_at_ms: Some(333),
                },
                ..
            } if *reference == local_jwt
        ));

        // Hostname mismatch: both JWT fields are left unset.
        let mut archived = make_server(jwt_transport_host(
            "other.example",
            Some(archived_jwt.clone()),
            Some(111),
        ));
        let local = make_server(jwt_transport_host(
            "access.example",
            Some(local_jwt.clone()),
            Some(222),
        ));
        let mut warnings = Vec::new();
        preserve_server_refs(&mut archived, Some(&local), &available, &mut warnings);
        assert!(!warnings.is_empty());
        assert!(matches!(
            &archived.transport,
            TransportKind::CloudflareAccessWs {
                auth: CloudflareAuthMode::InteractiveSso {
                    jwt_ref: None,
                    jwt_expires_at_ms: None,
                },
                ..
            }
        ));
    }

    async fn seed_target_with_local_server(
        handle: &StorageHandle,
        secrets: &dyn SecretStore,
        template: &ServerProfile,
    ) -> SecretKeyRef {
        let local_ref = SecretKeyRef::generate(SecretKind::Password);
        secrets
            .set(&local_ref, SecretString::new("local-working-secret"))
            .await
            .unwrap();
        let mut local = template.clone();
        local.folder_id = None;
        local.identity_id = None;
        local.secret_ref = Some(local_ref.clone());
        local.passphrase_ref = None;
        local.updated_at_ms = 50;
        SqliteServerRepository::new(handle.clone())
            .save(&local)
            .await
            .unwrap();
        let mut settings = AppSettings {
            ui_locale: UiLocale::En,
            use_local_vault: true,
            ..AppSettings::default()
        };
        settings.sync.device_id = Some("target-device".into());
        settings.terminal.local_shell_program = Some("target-shell".into());
        SqliteSettingsRepository::new(handle.clone())
            .save(&settings)
            .await
            .unwrap();
        local_ref
    }

    #[tokio::test]
    async fn restore_without_secrets_preserves_local_credential_and_device_settings() {
        let src_db = StorageHandle::open_in_memory().unwrap();
        let src_secrets = SessionSecretCache::new();
        let (server, _desktop, _secret_ref, _hk) =
            populate_sample_workspace(&src_db, &src_secrets, 100, "backup-secret").await;
        let passphrase = SecretString::new("backup-passphrase-alpha");
        let (archive_bytes, _) = export_backup(
            &src_db,
            &src_secrets,
            &passphrase,
            BackupExportOptions {
                include_secrets: false,
            },
        )
        .await
        .unwrap();

        for mode in [BackupRestoreMode::Merge, BackupRestoreMode::Replace] {
            let target_db = StorageHandle::open_in_memory().unwrap();
            let target_secrets = SessionSecretCache::new();
            let local_ref =
                seed_target_with_local_server(&target_db, &target_secrets, &server).await;
            let summary = restore_backup(
                &target_db,
                &target_secrets,
                &passphrase,
                mode,
                &archive_bytes,
            )
            .await
            .unwrap();
            let restored = SqliteServerRepository::new(target_db.clone())
                .get(server.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                restored.secret_ref,
                Some(local_ref.clone()),
                "{mode:?} restore must retain the working local credential"
            );
            assert_eq!(
                target_secrets
                    .get(&local_ref)
                    .await
                    .unwrap()
                    .expose_secret(),
                "local-working-secret",
                "{mode:?} restore must not delete the retained local credential"
            );
            assert!(
                !summary
                    .warnings
                    .iter()
                    .any(|warning| warning.contains("'App Node'")),
                "{mode:?} warnings: {:?}",
                summary.warnings
            );
            let settings = SqliteSettingsRepository::new(target_db.clone())
                .load()
                .await
                .unwrap();
            assert!(
                settings.use_local_vault,
                "{mode:?} restore keeps vault selection"
            );
            assert_eq!(settings.sync.device_id.as_deref(), Some("target-device"));
            assert_eq!(
                settings.terminal.local_shell_program.as_deref(),
                Some("target-shell")
            );
            assert_eq!(
                settings.ui_locale,
                UiLocale::Vi,
                "portable prefs still restore"
            );
        }
    }

    #[tokio::test]
    async fn merge_restore_rejects_server_conflicting_with_newer_tombstone() {
        let src_db = StorageHandle::open_in_memory().unwrap();
        let src_secrets = SessionSecretCache::new();
        let (server, _desktop, _secret_ref, _hk) =
            populate_sample_workspace(&src_db, &src_secrets, 100, "backup-secret").await;
        let passphrase = SecretString::new("backup-passphrase-alpha");
        let (archive_bytes, _) = export_backup(
            &src_db,
            &src_secrets,
            &passphrase,
            BackupExportOptions {
                include_secrets: false,
            },
        )
        .await
        .unwrap();

        let target_db = StorageHandle::open_in_memory().unwrap();
        let target_secrets = SessionSecretCache::new();
        let server_entity_id = server.id.as_canonical_string();
        target_db
            .with_connection(move |conn| {
                conn.execute(
                    "INSERT INTO sync_tombstones (entity_kind, entity_id, deleted_at_ms, device_id) VALUES ('server', ?1, 150, 'peer')",
                    [server_entity_id],
                )
                .map_err(|err| map_sql_err("insert server tombstone", err))?;
                Ok(())
            })
            .await
            .unwrap();
        let err = restore_backup(
            &target_db,
            &target_secrets,
            &passphrase,
            BackupRestoreMode::Merge,
            &archive_bytes,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, DomainError::SyncConflict(_)), "got: {err}");
        assert!(
            SqliteServerRepository::new(target_db.clone())
                .get(server.id)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn replace_restore_without_archive_settings_keeps_existing_settings() {
        let src_db = StorageHandle::open_in_memory().unwrap();
        let src_secrets = SessionSecretCache::new();
        let (server, _desktop, _secret_ref, _hk) =
            populate_sample_workspace(&src_db, &src_secrets, 100, "backup-secret").await;
        let passphrase = SecretString::new("backup-passphrase-alpha");
        // Build an archive whose payload has no settings entry at all.
        let mut payload = src_db.with_connection(read_backup_snapshot).await.unwrap();
        payload.settings = None;
        let archive_bytes = seal_backup_archive(
            passphrase.clone(),
            BackupExportOptions {
                include_secrets: false,
            },
            &payload,
        )
        .await
        .unwrap();

        let target_db = StorageHandle::open_in_memory().unwrap();
        let target_secrets = SessionSecretCache::new();
        seed_target_with_local_server(&target_db, &target_secrets, &server).await;
        let summary = restore_backup(
            &target_db,
            &target_secrets,
            &passphrase,
            BackupRestoreMode::Replace,
            &archive_bytes,
        )
        .await
        .unwrap();
        assert!(!summary.includes_settings);
        let settings = SqliteSettingsRepository::new(target_db.clone())
            .load()
            .await
            .unwrap();
        assert!(settings.use_local_vault);
        assert_eq!(settings.sync.device_id.as_deref(), Some("target-device"));
        assert_eq!(
            settings.terminal.local_shell_program.as_deref(),
            Some("target-shell")
        );
        assert!(
            SqliteServerRepository::new(target_db)
                .get(server.id)
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn merge_restore_rejects_snippet_conflicting_with_newer_tombstone() {
        let src_db = StorageHandle::open_in_memory().unwrap();
        let src_secrets = SessionSecretCache::new();
        populate_sample_workspace(&src_db, &src_secrets, 100, "backup-secret").await;
        let passphrase = SecretString::new("backup-passphrase-alpha");
        let (archive_bytes, _) = export_backup(
            &src_db,
            &src_secrets,
            &passphrase,
            BackupExportOptions {
                include_secrets: false,
            },
        )
        .await
        .unwrap();
        let snippet_id = src_db
            .with_connection(|conn| {
                conn.query_row("SELECT id FROM snippets LIMIT 1", [], |row| {
                    row.get::<_, String>(0)
                })
                .map_err(|err| map_sql_err("load sample snippet id", err))
            })
            .await
            .unwrap();
        let snippet_entity_id = snippet_id.clone();

        let target_db = StorageHandle::open_in_memory().unwrap();
        let target_secrets = SessionSecretCache::new();
        target_db
            .with_connection(move |conn| {
                conn.execute(
                    "INSERT INTO sync_tombstones (entity_kind, entity_id, deleted_at_ms, device_id) VALUES ('snippet', ?1, 150, 'peer')",
                    [snippet_entity_id],
                )
                .map_err(|err| map_sql_err("insert snippet tombstone", err))?;
                Ok(())
            })
            .await
            .unwrap();
        let err = restore_backup(
            &target_db,
            &target_secrets,
            &passphrase,
            BackupRestoreMode::Merge,
            &archive_bytes,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, DomainError::SyncConflict(_)), "got: {err}");
        let restored = target_db
            .with_connection(move |conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM snippets WHERE id = ?1",
                    [snippet_id],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(|err| map_sql_err("count restored snippet", err))
            })
            .await
            .unwrap();
        assert_eq!(
            restored, 0,
            "the conflicted snippet must roll back with the merge"
        );
    }

    #[tokio::test]
    async fn round_trip_with_and_without_secrets_and_fail_closed_export() {
        let src_db = StorageHandle::open_in_memory().unwrap();
        let src_secrets = FaultySecretStore::new();
        let (server, _desktop, _secret_ref, _hk) =
            populate_sample_workspace(&src_db, &src_secrets, 100, "ssh-pass-alpha").await;

        let passphrase = SecretString::new("backup-passphrase-alpha");
        assert!(matches!(
            export_backup(
                &src_db,
                &src_secrets,
                &SecretString::new(""),
                BackupExportOptions {
                    include_secrets: false
                }
            )
            .await,
            Err(DomainError::Validation(_))
        ));

        *src_secrets.unavailable.lock().unwrap() = true;
        assert_eq!(
            export_backup(
                &src_db,
                &src_secrets,
                &passphrase,
                BackupExportOptions {
                    include_secrets: true
                }
            )
            .await
            .unwrap_err(),
            DomainError::VaultLocked
        );
        *src_secrets.unavailable.lock().unwrap() = false;

        let dir = tempdir().unwrap();
        let metadata_path = dir.path().join("meta.torii-backup");
        let meta_summary = export_backup_to_file(
            &src_db,
            &src_secrets,
            &passphrase,
            BackupExportOptions {
                include_secrets: false,
            },
            &metadata_path,
        )
        .await
        .unwrap();
        assert_eq!(meta_summary.servers, 1);
        assert_eq!(meta_summary.secrets, 0);
        assert!(meta_summary.includes_settings);

        let full_path = dir.path().join("full.torii-backup");
        let full_summary = export_backup_to_file(
            &src_db,
            &src_secrets,
            &passphrase,
            BackupExportOptions {
                include_secrets: true,
            },
            &full_path,
        )
        .await
        .unwrap();
        assert_eq!(full_summary.secrets, 3);

        // Restore without secrets into empty DB: metadata succeeds, secrets remain absent.
        let meta_target_db = StorageHandle::open_in_memory().unwrap();
        let meta_target_secrets = SessionSecretCache::new();
        let restored_meta = restore_backup_from_file(
            &meta_target_db,
            &meta_target_secrets,
            &passphrase,
            BackupRestoreMode::Replace,
            &metadata_path,
        )
        .await
        .unwrap();
        assert_eq!(restored_meta.servers, 1);
        assert_eq!(restored_meta.secrets, 0);

        // Restore with secrets allocates new SecretKeyRefs cleanly and loads all secrets.
        let full_target_db = StorageHandle::open_in_memory().unwrap();
        let full_target_secrets = SessionSecretCache::new();
        let restored_full = restore_backup_from_file(
            &full_target_db,
            &full_target_secrets,
            &passphrase,
            BackupRestoreMode::Replace,
            &full_path,
        )
        .await
        .unwrap();
        assert_eq!(restored_full.folders, 2);
        assert_eq!(restored_full.servers, 1);
        assert_eq!(restored_full.remote_desktops, 1);
        assert_eq!(restored_full.secrets, 3);

        let restored_server = SqliteServerRepository::new(full_target_db.clone())
            .get(server.id)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(restored_server.secret_ref, server.secret_ref);
        let loaded_secret = full_target_secrets
            .get(restored_server.secret_ref.as_ref().unwrap())
            .await
            .unwrap();
        assert_eq!(loaded_secret.expose_secret(), "ssh-pass-alpha");
    }

    #[tokio::test]
    async fn authentication_and_format_validation_errors_are_strict() {
        let db = StorageHandle::open_in_memory().unwrap();
        let secrets = SessionSecretCache::new();
        populate_sample_workspace(&db, &secrets, 100, "secret-value").await;

        let passphrase = SecretString::new("correct-backup-pass");
        let (archive_bytes, _) = export_backup(
            &db,
            &secrets,
            &passphrase,
            BackupExportOptions {
                include_secrets: true,
            },
        )
        .await
        .unwrap();

        let target_db = StorageHandle::open_in_memory().unwrap();
        let target_secrets = SessionSecretCache::new();

        // Wrong passphrase -> BackupAuthenticationFailed.
        assert_eq!(
            restore_backup(
                &target_db,
                &target_secrets,
                &SecretString::new("wrong-passphrase"),
                BackupRestoreMode::Replace,
                &archive_bytes,
            )
            .await
            .unwrap_err(),
            DomainError::BackupAuthenticationFailed
        );

        // Tampered ciphertext -> BackupAuthenticationFailed.
        let mut parsed: BackupArchive = serde_json::from_slice(&archive_bytes).unwrap();
        let mut ct = STANDARD.decode(&parsed.ciphertext_base64).unwrap();
        ct[0] ^= 0xFF;
        parsed.ciphertext_base64 = STANDARD.encode(ct);
        assert_eq!(
            restore_backup(
                &target_db,
                &target_secrets,
                &passphrase,
                BackupRestoreMode::Replace,
                &serde_json::to_vec(&parsed).unwrap(),
            )
            .await
            .unwrap_err(),
            DomainError::BackupAuthenticationFailed
        );

        // Tampered AAD header field -> BackupAuthenticationFailed.
        let mut aad_tampered: BackupArchive = serde_json::from_slice(&archive_bytes).unwrap();
        aad_tampered.header.created_at_ms += 1;
        assert_eq!(
            restore_backup(
                &target_db,
                &target_secrets,
                &passphrase,
                BackupRestoreMode::Replace,
                &serde_json::to_vec(&aad_tampered).unwrap(),
            )
            .await
            .unwrap_err(),
            DomainError::BackupAuthenticationFailed
        );

        // Bad structural format / out-of-range KDF params -> BackupFormatInvalid before touching DB.
        assert!(matches!(
            restore_backup(
                &target_db,
                &target_secrets,
                &passphrase,
                BackupRestoreMode::Replace,
                b"{not-json",
            )
            .await,
            Err(DomainError::BackupFormatInvalid(_))
        ));

        let mut bad_kdf: BackupArchive = serde_json::from_slice(&archive_bytes).unwrap();
        bad_kdf.header.kdf.m_cost_kib = 1024;
        assert!(matches!(
            restore_backup(
                &target_db,
                &target_secrets,
                &passphrase,
                BackupRestoreMode::Replace,
                &serde_json::to_vec(&bad_kdf).unwrap(),
            )
            .await,
            Err(DomainError::BackupFormatInvalid(_))
        ));

        // Zip-bomb guard rejects archives whose gzip stream expands past 64 MiB.
        let key_salt: [u8; SALT_LEN] = random_bytes().unwrap();
        let nonce: [u8; XNONCE_LEN] = random_bytes().unwrap();
        let kdf = KdfMetadata::new_default(key_salt);
        let header = BackupHeader {
            format: BACKUP_FORMAT_ID.into(),
            schema_version: BACKUP_SCHEMA_VERSION,
            created_at_ms: 10,
            includes_secrets: false,
            compression: BACKUP_COMPRESSION_GZIP.into(),
            kdf: kdf.clone(),
            cipher: XCHACHA20_POLY1305_CIPHER_ID.into(),
            nonce_base64: STANDARD.encode(nonce),
        };
        let aad = serde_json::to_vec(&header).unwrap();
        let key = derive_argon2id_key(
            passphrase.clone(),
            key_salt,
            kdf.m_cost_kib,
            kdf.t_cost,
            kdf.p_cost,
        )
        .await
        .unwrap();
        let oversized_plain = vec![b' '; MAX_DECOMPRESSED_BYTES + 128];
        let oversized_gz = compress_gzip(&oversized_plain).unwrap();
        let oversized_ct = seal_xchacha20_poly1305(&key, &nonce, &aad, &oversized_gz).unwrap();
        let zip_bomb_archive = serde_json::to_vec(&BackupArchive {
            header,
            ciphertext_base64: STANDARD.encode(oversized_ct),
        })
        .unwrap();
        assert!(matches!(
            restore_backup(
                &target_db,
                &target_secrets,
                &passphrase,
                BackupRestoreMode::Replace,
                &zip_bomb_archive,
            )
            .await,
            Err(DomainError::BackupFormatInvalid(_))
        ));
    }

    #[tokio::test]
    async fn merge_and_replace_preserve_monotonic_host_key_revocations_and_newer_records() {
        let backup_src_db = StorageHandle::open_in_memory().unwrap();
        let backup_src_secrets = SessionSecretCache::new();
        let (server, _desktop, _old_ref, trusted_hk) = populate_sample_workspace(
            &backup_src_db,
            &backup_src_secrets,
            100,
            "archived-password",
        )
        .await;

        let passphrase = SecretString::new("merge-replace-pass");
        let (archive_bytes, _) = export_backup(
            &backup_src_db,
            &backup_src_secrets,
            &passphrase,
            BackupExportOptions {
                include_secrets: true,
            },
        )
        .await
        .unwrap();

        // Prepare target DB with a NEWER version of `server` AND revoked status for `trusted_hk`.
        let target_db = StorageHandle::open_in_memory().unwrap();
        let target_secrets = Arc::new(FaultySecretStore::new());
        let servers = SqliteServerRepository::new(target_db.clone());
        let host_keys = SqliteHostKeyRepository::new(target_db.clone());

        let newer_ref = SecretKeyRef::generate(SecretKind::Password);
        target_secrets
            .set(&newer_ref, SecretString::new("newer-local-password"))
            .await
            .unwrap();
        let mut newer_server = server.clone();
        newer_server.folder_id = None;
        newer_server.identity_id = None;
        newer_server.name = "Newer Local Name".into();
        newer_server.secret_ref = Some(newer_ref.clone());
        newer_server.updated_at_ms = 500;
        servers.save(&newer_server).await.unwrap();

        let local_revoked = HostKeyRecord {
            id: HostKeyId::generate(),
            trust_state: TrustState::Revoked,
            last_seen_ms: 50,
            ..trusted_hk.clone()
        };
        host_keys.save_revoked(&local_revoked).await.unwrap();

        // Merge must keep the newer server (`500` > `100`) and keep `Revoked` on `trusted_hk`.
        let merge_summary = restore_backup(
            &target_db,
            target_secrets.as_ref(),
            &passphrase,
            BackupRestoreMode::Merge,
            &archive_bytes,
        )
        .await
        .unwrap();
        assert_eq!(merge_summary.servers, 0);
        let merged_server = servers.get(server.id).await.unwrap().unwrap();
        assert_eq!(merged_server.name, "Newer Local Name");
        assert_eq!(
            target_secrets
                .get(merged_server.secret_ref.as_ref().unwrap())
                .await
                .unwrap()
                .expose_secret(),
            "newer-local-password"
        );
        let keys_after_merge = host_keys.list().await.unwrap();
        assert_eq!(keys_after_merge.len(), 1);
        assert_eq!(keys_after_merge[0].trust_state, TrustState::Revoked);

        // Replace overwrites server metadata, yet STILL upgrades archived Trusted key to Revoked!
        let replace_summary = restore_backup(
            &target_db,
            target_secrets.as_ref(),
            &passphrase,
            BackupRestoreMode::Replace,
            &archive_bytes,
        )
        .await
        .unwrap();
        assert_eq!(replace_summary.servers, 1);
        let replaced_server = servers.get(server.id).await.unwrap().unwrap();
        assert_eq!(replaced_server.name, "App Node");
        assert_eq!(
            target_secrets
                .get(replaced_server.secret_ref.as_ref().unwrap())
                .await
                .unwrap()
                .expose_secret(),
            "archived-password"
        );
        let keys_after_replace = host_keys.list().await.unwrap();
        assert_eq!(keys_after_replace.len(), 1);
        assert_eq!(keys_after_replace[0].trust_state, TrustState::Revoked);
        // Superseded `newer_ref` should be cleaned up best-effort after Replace commits.
        assert_eq!(
            target_secrets.get(&newer_ref).await.unwrap_err(),
            DomainError::SecretNotFound
        );
    }

    #[tokio::test]
    async fn replace_copy_on_write_rolls_back_cleanly_on_secret_or_db_failure() {
        let src_db = StorageHandle::open_in_memory().unwrap();
        let src_secrets = SessionSecretCache::new();
        populate_sample_workspace(&src_db, &src_secrets, 200, "incoming-secret").await;
        let passphrase = SecretString::new("cow-failure-pass");
        let (archive_bytes, _) = export_backup(
            &src_db,
            &src_secrets,
            &passphrase,
            BackupExportOptions {
                include_secrets: true,
            },
        )
        .await
        .unwrap();

        let dir = tempdir().unwrap();
        let db_path = dir.path().join("torii.db");
        let (target_db, _notice) = StorageHandle::open(&db_path).unwrap();
        let target_secrets = Arc::new(FaultySecretStore::new());
        let target_servers = SqliteServerRepository::new(target_db.clone());

        let old_ref = SecretKeyRef::generate(SecretKind::Password);
        target_secrets
            .set(&old_ref, SecretString::new("existing-secret"))
            .await
            .unwrap();
        let existing_server = ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "Existing Server".into(),
            host: "existing.internal".into(),
            port: 22,
            username: None,
            identity_id: None,
            auth_method: Some(AuthMethod::Password),
            secret_ref: Some(old_ref.clone()),
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 1,
            updated_at_ms: 1,
        };
        target_servers.save(&existing_server).await.unwrap();

        // 1. Mid-secret-staging failure leaves both SQLite and existing secrets untouched and
        //    rolls back any newly staged secret refs.
        *target_secrets.fail_after_sets.lock().unwrap() = Some(1);
        assert_eq!(
            restore_backup(
                &target_db,
                target_secrets.as_ref(),
                &passphrase,
                BackupRestoreMode::Replace,
                &archive_bytes,
            )
            .await
            .unwrap_err(),
            DomainError::KeyringUnavailable
        );
        *target_secrets.fail_after_sets.lock().unwrap() = None;
        assert_eq!(target_secrets.entries.lock().unwrap().len(), 1);
        assert_eq!(
            target_secrets.get(&old_ref).await.unwrap().expose_secret(),
            "existing-secret"
        );
        assert_eq!(
            target_servers.list().await.unwrap(),
            vec![existing_server.clone()]
        );

        // Pre-restore snapshot must exist alongside `torii.db`.
        let snapshots: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("torii.db.pre-restore.")
            })
            .collect();
        assert!(!snapshots.is_empty());

        // 2. Mid-SQLite failure rolls back both SQLite and ALL staged refs in SecretStore.
        target_db
            .with_connection(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER inject_mid_restore_failure
                     BEFORE INSERT ON remote_desktops
                     BEGIN
                         SELECT RAISE(ABORT, 'injected db failure');
                     END;",
                )
                .map_err(|err| DomainError::Storage(err.to_string()))?;
                Ok(())
            })
            .await
            .unwrap();

        assert!(matches!(
            restore_backup(
                &target_db,
                target_secrets.as_ref(),
                &passphrase,
                BackupRestoreMode::Replace,
                &archive_bytes,
            )
            .await,
            Err(DomainError::Storage(_))
        ));

        assert_eq!(target_secrets.entries.lock().unwrap().len(), 1);
        assert_eq!(
            target_secrets.get(&old_ref).await.unwrap().expose_secret(),
            "existing-secret"
        );
        assert_eq!(target_servers.list().await.unwrap(), vec![existing_server]);
    }

    #[tokio::test]
    async fn merge_restore_rolls_back_folder_hierarchy_cycle_across_trees() {
        let target_db = StorageHandle::open_in_memory().unwrap();
        let src_db = StorageHandle::open_in_memory().unwrap();
        let target_secrets = SessionSecretCache::new();
        let src_secrets = SessionSecretCache::new();
        let passphrase = SecretString::new("cycle-pass");

        let folder_a = FolderId::generate();
        let folder_b = FolderId::generate();
        let target_folders = crate::repositories::SqliteFolderRepository::new(target_db.clone());
        let src_folders = crate::repositories::SqliteFolderRepository::new(src_db.clone());

        // Local DB: A is root@100, B has parent A@300.
        target_folders
            .save(&Folder {
                id: folder_a,
                name: "FolderA".into(),
                parent_id: None,
                sort_order: 1,
                created_at_ms: 10,
                updated_at_ms: 100,
            })
            .await
            .unwrap();
        target_folders
            .save(&Folder {
                id: folder_b,
                name: "FolderB".into(),
                parent_id: Some(folder_a),
                sort_order: 2,
                created_at_ms: 10,
                updated_at_ms: 300,
            })
            .await
            .unwrap();

        // Source DB: B is root@100, A has parent B@200 (acyclic on its own).
        src_folders
            .save(&Folder {
                id: folder_b,
                name: "FolderB".into(),
                parent_id: None,
                sort_order: 2,
                created_at_ms: 10,
                updated_at_ms: 100,
            })
            .await
            .unwrap();
        src_folders
            .save(&Folder {
                id: folder_a,
                name: "FolderA".into(),
                parent_id: Some(folder_b),
                sort_order: 1,
                created_at_ms: 10,
                updated_at_ms: 200,
            })
            .await
            .unwrap();

        let (archive, _) = export_backup(
            &src_db,
            &src_secrets,
            &passphrase,
            BackupExportOptions {
                include_secrets: false,
            },
        )
        .await
        .unwrap();

        assert!(matches!(
            restore_backup(
                &target_db,
                &target_secrets,
                &passphrase,
                BackupRestoreMode::Merge,
                &archive,
            )
            .await,
            Err(DomainError::BackupFormatInvalid(_))
        ));

        let restored = target_folders.list().await.unwrap();
        let a_after = restored.iter().find(|f| f.id == folder_a).unwrap();
        assert_eq!(a_after.parent_id, None);
    }
    #[tokio::test]
    async fn merge_foreign_keys_are_validated_before_secret_staging() {
        let source = StorageHandle::open_in_memory().unwrap();
        let target = StorageHandle::open_in_memory().unwrap();
        let source_secrets = SessionSecretCache::new();
        let target_secrets = FaultySecretStore::new();
        let (server, _, _, _) =
            populate_sample_workspace(&source, &source_secrets, 50, "fixture-password").await;
        let mut payload = source.with_connection(read_backup_snapshot).await.unwrap();
        payload.folders.clear();
        if let Some(reference) = server.secret_ref {
            payload.secrets.insert(
                reference.as_key_string(),
                ZeroizedSecretText::from_secret(&SecretString::new("fixture-password")),
            );
        }
        validate_and_normalize_payload(&mut payload, true, BackupRestoreMode::Merge).unwrap();
        *target_secrets.fail_after_sets.lock().unwrap() = Some(0);
        assert!(matches!(
            apply_merge_restore(&target, &target_secrets, payload).await,
            Err(DomainError::BackupFormatInvalid(_))
        ));
        assert!(target_secrets.entries.lock().unwrap().is_empty());
        assert!(
            SqliteServerRepository::new(target)
                .list()
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn duplicate_host_key_ids_and_invalid_transport_graphs_are_rejected() {
        let source = StorageHandle::open_in_memory().unwrap();
        let secrets = SessionSecretCache::new();
        let (_, _, _, host_key) = populate_sample_workspace(&source, &secrets, 50, "fixture").await;
        let mut payload = source.with_connection(read_backup_snapshot).await.unwrap();
        payload.host_keys.push(host_key);
        assert!(matches!(
            validate_and_normalize_payload(&mut payload, false, BackupRestoreMode::Replace),
            Err(DomainError::BackupFormatInvalid(_))
        ));
        payload.host_keys.pop();
        let mut first = payload.servers[0].clone();
        let mut second = first.clone();
        second.id = domain::model::ServerId::generate();
        first.transport = TransportKind::ProxyJump {
            jump_server_id: second.id,
        };
        second.transport = TransportKind::ProxyJump {
            jump_server_id: first.id,
        };
        assert!(matches!(
            validate_backup_transports(&[first.clone(), second], &[]),
            Err(DomainError::BackupFormatInvalid(_))
        ));
        assert!(matches!(
            validate_backup_transports(&[first], &[]),
            Err(DomainError::BackupFormatInvalid(_))
        ));
    }

    #[tokio::test]
    async fn pre_restore_snapshot_uses_literal_path_with_uri_delimiters() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let path = dir.path().join("data#with?and%uri.db");
        #[cfg(not(unix))]
        let path = dir.path().join("data#with%uri.db");
        let (handle, _) = StorageHandle::open(&path).unwrap();
        let snapshot = create_pre_restore_snapshot(&handle).await.unwrap();
        assert!(snapshot.is_file());
        let conn = Connection::open(&snapshot).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM folders", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }
}
