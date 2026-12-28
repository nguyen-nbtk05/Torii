# Milestone M4 atomic task ledger

Authoritative companion to [PLAN.md](PLAN.md) ([Tiếng Việt](PLAN.vi.md)). Every task below defines its exact crate scope, non-negotiable invariants, failure traps to avoid, and mandatory acceptance tests. Do not check off a task until every invariant and test listed under it is implemented and passing.

## Global M4 engineering invariants

- Zero `.unwrap()`, `.expect()`, `panic!`, `todo!`, `unimplemented!`, `println!`, or silent `let _ =` error swallowing in production code outside `#[cfg(test)]`.
- Strict downward crate boundaries: `crates/domain` adds zero runtime I/O dependencies; `crates/remote` depends ONLY on `crates/domain` + protocol/async crates (NEVER `crates/ssh` or GPUI); `crates/sync` depends ONLY on `crates/domain` + crypto/HTTP/async crates (NEVER `crates/storage`, `crates/ssh`, or GPUI); `apps/desktop` never runs blocking SQLite, crypto KDF (`Argon2id`), Git CLI, filesystem, or network I/O on the GPUI UI thread.
- Follow semantic naming strictly (`cargo xtask quality naming`): keep protocol/standard identifiers (`S3`, `SigV4`, `Bgra8`, `BgrA32`, `Argon2id`, `XChaCha20`, `utf16le`) cleanly aligned with `xtask/src/naming.rs` and avoid arbitrary trailing counters or revision suffixes (use semantic method names such as `list_objects`).
- Every newly added field on persisted `AppSettings` (which carries `#[serde(deny_unknown_fields)]`) MUST have `#[serde(default)]` so existing M1/M2/M3 SQLite `app_settings` rows load cleanly.
- Never log, print, serialize, or pass on command-line arguments any raw password, master passphrase, sync passphrase, S3 secret key, WebDAV password, or Git credential; always wrap in `SecretString` / `Zeroizing`.
- Keep `assets/locales/en.toml` and `assets/locales/vi.toml` at 100% key and placeholder parity using natural Vietnamese technical phrasing.
- Before committing any checkpoint, pass `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask quality`, and `cargo test --workspace --all-targets`.

---

## Checkpoint 1 — Close M3 and approve M4 contracts

