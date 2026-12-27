# Milestone M2 atomic task ledger

Authoritative companion to [PLAN.md](PLAN.md) ([Tiếng Việt](PLAN.vi.md)). Every task below defines its exact crate scope, non-negotiable invariants, failure traps to avoid, and mandatory acceptance tests. Do not check off a task until every invariant and test listed under it is implemented and passing.

## Global M2 engineering invariants

- Zero `.unwrap()`, `.expect()`, `panic!`, `todo!`, `unimplemented!`, `println!`, or silent `let _ =` error swallowing in production code outside `#[cfg(test)]`.
- Strict downward crate boundaries: `crates/editor` must depend ONLY on `crates/domain` (never `crates/ssh` or GPUI); sibling crates under `crates/` never depend on each other; `apps/desktop` never opens raw TCP sockets or performs blocking disk/SQLite/network/keyring I/O on the GPUI UI thread.
- Propagate explicit `CancellationToken` through every network connect, channel open, SFTP chunk dispatch, port-forward listener/stream, and batch `exec` call; never hold a lock across recursive calls or blocking I/O.
- Keep secrets strictly in `SecretString` / `Zeroizing<...>` and OS keyring; never serialize secrets into SQLite, logs, or snippet templates; keep `assets/locales/en.toml` and `assets/locales/vi.toml` at 100% key and placeholder parity.
- Before committing any checkpoint, pass `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask quality`, and `cargo test --workspace --all-targets`.

---

## Checkpoint 1 — Close M1 and approve M2 contracts

- [x] **1.1 Verify M1 CI, update roadmap/architecture, approve M2 bilingual contracts, and publish M2 `PLAN.md`, `PLAN.vi.md`, and `TASKS.md`**
  - **Scope:** `docs/roadmap.md`, `docs/vi/roadmap.md`, `docs/architecture.md`, `docs/vi/architecture.md`, `docs/contracts/{storage-and-secrets,ssh-transport,terminal-and-editor}-contract.md`, `docs/vi/contracts/{storage-and-secrets,ssh-transport,terminal-and-editor}-contract.md`, `PLAN.md`, `PLAN.vi.md`, `TASKS.md`.
  - **Invariants:** M1 marked Completed only after Windows and Linux CI pass; single-line Markdown prose rule and symmetric EN-VI heading structure verified by `cargo xtask quality`.
  - **Acceptance tests:** `cargo xtask quality` and `cargo test -p xtask` pass with zero warnings.

---

## Checkpoint 2 — `crates/domain` M2 contracts & `crates/storage` schema version 2

- [x] **2.1 Add M2 domain models, validation rules, and typed `DomainError` variants**
  - **Scope:** `crates/domain/src/model/{snippet.rs,port_forward.rs,sftp.rs,ids.rs,mod.rs}`, `crates/domain/src/error.rs`, `crates/domain/src/lib.rs`.
  - **Invariants:**
    - `Snippet` (`SnippetId`, optional `FolderId`, non-empty `name`, `description`, non-empty `command`, `tags: Vec<String>`, UTC timestamps) with `extract_placeholders(&str) -> DomainResult<Vec<String>>` accepting `[A-Za-z0-9_]+` and rejecting unclosed `{{`, empty `{{}}`, or invalid characters inside `{{...}}`.
    - `PortForwardRule` (`PortForwardId`, `ServerId`, non-empty `name`, `ForwardKind::{Local, Remote, DynamicSocks5}`, `bind_host` defaulting to `"127.0.0.1"`, `bind_port: u16` (`1..=65535`), `target_host: Option<String>`, `target_port: Option<u16>`, `auto_start_on_connect: bool`, timestamps) with `validate()` enforcing non-empty `target_host` + `target_port` (`1..=65535`) for `Local`/`Remote`, requiring `None` for both on `DynamicSocks5`, and helper `is_non_loopback_bind(&self) -> bool` returning `true` for anything other than `127.0.0.1`, `::1`, or `localhost`.
    - SFTP types (`RemotePath`, `RemoteEntry`, `RemoteEntryKind::{File, Directory, Symlink { target }, Other}`, `RemoteFileMetadata { size, mtime_secs, posix_mode, is_symlink }`, `TransferId`, `TransferDirection`, `TransferProgress`, `TransferSummary { files_completed, bytes_transferred, symlinks_skipped }`, `BatchExecutionStatus`).
    - Typed `DomainError` variants: `PathTraversalRejected`, `SftpProtocol`, `RemoteFileTooLarge { size_bytes, limit_bytes }`, `BinaryFileUnsupported`, `RemoteConflict { expected_sha256, actual_sha256 }`, `AtomicWriteUnavailable { reason }`, `PortForwardBindFailed`, `Socks5Protocol`, `SnippetPlaceholderMissing`.
  - **Acceptance tests:** Unit tests in `crates/domain` covering valid/invalid `Snippet` placeholders (duplicate vars, malformed `{{`, nested `{{{a}}}`, empty `{{}}`), `PortForwardRule::validate()` across all three `ForwardKind` variants, `is_non_loopback_bind()` (`127.0.0.1`, `::1`, `localhost`, `0.0.0.0`, `::`, `192.168.1.10`), and `RemotePath` normalization edge cases.

