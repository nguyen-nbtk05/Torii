//! Shared internal Argon2id, XChaCha20-Poly1305, and atomic private file helpers.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;

use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use domain::{DomainError, DomainResult, SecretString};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

pub(crate) const ARGON2ID_ALGORITHM_ID: &str = "argon2id";
pub(crate) const XCHACHA20_POLY1305_CIPHER_ID: &str = "xchacha20poly1305";

pub(crate) const DEFAULT_ARGON2_M_COST_KIB: u32 = 65_536;
pub(crate) const DEFAULT_ARGON2_T_COST: u32 = 3;
pub(crate) const DEFAULT_ARGON2_P_COST: u32 = 1;

pub(crate) const MIN_ARGON2_M_COST_KIB: u32 = 16_384;
pub(crate) const MAX_ARGON2_M_COST_KIB: u32 = 262_144;
pub(crate) const MIN_ARGON2_T_COST: u32 = 1;
pub(crate) const MAX_ARGON2_T_COST: u32 = 16;
pub(crate) const MIN_ARGON2_P_COST: u32 = 1;
pub(crate) const MAX_ARGON2_P_COST: u32 = 16;

pub(crate) const SALT_LEN: usize = 16;
pub(crate) const XNONCE_LEN: usize = 24;
pub(crate) const KEY_LEN: usize = 32;

/// Decoded components of an encrypted storage envelope after header validation.
pub(crate) struct ParsedAeadEnvelope {
    pub salt: [u8; SALT_LEN],
    pub nonce: [u8; XNONCE_LEN],
    pub ciphertext: Vec<u8>,
    pub aad: Vec<u8>,
}

/// Key-derivation metadata persisted inside encrypted storage envelopes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KdfMetadata {
    pub algorithm: String,
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
    pub salt_base64: String,
}

impl KdfMetadata {
    pub(crate) fn new_default(salt: [u8; SALT_LEN]) -> Self {
        Self {
            algorithm: ARGON2ID_ALGORITHM_ID.into(),
            m_cost_kib: DEFAULT_ARGON2_M_COST_KIB,
            t_cost: DEFAULT_ARGON2_T_COST,
            p_cost: DEFAULT_ARGON2_P_COST,
            salt_base64: STANDARD.encode(salt),
        }
    }

    pub(crate) fn validate_and_decode_salt(&self) -> Result<[u8; SALT_LEN], String> {
        if self.algorithm != ARGON2ID_ALGORITHM_ID {
            return Err(format!("unsupported KDF algorithm '{}'", self.algorithm));
        }
        if !(MIN_ARGON2_M_COST_KIB..=MAX_ARGON2_M_COST_KIB).contains(&self.m_cost_kib) {
            return Err(format!(
                "Argon2id m_cost_kib {} is outside {}..={}",
                self.m_cost_kib, MIN_ARGON2_M_COST_KIB, MAX_ARGON2_M_COST_KIB
            ));
        }
        if !(MIN_ARGON2_T_COST..=MAX_ARGON2_T_COST).contains(&self.t_cost) {
            return Err(format!(
                "Argon2id t_cost {} is outside {}..={}",
                self.t_cost, MIN_ARGON2_T_COST, MAX_ARGON2_T_COST
            ));
        }
        if !(MIN_ARGON2_P_COST..=MAX_ARGON2_P_COST).contains(&self.p_cost) {
            return Err(format!(
                "Argon2id p_cost {} is outside {}..={}",
                self.p_cost, MIN_ARGON2_P_COST, MAX_ARGON2_P_COST
            ));
        }
        let salt_bytes = STANDARD
            .decode(&self.salt_base64)
            .map_err(|err| format!("invalid base64 salt: {err}"))?;
        let salt: [u8; SALT_LEN] = salt_bytes
            .try_into()
            .map_err(|_| format!("KDF salt must be exactly {SALT_LEN} bytes"))?;
        Ok(salt)
    }
}

/// Zeroizing wrapper allowing secret values to be serialized strictly inside encrypted
/// backup and local vault codecs while clearing decrypted plaintext on drop.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub(crate) struct ZeroizedSecretText(String);

impl ZeroizedSecretText {
    pub(crate) fn from_secret(secret: &SecretString) -> Self {
        Self(secret.expose_secret().to_string())
    }

