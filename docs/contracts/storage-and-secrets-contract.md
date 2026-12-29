# Storage, secrets, and sync contract

**English** · [Tiếng Việt](../vi/contracts/storage-and-secrets-contract.md)

Status: Approved for M1, M2, and M4.

## 1. Scope

This contract covers local persistence (SQLite), OS credential storage, opt-in headless local vault storage, encrypted configuration backups, and optional end-to-end encrypted (E2EE) sync across Windows, Linux, and macOS.

## 2. Core invariants

- Structured metadata (servers, folders, identities without secret payloads, snippets, port-forwarding rules, remote desktop profiles, host keys, sync tombstones, and application/terminal settings) lives in a single versioned SQLite database migrated forward deterministically via `PRAGMA user_version`.
- Passwords, private keys, passphrases, and service-token secrets live in the OS credential store (Windows Credential Manager, Linux Secret Service, macOS Keychain) or, when explicitly enabled on minimal/headless Linux without a Secret Service daemon, inside the encrypted master-password local vault; Torii never writes raw secrets to SQLite, logs, or crash diagnostics.
- In-memory secret values are wrapped in a `SecretString` type that zeroizes on drop, emits `[REDACTED]` in `Debug` and `Display`, and does not implement `serde::Serialize`.
- When database corruption is detected, storage must move the damaged file aside for recovery and never silently discard user data.
- When sync is enabled, deletions keep bounded tombstones so offline devices merge without resurrecting deleted entries.
- E2EE sync encrypts record payloads and secrets on the client before uploading to user-chosen backends (WebDAV, S3-compatible storage, or Git), avoiding lock-in to a single cloud vendor.

## 3. SQLite schema and lifecycle

### Database settings and recovery

`crates/storage` embeds SQLite through `rusqlite` with the `bundled` feature so Windows and Linux builds do not depend on a system SQLite library. All SQLite queries run on a dedicated background worker thread behind an async handle so the GPUI UI thread never performs blocking disk I/O.

- Every opened connection runs `PRAGMA journal_mode = WAL;`, `PRAGMA foreign_keys = ON;`, and `PRAGMA busy_timeout = 5000;`.
- Schema upgrades run forward inside a transaction keyed by `PRAGMA user_version`.
- On startup, storage checks the SQLite header and runs `PRAGMA quick_check;`. Only when the database file is corrupted (`SQLITE_CORRUPT`, `SQLITE_NOTADB`, truncated/invalid header, or non-`ok` `PRAGMA quick_check;`) does storage move each damaged artifact to a distinct quarantine path (`torii.db.corrupt.<utc_timestamp>` for the main database, plus `-wal`, `-shm`, and `-journal` sidecars), create a fresh database, and return a recovery notice for the UI; transient lock, permission, or I/O errors fail without moving intact files.

### Schema version 1 tables

Schema version 1 covers M1 entities (`folders`, `identities`, `servers`, `host_keys`, and `app_settings`). All primary keys are canonical lowercase UUID strings stored as `TEXT`, and all timestamps are UTC Unix epoch milliseconds stored as `INTEGER`.

