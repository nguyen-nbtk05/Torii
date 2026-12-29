//! Client-side Argon2id + HKDF-SHA256 + XChaCha20-Poly1305 vault and per-entity encryption.

use std::collections::BTreeMap;

use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use domain::model::{
    Folder, HostKeyRecord, Identity, PortForwardRule, PortableAppSettings, RemoteDesktopProfile,
    SecretKeyRef, ServerProfile, Snippet, SyncEntityKind, SyncPayload, SyncRecord, SyncTombstone,
    SyncVaultId,
};
use domain::{DomainError, DomainResult, SecretString};
use hkdf::Hkdf;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::Sha256;
use uuid::Uuid;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

pub const VAULT_META_KEY: &str = "vault.meta.json";
pub const SYNC_OBJECTS_PREFIX: &str = "objects/";

const VAULT_META_FORMAT: &str = "torii.sync.vault";
const VAULT_SCHEMA_VERSION: u32 = 1;
const OBJECT_ENVELOPE_VERSION: u32 = 1;
const SENTINEL_PLAINTEXT: &[u8] = b"torii-sync-vault-sentinel";

const ARGON2ID_ALGORITHM_ID: &str = "argon2id";
const DEFAULT_ARGON2_M_COST_KIB: u32 = 65_536;
const DEFAULT_ARGON2_T_COST: u32 = 3;
const DEFAULT_ARGON2_P_COST: u32 = 1;

const MIN_ARGON2_M_COST_KIB: u32 = 16_384;
const MAX_ARGON2_M_COST_KIB: u32 = 262_144;
const MIN_ARGON2_T_COST: u32 = 1;
const MAX_ARGON2_T_COST: u32 = 16;
const MIN_ARGON2_P_COST: u32 = 1;
const MAX_ARGON2_P_COST: u32 = 16;

const SALT_LEN: usize = 16;
const XNONCE_LEN: usize = 24;
const KEY_LEN: usize = 32;

const HKDF_INFO_CANARY: &[u8] = b"torii:sync:canary";
const HKDF_INFO_OBJECT: &[u8] = b"torii:sync:object";
const HKDF_INFO_TOMBSTONE: &[u8] = b"torii:sync:tombstone";

/// Derived 256-bit sync vault master key zeroized on drop.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SyncVaultKey {
    master: [u8; KEY_LEN],
}

impl SyncVaultKey {
    fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self { master: bytes }
    }

    fn expand_subkey(
        &self,
        vault_id: SyncVaultId,
        info: &[u8],
    ) -> DomainResult<Zeroizing<[u8; KEY_LEN]>> {
        let hk = Hkdf::<Sha256>::new(Some(vault_id.as_uuid().as_bytes()), &self.master);
        let mut subkey = Zeroizing::new([0u8; KEY_LEN]);
        hk.expand(info, &mut *subkey)
            .map_err(|err| DomainError::SyncCrypto(format!("HKDF key expansion failed: {err}")))?;
        Ok(subkey)
    }
}

/// Public Argon2id parameters persisted inside `vault.meta.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncKdfMetadata {
    pub algorithm: String,
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
    pub salt_base64: String,
}

impl SyncKdfMetadata {
    fn new_default(salt: [u8; SALT_LEN]) -> Self {
        Self {
            algorithm: ARGON2ID_ALGORITHM_ID.into(),
            m_cost_kib: DEFAULT_ARGON2_M_COST_KIB,
            t_cost: DEFAULT_ARGON2_T_COST,
            p_cost: DEFAULT_ARGON2_P_COST,
            salt_base64: STANDARD.encode(salt),
        }
    }

    fn validate_and_decode_salt(&self) -> DomainResult<[u8; SALT_LEN]> {
        if self.algorithm != ARGON2ID_ALGORITHM_ID {
            return Err(DomainError::SyncCrypto(format!(
                "unsupported sync KDF algorithm '{}'",
                self.algorithm
            )));
        }
        if !(MIN_ARGON2_M_COST_KIB..=MAX_ARGON2_M_COST_KIB).contains(&self.m_cost_kib) {
            return Err(DomainError::SyncCrypto(format!(
                "sync Argon2id m_cost_kib {} outside allowed bounds",
                self.m_cost_kib
            )));
        }
        if !(MIN_ARGON2_T_COST..=MAX_ARGON2_T_COST).contains(&self.t_cost) {
            return Err(DomainError::SyncCrypto(format!(
                "sync Argon2id t_cost {} outside allowed bounds",
                self.t_cost
            )));
        }
        if !(MIN_ARGON2_P_COST..=MAX_ARGON2_P_COST).contains(&self.p_cost) {
            return Err(DomainError::SyncCrypto(format!(
                "sync Argon2id p_cost {} outside allowed bounds",
                self.p_cost
            )));
        }
        let decoded = STANDARD.decode(&self.salt_base64).map_err(|err| {
            DomainError::SyncCrypto(format!("invalid sync vault salt base64: {err}"))
        })?;
        decoded.try_into().map_err(|_| {
            DomainError::SyncCrypto(format!("sync vault salt must be {SALT_LEN} bytes"))
        })
    }
}

