# Milestone M4 execution plan

**English** · [Tiếng Việt](PLAN.vi.md) · [Atomic task ledger](TASKS.md)

This file tracks the implementation sequence, locked architectural choices, and checkpoint status for Milestone M4 (native remote desktop, encrypted backup/restore, headless local vault, and provider-independent E2EE sync). Authoritative specifications live in [system architecture](docs/architecture.md), [development roadmap](docs/roadmap.md), [remote desktop contract](docs/contracts/remote-desktop-contract.md), and [storage, secrets, and sync contract](docs/contracts/storage-and-secrets-contract.md). Detailed per-task invariants, edge cases, and mandatory acceptance tests live in [TASKS.md](TASKS.md).

## Locked decisions for M4

- Native remote desktop stack: implement VNC (RFB 3.8 via `vnc-rs`) and RDP (`ironrdp-connector`, `ironrdp-session`, `ironrdp-tokio`, `ironrdp-tls` with `rustls-ring`, `ironrdp-graphics`, `ironrdp-cliprdr`, `ironrdp-displaycontrol`, `ironrdp-rdpsnd` + `ironrdp-rdpsnd-native` with `default-features = false`, and `ironrdp-rdpdr` + `ironrdp-rdpdr-native`) behind one unified driver interface in `crates/remote`. Add `libasound2-dev` to Linux CI apt dependencies for `cpal` ALSA headers while avoiding C `cmake`/`libopus`, and degrade audio gracefully to `AudioStatus::Unavailable` on headless hosts.
- Framebuffer delivery, GPU VRAM safety, and transport decoupling: decode pixels off the UI thread directly into packed `Bgra8` delivered through a single-slot `LatestFrameMailbox`; the GPUI canvas MUST call `window.drop_image(previous)` on every frame swap and on pane close to prevent GPU VRAM leaks. Keep `crates/remote` free of `crates/ssh` and GPUI by accepting any caller-provided async byte stream or local loopback tunnel opened by `apps/desktop` over `SessionPool`.
- Remote desktop security boundaries: enforce explicit RDP server X.509 SHA-256 TOFU/mismatch verification (never silently ignoring certificate mismatches), keep RDPDR local folder sharing strictly opt-in per profile and unchanged peer with canonical validation and root-path confirmation warnings, and store VNC/RDP passwords exclusively in `SecretStore` (`SecretKind::RemoteDesktopPassword`).
- Encrypted backup and headless local vault: migrate SQLite deterministically from `PRAGMA user_version = 2` to `3` (`remote_desktops`, `sync_tombstones`, `sync_state`). Encrypt all `.torii-backup` archives with `Argon2id` + `XChaCha20-Poly1305` (header bound as AEAD AAD, unified `BackupAuthenticationFailed` on tag mismatch, safe KDF floor/ceiling, `64 MiB` decompressed cap, optional secret inclusion, `Merge`/`Replace` restore modes preserving monotonic host-key revocations and using copy-on-write secret staging on `Replace`). Provide an explicit opt-in Master Password `LocalVaultSecretStore` (`vault.enc`, `0o600`, atomic write, key zeroized on lock/drop) for headless Linux without a Secret Service daemon.
- Provider-independent E2EE multi-device sync: keep `crates/sync` completely decoupled from `crates/storage`, `crates/ssh`, and GPUI. Encrypt per-entity `.enc` objects (`Argon2id` + HKDF-SHA256 + `XChaCha20-Poly1305` + sentinel canary + entity-bound AAD), exclude machine-local settings (`local_shell_program`, `use_local_vault`, local paths/`device_id`) and device-local RDPDR `shared_folders`, reconcile `HostKeyRecord` by canonical natural key with monotonic revocation across trusted revisions and tombstones, guard 90-day tombstone pruning via `vault_id`-bound `tombstone_horizon_ms` and stale-device rebootstrap, enforce conditional uploads (`If-None-Match` / `If-Match`) with conflict refetch/re-merge on WebDAV and S3, and support WebDAV, S3-compatible storage (pure-Rust AWS SigV4 over `reqwest`), and Git (`git` CLI, zero libgit2) with both manual Sync Now and optional periodic background sync.

