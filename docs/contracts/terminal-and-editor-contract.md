# Terminal and built-in editor contract

**English** · [Tiếng Việt](../vi/contracts/terminal-and-editor-contract.md)

Status: Approved for M1 and M2 (local PTY details remain Draft until M3).

## 1. Scope

This contract covers GPU-rendered terminal sessions (SSH and local PTY) and the lightweight built-in code editor for quick SFTP edits and save-back.

## 2. Core invariants

- Terminal emulation runs natively on GPUI without a WebView or JavaScript bridge, and separates byte-stream transport (SSH channel or local PTY) from terminal grid state.
- Local shell sessions put Windows ConPTY and Unix PTY behind one cross-platform interface with explicit resize, EOF, and child-process cleanup semantics.
- Terminal output backpressure caps memory growth under heavy output without blocking keyboard input or UI rendering.
- When enabled, paste protection prompts before sending multi-line clipboard text, and OSC 52 clipboard read/write access follows explicit user settings.
- The built-in code editor opens remote SFTP files on demand with syntax highlighting, line numbers, search/replace, dirty-state tracking, and atomic or verified save-back to the remote server, without loading a full IDE runtime.

## 3. Terminal engine specification for M1

### Engine boundary, backpressure, and input

`crates/terminal` wraps `alacritty_terminal` as a headless VT/ANSI grid engine with no GPUI dependency so terminal state transitions, search, and policies remain testable in isolation.

- `TerminalEngine` exposes `feed_bytes`, `resize`, `search`, `encode_key`, and `snapshot`, emitting immutable `TerminalFrameSnapshot` frames (visible rows of styled cell runs with 24-bit RGB colors, bold/italic/underline/inverse attributes, cursor position and shape, selection range, and scrollback offset) for `apps/desktop` to paint on the GPU.
- Output from an SSH shell channel flows through a bounded `tokio::sync::mpsc` channel (default capacity 256 chunks) with coalesced render notifications so high-volume output bounds memory usage and never starves keyboard input.
- Default scrollback retention is 10,000 lines (configurable in `TerminalSettings`), supporting forward and backward text search across scrollback and viewport rows.
- The GPUI terminal view in `apps/desktop` implements GPUI `InputHandler` IME composition so Vietnamese (Telex/VNI) and multibyte UTF-8 text commit accurately on Windows and Linux.

### Themes, paste protection, and OSC 52

- Bundled terminal color schemes live as TOML files in `assets/themes/`, specifying the 16 ANSI colors along with default foreground, background, cursor, and selection colors.
- When `paste_protection` is enabled, pasting clipboard content containing `\n` or `\r` invokes a confirmation prompt showing the line count and a text preview before forwarding bytes to the remote shell.
- `Osc52Policy` supports `disabled` (default), `write_only` (allows remote writes to the local clipboard up to a 1 MiB decoded cap), and `read_write` (explicit user opt-in for remote clipboard reads).

## 4. Built-in code editor specification for M2

### Headless document core and desktop widget boundary

`crates/editor` owns UI-independent document buffers, open guards, language/shebang classification, search models, and verified SFTP save-back coordinated strictly through `domain::traits::RemoteFileStore` without depending on `crates/ssh` or GPUI. `apps/desktop` hosts the interactive code editor view using `gpui-kit`'s native `InputState::code_editor` and `highlighter` components (line numbers, code folding, syntax highlighting, and find/replace).

- Opening remote files enforces a default soft size limit of `2 MiB` (returning `DomainError::RemoteFileTooLarge` so the UI offers downloading instead or an explicit override) and rejects binary files containing NUL bytes or invalid UTF-8 with `DomainError::BinaryFileUnsupported`.
- `LineEnding` detection (`Lf` or `Crlf`) preserves the file's original newline convention when writing modified text back to the remote host.
- Language classification maps common extensions, filenames (`Dockerfile`, `Makefile`), and shebangs (`#!/usr/bin/env bash`, `#!/usr/bin/env python3`) to `gpui-kit`'s highlighter identifiers.

### Conflict detection and verified SFTP save-back

- On open, `RemoteDocumentSession` uses `lstat` to record `is_symlink`, checks the target size with `stat` (and enforces `max_bytes` while streaming `read_file_bytes` so a symlink to an oversized file cannot bypass the limit), and snapshots remote `mtime`, `size`, SHA-256 digest, and POSIX permissions.
- Before saving, `RemoteDocumentSession` re-runs `lstat`. Whenever `mtime` or `size` differs from the open baseline (or `mtime` falls within 1-second filesystem timestamp granularity), it re-reads and re-hashes the remote file and returns `DomainError::RemoteConflict` only when the SHA-256 digest differs unless the user explicitly selects `ForceOverwrite`; the UI presents `Overwrite remote`, `Reload remote`, and `Save as new path`.
- Default saves call `RemoteFileStore::write_file_atomic` (sibling `.torii-tmp-<uuid>`, POSIX mode preservation, atomic rename via `posix-rename@openssh.com`). When the open target is a symbolic link, the parent directory denies sibling temp-file creation, or an existing destination resides on a server without `posix-rename@openssh.com`, save-back returns `DomainError::AtomicWriteUnavailable` so the UI prompts explicit confirmation before falling back to `write_file_in_place`. On verified save, the stored `mtime`, `size`, and SHA-256 snapshot refresh immediately.

## 5. Open design items for M3

- Windows ConPTY and Unix PTY lifecycle, default shell discovery, and signal forwarding details (M3).
