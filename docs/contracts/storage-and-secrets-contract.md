# Storage, secrets, and sync contract

**English** · [Tiếng Việt](../vi/contracts/storage-and-secrets-contract.md)

Status: Draft (detailed SQLite schemas and migration rules will be finalized before M1 implementation; sync formats before M4).

## 1. Scope

This contract covers local persistence (SQLite), OS credential storage, configuration backups, and optional end-to-end encrypted (E2EE) sync across Windows, Linux, and macOS.

## 2. Core invariants

- Structured metadata (servers, folders, identities without secret payloads, snippets, port-forwarding rules, host keys, and application/terminal settings) lives in a single versioned SQLite database migrated forward deterministically via `PRAGMA user_version`.
- Passwords, private keys, passphrases, and service-token secrets live only in the OS credential store (Windows Credential Manager, Linux Secret Service, macOS Keychain); Torii never writes them in plaintext to SQLite, logs, or crash diagnostics.
- When database corruption is detected, storage must move the damaged file aside for recovery and never silently discard user data.
- When sync is enabled, deletions keep bounded tombstones so offline devices merge without resurrecting deleted entries.
- E2EE sync encrypts record payloads and secrets on the client before uploading to user-chosen backends (WebDAV, S3-compatible storage, or Git), avoiding lock-in to a single cloud vendor.

## 3. Open design items

- Exact SQLite table schemas, primary key types (`UUID`), and indexing strategy.
- Keyring backend fallback behavior on headless Linux environments without a running Secret Service daemon.
- Backup archive encryption format and conflict-resolution policy for concurrent multi-device edits.