/// Encrypted canary authenticating both passphrase ownership and `tombstone_horizon_ms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncryptedSentinelCanary {
    pub nonce_base64: String,
    pub ciphertext_base64: String,
}

/// Public unencrypted vault descriptor stored at `vault.meta.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultMetadata {
    pub format: String,
    pub schema_version: u32,
    pub vault_id: SyncVaultId,
    pub kdf: SyncKdfMetadata,
    pub tombstone_horizon_ms: i64,
    pub canary: EncryptedSentinelCanary,
}

impl VaultMetadata {
    /// Update `tombstone_horizon_ms` atomically and re-seal the canary so horizon values remain
    /// authenticated against unauthorized rollback.
    pub fn with_tombstone_horizon(
        &self,
        vault_key: &SyncVaultKey,
        next_horizon_ms: i64,
    ) -> DomainResult<Self> {
        if next_horizon_ms < self.tombstone_horizon_ms {
            return Err(DomainError::SyncConflict(
                "sync vault tombstone horizon cannot decrease".into(),
            ));
        }
        let canary = seal_sentinel_canary(vault_key, self.vault_id, next_horizon_ms)?;
        Ok(Self {
            tombstone_horizon_ms: next_horizon_ms,
            canary,
            ..self.clone()
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EncryptedSyncEnvelope {
    envelope_version: u32,
    vault_id: SyncVaultId,
    entity_kind: SyncEntityKind,
    entity_id: String,
    nonce_base64: String,
    ciphertext_base64: String,
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
struct ZeroizedSecretText(String);

impl ZeroizedSecretText {
    fn from_secret(secret: &SecretString) -> Self {
        Self(secret.expose_secret().to_string())
    }

    fn to_secret_string(&self) -> SecretString {
        SecretString::new(self.0.clone())
    }
}

impl Serialize for ZeroizedSecretText {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ZeroizedSecretText {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer).map(Self)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum WireSyncPayload {
    Folder(Folder),
    Identity(Identity),
    Server(ServerProfile),
    HostKey(HostKeyRecord),
    Snippet(Snippet),
    PortForward(PortForwardRule),
    RemoteDesktop(RemoteDesktopProfile),
    Settings(PortableAppSettings),
    SecretBundle {
        id: Uuid,
        entries: BTreeMap<SecretKeyRef, ZeroizedSecretText>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSyncRecord {
    payload: WireSyncPayload,
    updated_at_ms: i64,
    device_id: String,
}

/// Canonical remote object key (`objects/<entity_kind>/<entity_id>.enc`).
pub fn entity_object_key(entity_kind: SyncEntityKind, entity_id: &str) -> String {
    format!(
        "{SYNC_OBJECTS_PREFIX}{}/{}.enc",
        entity_kind.as_str(),
        entity_id
    )
}

/// Canonical remote key for encrypted deletion tombstones (`objects/tombstone/<entity_kind>/<entity_id>.enc`).
pub fn tombstone_object_key(entity_kind: SyncEntityKind, entity_id: &str) -> String {
    format!(
        "{SYNC_OBJECTS_PREFIX}tombstone/{}/{}.enc",
        entity_kind.as_str(),
        entity_id
    )
}

/// Parse an object path under `objects/` into either an entity record key or tombstone key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncObjectPathKind {
    Record {
        entity_kind: SyncEntityKind,
        entity_id: String,
    },
    Tombstone {
        entity_kind: SyncEntityKind,
        entity_id: String,
    },
}

pub fn parse_object_key(key: &str) -> Option<SyncObjectPathKind> {
    let rest = key.strip_prefix(SYNC_OBJECTS_PREFIX)?;
    if let Some(tomb_rest) = rest.strip_prefix("tombstone/") {
        let (kind_str, file_part) = tomb_rest.split_once('/')?;
        let entity_id = file_part.strip_suffix(".enc")?;
        if entity_id.is_empty() || entity_id.contains('/') {
            return None;
        }
        let entity_kind = kind_str.parse::<SyncEntityKind>().ok()?;
        Some(SyncObjectPathKind::Tombstone {
            entity_kind,
            entity_id: entity_id.to_owned(),
        })
    } else {
        let (kind_str, file_part) = rest.split_once('/')?;
        let entity_id = file_part.strip_suffix(".enc")?;
        if entity_id.is_empty() || entity_id.contains('/') {
            return None;
        }
        let entity_kind = kind_str.parse::<SyncEntityKind>().ok()?;
        Some(SyncObjectPathKind::Record {
            entity_kind,
            entity_id: entity_id.to_owned(),
        })
    }
}

/// Initialize a new encrypted sync vault descriptor and derive its master key off the UI thread.
pub async fn init_vault_metadata(
    passphrase: SecretString,
) -> DomainResult<(VaultMetadata, SyncVaultKey)> {
    validate_non_empty_passphrase(&passphrase)?;
    let vault_id = SyncVaultId::generate();
    let salt: [u8; SALT_LEN] = random_bytes()?;
    let kdf = SyncKdfMetadata::new_default(salt);
    let key = derive_vault_key(passphrase, &kdf).await?;
    let canary = seal_sentinel_canary(&key, vault_id, 0)?;
    let metadata = VaultMetadata {
        format: VAULT_META_FORMAT.into(),
        schema_version: VAULT_SCHEMA_VERSION,
        vault_id,
        kdf,
        tombstone_horizon_ms: 0,
        canary,
    };
    Ok((metadata, key))
}

/// Parse `vault.meta.json`, derive the vault key off the UI thread, and verify its canary.
pub async fn open_vault_metadata(
    passphrase: SecretString,
    raw_bytes: &[u8],
) -> DomainResult<(VaultMetadata, SyncVaultKey)> {
    validate_non_empty_passphrase(&passphrase)?;
    let metadata: VaultMetadata = serde_json::from_slice(raw_bytes)
        .map_err(|err| DomainError::SyncCrypto(format!("invalid vault metadata JSON: {err}")))?;
    validate_vault_metadata_shape(&metadata)?;
    let key = derive_vault_key(passphrase, &metadata.kdf).await?;
    verify_sentinel_canary(&key, &metadata)?;
    Ok((metadata, key))
}

/// Derive a vault key from an already validated [`SyncKdfMetadata`] off the async worker thread.
pub async fn derive_vault_key(
    passphrase: SecretString,
    kdf: &SyncKdfMetadata,
) -> DomainResult<SyncVaultKey> {
    validate_non_empty_passphrase(&passphrase)?;
    let salt = kdf.validate_and_decode_salt()?;
    let m_cost_kib = kdf.m_cost_kib;
    let t_cost = kdf.t_cost;
    let p_cost = kdf.p_cost;

    tokio::task::spawn_blocking(move || {
        let params = Params::new(m_cost_kib, t_cost, p_cost, Some(KEY_LEN))
            .map_err(|err| DomainError::SyncCrypto(format!("invalid Argon2id params: {err}")))?;
        let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let mut derived = Zeroizing::new([0u8; KEY_LEN]);
        argon
            .hash_password_into(passphrase.expose_secret().as_bytes(), &salt, &mut *derived)
            .map_err(|err| {
                DomainError::SyncCrypto(format!("Argon2id key derivation failed: {err}"))
            })?;
        Ok(SyncVaultKey::from_bytes(*derived))
    })
    .await
    .map_err(|err| DomainError::SyncCrypto(format!("sync KDF worker failed: {err}")))?
}

/// Encrypt a single domain sync record into a self-contained AEAD JSON envelope.
/// Device-local fields (such as RDPDR `shared_folders`) are stripped prior to serialization.
pub fn seal_sync_record(
    vault_key: &SyncVaultKey,
    vault_id: SyncVaultId,
    record: &SyncRecord,
) -> DomainResult<Vec<u8>> {
    validate_sync_record(record)?;
    let entity_kind = record.payload.entity_kind();
    let entity_id = record.payload.entity_id();
    let wire = WireSyncRecord {
        payload: to_wire_payload(&record.payload),
        updated_at_ms: record.updated_at_ms,
        device_id: record.device_id.clone(),
    };
    let plaintext = Zeroizing::new(
        serde_json::to_vec(&wire)
            .map_err(|err| DomainError::SyncCrypto(format!("serialize sync record: {err}")))?,
    );
    let subkey = vault_key.expand_subkey(vault_id, HKDF_INFO_OBJECT)?;
    let aad = build_entity_aad(vault_id, "record", entity_kind, &entity_id);
    let nonce: [u8; XNONCE_LEN] = random_bytes()?;
    let ciphertext = seal_aead(&subkey, &nonce, &aad, &plaintext)?;
    let envelope = EncryptedSyncEnvelope {
        envelope_version: OBJECT_ENVELOPE_VERSION,
        vault_id,
        entity_kind,
        entity_id,
        nonce_base64: STANDARD.encode(nonce),
        ciphertext_base64: STANDARD.encode(ciphertext),
    };
    serde_json::to_vec(&envelope)
        .map_err(|err| DomainError::SyncCrypto(format!("serialize sync envelope: {err}")))
}

/// Decrypt and authenticate a remote `.enc` object envelope, rejecting cross-vault or
/// cross-entity replay via AEAD AAD verification and payload identity matching.
pub fn open_sync_record(
    vault_key: &SyncVaultKey,
    expected_vault_id: SyncVaultId,
    expected_kind: SyncEntityKind,
    expected_entity_id: &str,
    raw_bytes: &[u8],
) -> DomainResult<SyncRecord> {
    let envelope: EncryptedSyncEnvelope = serde_json::from_slice(raw_bytes)
        .map_err(|err| DomainError::SyncCrypto(format!("invalid sync object JSON: {err}")))?;
    let (nonce, ciphertext) = validate_envelope_header(
        &envelope,
        expected_vault_id,
        expected_kind,
        expected_entity_id,
    )?;
    let subkey = vault_key.expand_subkey(expected_vault_id, HKDF_INFO_OBJECT)?;
    let aad = build_entity_aad(
        expected_vault_id,
        "record",
        expected_kind,
        expected_entity_id,
    );
    let plaintext = open_aead(&subkey, &nonce, &aad, &ciphertext)?;
    let wire: WireSyncRecord = serde_json::from_slice(&plaintext).map_err(|err| {
        DomainError::SyncCrypto(format!("invalid decrypted sync record schema: {err}"))
    })?;
    let payload = from_wire_payload(wire.payload)?;
    let record = SyncRecord {
        payload,
        updated_at_ms: wire.updated_at_ms,
        device_id: wire.device_id,
    };
    validate_sync_record(&record)?;
    if record.payload.entity_kind() != expected_kind
        || record.payload.entity_id() != expected_entity_id
    {
        return Err(DomainError::SyncCrypto(
            "decrypted sync payload identity does not match envelope target".into(),
        ));
    }
    Ok(record)
}

/// Encrypt a deletion tombstone with AEAD binding to `vault_id`, entity kind, and entity ID.
pub fn seal_sync_tombstone(
    vault_key: &SyncVaultKey,
    vault_id: SyncVaultId,
    tombstone: &SyncTombstone,
) -> DomainResult<Vec<u8>> {
    tombstone.validate()?;
    let plaintext = Zeroizing::new(
        serde_json::to_vec(tombstone)
            .map_err(|err| DomainError::SyncCrypto(format!("serialize sync tombstone: {err}")))?,
    );
    let subkey = vault_key.expand_subkey(vault_id, HKDF_INFO_TOMBSTONE)?;
    let aad = build_entity_aad(
        vault_id,
        "tombstone",
        tombstone.entity_kind,
        &tombstone.entity_id,
    );
    let nonce: [u8; XNONCE_LEN] = random_bytes()?;
    let ciphertext = seal_aead(&subkey, &nonce, &aad, &plaintext)?;
    let envelope = EncryptedSyncEnvelope {
        envelope_version: OBJECT_ENVELOPE_VERSION,
        vault_id,
        entity_kind: tombstone.entity_kind,
        entity_id: tombstone.entity_id.clone(),
        nonce_base64: STANDARD.encode(nonce),
        ciphertext_base64: STANDARD.encode(ciphertext),
    };
    serde_json::to_vec(&envelope)
        .map_err(|err| DomainError::SyncCrypto(format!("serialize tombstone envelope: {err}")))
}

/// Decrypt and validate a remote encrypted tombstone blob.
pub fn open_sync_tombstone(
    vault_key: &SyncVaultKey,
    expected_vault_id: SyncVaultId,
    expected_kind: SyncEntityKind,
    expected_entity_id: &str,
    raw_bytes: &[u8],
) -> DomainResult<SyncTombstone> {
    let envelope: EncryptedSyncEnvelope = serde_json::from_slice(raw_bytes)
        .map_err(|err| DomainError::SyncCrypto(format!("invalid tombstone object JSON: {err}")))?;
    let (nonce, ciphertext) = validate_envelope_header(
        &envelope,
        expected_vault_id,
        expected_kind,
        expected_entity_id,
    )?;
    let subkey = vault_key.expand_subkey(expected_vault_id, HKDF_INFO_TOMBSTONE)?;
    let aad = build_entity_aad(
        expected_vault_id,
        "tombstone",
        expected_kind,
        expected_entity_id,
    );
    let plaintext = open_aead(&subkey, &nonce, &aad, &ciphertext)?;
    let tombstone: SyncTombstone = serde_json::from_slice(&plaintext).map_err(|err| {
        DomainError::SyncCrypto(format!("invalid decrypted tombstone schema: {err}"))
    })?;
    tombstone.validate()?;
    if tombstone.entity_kind != expected_kind || tombstone.entity_id != expected_entity_id {
        return Err(DomainError::SyncCrypto(
            "decrypted tombstone identity does not match envelope target".into(),
        ));
    }
    Ok(tombstone)
}

fn validate_non_empty_passphrase(passphrase: &SecretString) -> DomainResult<()> {
    if passphrase.is_empty() {
        return Err(DomainError::SyncCrypto(
            "sync passphrase must not be empty".into(),
        ));
    }
    Ok(())
}

fn validate_vault_metadata_shape(metadata: &VaultMetadata) -> DomainResult<()> {
    if metadata.format != VAULT_META_FORMAT {
        return Err(DomainError::SyncCrypto(format!(
            "unsupported sync vault format '{}'",
            metadata.format
        )));
    }
    if metadata.schema_version != VAULT_SCHEMA_VERSION {
        return Err(DomainError::SyncCrypto(format!(
            "unsupported sync vault schema version {}",
            metadata.schema_version
        )));
    }
    if metadata.vault_id.as_uuid().is_nil() {
        return Err(DomainError::SyncCrypto(
            "sync vault ID must not be nil".into(),
        ));
    }
    if metadata.tombstone_horizon_ms < 0 {
        return Err(DomainError::SyncCrypto(
            "sync vault tombstone horizon must be non-negative".into(),
        ));
    }
    metadata.kdf.validate_and_decode_salt()?;
    Ok(())
}

fn seal_sentinel_canary(
    vault_key: &SyncVaultKey,
    vault_id: SyncVaultId,
    tombstone_horizon_ms: i64,
) -> DomainResult<EncryptedSentinelCanary> {
    let subkey = vault_key.expand_subkey(vault_id, HKDF_INFO_CANARY)?;
    let nonce: [u8; XNONCE_LEN] = random_bytes()?;
    let aad = build_canary_aad(vault_id, tombstone_horizon_ms);
    let ciphertext = seal_aead(&subkey, &nonce, &aad, SENTINEL_PLAINTEXT)?;
    Ok(EncryptedSentinelCanary {
        nonce_base64: STANDARD.encode(nonce),
        ciphertext_base64: STANDARD.encode(ciphertext),
    })
}

fn verify_sentinel_canary(vault_key: &SyncVaultKey, metadata: &VaultMetadata) -> DomainResult<()> {
    let nonce_bytes = STANDARD
        .decode(&metadata.canary.nonce_base64)
        .map_err(|err| DomainError::SyncCrypto(format!("invalid vault canary nonce: {err}")))?;
    let nonce: [u8; XNONCE_LEN] = nonce_bytes
        .try_into()
        .map_err(|_| DomainError::SyncCrypto("vault canary nonce has invalid length".into()))?;
    let ciphertext = STANDARD
        .decode(&metadata.canary.ciphertext_base64)
        .map_err(|err| {
            DomainError::SyncCrypto(format!("invalid vault canary ciphertext: {err}"))
        })?;
    let subkey = vault_key.expand_subkey(metadata.vault_id, HKDF_INFO_CANARY)?;
    let aad = build_canary_aad(metadata.vault_id, metadata.tombstone_horizon_ms);
    let plaintext = open_aead(&subkey, &nonce, &aad, &ciphertext).map_err(|_| {
        DomainError::SyncCrypto("invalid sync passphrase or tampered vault canary".into())
    })?;
    if plaintext.as_slice() != SENTINEL_PLAINTEXT {
        return Err(DomainError::SyncCrypto(
            "vault sentinel canary content mismatch".into(),
        ));
    }
    Ok(())
}

fn build_canary_aad(vault_id: SyncVaultId, tombstone_horizon_ms: i64) -> Vec<u8> {
    let mut aad = Vec::with_capacity(64);
    aad.extend_from_slice(VAULT_META_FORMAT.as_bytes());
    aad.extend_from_slice(&VAULT_SCHEMA_VERSION.to_be_bytes());
    aad.extend_from_slice(vault_id.as_uuid().as_bytes());
    aad.extend_from_slice(&tombstone_horizon_ms.to_be_bytes());
    aad
}

fn build_entity_aad(
    vault_id: SyncVaultId,
    object_class: &str,
    entity_kind: SyncEntityKind,
    entity_id: &str,
) -> Vec<u8> {
    let mut aad = Vec::with_capacity(64 + entity_id.len());
    aad.extend_from_slice(vault_id.as_uuid().as_bytes());
    aad.extend_from_slice(&OBJECT_ENVELOPE_VERSION.to_be_bytes());
    for field in [
        object_class.as_bytes(),
        entity_kind.as_str().as_bytes(),
        entity_id.as_bytes(),
    ] {
        aad.extend_from_slice(&(field.len() as u64).to_be_bytes());
        aad.extend_from_slice(field);
    }
    aad
}

fn validate_envelope_header(
    envelope: &EncryptedSyncEnvelope,
    expected_vault_id: SyncVaultId,
    expected_kind: SyncEntityKind,
    expected_entity_id: &str,
) -> DomainResult<([u8; XNONCE_LEN], Vec<u8>)> {
    if envelope.envelope_version != OBJECT_ENVELOPE_VERSION {
        return Err(DomainError::SyncCrypto(format!(
            "unsupported sync object envelope version {}",
            envelope.envelope_version
        )));
    }
    if envelope.vault_id != expected_vault_id
        || envelope.entity_kind != expected_kind
        || envelope.entity_id != expected_entity_id
    {
        return Err(DomainError::SyncCrypto(
            "sync object envelope header does not match expected target".into(),
        ));
    }
    let nonce_bytes = STANDARD
        .decode(&envelope.nonce_base64)
        .map_err(|err| DomainError::SyncCrypto(format!("invalid sync nonce base64: {err}")))?;
    let nonce: [u8; XNONCE_LEN] = nonce_bytes
        .try_into()
        .map_err(|_| DomainError::SyncCrypto("sync object nonce has invalid length".into()))?;
    let ciphertext = STANDARD
        .decode(&envelope.ciphertext_base64)
        .map_err(|err| DomainError::SyncCrypto(format!("invalid sync ciphertext base64: {err}")))?;
    Ok((nonce, ciphertext))
}

fn seal_aead(
    key: &[u8; KEY_LEN],
    nonce: &[u8; XNONCE_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> DomainResult<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|err| DomainError::SyncCrypto(format!("invalid sync AEAD key: {err}")))?;
    let xnonce = XNonce::from(*nonce);
    cipher
        .encrypt(
            &xnonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| DomainError::SyncCrypto("failed to encrypt sync object".into()))
}

fn open_aead(
    key: &[u8; KEY_LEN],
    nonce: &[u8; XNONCE_LEN],
    aad: &[u8],
    ciphertext: &[u8],
) -> DomainResult<Zeroizing<Vec<u8>>> {
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|err| DomainError::SyncCrypto(format!("invalid sync AEAD key: {err}")))?;
    let xnonce = XNonce::from(*nonce);
    cipher
        .decrypt(
            &xnonce,
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| DomainError::SyncCrypto("sync object AEAD tag verification failed".into()))
}

fn random_bytes<const N: usize>() -> DomainResult<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes)
        .map_err(|err| DomainError::SyncCrypto(format!("random entropy error: {err}")))?;
    Ok(bytes)
}

fn to_wire_payload(payload: &SyncPayload) -> WireSyncPayload {
    match payload {
        SyncPayload::Folder(folder) => WireSyncPayload::Folder(folder.clone()),
        SyncPayload::Identity(identity) => WireSyncPayload::Identity(identity.clone()),
        SyncPayload::Server(server) => WireSyncPayload::Server(server.portable()),
        SyncPayload::HostKey(record) => WireSyncPayload::HostKey(record.clone()),
        SyncPayload::Snippet(snippet) => WireSyncPayload::Snippet(snippet.clone()),
        SyncPayload::PortForward(rule) => WireSyncPayload::PortForward(rule.clone()),
        SyncPayload::RemoteDesktop(profile) => WireSyncPayload::RemoteDesktop(profile.portable()),
        SyncPayload::Settings(portable) => WireSyncPayload::Settings(portable.clone()),
        SyncPayload::SecretBundle { id, entries } => WireSyncPayload::SecretBundle {
            id: *id,
            entries: entries
                .iter()
                .map(|(reference, value)| {
                    (reference.clone(), ZeroizedSecretText::from_secret(value))
                })
                .collect(),
        },
    }
}

fn from_wire_payload(wire: WireSyncPayload) -> DomainResult<SyncPayload> {
    Ok(match wire {
        WireSyncPayload::Folder(folder) => SyncPayload::Folder(folder),
        WireSyncPayload::Identity(identity) => SyncPayload::Identity(identity),
        WireSyncPayload::Server(server) => SyncPayload::Server(server.portable()),
        WireSyncPayload::HostKey(record) => SyncPayload::HostKey(record),
        WireSyncPayload::Snippet(snippet) => SyncPayload::Snippet(snippet),
        WireSyncPayload::PortForward(rule) => SyncPayload::PortForward(rule),
        WireSyncPayload::RemoteDesktop(profile) => SyncPayload::RemoteDesktop(profile.portable()),
        WireSyncPayload::Settings(portable) => SyncPayload::Settings(portable),
        WireSyncPayload::SecretBundle { id, mut entries } => {
            let converted: BTreeMap<SecretKeyRef, SecretString> = entries
                .iter()
                .map(|(reference, text)| (reference.clone(), text.to_secret_string()))
                .collect();
            entries.clear();
            SyncPayload::SecretBundle {
                id,
                entries: converted,
            }
        }
    })
}

pub(crate) fn validate_sync_record(record: &SyncRecord) -> DomainResult<()> {
    if record.updated_at_ms < 0 {
        return Err(DomainError::Validation(
            "sync record timestamp must be non-negative".into(),
        ));
    }
    if record.device_id.trim().is_empty() || record.device_id.contains('\0') {
        return Err(DomainError::Validation(
            "sync record device_id must not be empty".into(),
        ));
    }
    match &record.payload {
        SyncPayload::Folder(folder) => folder.validate(),
        SyncPayload::Identity(identity) => identity.validate(),
        SyncPayload::Server(server) => server.validate(),
        SyncPayload::HostKey(host_key) => host_key.validate(),
        SyncPayload::Snippet(snippet) => snippet.validate(),
        SyncPayload::PortForward(rule) => rule.validate(),
        SyncPayload::RemoteDesktop(profile) => profile.validate(),
        SyncPayload::Settings(portable) => {
            let default_settings = domain::model::AppSettings::default();
            default_settings.with_portable(portable)?;
            Ok(())
        }
        SyncPayload::SecretBundle { id, entries } => {
            if id.is_nil() {
                return Err(DomainError::Validation(
                    "secret bundle ID must not be nil".into(),
                ));
            }
            if entries
                .keys()
                .any(|reference| !reference.kind().is_sync_portable())
            {
                return Err(DomainError::Validation(
                    "secret bundle contains a device-local credential kind".into(),
                ));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use domain::model::{
        FolderId, HostKeyId, HostPatternKind, RemoteDesktopId, RemoteDesktopOptions,
        RemoteDesktopProtocol, RemoteDesktopTransport, SecretKind, SharedFolderRule, TrustState,
    };

    use super::*;

    #[test]
    fn rejects_device_local_secret_kinds_inside_sync_records() {
        for kind in [
            SecretKind::CloudflareJwt,
            SecretKind::SyncPassphrase,
            SecretKind::SyncBackendSecret,
        ] {
            let record = SyncRecord {
                payload: SyncPayload::SecretBundle {
                    id: FolderId::generate().as_uuid(),
                    entries: BTreeMap::from([(
                        SecretKeyRef::generate(kind),
                        SecretString::new("fixture"),
                    )]),
                },
                updated_at_ms: 1,
                device_id: "peer".into(),
            };
            assert!(matches!(
                validate_sync_record(&record),
                Err(DomainError::Validation(_))
            ));
        }
    }

    fn sample_folder_record(id: FolderId, name: &str) -> SyncRecord {
        SyncRecord {
            payload: SyncPayload::Folder(Folder {
                id,
                name: name.into(),
                parent_id: None,
                sort_order: 1,
                created_at_ms: 10,
                updated_at_ms: 20,
            }),
            updated_at_ms: 20,
            device_id: "device-alpha".into(),
        }
    }

    #[tokio::test]
    async fn vault_canary_fails_fast_on_wrong_passphrase_and_tampered_horizon() {
        let passphrase = SecretString::new("sync-vault-passphrase");
        let (meta, key) = init_vault_metadata(passphrase.clone()).await.unwrap();
        let raw_meta = serde_json::to_vec(&meta).unwrap();

        let (opened, _) = open_vault_metadata(passphrase.clone(), &raw_meta)
            .await
            .unwrap();
        assert_eq!(opened, meta);

        assert!(matches!(
            open_vault_metadata(SecretString::new("wrong-passphrase"), &raw_meta).await,
            Err(DomainError::SyncCrypto(_))
        ));

        let updated = meta.with_tombstone_horizon(&key, 123_456).unwrap();
        let raw_updated = serde_json::to_vec(&updated).unwrap();
        let (reopened_updated, _) = open_vault_metadata(passphrase.clone(), &raw_updated)
            .await
            .unwrap();
        assert_eq!(reopened_updated.tombstone_horizon_ms, 123_456);

        // Unauthorized rollback/tamper of tombstone_horizon_ms without re-sealing fails canary check.
        let mut tampered = updated.clone();
        tampered.tombstone_horizon_ms = 0;
        let raw_tampered = serde_json::to_vec(&tampered).unwrap();
        assert!(matches!(
            open_vault_metadata(passphrase, &raw_tampered).await,
            Err(DomainError::SyncCrypto(_))
        ));
    }

    #[tokio::test]
    async fn entity_encryption_rejects_id_swap_kind_swap_and_cross_vault_replay() {
        let passphrase = SecretString::new("entity-crypto-test");
        let (vault_alpha, key_alpha) = init_vault_metadata(passphrase.clone()).await.unwrap();
        let (vault_bravo, key_bravo) = init_vault_metadata(passphrase).await.unwrap();

        let folder_alpha_id = FolderId::generate();
        let folder_bravo_id = FolderId::generate();
        let record_alpha = sample_folder_record(folder_alpha_id, "Alpha");
        let sealed = seal_sync_record(&key_alpha, vault_alpha.vault_id, &record_alpha).unwrap();

        let opened = open_sync_record(
            &key_alpha,
            vault_alpha.vault_id,
            SyncEntityKind::Folder,
            &folder_alpha_id.as_canonical_string(),
            &sealed,
        )
        .unwrap();
        assert_eq!(opened.payload.entity_id(), record_alpha.payload.entity_id());

        // Swapping entity ID must fail AAD/header validation.
        assert!(matches!(
            open_sync_record(
                &key_alpha,
                vault_alpha.vault_id,
                SyncEntityKind::Folder,
                &folder_bravo_id.as_canonical_string(),
                &sealed,
            ),
            Err(DomainError::SyncCrypto(_))
        ));

        // Even mutating the JSON envelope header entity_id must still fail AEAD authentication.
        let mut swapped_envelope: EncryptedSyncEnvelope = serde_json::from_slice(&sealed).unwrap();
        swapped_envelope.entity_id = folder_bravo_id.as_canonical_string();
        let swapped_bytes = serde_json::to_vec(&swapped_envelope).unwrap();
        assert!(matches!(
            open_sync_record(
                &key_alpha,
                vault_alpha.vault_id,
                SyncEntityKind::Folder,
                &folder_bravo_id.as_canonical_string(),
                &swapped_bytes,
            ),
            Err(DomainError::SyncCrypto(_))
        ));

        // Swapping entity kind must fail.
        assert!(matches!(
            open_sync_record(
                &key_alpha,
                vault_alpha.vault_id,
                SyncEntityKind::Server,
                &folder_alpha_id.as_canonical_string(),
                &sealed,
            ),
            Err(DomainError::SyncCrypto(_))
        ));

        // Cross-vault replay must fail.
        assert!(matches!(
            open_sync_record(
                &key_bravo,
                vault_bravo.vault_id,
                SyncEntityKind::Folder,
                &folder_alpha_id.as_canonical_string(),
                &sealed,
            ),
            Err(DomainError::SyncCrypto(_))
        ));

        // Tombstone round-trip & HostKey canonical ID & SecretBundle round-trip & stripping RDPDR shared_folders.
        let secret_ref = SecretKeyRef::generate(SecretKind::Password);
        let bundle_id = Uuid::from_bytes(random_bytes().unwrap());
        let mut bundle_entries = BTreeMap::new();
        bundle_entries.insert(secret_ref.clone(), SecretString::new("super-secret-value"));
        let bundle_record = SyncRecord {
            payload: SyncPayload::SecretBundle {
                id: bundle_id,
                entries: bundle_entries,
            },
            updated_at_ms: 42,
            device_id: "device-alpha".into(),
        };
        let sealed_bundle =
            seal_sync_record(&key_alpha, vault_alpha.vault_id, &bundle_record).unwrap();
        assert!(!String::from_utf8_lossy(&sealed_bundle).contains("super-secret-value"));
        let opened_bundle = open_sync_record(
            &key_alpha,
            vault_alpha.vault_id,
            SyncEntityKind::SecretBundle,
            &bundle_id.hyphenated().to_string(),
            &sealed_bundle,
        )
        .unwrap();
        match opened_bundle.payload {
            SyncPayload::SecretBundle { entries, .. } => {
                assert_eq!(
                    entries.get(&secret_ref).unwrap().expose_secret(),
                    "super-secret-value"
                );
            }
            _ => panic!("expected secret bundle"),
        }

        let rdp_id = RemoteDesktopId::generate();
        let rdp_record = SyncRecord {
            payload: SyncPayload::RemoteDesktop(RemoteDesktopProfile {
                id: rdp_id,
                server_id: None,
                name: "Office".into(),
                protocol: RemoteDesktopProtocol::Rdp,
                host: "office.internal".into(),
                port: 3389,
                username: Some("alice".into()),
                domain: None,
                secret_ref: None,
                transport: RemoteDesktopTransport::DirectTcp,
                options: RemoteDesktopOptions {
                    enable_clipboard: true,
                    enable_audio: true,
                    enable_dynamic_resize: true,
                    shared_folders: vec![SharedFolderRule {
                        name: "LocalDocs".into(),
                        local_path: "/home/alice/docs".into(),
                        read_only: true,
                    }],
                },
                tls_fingerprint_sha256: Some("AA:BB".into()),
                created_at_ms: 1,
                updated_at_ms: 2,
            }),
            updated_at_ms: 2,
            device_id: "device-alpha".into(),
        };
        let sealed_rdp = seal_sync_record(&key_alpha, vault_alpha.vault_id, &rdp_record).unwrap();
        assert!(!String::from_utf8_lossy(&sealed_rdp).contains("LocalDocs"));
        let opened_rdp = open_sync_record(
            &key_alpha,
            vault_alpha.vault_id,
            SyncEntityKind::RemoteDesktop,
            &rdp_id.as_canonical_string(),
            &sealed_rdp,
        )
        .unwrap();
        match opened_rdp.payload {
            SyncPayload::RemoteDesktop(profile) => {
                assert!(profile.options.shared_folders.is_empty())
            }
            _ => panic!("expected remote desktop"),
        }

        let hk = HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: "host.internal".into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            public_key_blob: vec![1, 2, 3],
            fingerprint_sha256: "SHA256:fixture".into(),
            trust_state: TrustState::Revoked,
            first_seen_ms: 10,
            last_seen_ms: 20,
        };
        let tomb = SyncTombstone {
            entity_kind: SyncEntityKind::HostKey,
            entity_id: hk.natural_key().sync_entity_id(),
            deleted_at_ms: 50,
            device_id: "device-alpha".into(),
        };
        let sealed_tomb = seal_sync_tombstone(&key_alpha, vault_alpha.vault_id, &tomb).unwrap();
        let opened_tomb = open_sync_tombstone(
            &key_alpha,
            vault_alpha.vault_id,
            SyncEntityKind::HostKey,
            &tomb.entity_id,
            &sealed_tomb,
        )
        .unwrap();
        assert_eq!(opened_tomb, tomb);
    }
}