- [x] **2.2 Add M2 cross-crate traits (`RemoteFileStore`, `SnippetRepository`, `PortForwardRepository`)**
  - **Scope:** `crates/domain/src/traits/{sftp.rs,repositories.rs,mod.rs}`.
  - **Invariants:**
    - `RemoteFileStore` exposes async methods returning `BoxFuture<'a, DomainResult<...>>` (`list_dir`, `lstat`, `stat`, `read_file_bytes`, `write_file_atomic`, `write_file_in_place`, `download_file`, `upload_file`, `mkdir`, `rename`, `remove_file`, `remove_dir_recursive`) accepting explicit cancellation handles where long-running, keeping `crates/domain` free of `tokio` and `russh` dependencies.
    - `SnippetRepository` (`list`, `get`, `save`, `delete`) and `PortForwardRepository` (`list`, `list_by_server`, `get`, `save`, `delete`).
  - **Acceptance tests:** Compile-time object-safety test (`Arc<dyn RemoteFileStore>`, `Arc<dyn SnippetRepository>`, `Arc<dyn PortForwardRepository>`) and `cargo xtask quality` boundary check confirming `crates/domain` adds zero runtime I/O dependencies.

- [x] **2.3 Implement SQLite migration `PRAGMA user_version = 2` and M2 repositories**
  - **Scope:** `crates/storage/src/db/migrations.rs`, `crates/storage/src/repositories/mod.rs`, `crates/storage/src/lib.rs`.
  - **Invariants:**
    - Forward-only transactional migration (`BEGIN IMMEDIATE`) upgrading schema version 1 -> 2, creating `snippets`, `port_forwards`, `idx_snippets_folder_id`, and `idx_port_forwards_server_id` matching [storage-and-secrets-contract.md](docs/contracts/storage-and-secrets-contract.md) verbatim without altering existing schema version 1 rows.
    - `SqliteSnippetRepository` strictly validates `Snippet::validate()` on save/load and deserializes `tags_json` as typed `Vec<String>` (rejecting non-array or malformed JSON).
    - `SqlitePortForwardRepository` strictly validates `PortForwardRule::validate()` on save/load and relies on `ON DELETE CASCADE` when a parent server is removed.
  - **Acceptance tests:** Deterministic tests in `crates/storage` verifying: (a) creating a schema version 1 DB populated with folders/servers/host_keys and upgrading cleanly to version 2 with all prior rows intact, (b) `snippets` CRUD + folder `ON DELETE SET NULL` + corrupt `tags_json` rejection, (c) `port_forwards` CRUD across `local`/`remote`/`dynamic_socks5` + `list_by_server` + server deletion cascading rule deletion, and (d) fresh DB boot jumping straight to `user_version = 2`.