- [x] **1.1 Sync merged M3, update roadmap/architecture, approve M4 bilingual contracts, update `xtask` naming standards, and publish M4 `PLAN.md`, `PLAN.vi.md`, and `TASKS.md`**
  - **Scope:** `docs/roadmap.md`, `docs/vi/roadmap.md`, `docs/architecture.md`, `docs/vi/architecture.md`, `docs/contracts/remote-desktop-contract.md`, `docs/vi/contracts/remote-desktop-contract.md`, `docs/contracts/storage-and-secrets-contract.md`, `docs/vi/contracts/storage-and-secrets-contract.md`, `xtask/src/naming.rs`, `PLAN.md`, `PLAN.vi.md`, `TASKS.md`.
  - **Invariants:** M3 marked Completed after merged CI pass; single-line Markdown prose rule and symmetric EN-VI heading structure verified by `cargo xtask quality`.
  - **Acceptance tests:** `cargo xtask quality`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace --all-targets` pass cleanly.

---

## Checkpoint 2 — `crates/domain` M4 contracts & `crates/storage` schema version 3

- [x] **2.1 Add M4 remote desktop, backup, and E2EE sync models, traits, IDs, settings, and errors in `crates/domain`**
  - **Scope:** `crates/domain/src/model/{ids.rs,remote_desktop.rs,sync.rs,backup.rs,settings.rs,mod.rs}`, `crates/domain/src/traits/{sync.rs,repositories.rs,mod.rs}`, `crates/domain/src/error.rs`, `crates/domain/src/lib.rs`.
  - **Invariants:**
    - `ids.rs`: add `RemoteDesktopId`, `SyncVaultId`, and extend `SecretKind` with `RemoteDesktopPassword` (`remote_desktop_password`), `SyncPassphrase` (`sync_passphrase`), and `SyncBackendSecret` (`sync_backend_secret`). Master vault passwords are never stored in `SecretStore` and therefore have no `SecretKind`.
    - `remote_desktop.rs`: add `RemoteDesktopProtocol::{Vnc, Rdp}`, `RemoteDesktopTransport::{DirectTcp, SshTunnel { server_id: ServerId }}`, `SharedFolderRule { name, local_path, read_only }` with validation (rejecting empty/NUL/path-separator share names and empty/NUL paths), `RemoteDesktopOptions { enable_clipboard, enable_audio, enable_dynamic_resize, shared_folders }` (`#[serde(deny_unknown_fields)]`), `RemoteDesktopProfile` (`validate()` enforcing non-empty name/host and port `1..=65535`), `RemoteDesktopPhase`, `FramebufferFormat::Bgra8`, `DisplayGeometry`, `PointerButton`, `RemoteInputEvent`, `AudioStatus`, `TlsCertificateInfo`, and `TlsTrustDecision`. Portable RDP profiles omit device-local `shared_folders`, and applying a portable revision preserves local sharing consent only for the same profile and unchanged peer identity.
    - `sync.rs`: add `SyncBackendKind::{WebDav, S3, Git}`, `SyncEntityKind::{Folder, Identity, Server, HostKey, Snippet, PortForward, RemoteDesktop, Settings, SecretBundle}`, `SyncConfig` (non-secret backend settings + `SecretKeyRef` pointers only, `#[serde(deny_unknown_fields)]`), `SyncTombstone { entity_kind, entity_id, deleted_at_ms, device_id }`, `PutPrecondition::{CreateOnly, IfMatch(String)}`, `SyncObjectMeta { key, etag, size_bytes, modified_at_ms }`, `SyncRecord`, `SyncSnapshot`, `SyncState` bound to `SyncVaultId`, `SyncReport`, canonical natural-key helper for `HostKeyRecord` (`(host_pattern_kind, host, port, algorithm, fingerprint_sha256)`), and `SyncSettings` (`enabled`, `auto_sync_interval_mins`, `device_id`, `backend: Option<SyncConfig>`).
    - `backup.rs`: add `BackupRestoreMode::{Merge, Replace}`, `BackupExportOptions { include_secrets: bool }`, and `BackupSummary`.
    - `settings.rs`: add `#[serde(default)] pub sync: SyncSettings`, `#[serde(default)] pub use_local_vault: bool`, and `#[serde(default)] pub local_vault_auto_lock_mins: u16` to `AppSettings`, plus helpers returning portable synced subsets excluding device-local settings (`local_shell_program`, `use_local_vault`, `device_id`, local Git directory paths).
    - `traits/sync.rs` & `traits/repositories.rs`: add object-safe `SyncBackend` (`test_connection`, `list_objects`, `get_object`, `put_object` accepting `PutPrecondition`, `delete_object`, `commit_batch`) using `BoxFuture` and `&dyn CancellationSignal`, plus `RemoteDesktopRepository`, `SyncTombstoneRepository`, and `SyncStateRepository`.
    - `error.rs`: add `RemoteDesktopProtocol(String)`, `RemoteDesktopAuthFailed(String)`, `RemoteDesktopTlsMismatch { expected_fingerprint, presented_fingerprint }`, `BackupFormatInvalid(String)`, `BackupAuthenticationFailed`, `VaultLocked`, `SyncBackend(String)`, `SyncConflict(String)`, `SyncRebootstrapRequired { last_sync_at_ms, tombstone_horizon_ms }`, and `SyncCrypto(String)`.
  - **Acceptance tests:** Unit tests in `crates/domain` covering `RemoteDesktopProfile::validate()`, `SharedFolderRule::validate()`, renewed consent for RDP profile changes affecting the peer, `SecretKind` string round-trips, legacy M1/M2/M3 `AppSettings` JSON deserialization with defaults, unknown-field rejection on new settings/options structs, `Arc<dyn SyncBackend>` object safety, and `cargo xtask quality` confirming `crates/domain` adds zero runtime I/O deps.