```sql
CREATE TABLE folders (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    parent_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE identities (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    username TEXT NOT NULL,
    auth_method TEXT NOT NULL,
    secret_ref TEXT,
    passphrase_ref TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE servers (
    id TEXT PRIMARY KEY,
    folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    host TEXT NOT NULL,
    port INTEGER NOT NULL DEFAULT 22,
    username TEXT,
    identity_id TEXT REFERENCES identities(id) ON DELETE SET NULL,
    auth_method TEXT,
    secret_ref TEXT,
    passphrase_ref TEXT,
    transport_kind TEXT NOT NULL,
    transport_config_json TEXT NOT NULL,
    keepalive_interval_secs INTEGER NOT NULL DEFAULT 30,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE host_keys (
    id TEXT PRIMARY KEY,
    host_pattern_kind TEXT NOT NULL DEFAULT 'exact' CHECK (host_pattern_kind IN ('exact', 'hashed_hmac_sha1')),
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    algorithm TEXT NOT NULL,
    public_key_blob BLOB NOT NULL,
    fingerprint_sha256 TEXT NOT NULL,
    trust_state TEXT NOT NULL DEFAULT 'trusted' CHECK (trust_state IN ('trusted', 'revoked')),
    first_seen_ms INTEGER NOT NULL,
    last_seen_ms INTEGER NOT NULL,
    UNIQUE(host_pattern_kind, host, port, algorithm, fingerprint_sha256)
);

CREATE TABLE app_settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_servers_folder_id ON servers(folder_id);
CREATE INDEX idx_host_keys_host_port ON host_keys(host_pattern_kind, host, port);
CREATE UNIQUE INDEX idx_host_keys_single_trusted
    ON host_keys(host_pattern_kind, host, port, algorithm)
    WHERE trust_state = 'trusted';
```

- `servers.transport_config_json` and `app_settings.value_json` are strictly typed non-secret configuration columns: repositories accept only closed domain types (`TransportKind` carrying public metadata and `SecretKeyRef` pointers such as `DirectTcp`, `ProxyJump { jump_server_id }`, or `CloudflareAccessWs { hostname, auth_mode, client_id, secret_ref, jwt_ref }`; and `AppSettings` / `TerminalSettings`), reject untyped JSON writes, and forbid unknown or secret payload fields.
- Interactive SSO JWT updates use an atomic compare-and-set on the saved `TransportKind`, updating only JWT references and expiry. Ordinary `ServerRepository::save` updates for an existing server with the same normalized Interactive SSO hostname atomically preserve the currently stored JWT reference and expiry so stale UI edits cannot restore deleted references or orphan rotated tokens. A deleted profile or changed transport rejects the compare-and-set update. Ephemeral connections cache JWTs in memory, and eviction removes a persisted token before clearing its reference (deleting chunked keyring entries before removing their manifest and propagating chunk-deletion errors) so a keyring failure leaves both the reference and chunk generation metadata available for retry.
- In `host_keys`, `host_pattern_kind = 'exact'` stores a normalized cleartext `host` and `port`, whereas `host_pattern_kind = 'hashed_hmac_sha1'` stores the verbatim OpenSSH `|1|<base64_salt>|<base64_hmac_sha1>` token in `host` with `port = 0` (since OpenSSH encodes non-default ports inside the hashed target string `[host]:port`). When `ReplaceStored` changes the trusted fingerprint for `(host, port, algorithm)`, storage removes the prior `exact` trusted key and all matching `hashed_hmac_sha1` trusted rows in the same transaction before saving the new `exact` `trusted` row. If the exact replacement identity is already trusted, storage refreshes its existing row and preserves its local identifier.
- One-way `~/.ssh/known_hosts` import parses supported cleartext entries (`hostname`, `[hostname]:port`, comma-separated hosts without wildcards or negations) and OpenSSH HMAC-SHA1 hashed entries (`|1|<salt>|<hash>`), computes SHA-256 fingerprints, and preserves `@revoked` markers for both supported forms with monotonic revocation: a `revoked` row (already stored or seen earlier in the file) is never downgraded to `trusted`, and a `@revoked` line upgrades any matching `trusted` row to `revoked`. If any `@revoked` entry uses an unsupported host pattern (including wildcard `*` or `?`, negated `!`, unrecognized hash formats, or malformed syntax), the importer fails closed by rolling back the transaction and returning an error instead of dropping the revocation. Comments are skipped, non-revoked unsupported entries (such as `@cert-authority`, wildcard, or negated patterns) are counted in the import summary, and Torii never modifies `~/.ssh/known_hosts`.

### Schema version 2 tables for M2

Schema version 2 (`PRAGMA user_version = 2`) upgrades existing schema version 1 databases forward inside a single transaction without losing existing rows, adding `snippets` and `port_forwards` with strictly non-secret typed metadata.