- [x] **2.4 Clean up minor M1 storage/SSH polish items before building M2 features**
  - **Scope:** `crates/storage/src/repositories/known_hosts.rs`, `crates/storage/src/db/migrations.rs`, `crates/storage/src/keyring/mod.rs`, `crates/ssh/src/pool/mod.rs`, `crates/ssh/src/transport/cloudflare_ws.rs`, `crates/ssh/src/auth/cloudflare_sso.rs`.
  - **Invariants:**
    - Move `std::fs::read_to_string` in `import_known_hosts_file` inside `tokio::task::spawn_blocking`.
    - In `pool::store_cached_cf_jwt`, check whether the server exists in `ServerRepository` before writing a brand-new keyring entry so ephemeral servers do not orphan keyring keys; in `evict_cached_cf_jwt`, delete any persisted `jwt_ref` found in the DB even when `existing_jwt_ref` was `None`.
    - Wrap sensitive WS header values (`cloudflare_ws.rs`) and pre-verification `app_token` (`cloudflare_sso.rs`) in `Zeroizing<String>` so no unzeroized copies drop on error paths. Remove the function-level `#[allow(deprecated)]` in `cloudflare_ws.rs`. The locked `rustls` 0.23.49 deprecates `ring::default_provider`. Retain the selected portable `ring` provider with a call-site `#[expect(deprecated)]` and an explicit reason.
    - Extend keyring chunking unit tests to assert shrinking multi-chunk -> short secret removes old chunks, growing short -> multi-chunk succeeds, manifest-write failure cleans up uncommitted chunks, and `> 64` chunks returns `DomainError::Validation`.
  - **Acceptance tests:** All existing 53 tests plus new keyring shrink/grow/limit and ephemeral JWT non-orphan tests pass cleanly.

---

## Checkpoint 3 — `crates/ssh/src/sftp`: Pipelined SFTP engine & path traversal guards