- [x] **2.2 Implement SQLite schema version 3 migration, remote desktop repository, and sync tombstone tracking in `crates/storage`**
  - **Scope:** `crates/storage/src/db/migrations.rs`, `crates/storage/src/repositories/{remote_desktop.rs,sync_tombstone.rs,sync_state.rs,mod.rs}`, existing delete paths across repositories, `crates/storage/src/lib.rs`.
  - **Invariants:**
    - Forward `BEGIN IMMEDIATE` migration upgrading `PRAGMA user_version = 2` to `3`, creating `remote_desktops` (with `CHECK (protocol IN ('vnc', 'rdp'))` and `CHECK (port BETWEEN 1 AND 65535)`), `sync_tombstones`, `sync_state`, and indexes `idx_remote_desktops_server_id` and `idx_sync_tombstones_deleted_at`.
    - Deleting any synced entity (`folders`, `identities`, `servers`, `host_keys`, `snippets`, `port_forwards`, `remote_desktops`) atomically records or updates its `(entity_kind, entity_id)` tombstone in `sync_tombstones` within the same transaction when a local `device_id` is present; saving a live entity clears any older tombstone for the same `(entity_kind, entity_id)`.
    - `SqliteSyncTombstoneRepository::prune_before(vault_id, cutoff_ms)` removes tombstones older than `90` days (`7_776_000_000 ms`) only after the sync `tombstone_horizon_ms` of the matching authenticated vault has been published and persisted. `SyncState` binds progress to `SyncVaultId`; a different vault starts with fresh progress.
    - SQLite preserves old `app_settings` rows and rejects obsolete writes that omit schema 3 settings fields after migration, including writes by already-open schema 2 clients.
    - Repositories strictly serialize/deserialize closed typed domain structs into `transport_json` and `options_json` without untyped JSON writes, and host-key sync application reconciles on `(host_pattern_kind, host, port, algorithm, fingerprint_sha256)` preserving revocation over trusted revisions and tombstones and the `idx_host_keys_single_trusted` constraint. Sync reconciliation uses the losing trusted key's logical `last_seen_ms` for its tombstone even if the losing revision never existed locally. Ordinary local deletion and replacement retain wall-time tombstone tracking.
  - **Acceptance tests:** Migration tests verifying clean v1 -> v2 -> v3 upgrade preserving all prior rows and rejecting obsolete settings writes, CRUD and validation tests for `SqliteRemoteDesktopRepository`, tombstone write-on-delete / clear-on-save / vault-bound horizon-coordinated 90-day pruning tests, natural-key host-key sync upsert tests (including two devices with different UUIDs for the same key, revoked keys overriding tombstones, tombstoned trusted keys excluded from reconciliation and deterministic logical tombstone sets), and `SqliteSyncStateRepository` round-trip and vault replacement tests.

---

## Checkpoint 3 — `crates/storage`: Encrypted backup/restore & headless local vault