## Implementation checklist

Every checkpoint below maps to granular acceptance tasks in [TASKS.md](TASKS.md); do not mark a checkpoint complete until all of its atomic tasks and required tests pass.

- [x] 1. Close M3 and publish M4 plan: sync merged M3 on `main`, mark M3 completed and M4 in progress in `docs/roadmap.md` and `docs/architecture.md`, approve bilingual M4 remote-desktop and storage/backup/sync contracts, update `xtask/src/naming.rs` for M4 standard protocol/crypto/pixel tokens, and publish `PLAN.md`, `PLAN.vi.md`, and `TASKS.md`.
- [x] 2. Build `crates/domain` M4 contracts and `crates/storage` schema version 3: add `RemoteDesktopProfile`/`RemoteInputEvent`, `SyncConfig`/`SyncTombstone`/`SyncSnapshot`, `BackupRestoreMode`/`BackupExportOptions`, `RemoteDesktopId`/`SyncVaultId` and new `SecretKind` variants, `SyncBackend` and new repository traits, backward-compatible `AppSettings` sync/vault fields (`#[serde(default)]`), M4 `DomainError` variants, and forward SQLite schema version 3 migration with tombstone tracking and protection against obsolete settings writes.
- [x] 3. Build `crates/storage` encrypted backup/restore and headless local vault: implement `.torii-backup` (`Argon2id` + `XChaCha20-Poly1305` + gzip + AAD + KDF/size guards + `Merge`/`Replace` restore) and opt-in Master Password `LocalVaultSecretStore` (`vault.enc`, `0o600`, atomic persistence, lock/drop zeroization, auto-lock timeout).
- [ ] 4. Build `crates/sync` E2EE engine and WebDAV, S3, and Git backends: implement vault canary + per-entity `XChaCha20-Poly1305` crypto, deterministic 2-way `merge_snapshots` with 90-day tombstones and monotonic host-key revocation, loopback-tested WebDAV and pure-Rust AWS SigV4 S3 backends, local bare-repo-tested Git CLI backend, and single-flight `SyncEngine`.
- [ ] 5. Build `crates/remote` unified driver, keymap translation, and native VNC (RFB 3.8): implement `RemoteDesktopDriver`, `LatestFrameMailbox` (`Bgra8`), cross-platform X11 KeySym + RDP scancode `keymap.rs`, and `vnc-rs` driver over direct TCP or SSH-tunneled streams with loopback RFB 3.8 tests.
- [ ] 6. Build `crates/remote` native RDP (IronRDP) and Linux CI audio dependency: add `libasound2-dev` to `.github/workflows/test.yml`, implement IronRDP with `rustls-ring`, CredSSP/NLA, TLS SHA-256 TOFU/mismatch verification, `ironrdp-displaycontrol` dynamic resize, `ironrdp-cliprdr` clipboard, pure-Rust `ironrdp-rdpsnd-native` audio with headless fallback, and opt-in `ironrdp-rdpdr-native` folder sharing.
- [ ] 7. Build `apps/desktop` M4 views, localization, and Docker labs: update `assets/locales/{en,vi}.toml`, unlock `PaneTool::RemoteDesktop` (`RenderImage` BGRA8 canvas with `window.drop_image` VRAM cleanup, `Fit`/`1:1`, toolbar, SSH tunnel wiring), add Backup/Restore, Local Vault, and E2EE Sync Settings views with graceful app shutdown cleanup, and add opt-in `127.0.0.1` Docker VNC/RDP integration labs wired through `apps/desktop`.

## Verification gate per checkpoint

Run all four checks from the repository root before each commit:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Run the optional local Docker VNC/RDP lab once Checkpoint 7 adds `tests/integration/remote_docker_lab.rs`:

```bash
docker compose -f tests/docker/vnc/docker-compose.yml up -d --build
TORII_DOCKER_REMOTE=1 cargo test -p desktop --test remote_docker_lab -- --ignored
docker compose -f tests/docker/vnc/docker-compose.yml down -v
```