- [x] **3.1 Add `russh-sftp` dependency and build `path_guard.rs` security validator**
  - **Scope:** `Cargo.toml`, `crates/ssh/Cargo.toml`, `crates/ssh/src/sftp/{mod.rs,path_guard.rs}`.
  - **Invariants:**
    - Reject empty names, `.`, `..`, embedded `/` or `\`, NUL bytes, Windows reserved device names case-insensitively (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, including stem before `.` like `CON.txt` and trailing spaces or dots).
    - Verify resolved local destination path stays strictly inside the canonical destination root (`CVE-2019-6111`), handling both existing and not-yet-created subdirectories safely without following local symlinks outside the root.
  - **Acceptance tests:** Exhaustive pure unit tests covering `../etc/passwd`, `..\\evil`, `a/b`, `a\\b`, `.`, `..`, `\0`, `CON`, `con.txt`, `LPT1`, `foo. `, `foo.`, symlink escaping root, and valid Unicode/Vietnamese filenames.

- [x] **3.2 Implement `SftpFileStore` core operations & atomic sibling temp-file save-back**
  - **Scope:** `crates/ssh/src/sftp/{mod.rs,atomic.rs}`.
  - **Invariants:**
    - Opens SFTP subsystem strictly via `PooledSession::open_subsystem("sftp")` and initializes `russh_sftp::client::SftpSession` on the borrowed channel without closing the pooled SSH transport on drop.
    - Implements `list_dir` (populating `RemoteEntryKind::Symlink { target }` via `lstat`/`readlink` where applicable), `lstat`, `stat`, `read_file_bytes` (with optional max-byte guard), `mkdir`, `rename`, `remove_file`.
    - `write_file_atomic`: creates sibling `.torii-tmp-<uuid>` in the target's parent directory, streams full contents under `CancellationToken`, preserves original POSIX mode via `setstat` when provided, commits via `posix-rename@openssh.com` for existing destinations (using standard SFTP rename only when creating a new non-existent destination; if the destination already exists and the server lacks `posix-rename@openssh.com`, cleans up the temporary file and returns `DomainError::AtomicWriteUnavailable` so the UI can prompt explicit confirmation before in-place fallback), and removes the temporary file on any error or cancellation. Maps parent-directory write denial cleanly to `DomainError::AtomicWriteUnavailable`.
    - `write_file_in_place`: truncates and writes target directly only when explicitly invoked by caller.
  - **Acceptance tests:** Loopback `russh::server` + `russh_sftp::server` tests verifying `list_dir`, `lstat` vs `stat` on symlinks, `write_file_atomic` mode preservation and atomic replacement, cleanup of `.torii-tmp-*` on injected write error/cancel, read-only parent directory returning `AtomicWriteUnavailable`, and explicit `write_file_in_place` succeeding on a writable file inside a read-only parent directory.

- [x] **3.3 Implement pipelined chunk transfers (`64 KiB` / `32` in-flight), depth-bounded recursive ops, and transfer queue**
  - **Scope:** `crates/ssh/src/sftp/{pipeline.rs,recursive.rs,queue.rs}`.
  - **Invariants:**
    - Chunk size `65_536` bytes (`64 KiB`), max `32` concurrent in-flight chunk requests per transfer, emitting monotonic `TransferProgress` updates and honoring `CancellationToken` between every chunk dispatch.
    - Download writes to a local temporary file inside the destination directory and renames on completion, deleting the temp file on error or cancel so no corrupt partial files remain.
    - Recursive download, upload, and delete enforce `max_depth = 64` and inspect every entry via `lstat`: download/upload skip symlinks and increment `TransferSummary.symlinks_skipped`; recursive delete unlinks symlink entries directly without descending and deletes directories bottom-up.
    - `TransferQueue` bounds concurrent active file transfers to `3`, supports per-transfer cancel and pause/resume (between chunks), and never drops progress events or leaks zombie tasks on cancellation.
  - **Acceptance tests:** `crates/ssh/tests/loopback_sftp.rs` verifying: (a) multi-MiB (>= 4 MiB) pipelined upload and download byte-for-byte SHA-256 parity, (b) mid-transfer cancellation removing partial temp files, (c) malicious server returning `../escape`, `..\\escape`, and `CON` entries rejected with `PathTraversalRejected` and zero files written outside root, (d) directory nesting depth `65` rejected cleanly, (e) recursive download/upload skipping symlinks with accurate `symlinks_skipped` count, (f) recursive delete unlinking only the symlink without touching target files outside the directory, and (g) transfer queue enforcing max `3` concurrent active transfers.

---

## Checkpoint 4 — `crates/editor`: Headless document core & verified SFTP save-back

- [x] **4.1 Build document buffer guards, line-ending preservation, language classifier, and search model**
  - **Scope:** `crates/editor/Cargo.toml`, `crates/editor/src/{lib.rs,buffer/mod.rs,highlight/mod.rs,search/mod.rs}`.
  - **Invariants:**
    - `crates/editor` depends ONLY on `domain` plus lightweight pure crates (`sha2`, `uuid`, `tokio` sync if needed) — zero `gpui`, zero `ssh`, zero `russh`.
    - Soft open threshold `2 MiB` (`DEFAULT_MAX_OPEN_BYTES = 2 * 1024 * 1024`) returning `DomainError::RemoteFileTooLarge { size_bytes, limit_bytes }` unless caller passes explicit override.
    - Binary/NUL scanner rejects NUL bytes (`0x00`) or invalid UTF-8 with `DomainError::BinaryFileUnsupported`.
    - `LineEnding::{Lf, Crlf}` detects dominant/original line ending on open, normalizes to `\n` for editing widgets, and restores original `Crlf` or `Lf` bytes deterministically on save; tracks `dirty` state and save generation.
    - Language classifier maps file extensions, special basenames (`Dockerfile`, `Makefile`, `nginx.conf`, `*.service`/`*.timer` systemd units -> `ini`), and shebangs (`#!/usr/bin/env bash`, `#!/bin/sh`, `#!/usr/bin/env python3`) to `gpui-kit` highlighter language identifiers.
    - Pure search/replace model supports case-sensitive/insensitive literal search, whole-word matching, forward/backward navigation, and safe Unicode offsets.
  - **Acceptance tests:** Deterministic unit tests in `crates/editor` for binary NUL rejection, invalid UTF-8 rejection, `> 2 MiB` threshold vs explicit override, `Lf` and `Crlf` round-trip preservation, extension + basename + shebang language detection, and Unicode find/replace edge cases.