- [x] **3.1 Implement encrypted `.torii-backup` export and transactional `Merge` / `Replace` restore**
  - **Scope:** `Cargo.toml`, `crates/storage/Cargo.toml`, `crates/storage/src/backup/{mod.rs,archive.rs}`.
  - **Invariants:**
    - Add workspace crypto/compression deps (`argon2` with `zeroize`, `chacha20poly1305` with `zeroize`, `flate2`). Run `Argon2id` KDF strictly inside `tokio::task::spawn_blocking` so async workers and UI never block.
    - Export requires a non-empty `SecretString` passphrase for every `.torii-backup` archive, compresses payload JSON with gzip, derives a 256-bit key via `Argon2id` (`m_cost_kib = 65_536`, `t_cost = 3`, `p_cost = 1`, random 16-byte salt), and encrypts with `XChaCha20-Poly1305` (random 24-byte nonce) binding the canonical unencrypted header verbatim as AEAD AAD.
    - When `include_secrets = true`, loads referenced credentials from `SecretStore` and fails closed if `SecretStore` is locked or unavailable rather than silently omitting secrets.
    - Restore validates structural header fields, KDF bounds (`m_cost_kib` in `16_384..=262_144`, `t_cost` in `1..=16`, `p_cost` in `1..=16`, 16-byte salt, 24-byte nonce), gzip integrity, decompressed ceiling (`64 MiB` zip-bomb guard), and decoded entity schemas (`DomainError::BackupFormatInvalid`), while mapping all AEAD Poly1305 authentication failures (wrong passphrase, tampered AAD header fields, or tampered ciphertext) uniformly to `DomainError::BackupAuthenticationFailed`.
    - `BackupRestoreMode::Merge` updates only newer `updated_at_ms` records in one `BEGIN IMMEDIATE` transaction while preserving monotonic `HostKeyRecord` revocation matched by `(host_pattern_kind, host, port, algorithm, fingerprint_sha256)` (`Revoked` always beats `Trusted`).
    - `BackupRestoreMode::Replace` preserves existing local `Revoked` `HostKeyRecord` rows (upgrading any matching archived `Trusted` row to `Revoked`), verifies `SecretStore` availability and creates a pre-restore SQLite snapshot (`torii.db.pre-restore.<utc_timestamp>`), stages restored credentials under freshly allocated `SecretKeyRef` IDs in `SecretStore` first (rolling back staged refs if any write fails before touching SQLite), commits the `BEGIN IMMEDIATE` SQLite replace pointing at the new refs (rolling back staged refs on SQLite failure), and finally performs best-effort cleanup of superseded old refs.
  - **Acceptance tests:** Round-trip export/restore tests (with and without secrets), blank passphrase rejection, wrong passphrase / tampered AAD header / tampered ciphertext -> `BackupAuthenticationFailed`, malformed header / out-of-range KDF parameters / oversized gzip -> `BackupFormatInvalid`, `Merge` and `Replace` both preserving monotonic `Revoked` host keys, and `Replace` copy-on-write failure-injection tests proving existing SQLite + `SecretStore` credentials survive a mid-restore secret-write or DB failure intact.

- [x] **3.2 Implement opt-in Master Password `LocalVaultSecretStore` for headless Linux**
  - **Scope:** `crates/storage/src/keyring/vault.rs`, `crates/storage/src/keyring/mod.rs`, `crates/storage/src/lib.rs`.
  - **Invariants:**
    - Implements `domain::traits::SecretStore` strictly as an explicit opt-in fallback (never silently auto-created without user passphrase).
    - Persists `<data_dir>/vault.enc` with `0o600` Unix permissions via atomic sibling temp-file write + `sync_all` + rename, generating a fresh random 24-byte `XChaCha20-Poly1305` nonce on every write and binding the vault header verbatim as AEAD AAD.
    - `unlock(passphrase)` derives the key off the UI thread (`spawn_blocking`), `lock()` and `Drop` zeroize derived keys and decrypted entries in memory, idle auto-lock checks elapsed time before serving calls, and all operations while locked fail with `DomainError::VaultLocked`.
    - Supports changing the master password atomically (new random salt + fresh key + atomic rewrite).
  - **Acceptance tests:** Lifecycle unit tests covering create/unlock/get/set/delete/reopen persistence, wrong master password rejection, locked-state `VaultLocked` errors, idle auto-lock trigger, master password rotation, tampered `vault.enc` rejection, and `0o600` permission check on Unix.

---

## Checkpoint 4 — `crates/sync`: E2EE crypto, tombstone merge & WebDAV / S3 / Git backends