```sql
CREATE TABLE snippets (
    id TEXT PRIMARY KEY,
    folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    command TEXT NOT NULL,
    tags_json TEXT NOT NULL DEFAULT '[]',
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE port_forwards (
    id TEXT PRIMARY KEY,
    server_id TEXT NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('local', 'remote', 'dynamic_socks5')),
    bind_host TEXT NOT NULL DEFAULT '127.0.0.1',
    bind_port INTEGER NOT NULL,
    target_host TEXT,
    target_port INTEGER,
    auto_start_on_connect INTEGER NOT NULL DEFAULT 0 CHECK (auto_start_on_connect IN (0, 1)),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_snippets_folder_id ON snippets(folder_id);
CREATE INDEX idx_port_forwards_server_id ON port_forwards(server_id);
```

- `snippets.tags_json` accepts only a typed `Vec<String>` JSON array and rejects untyped or malformed payloads; snippet definitions must never embed raw secrets or credential references.
- `port_forwards` enforces `kind`-specific target invariants: `local` and `remote` rules require non-empty `target_host` and valid `target_port` (`1..=65535`), whereas `dynamic_socks5` rules store `NULL` for both `target_host` and `target_port`. Deleting a server cascades deletion of its port-forwarding rules.

### Schema version 3 tables for M4

Schema version 3 (`PRAGMA user_version = 3`) upgrades existing schema version 2 databases forward inside a single `BEGIN IMMEDIATE` transaction without losing existing rows, adding `remote_desktops`, `sync_tombstones`, and `sync_state`.

```sql
CREATE TABLE remote_desktops (
    id TEXT PRIMARY KEY,
    server_id TEXT REFERENCES servers(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    protocol TEXT NOT NULL CHECK (protocol IN ('vnc', 'rdp')),
    host TEXT NOT NULL,
    port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    username TEXT,
    domain TEXT,
    secret_ref TEXT,
    transport_json TEXT NOT NULL,
    options_json TEXT NOT NULL,
    tls_fingerprint_sha256 TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE sync_tombstones (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    deleted_at_ms INTEGER NOT NULL,
    device_id TEXT NOT NULL,
    PRIMARY KEY (entity_kind, entity_id)
);

CREATE TABLE sync_state (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_remote_desktops_server_id ON remote_desktops(server_id);
CREATE INDEX idx_sync_tombstones_deleted_at ON sync_tombstones(deleted_at_ms);
```

- `remote_desktops.transport_json` and `remote_desktops.options_json` accept only closed domain types (`RemoteDesktopTransport` and `RemoteDesktopOptions` carrying `#[serde(deny_unknown_fields)]`) and never store raw credentials; passwords live exclusively behind `secret_ref` (`SecretKind::RemoteDesktopPassword`).
- Existing `app_settings` rows retain backward-compatible defaults for missing M4 settings. After migration, SQLite rejects writes to the `app_settings` row that omit the schema 3 sync and local-vault fields, including writes from a schema 2 process that already has the database open.
- When a local `device_id` is configured, SQLite triggers record deletions of tracked entities in `sync_tombstones` atomically within the same transaction, including cascaded port-forward deletions and removal of replaced host keys. Saving a live entity with `updated_at_ms` clears any older tombstone for the same `(entity_kind, entity_id)`. Saving a revoked host key clears all tombstones for its security identity. Tombstones older than `90` days (`7_776_000_000 ms`) are pruned only after the new `tombstone_horizon_ms` has been published in the matching remote vault metadata and saved in local `sync_state` with that `vault_id`, so devices offline beyond the retention window must rebootstrap before publishing changes.

## 4. Credential storage and local vault fallback

### OS keyring and session cache