- [x] **4.2 Build `RemoteDocumentSession` conflict detection and verified SFTP save-back state machine**
  - **Scope:** `crates/editor/src/sync_back/mod.rs`.
  - **Invariants:**
    - `open(store, path, max_bytes)` calls `lstat` for `is_symlink` detection, checks target size via `stat` before reading full bytes, and also enforces `max_bytes` while reading in `read_file_bytes` so a symlink to an oversized file cannot bypass the limit without an explicit override; computes SHA-256 digest and stores baseline `(mtime_secs, size, sha256, posix_mode, is_symlink)`.
    - `save(store, text, conflict_policy, write_mode)`:
      1. Re-runs `lstat`; if `mtime_secs` or `size` changed — OR if `mtime_secs` falls within 1-second timestamp granularity of the open baseline — re-reads and compares remote SHA-256. On hash mismatch, returns `DomainError::RemoteConflict { expected_sha256, actual_sha256 }` unless `conflict_policy == ConflictPolicy::ForceOverwrite`.
      2. If `is_symlink` and `write_mode == WriteMode::AtomicDefault`, returns `DomainError::AtomicWriteUnavailable` without writing so the UI prompts explicit confirmation before `WriteMode::InPlaceConfirmed`.
      3. Calls `store.write_file_atomic(...)` for `AtomicDefault` and `store.write_file_in_place(...)` only for `InPlaceConfirmed`; propagates `AtomicWriteUnavailable` on read-only parent directory cleanly.
      4. Refreshes `(mtime_secs, size, sha256)` baseline from remote after verified save and clears `dirty`.
    - Supports `reload(store)` and `save_as(store, new_path, text)` cleanly.
  - **Acceptance tests:** Deterministic tests using an in-memory fake `RemoteFileStore` covering: clean save updating baseline, concurrent remote modification (both different `mtime` and same-second `mtime` with different content) triggering `RemoteConflict`, `ForceOverwrite`, `reload`, `save_as`, symlink returning `AtomicWriteUnavailable` until `InPlaceConfirmed`, and read-only parent directory returning `AtomicWriteUnavailable` until `InPlaceConfirmed`.

---

## Checkpoint 5 — `crates/ssh/src/forward`: Local (`-L`), Remote (`-R`), and SOCKS5 (`-D`) forwarding

- [x] **5.1 Add inbound `forwarded-tcpip` dispatcher to `SshClientHandler` and `tcpip_forward` helpers to `PooledSession`**
  - **Scope:** `crates/ssh/src/transport/mod.rs`, `crates/ssh/src/pool/mod.rs`.
  - **Invariants:**
    - Keep all unsolicited server-initiated channels rejected (`ChannelOpenFailure::AdministrativelyProhibited`) by default; `server_channel_open_forwarded_tcpip` accepts ONLY channels whose `(connected_address, connected_port)` matches an actively registered `-R` route (or port `0` bound port resolved from server reply), rejecting unknown routes immediately.
    - `PooledSession` exposes `tcpip_forward(address, port, cancel)` (returning the actual server-assigned port when `port == 0`) and `cancel_tcpip_forward(address, port, cancel)`, respecting `self.entry.cancel` and timeout budgets.
    - Expose session disconnect notification (`SessionLifecycle::cancelled()` / `wait_disconnected()`) cleanly for `ForwardManager`.
  - **Acceptance tests:** Loopback test confirming unregistered `forwarded-tcpip` channels are still rejected with `AdministrativelyProhibited`, while registered routes receive inbound channels cleanly.