- [x] **4.1 Implement E2EE vault crypto, sentinel canary, and deterministic `merge_snapshots` engine**
  - **Scope:** `crates/sync/Cargo.toml`, `crates/sync/src/{lib.rs,crypto/mod.rs,merge/mod.rs}`.
  - **Invariants:**
    - `crates/sync` depends ONLY on `domain` + crypto/HTTP/async crates (zero `storage`, `ssh`, or `gpui`).
    - `crypto`: derives a 256-bit `SyncVaultKey` (`ZeroizeOnDrop`) via `Argon2id` + random 16-byte vault salt (validating safe KDF bounds on open), derives domain-separated subkeys via HKDF-SHA256 (`hmac` + `sha2`), seals/verifies the `vault.meta.json` sentinel canary + `tombstone_horizon_ms` (failing fast with `DomainError::SyncCrypto` on wrong passphrase), and seals/opens per-entity objects with `XChaCha20-Poly1305` (fresh 24-byte random nonce per write, AAD binding `vault_id`, `entity_kind`, `entity_id`, and envelope version, with `host_key` using a deterministic SHA-256 ID derived from `(host_pattern_kind, host, port, algorithm, fingerprint_sha256)`).
    - `merge`: pure deterministic `merge_snapshots(local, remote, now_ms) -> MergePlan` comparing by `(entity_kind, entity_id)` (canonical natural key for `host_key`): higher `updated_at_ms` wins with deterministic lexicographical `device_id` tie-breaker; tombstone with `deleted_at_ms >= updated_at_ms` deletes while `updated_at_ms > deleted_at_ms` preserves newer edits, except that `HostKeyRecord` with `TrustState::Revoked` ALWAYS beats `TrustState::Trusted` and tombstones for the same security identity regardless of per-device UUIDs or timestamps; prunes tombstones older than `90` days (`7_776_000_000 ms`) while advancing the authenticated vault's `tombstone_horizon_ms`; enforces stale-device rejoin guard (`last_sync_at_ms < vault.tombstone_horizon_ms` -> `SyncRebootstrapRequired`, with a missing or different-vault last-sync timestamp treated as zero); strips device-local settings and RDPDR `shared_folders` before encrypting or applying remote records, retaining local share permissions only for the unchanged RDP peer.
  - **Acceptance tests:** Crypto round-trip, wrong passphrase canary failure, AAD entity-ID swap and cross-vault replay rejection; exhaustive merge tests covering concurrent edits, equal-timestamp `device_id` tie-break, delete vs older edit, delete vs newer edit, revoked host key beating newer trusted keys and tombstones even when originating from different per-device UUIDs, 90-day tombstone pruning advancing `tombstone_horizon_ms`, stale-device rejoin rejecting uploads with `SyncRebootstrapRequired`, changing vaults without inheriting previous progress, and preservation of device-local settings and RDPDR `shared_folders` only for the same peer.

- [x] **4.2 Implement WebDAV, S3-compatible (pure-Rust AWS SigV4), and Git CLI backends plus single-flight `SyncEngine`**
  - **Scope:** `crates/sync/src/backends/{mod.rs,webdav.rs,s3.rs,git.rs}`, `crates/sync/src/engine.rs`, `crates/sync/src/lib.rs`.
  - **Invariants:**
    - **WebDAV (`webdav.rs`):** async `reqwest` supporting `MKCOL`, `PROPFIND` (depth 1 XML parsing including ETag), `GET`, conditional `PUT` (`If-None-Match: *` for `CreateOnly`, `If-Match` for `IfMatch(etag)`, mapping HTTP `412` to `DomainError::SyncConflict`), and `DELETE` with `set_sensitive(true)` Basic/Bearer auth headers and explicit cancellation.
    - **S3-compatible (`s3.rs`):** async `reqwest` + pure-Rust AWS Signature Version 4 (`hmac` + `sha2`, zero `aws-sdk-s3`), custom endpoint URL, region, bucket, optional prefix, path-style toggle, XML `list-type=2` pagination (`list_objects` returning ETags), `GET`, conditional `PUT` (`If-None-Match: *` for `CreateOnly`, `If-Match` for `IfMatch(etag)`, mapping HTTP `412` to `DomainError::SyncConflict`), and `DELETE`.
    - **Git (`git.rs`):** async `tokio::process::Command("git")` inside an isolated `<data_dir>/sync-git/` directory with `GIT_TERMINAL_PROMPT=0` and zero C libgit2 dependency. Commits only encrypted `.enc` blobs and non-secret `vault.meta.json`; handles non-fast-forward remote pushes cleanly by fetching and re-running deterministic E2EE merge before pushing (never `git push --force`), and never passes raw credentials in CLI arguments or logs.
    - **`SyncEngine` (`engine.rs`):** single-flight guard rejecting overlapping concurrent sync cycles cleanly (`CancellationSignal` support), verifying vault canary and `tombstone_horizon_ms` rejoin eligibility before modifying local state, uploading changed encrypted objects + tombstones with `PutPrecondition`, handling HTTP `412` / `SyncConflict` by refetching changed remote objects, re-running `merge_snapshots`, and retrying up to `3` attempts, and returning a deterministic `ApplySyncPlan` + `SyncReport`.
  - **Acceptance tests:** Loopback HTTP mock tests for WebDAV (`MKCOL`/`PROPFIND`/`PUT`/`GET`/`DELETE` + `401`/`412` conditional-write conflict retry) and S3 (verifying exact AWS SigV4 `Authorization` and `x-amz-content-sha256` headers, pagination, conditional `Put`/`Get`/`Delete` + `412` refetch/re-merge retry); real local bare-repo Git multi-device sync integration test (`git init --bare` in `tempfile::tempdir()`) proving two simulated devices converge across concurrent edits and deletes with zero plaintext leaked in Git commits; single-flight `SyncEngine` cancellation, stale-device rebootstrap, and error-isolation tests.