- `OsKeyringSecretStore` uses the `keyring` crate (`windows-native` on Windows, Linux Secret Service via pure-Rust `zbus` where supported, and `apple-native` on macOS) under the service namespace `torii` with entry keys formatted as `<secret_kind>:<uuid>`. Secrets exceeding platform credential-blob ceilings (such as PEM private keys or long JWTs on Windows Credential Manager) are stored as raw UTF-8 bytes split across versioned generation chunks (up to `64` chunks of `2,048` bytes, or `131,072` bytes maximum) so failed overwrites never corrupt existing credentials; secrets exceeding `131,072` UTF-8 bytes return `DomainError::Validation`.
- Supported secret kinds cover `password`, `private_key_pem`, `key_passphrase`, `cloudflare_service_token_secret`, `cloudflare_jwt`, `remote_desktop_password`, `sync_passphrase`, and `sync_backend_secret`.
- On headless or minimal Linux environments without a running Secret Service daemon (such as GNOME Keyring or KWallet), persistent secret writes fail with `DomainError::KeyringUnavailable` unless the user opts in to the encrypted local vault. Storage never silently writes plaintext fallbacks to disk; callers may instead keep credentials in `SessionSecretCache` (memory only, zeroized on drop) for the current process or use the system SSH agent.

### Opt-in master-password local vault for headless Linux

- `LocalVaultSecretStore` implements `domain::traits::SecretStore` strictly as an explicit user-enabled fallback when OS keyring persistence is unavailable or intentionally replaced by a local master-password vault.
- Secrets are stored in `<data_dir>/vault.enc` with owner-only file permissions (`0o600` on Unix) using atomic sibling-temp write, `sync_all`, and rename.
- The master password is entered interactively by the user and never stored on disk; `Argon2id` derives a 256-bit key from the master password and a random 16-byte salt, sealing the JSON secret map with `XChaCha20-Poly1305` (fresh random 24-byte nonce on every write and the envelope header bound verbatim as AEAD associated data).
- Calling `lock()`, dropping the store, or exceeding the configured idle auto-lock timeout zeroizes both the derived key and decrypted map in memory; any `get`, `set`, or `delete` while locked fails cleanly with `DomainError::VaultLocked`.

## 5. Encrypted backup and restore format

- Torii exports and restores configuration archives using the `.torii-backup` format. Every archive requires a non-empty user passphrase and is encrypted client-side with `Argon2id` (default export `m_cost_kib = 65_536`, `t_cost = 3`, `p_cost = 1`, random 16-byte salt) and `XChaCha20-Poly1305` (random 24-byte nonce) over a gzip-compressed UTF-8 JSON payload.
- The unencrypted archive header (`format = "torii.backup"`, `schema_version = 1`, `created_at_ms`, `includes_secrets`, `compression = "gzip"`, `kdf`, `cipher = "xchacha20poly1305"`, `nonce_base64`) is bound verbatim as canonical AEAD associated data. Because AEAD cannot cryptographically distinguish a wrong passphrase from tampered header AAD or ciphertext, any Poly1305 tag verification failure returns `DomainError::BackupAuthenticationFailed`.
- Restore validates structural header syntax, supported `format` and `schema_version`, safe KDF parameter floors and ceilings (`m_cost_kib` within `16_384..=262_144`, `t_cost` within `1..=16`, `p_cost` within `1..=16`, 16-byte salt, 24-byte nonce), gzip integrity, decompressed payload ceiling (`64 MiB` zip-bomb guard), and decoded entity schemas before mutating storage, returning `DomainError::BackupFormatInvalid` for any structural, parameter, decompression, or schema violation.
- Export accepts `BackupExportOptions { include_secrets }`. When `include_secrets` is `true`, storage loads referenced credentials from `SecretStore` and fails closed if `SecretStore` is locked or unavailable rather than silently dropping credentials. When `include_secrets` is `false`, the archive still encrypts metadata under the user passphrase while omitting credential values.
- Restore decrypts, decompresses, and validates every record before mutating SQLite or `SecretStore`:
  - `BackupRestoreMode::Merge`: upserts records with newer `updated_at_ms` inside a single `BEGIN IMMEDIATE` transaction while preserving monotonic `HostKeyRecord` revocation (`Revoked` always beats `Trusted` matched by `(host_pattern_kind, host, port, algorithm, fingerprint_sha256)`).
  - `BackupRestoreMode::Replace`: preserves existing local `HostKeyRecord` rows in `TrustState::Revoked` (upgrading any matching archived `Trusted` row to `Revoked` so an older backup never silently un-revokes a compromised SSH key). To keep SQLite and `SecretStore` mutually recoverable, Replace first verifies `SecretStore` availability and creates a SQLite pre-restore copy (`torii.db.pre-restore.<utc_timestamp>`), stages restored credentials under freshly allocated `SecretKeyRef` identifiers in `SecretStore` without overwriting live references in place (rolling back newly staged references if any secret write fails before SQLite is touched), commits the `BEGIN IMMEDIATE` SQLite table replacement pointing to the new references (deleting staged references on SQLite failure), and finally performs best-effort cleanup of superseded old `SecretKeyRef` entries.