- [x] **5.2 Implement `-L` local forward, `-R` remote forward, and RFC 1928 `-D` SOCKS5 server**
  - **Scope:** `crates/ssh/src/forward/{mod.rs,local.rs,remote.rs,socks5.rs}`.
  - **Invariants:**
    - `-L`: binds `TcpListener` on `(bind_host, bind_port)`, maps bind failure (`AddrInUse`/`PermissionDenied`) to `DomainError::PortForwardBindFailed`, spawns per-connection `direct-tcpip` + `tokio::io::copy_bidirectional`, tracks live `active_connections` via RAII guard, and shuts down all active streams on `CancellationToken`.
    - `-R`: registers route on `PooledSession`, calls `tcpip_forward`, forwards each incoming `forwarded-tcpip` channel to local `TcpStream::connect((target_host, target_port))` under `CancellationToken`, unregisters route and calls `cancel_tcpip_forward` on stop/cancel.
    - `-D`: implements pure-Rust RFC 1928 SOCKS5 greeting (`VER=0x05`, method `0x00 NO AUTH`, rejecting unsupported versions or missing `0x00` with `0xFF`) and `CONNECT` (`CMD=0x01`, rejecting `BIND`/`UDP ASSOCIATE` with reply `0x07`), parsing `ATYP=0x01` (IPv4), `ATYP=0x03` (DOMAINNAME passed verbatim to `direct-tcpip` for remote DNS resolution), and `ATYP=0x04` (IPv6), with strict read timeouts on handshake bytes so idle clients cannot stall tasks.
  - **Acceptance tests:** `crates/ssh/tests/loopback_forward.rs` testing `-L` TCP echo round-trip, `-R` reverse connection round-trip + `cancel_tcpip_forward` cleanup, `-D` SOCKS5 `CONNECT` for IPv4, IPv6, and `DOMAINNAME` remote DNS, rejection of SOCKS4 / unsupported auth / unsupported commands, and `PortForwardBindFailed` on occupied local port.

- [x] **5.3 Implement `ForwardManager` lifecycle, disconnect teardown, and `auto_start_on_connect`**
  - **Scope:** `crates/ssh/src/forward/manager.rs`, `crates/ssh/src/lib.rs`.
  - **Invariants:**
    - Tracks every rule's live `ForwardRuntimeState` (`Stopped`, `Starting`, `Active { active_connections }`, `Disconnected { reason }`).
    - Subscribes to the borrowed `PooledSession` disconnect signal: when the SSH transport drops, immediately cancels the rule's listener and all active proxied streams and transitions state to `Disconnected { reason }` without waiting for new client sockets.
    - Provides `start_auto_forwards_for_server(server_id)` triggered on explicit server connect/reconnect for rules with `auto_start_on_connect == true`, reporting per-rule failures explicitly without aborting sibling rules.
    - `shutdown()` cleanly tears down every active forward on app exit.
  - **Acceptance tests:** Loopback tests verifying: server-initiated SSH disconnect immediately closes `-L`/`-D` listeners and sets `Disconnected { reason }`, re-starting after reconnect works, and `auto_start_on_connect` starts only flagged rules while surfacing individual bind errors.

---

## Checkpoint 6 — `crates/ssh/src/snippet`: Concurrent batch snippet runner

- [x] **6.1 Implement single-pass `{{var}}` template renderer and `BatchSnippetRunner`**
  - **Scope:** `crates/ssh/src/snippet/mod.rs`, `crates/ssh/src/lib.rs`.
  - **Invariants:**
    - `render_template(command, &HashMap<String, String>) -> DomainResult<String>` validates every placeholder is present (returning `DomainError::SnippetPlaceholderMissing` otherwise) and performs single-pass substitution so a variable value containing `{{other}}` is NEVER re-expanded.
    - `BatchSnippetRunner` uses `tokio::sync::Semaphore` (`default_concurrency = 8`), acquires pooled sessions via `SessionPool::acquire`, runs `PooledSession::open_exec` with per-server timeout (`default = 60s`), captures stdout and stderr into bounded `1 MiB` (`1_048_576` bytes) buffers setting `truncated = true` when exceeded without aborting the command, emits streaming `BatchSnippetEvent` updates per server, and honors both per-server `CancellationToken` and batch-wide `CancellationToken`.
  - **Acceptance tests:** Unit + loopback `russh::server` tests covering: single-pass substitution with literal `{{other}}` in values, missing variable error, concurrency semaphore enforcing max concurrency `<= 2` on 6 servers, `> 1 MiB` output setting `truncated = true` with bounded memory, per-server timeout, cancelling 1 server without cancelling siblings, cancelling entire batch, and accurate non-zero exit codes + stderr capture.