---

## Checkpoint 5 — `crates/remote`: Unified driver, keymap & native VNC (RFB 3.8)

- [x] **5.1 Build `RemoteDesktopDriver`, `LatestFrameMailbox`, cross-platform `keymap.rs`, and native VNC (`RFB 3.8`) driver**
  - **Scope:** `Cargo.toml`, `crates/remote/Cargo.toml`, `crates/remote/src/{lib.rs,driver.rs,keymap.rs,vnc/mod.rs}`.
  - **Invariants:**
    - `crates/remote` adds `vnc-rs = "0.6"` + `tokio`/`tokio-util`/`bytes` with ZERO dependency on `crates/ssh` or GPUI.
    - `driver.rs`: defines `FrameBuffer` (`width`, `height`, `bgra: Vec<u8>`, `generation: u64`, optional dirty rect), bounded single-slot `LatestFrameMailbox` (overwriting unconsumed stale frames and notifying once), `RemoteDesktopEvent`, and `RemoteDesktopSessionHandle` (`send_input`, `send_clipboard`, `send_ctrl_alt_del`, `request_resize`, `set_audio_muted`, `request_refresh`, `disconnect`).
    - `keymap.rs`: pure translation table mapping logical key names and physical key codes to X11 KeySyms (`u32`) and AT Set 1 / RDP scancodes with extended flag (`(u8, bool)`), covering ASCII, shifted symbols, modifiers, `F1`–`F12`, navigation cluster, `Ctrl+Alt+Del`, and Unicode fallback (`0x0100_0000 | codepoint`).
    - `vnc/mod.rs`: connects over any caller-provided `AsyncRead + AsyncWrite + Unpin + Send + 'static` stream under connect timeout + `CancellationToken`, negotiates RFB 3.8 (`None` / `VncAuth` via `SecretString`), decodes framebuffer updates off the UI thread directly into packed `Bgra8`, handles resize/refresh, bridges RFB clipboard cut-text with a `1 MiB` cap using baseline ISO 8859-1 (Latin-1) encoding (activating UTF-8 only when Extended Clipboard negotiation succeeds and falling back explicitly to Latin-1 otherwise), and shuts down cleanly on `disconnect()` or cancellation.
  - **Acceptance tests:** Exhaustive `keymap.rs` unit tests, `LatestFrameMailbox` stale-frame coalescing tests, and in-process loopback RFB 3.8 mock server tests verifying handshake, `VncAuth`, Raw/CopyRect decoding into exact `Bgra8` pixels, mouse/key/Latin-1 clipboard round-trip (plus explicit non-Latin-1 fallback), and clean cancellation teardown.

---

## Checkpoint 6 — `crates/remote/src/rdp`: Native IronRDP (NLA, CLIPRDR, Resize, RDPSND, RDPDR)