## 6. End-to-end encrypted (E2EE) multi-device sync

### Cryptography and vault envelope

- `crates/sync` owns pure E2EE cryptography, deterministic merge logic, and remote backend drivers with zero dependency on `crates/storage`, `crates/ssh`, or GPUI; `apps/desktop` orchestrates reading and applying snapshots between `crates/storage` and `crates/sync`.
- Initializing a sync vault creates `vault.meta.json` containing a random UUID `vault_id`, random 16-byte `salt_base64`, bounded `Argon2id` parameters, `tombstone_horizon_ms` (initialized to `0` and advanced whenever expired tombstones are pruned), and an encrypted sentinel canary. Every sync cycle derives the 256-bit master key (`ZeroizeOnDrop`) via `Argon2id`, derives domain-separated subkeys via HKDF-SHA256, and verifies the sentinel canary before decrypting or modifying any local state so a wrong passphrase fails fast with `DomainError::SyncCrypto`.
- Each domain entity (`folder`, `identity`, `server`, `host_key`, `snippet`, `port_forward`, `remote_desktop`, `settings`, and optional `secret_bundle`) is encrypted individually under `objects/<entity_kind>/<entity_id>.enc` using `XChaCha20-Poly1305` with a fresh random 24-byte nonce per write and AEAD associated data binding `vault_id`, `entity_kind`, `entity_id`, and envelope version to reject entity-swapping or cross-vault replay attacks. For `host_key`, `<entity_id>` is the lowercase hexadecimal SHA-256 digest of the canonical security identity `(host_pattern_kind, host, port, algorithm, fingerprint_sha256)` in that order. Each field is prefixed with its byte length as an unsigned 64-bit big-endian integer, text is UTF-8, and `port` is an unsigned 16-bit big-endian integer. Exact host names are normalized and OpenSSH hashed host tokens are preserved verbatim.
- Device-local settings (`local_shell_program`, local vault configuration, and sync setup including `device_id`, backend credential references, and local sync directory paths) and device-local RDPDR `shared_folders` rules on `remote_desktop` profiles are excluded from synced payloads so syncing between Windows and Linux never overwrites host-specific paths or silently grants local folder access on another machine. Local RDPDR sharing permissions are retained only when the synced profile revision identifies the same peer, as specified by the [remote desktop contract](remote-desktop-contract.md).

### Deterministic conflict resolution and tombstones

