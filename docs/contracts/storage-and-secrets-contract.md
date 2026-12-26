# Storage, secrets, and sync contract

**English** · [Tiếng Việt](../vi/contracts/storage-and-secrets-contract.md)

Status: Approved for M1 (snippet and port-forward tables remain Draft until M2; backup archive format and E2EE sync details remain Draft until M4).

## 1. Scope

This contract covers local persistence (SQLite), OS credential storage, configuration backups, and optional end-to-end encrypted (E2EE) sync across Windows, Linux, and macOS.

## 2. Core invariants

- Structured metadata (servers, folders, identities without secret payloads, snippets, port-forwarding rules, host keys, and application/terminal settings) lives in a single versioned SQLite database migrated forward deterministically via `PRAGMA user_version`.
- Passwords, private keys, passphrases, and service-token secrets live only in the OS credential store (Windows Credential Manager, Linux Secret Service, macOS Keychain); Torii never writes them in plaintext to SQLite, logs, or crash diagnostics.
- In-memory secret values are wrapped in a `SecretString` type that zeroizes on drop, emits `[REDACTED]` in `Debug` and `Display`, and does not implement `serde::Serialize`.
- When database corruption is detected, storage must move the damaged file aside for recovery and never silently discard user data.
- When sync is enabled, deletions keep bounded tombstones so offline devices merge without resurrecting deleted entries.
- E2EE sync encrypts record payloads and secrets on the client before uploading to user-chosen backends (WebDAV, S3-compatible storage, or Git), avoiding lock-in to a single cloud vendor.

## 3. SQLite schema and lifecycle for M1

### Database settings and recovery

`crates/storage` embeds SQLite through `rusqlite` with the `bundled` feature so Windows and Linux builds do not depend on a system SQLite library. All SQLite queries run on a dedicated background worker thread behind an async handle so the GPUI UI thread never performs blocking disk I/O.

- Every opened connection runs `PRAGMA journal_mode = WAL;`, `PRAGMA foreign_keys = ON;`, and `PRAGMA busy_timeout = 5000;`.
- Schema upgrades run forward inside a transaction keyed by `PRAGMA user_version`.
- On startup, storage runs `PRAGMA quick_check;`. If SQLite fails to open the file or reports corruption, storage moves each damaged artifact to a distinct quarantine path (`torii.db.corrupt.<utc_timestamp>` for the main database, `torii.db.corrupt.<utc_timestamp>-wal` for the WAL sidecar, and `torii.db.corrupt.<utc_timestamp>-shm` for the SHM sidecar), creates a fresh database, and returns a recovery notice for the UI.

### Schema version 1 tables

Schema version 1 covers M1 entities (`folders`, `identities`, `servers`, `host_keys`, and `app_settings`); tables for `snippets` and `port_forwards` are deferred to the M2 migration (schema version 2). All primary keys are canonical lowercase UUID strings stored as `TEXT`, and all timestamps are UTC Unix epoch milliseconds stored as `INTEGER`.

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
- In `host_keys`, `host_pattern_kind = 'exact'` stores a normalized cleartext `host` and `port`, whereas `host_pattern_kind = 'hashed_hmac_sha1'` stores the verbatim OpenSSH `|1|<base64_salt>|<base64_hmac_sha1>` token in `host` with `port = 0` (since OpenSSH encodes non-default ports inside the hashed target string `[host]:port`). When `ReplaceStored` replaces a trusted key for `(host, port, algorithm)`, storage removes every existing `trusted` row matching that target (both `exact` rows and any matching `hashed_hmac_sha1` rows) in the same transaction before inserting the new `exact` `trusted` row.
- One-way `~/.ssh/known_hosts` import parses supported cleartext entries (`hostname`, `[hostname]:port`, comma-separated hosts without wildcards or negations) and OpenSSH HMAC-SHA1 hashed entries (`|1|<salt>|<hash>`), computes SHA-256 fingerprints, and preserves `@revoked` markers for both supported forms with monotonic revocation: a `revoked` row (already stored or seen earlier in the file) is never downgraded to `trusted`, and a `@revoked` line upgrades any matching `trusted` row to `revoked`. If any `@revoked` entry uses an unsupported host pattern (including wildcard `*` or `?`, negated `!`, unrecognized hash formats, or malformed syntax), the importer fails closed by rolling back the transaction and returning an error instead of dropping the revocation. Comments are skipped, non-revoked unsupported entries (such as `@cert-authority`, wildcard, or negated patterns) are counted in the import summary, and Torii never modifies `~/.ssh/known_hosts`.

## 4. Credential storage and fallback policy for M1

- `OsKeyringSecretStore` uses the `keyring` crate (`windows-native` on Windows, Linux Secret Service via pure-Rust `zbus` where supported, and `apple-native` on macOS) under the service namespace `torii` with entry keys formatted as `<secret_kind>:<uuid>`.
- M1 secret kinds are `password`, `private_key_pem`, `key_passphrase`, `cloudflare_service_token_secret`, and `cloudflare_jwt`.
- On headless or minimal Linux environments without a running Secret Service daemon (such as GNOME Keyring or KWallet), persistent secret writes fail with `DomainError::KeyringUnavailable`. Storage never silently writes plaintext fallbacks to disk; callers may instead keep credentials in `SessionSecretCache` (memory only, zeroized on drop) for the current process or use the system SSH agent.

## 5. Open design items for M2 and M4

- SQLite schema version 2 tables and indexes for `snippets` and `port_forwards` (M2).
- Encrypted backup archive format and optional master-password local vault fallback for headless Linux (M4).
- Conflict-resolution policy, tombstone retention window, and client-side encryption envelope for concurrent multi-device E2EE sync (M4).