- [x] **6.1 Integrate IronRDP stack and add `libasound2-dev` to Linux CI workflow**
  - **Scope:** `Cargo.toml`, `crates/remote/Cargo.toml`, `.github/workflows/test.yml`, `crates/remote/src/rdp/{mod.rs,tls.rs,clipboard.rs,audio.rs,drives.rs}`.
  - **Invariants:**
    - Add `ironrdp-connector`, `ironrdp-session`, `ironrdp-tokio`, `ironrdp-tls` (`default-features = false, features = ["rustls-ring"]`), `ironrdp-graphics`, `ironrdp-cliprdr`, `ironrdp-displaycontrol`, `ironrdp-rdpsnd`, `ironrdp-rdpsnd-native` (`default-features = false` — pure-Rust PCM/ADPCM over `cpal`, zero C `cmake`/`libopus`), `ironrdp-rdpdr`, and `ironrdp-rdpdr-native`. Add `libasound2-dev` to Linux native apt steps in `.github/workflows/test.yml`.
    - **`tls.rs`:** computes peer X.509 SHA-256 fingerprint during TLS upgrade, matches against saved `RemoteDesktopProfile.tls_fingerprint_sha256`, prompts explicit TOFU via async verifier callback when unset, and fails closed with `DomainError::RemoteDesktopTlsMismatch` on mismatch.
    - **`mod.rs`:** runs CredSSP/NLA + TLS over any caller-provided async byte stream, publishes `DecodedImage` (`PixelFormat::BgrA32`) directly into `LatestFrameMailbox`, translates keyboard/mouse/wheel/`Ctrl+Alt+Del` via `keymap.rs` to RDP FastPath events, and hooks `ironrdp-displaycontrol` storing `DISPLAYCONTROL_CAPS_PDU` limits (`MaxNumMonitors`, `MaxMonitorAreaFactorA`, `MaxMonitorAreaFactorB`) with `>= 200 ms` debouncing, even-width `200..=8192` clamping, and aspect-ratio-preserving downscaling (or explicit decline) to stay within the server's advertised maximum monitor area.
    - **`clipboard.rs`:** bridges `ironrdp-cliprdr` `utf16le` / UTF-8 text via `RemoteDesktopEvent::ClipboardReceived` and `send_clipboard` with a strict `1 MiB` decoded-text cap (zero OS clipboard calls in `crates/remote`).
    - **`audio.rs`:** hooks `ironrdp-rdpsnd` + `ironrdp-rdpsnd-native` honoring live mute toggling; degrades cleanly to `AudioStatus::Unavailable { reason }` when disabled or when no audio output device exists on headless Linux/CI (never failing RDP login).
    - **`drives.rs`:** attaches only explicit opt-in `SharedFolderRule`s validated for canonical existence and clean share names, surfacing missing folders as explicit per-share warnings and enforcing `read_only` where supported.
  - **Acceptance tests:** Deterministic unit tests in `crates/remote` covering RDP TLS fingerprint verification (match, TOFU prompt, mismatch rejection), Display Control per-axis + `DISPLAYCONTROL_CAPS_PDU` monitor-area resize clamping/debouncing, CLIPRDR `utf16le` codec + `1 MiB` cap, RDPSND disabled/headless fallback, and RDPDR shared-folder validation (rejecting empty/NUL/separator names, nonexistent directories, and detecting root paths).

---

## Checkpoint 7 — `apps/desktop`: Remote Desktop canvas, Backup/Vault/Sync UI & Docker labs

- [ ] **7.1 Update `assets/locales/en.toml` and `assets/locales/vi.toml` for Remote Desktop, Backup, Local Vault, and E2EE Sync**
  - **Scope:** `assets/locales/en.toml`, `assets/locales/vi.toml`, `apps/desktop/src/app/i18n.rs`.
  - **Invariants:**
    - Complete, natural EN and VI strings for Remote Desktop toolbar, profile editor, RDP TLS TOFU/mismatch prompt, RDPDR root-folder confirmation warning, Backup Export/Import dialogs (`Merge`/`Replace`), Headless Local Vault create/unlock/lock dialogs, and E2EE Sync Settings/status/conflict summary.
    - Follow the repository bilingual glossary (`trình quản lý khóa hệ thống (OS Keyring)`, `đồng bộ mã hóa đầu cuối (E2EE)`, `bộ đệm khung hình (framebuffer)`, `bể kết nối dùng chung`).
  - **Acceptance tests:** `en_and_vi_catalogs_have_full_key_and_placeholder_parity` passes with zero missing keys or mismatched placeholders.