---

## Checkpoint 7 — `apps/desktop` M2 views, localization & Docker lab extensions

- [x] **7.1 Enable `gpui-kit` syntax-highlighting features and update bilingual `en.toml` / `vi.toml` catalogs**
  - **Scope:** `Cargo.toml`, `apps/desktop/Cargo.toml`, `assets/locales/en.toml`, `assets/locales/vi.toml`, `apps/desktop/src/app/i18n.rs`.
  - **Invariants:**
    - Enable practical server-admin `gpui-kit` features (`tree-sitter` — which already bundles JSON highlighting via `gpui-component`'s `tree-sitter-json` — along with `tree-sitter-bash`, `tree-sitter-yaml`, `tree-sitter-toml`, `tree-sitter-rust`, `tree-sitter-python`, `tree-sitter-javascript`, `tree-sitter-typescript`, `tree-sitter-sql`, `tree-sitter-markdown`, `tree-sitter-html`, `tree-sitter-css`, `tree-sitter-go`, `tree-sitter-diff`, `tree-sitter-make`, plus `syntect` if needed for `nginx`/`ini`/`dockerfile`) while keeping Windows and Linux build times reasonable and verifying CI compiles cleanly.
    - Add complete, natural English and Vietnamese translations for split panes, SFTP browser, transfer queue, symlink badges, built-in editor, conflict/size/in-place modals, port forwards (including `0.0.0.0`/`::` security warning), and snippets (placeholder prompt + preview + batch output cards).
  - **Acceptance tests:** `en_and_vi_catalogs_have_full_key_and_placeholder_parity` passes with zero missing keys or mismatched placeholders.

- [x] **7.2 Upgrade `views/workspace/` to horizontal/vertical split panes and collapsible Transfer Queue drawer**
  - **Scope:** `apps/desktop/src/views/workspace/mod.rs`, `apps/desktop/src/app/{state.rs,mod.rs}`, `apps/desktop/src/components/`.
  - **Invariants:**
    - Use `gpui-kit`'s `resizable` (`h_resizable`/`v_resizable`) or `dock` components so each server workspace supports splitting horizontally/vertically, closing a split pane without tearing down sibling panes or the shared SSH session, and switching pane tools between **Terminal / SFTP / Editor** (keeping clearly disabled/placeholder slots for M3 Monitor and M4 Remote Desktop).
    - Collapsible bottom Transfer Queue drawer displays active/completed/failed/cancelled SFTP transfers with progress bars, byte rates, `symlinks_skipped` counts, and per-transfer Cancel buttons.
  - **Acceptance tests:** Unit tests on workspace split-pane tree state reducer (split horizontal, split vertical, switch active tool, close pane preserving sibling focus and SSH session).

- [x] **7.3 Build SFTP browser view (`views/file_transfer/`) and built-in code editor view (`views/editor/`)**
  - **Scope:** `apps/desktop/src/views/file_transfer/mod.rs`, `apps/desktop/src/views/editor/mod.rs`, `apps/desktop/src/app/mod.rs`.
  - **Invariants:**
    - SFTP view: breadcrumb + editable path bar, sortable table (name, size, permissions, mtime, symlink badge with target), actions for upload, download, new folder, rename, delete (with confirmation), drag-and-drop upload, and double-click on a file to open it in an adjacent Editor pane (or prompt download when `RemoteFileTooLarge` / `BinaryFileUnsupported`).
    - Editor view: wraps `gpui-kit`'s `InputState::code_editor` + `highlighter` backed by `crates/editor::RemoteDocumentSession`; shows open file tabs with dirty dot, language + `LF`/`CRLF` status bar, find/replace bar, `Ctrl+S` verified save-back, Conflict modal (`Overwrite remote`, `Reload remote`, `Save as new path`), and explicit confirmation modal before `write_file_in_place` when `AtomicWriteUnavailable` fires.
    - All SFTP I/O runs asynchronously on the Tokio runtime; zero blocking calls on the GPUI UI thread; all errors surface as clear localized toasts/banners without silent drops.
  - **Acceptance tests:** Desktop state tests covering dirty-state/conflict modal transitions, > 2 MiB prompt state, and clean UI compilation on Windows and Linux.

- [x] **7.4 Build Port Forwards view (`views/port_forward/`) and Snippets view (`views/snippets/`)**
  - **Scope:** `apps/desktop/src/views/port_forward/mod.rs`, `apps/desktop/src/views/snippets/mod.rs`, `apps/desktop/src/components/sidebar.rs`, `apps/desktop/src/app/{state.rs,mod.rs}`.
  - **Invariants:**
    - Sidebar adds navigation entries (using `gpui-kit` icons) for **Port Forwards** and **Snippets**.
    - Port Forwards view: CRUD rules grouped by server, default `bind_host = "127.0.0.1"`, explicit warning confirmation dialog + warning badge whenever saving or starting a non-loopback bind (`0.0.0.0`/`::`), Start/Stop/Restart controls, live `active_connections` & `Disconnected { reason }` display, and `auto_start_on_connect` toggle wired to server connect events.
    - Snippets view: CRUD snippets + folder grouping, `{{var}}` variable prompt modal with full rendered command preview before execution, multi-server target picker, live streaming per-server result cards (exit code, stdout/stderr, `truncated` badge, per-server cancel + batch cancel), and "Send to active terminal" routing through M1 `paste_protection` whenever the rendered command contains `\n` or `\r` (or control chars).
    - Remember to call `ForwardManager::shutdown()` alongside `SessionPool::shutdown()` on app exit.
  - **Acceptance tests:** Desktop state tests verifying non-loopback warning gate, snippet placeholder modal flow, and `paste_protection` invocation on multi-line "Send to active terminal".

- [x] **7.5 Address small M1 desktop polish notes while touching `apps/desktop`**
  - **Scope:** `crates/terminal/src/emulator/mod.rs`, `apps/desktop/src/views/terminal/mod.rs`, `apps/desktop/src/app/mod.rs`.
  - **Invariants:**
    - Expose lightweight `TerminalEngine::display_offset(&self) -> usize` and call it from `TerminalView::render` instead of cloning a full `TerminalFrameSnapshot` twice per frame.
    - In `handle_save_server`, inherit old `passphrase_ref` only when `new_secret.is_none()` so replacing an encrypted key with an unencrypted key does not keep a stale passphrase.
    - Clear non-secret `identity_form` inputs (`name`, `username`) after successful identity save; add Folder Rename inline action in `views/servers/`.
  - **Acceptance tests:** `TerminalEngine::display_offset` unit test and full workspace `cargo test --workspace --all-targets`.

- [ ] **7.6 Extend Docker OpenSSH lab for M2 live interoperability**
  - **Scope:** `tests/docker/sshd/Dockerfile`, `tests/integration/ssh_docker_lab.rs`.
  - **Invariants:**
    - Enable `AllowTcpForwarding yes` and `Subsystem sftp internal-sftp` in `/etc/ssh/sshd_config.d/lab.conf` while keeping ports bound strictly to `127.0.0.1`.
    - Add `#[ignore]` opt-in tests (`TORII_DOCKER_SSH=1`) exercising real OpenSSH SFTP upload/download + atomic `posix-rename@openssh.com`, real `-L`/`-R`/`-D` forwarding, and batch `exec` snippet execution with bounded timeouts.
  - **Acceptance tests:** `cargo test --workspace --all-targets` compiles the Docker integration suite cleanly with zero warnings, and opt-in `TORII_DOCKER_SSH=1 cargo test -p ssh --test ssh_docker_lab -- --ignored` passes when Docker is available.