    pub(crate) fn to_secret_string(&self) -> SecretString {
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

pub(crate) fn random_bytes<const N: usize>() -> DomainResult<[u8; N]> {
    let mut buffer = [0u8; N];
    getrandom::fill(&mut buffer)
        .map_err(|err| DomainError::Storage(format!("failed to generate random bytes: {err}")))?;
    Ok(buffer)
}

pub(crate) async fn derive_argon2id_key(
    passphrase: SecretString,
    salt: [u8; SALT_LEN],
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
) -> DomainResult<Zeroizing<[u8; KEY_LEN]>> {
    tokio::task::spawn_blocking(move || {
        derive_argon2id_key_blocking(&passphrase, &salt, m_cost_kib, t_cost, p_cost)
    })
    .await
    .map_err(|err| DomainError::Storage(format!("key derivation worker failed: {err}")))?
}

pub(crate) fn derive_argon2id_key_blocking(
    passphrase: &SecretString,
    salt: &[u8; SALT_LEN],
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
) -> DomainResult<Zeroizing<[u8; KEY_LEN]>> {
    let params = Params::new(m_cost_kib, t_cost, p_cost, Some(KEY_LEN))
        .map_err(|err| DomainError::Storage(format!("invalid Argon2id parameters: {err}")))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut derived = Zeroizing::new([0u8; KEY_LEN]);
    argon
        .hash_password_into(passphrase.expose_secret().as_bytes(), salt, &mut *derived)
        .map_err(|err| DomainError::Storage(format!("Argon2id key derivation failed: {err}")))?;
    Ok(derived)
}

pub(crate) fn seal_xchacha20_poly1305(
    key: &[u8; KEY_LEN],
    nonce: &[u8; XNONCE_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> DomainResult<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|err| DomainError::Storage(format!("invalid AEAD cipher key: {err}")))?;
    let xnonce = XNonce::from(*nonce);
    cipher
        .encrypt(
            &xnonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| DomainError::Storage("failed to encrypt AEAD payload".into()))
}

pub(crate) fn open_xchacha20_poly1305(
    key: &[u8; KEY_LEN],
    nonce: &[u8; XNONCE_LEN],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>, ()> {
    let cipher = XChaCha20Poly1305::new_from_slice(key).map_err(|_| ())?;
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
        .map_err(|_| ())
}

/// Write `bytes` to `path` via a uniquely named sibling temp file (`0o600` on Unix),
/// flushing data to disk before atomic rename.
pub(crate) struct AtomicWriteCommit {
    pub durability: DomainResult<()>,
}

pub(crate) fn atomic_write_private_file(
    path: &Path,
    bytes: &[u8],
) -> DomainResult<AtomicWriteCommit> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| {
        DomainError::Storage(format!(
            "failed to create directory '{}': {err}",
            parent.display()
        ))
    })?;
    #[cfg(unix)]
    let parent_directory = File::open(parent).map_err(|err| {
        DomainError::Storage(format!(
            "failed to open parent directory '{}': {err}",
            parent.display()
        ))
    })?;

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("torii.tmp");

    let (temp_path, mut temp_file) = create_unique_private_temp_file(parent, file_name)?;

    let write_outcome: DomainResult<()> = (|| {
        temp_file.write_all(bytes).map_err(|err| {
            DomainError::Storage(format!(
                "failed to write temporary file '{}': {err}",
                temp_path.display()
            ))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temp_file
                .set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|err| {
                    DomainError::Storage(format!(
                        "failed to apply 0600 permissions to '{}': {err}",
                        temp_path.display()
                    ))
                })?;
        }
        temp_file.sync_all().map_err(|err| {
            DomainError::Storage(format!(
                "failed to sync temporary file '{}': {err}",
                temp_path.display()
            ))
        })?;
        Ok(())
    })();

    drop(temp_file);
    if let Err(err) = write_outcome {
        if let Err(remove_err) = fs::remove_file(&temp_path) {
            tracing::debug!(error = %remove_err, path = %temp_path.display(), "failed to clean temporary file");
        }
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_path, path) {
        if let Err(remove_err) = fs::remove_file(&temp_path) {
            tracing::debug!(error = %remove_err, path = %temp_path.display(), "failed to clean temporary file after rename failure");
        }
        return Err(DomainError::Storage(format!(
            "failed to replace file '{}': {err}",
            path.display()
        )));
    }

    // The rename already committed. Callers must update their in-memory copy even if
    // directory fsync fails, then surface the durability error separately.
    #[cfg(unix)]
    let durability = parent_directory.sync_all().map_err(|err| {
        DomainError::Storage(format!(
            "failed to sync parent directory '{}': {err}",
            parent.display()
        ))
    });
    #[cfg(not(unix))]
    let durability = Ok(());
    Ok(AtomicWriteCommit { durability })
}

fn create_unique_private_temp_file(
    parent: &Path,
    base_name: &str,
) -> DomainResult<(std::path::PathBuf, File)> {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    for attempt in 0..8 {
        let suffix_bytes: [u8; 8] = random_bytes()?;
        let mut suffix = String::with_capacity(16);
        for byte in suffix_bytes {
            suffix.push(HEX_DIGITS[(byte >> 4) as usize] as char);
            suffix.push(HEX_DIGITS[(byte & 0x0F) as usize] as char);
        }
        let temp_path = parent.join(format!(".{base_name}.{suffix}.tmp"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&temp_path) {
            Ok(file) => return Ok((temp_path, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 7 => continue,
            Err(err) => {
                return Err(DomainError::Storage(format!(
                    "failed to create temporary file '{}': {err}",
                    temp_path.display()
                )));
            }
        }
    }
    Err(DomainError::Storage(
        "failed to allocate unique temporary filename".into(),
    ))
}