- [ ] **7.2 Unlock `PaneTool::RemoteDesktop` and build GPUI `RenderImage` canvas view**
  - **Scope:** `apps/desktop/Cargo.toml`, `apps/desktop/src/views/remote_desktop/mod.rs`, `apps/desktop/src/app/{state.rs,workspace.rs,workflow.rs,mod.rs}`, `apps/desktop/src/views/{workspace,servers}/mod.rs`, `apps/desktop/src/main.rs`.
  - **Invariants:**
    - Unlock `PaneTool::RemoteDesktop` on workspace panes (all 5 workspace tools active) and support both standalone Remote Desktop profiles and profiles linked to a `ServerProfile` (auto-borrowing `SessionPool` + opening an ephemeral tunnel for `RemoteDesktopTransport::SshTunnel { server_id }` and tearing down only the tunnel on close).
    - Render `LatestFrameMailbox` `Bgra8` frames via `Arc<gpui::RenderImage>` supporting `Fit` (exact inverse pointer coordinate mapping) and `1:1` (scrollable native pixels), and **ALWAYS** call `window.drop_image(previous)` when replacing a frame and on pane close/view drop to prevent GPU VRAM leaks.
    - Toolbar exposes Connect/Disconnect, `Fit`/`1:1`, `Ctrl+Alt+Del`, Fullscreen, Audio Mute, Dynamic Resize toggle, and Shared Folders status badge; RDPDR root-directory sharing requires explicit confirmation dialog; VNC/RDP passwords use `.masked(true)` inputs cleared after save and stored only in `SecretStore`.
    - Cleanly disconnect all active Remote Desktop sessions during graceful app shutdown in `apps/desktop/src/main.rs`.
  - **Acceptance tests:** Desktop unit tests for `PaneTool::RemoteDesktop` workspace transitions, `Fit`/`1:1` inverse pointer coordinate mapping, RDPDR root-path warning detection, and SSH-tunnel lifecycle teardown.

- [ ] **7.3 Build Backup/Restore, Headless Local Vault, and E2EE Sync Settings views and background scheduler**
  - **Scope:** `apps/desktop/src/views/settings/mod.rs`, `apps/desktop/src/app/{state.rs,mod.rs}`, `apps/desktop/src/components/sidebar.rs`, `apps/desktop/src/main.rs`.
  - **Invariants:**
    - **Backup & Restore:** Export `.torii-backup` (masked passphrase + confirmation + `include_secrets` toggle) and Import `.torii-backup` (file selector, masked passphrase, explicit `Merge` vs `Replace` choice with destructive warning on `Replace`), running all KDF/crypto/DB I/O off the UI thread.
    - **Headless Local Vault:** Opt-in enable/create/unlock/lock/change-password flow for `LocalVaultSecretStore` when OS keyring is unavailable or opted in, with a Lock indicator/button in Settings/Sidebar.
    - **E2EE Sync:** Configure WebDAV / S3-compatible / Git backend, store backend credentials (`SyncBackendSecret`) and sync passphrase (`SyncPassphrase`) strictly in `SecretStore` (masked inputs cleared after save), provide **Test Connection**, **Sync Now**, optional auto-sync interval toggle, and live last-sync report/error display. Cancel background sync timers cleanly on app exit.
  - **Acceptance tests:** Desktop unit tests for Backup/Vault/Sync UI state reducers, masked input clearing, and non-blocking async workflow orchestration.

- [ ] **7.4 Add opt-in local Docker VNC and RDP integration labs**
  - **Scope:** `tests/docker/vnc/`, `tests/docker/rdp/`, `tests/integration/remote_docker_lab.rs`, `apps/desktop/Cargo.toml` (`[[test]] name = "remote_docker_lab"`).
  - **Invariants:**
    - Bind Docker VNC (`tigervnc`/`xvfb`) and RDP (`xrdp`) lab containers strictly to `127.0.0.1`; wire `remote_docker_lab` through `apps/desktop/Cargo.toml` (the composition root) so sibling crates stay isolated.
    - Mark tests `#[ignore]` gated by `TORII_DOCKER_REMOTE=1`, verifying live VNC and RDP connect, non-empty `Bgra8` framebuffer receipt, input send, and clean disconnect.
  - **Acceptance tests:** `cargo xtask quality`, `cargo test -p xtask`, and `cargo test --workspace --all-targets` pass cleanly on Windows and Linux CI, and `remote_docker_lab` compiles cleanly under `--all-targets`.