- `merge_snapshots(local, remote, now_ms)` merges entities deterministically by `(entity_kind, entity_id)` (where `host_key` uses its canonical natural-key identity):
  - Between two live revisions, the higher `updated_at_ms` wins; equal timestamps break ties deterministically by lexicographical `device_id`.
  - Between a live revision and a tombstone, the higher timestamp wins (`deleted_at_ms >= updated_at_ms` deletes the entity; `updated_at_ms > deleted_at_ms` keeps the newer edit), with the revocation exception below.
  - **Monotonic host-key revocation invariant:** Because `host_key` records sync and apply by `(host_pattern_kind, host, port, algorithm, fingerprint_sha256)`, a `HostKeyRecord` in `TrustState::Revoked` always overrides `TrustState::Trusted` and competing tombstones for the same identity across devices regardless of per-device UUIDs, `updated_at_ms`, or `device_id`. When applying merged host keys to SQLite, storage reconciles on that 5-tuple and preserves the single-trusted-row uniqueness constraint per `(host_pattern_kind, host, port, algorithm)`. Among competing trusted fingerprints for one target, storage retains the key with the greatest `last_seen_ms`, breaking ties by lexicographically greater `fingerprint_sha256`. Sync reconciliation records a tombstone for each losing trusted revision at its own `last_seen_ms` and the local device ID, while ordinary local deletion and replacement use wall time. This keeps reconciliation independent of arrival order and allows later revisions to clear obsolete conflict tombstones.
  - **Bounded tombstones and stale-device rejoin guard:** Tombstones older than `90` days (`7_776_000_000 ms`) are pruned only after recording the new `tombstone_horizon_ms` in `vault.meta.json`. Each device stores its last successful `last_sync_at_ms` and confirmed horizon in `sync_state` bound to the authenticated `vault_id`. A different vault starts with fresh progress and cannot authorize pruning using the previous vault's horizon. If a returning device connects with `last_sync_at_ms < vault.tombstone_horizon_ms` (an absent last-sync timestamp counts as zero), `SyncEngine` refuses to upload stale local records and requires an explicit rebootstrap from the authoritative remote vault first so offline devices never resurrect pruned deletions. A remote horizon below the locally confirmed horizon for the same vault is rejected before publication. Explicit rebootstrap requires existing authenticated remote metadata.

### Sync backends and transport decoupling

- All sync backends implement the object-safe `domain::traits::SyncBackend` trait under explicit cancellation and single-flight sync locks, carrying `SyncObjectMeta.etag` and `PutPrecondition` (`CreateOnly` or `IfMatch(etag)`) on `put_object`:
  - **WebDAV (`crates/sync/src/backends/webdav.rs`):** Async HTTP over `reqwest` (`MKCOL`, `PROPFIND`, `GET`, `PUT` requiring `If-None-Match: *` for `CreateOnly` and `If-Match` for `IfMatch(etag)`, `DELETE`) with `set_sensitive(true)` auth headers.
  - **S3-compatible (`crates/sync/src/backends/s3.rs`):** Async HTTP over `reqwest` with pure-Rust AWS Signature Version 4 signing (`hmac` + `sha2`), supporting AWS S3, MinIO, Backblaze B2, and other S3-compatible endpoints with custom endpoint URL, region, bucket, optional prefix, path-style toggle, XML object listing (`list-type=2`), `GET`, conditional `PUT` (`If-None-Match: *` for `CreateOnly` and `If-Match` for `IfMatch(etag)`), and `DELETE`.
  - **Optimistic conflict retry:** When WebDAV or S3 returns HTTP `412 Precondition Failed` (mapped to `DomainError::SyncConflict`), `SyncEngine` refetches the changed remote object, re-runs `merge_snapshots`, and retries up to a bounded limit (`3` attempts) before surfacing `DomainError::SyncConflict`.
  - **Git (`crates/sync/src/backends/git.rs`):** Async `tokio::process::Command("git")` operating inside an isolated `<data_dir>/sync-git/` directory with `GIT_TERMINAL_PROMPT=0` and zero C libgit2 dependency. Only encrypted `.enc` files and non-secret `vault.meta.json` are committed; non-fast-forward remote changes trigger a fetch and deterministic E2EE re-merge before pushing (never `git push --force`), and credentials are never passed on command-line arguments or logged. HTTPS authentication accepts a token or `username:password/token` with an origin-scoped header. Each sync attempt starts a fresh batch via `SyncBackend::begin_batch`, and failure or cancellation releases staged batch state via `abort_batch`.
- Periodic background sync defaults to disabled until configured by the user, executes single-flight alongside manual **Sync Now** triggers, and cancels cleanly during application shutdown.
