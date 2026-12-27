# Terminal and built-in editor contract

**English** · [Tiếng Việt](../vi/contracts/terminal-and-editor-contract.md)

Status: Approved for M1, M2, and M3.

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

## 5. Local PTY shell specification for M3

### Cross-platform PTY backend and threading boundary

`crates/terminal/src/pty/` wraps `portable-pty` behind a UI-independent local PTY abstraction covering Windows ConPTY and Unix PTY (`openpty` on Linux and macOS) while keeping `crates/terminal` completely free of GPUI dependencies.

- Spawning a local shell opens a native PTY pair sized to the initial viewport `(cols, rows)`, launches the shell process with `TERM=xterm-256color` and `COLORTERM=truecolor`, and drops the slave PTY handle immediately in the parent so the parent never holds the slave open. Because background descendant processes may still inherit and retain the slave handle after the shell exits, session lifecycle tracks child shell exit independently (`child.wait()` exit watcher) rather than equating shell exit solely with PTY reader EOF, surfacing shell exit cleanly and closing the master handle (or terminating remaining holders on explicit tab close).
- All blocking PTY `Read`, `Write`, `resize`, `kill`, and `wait` operations execute on dedicated blocking threads bridged to Tokio channels and M1's bounded output queue (`bounded_output_channel`, `OutputSender`, and `OutputReceiver`), never on the GPUI UI thread or async worker threads, so heavy local command output cannot starve `Ctrl+C`, resize, or tab closing.
- Closing a local terminal tab or exiting Torii tears down the PTY session cleanly: dropping the master side, terminating still-running child processes after a bounded grace window, and reaping child exit status off the UI thread so zero zombie processes remain on Unix and zero orphaned shell processes remain on Windows.

### Shell discovery, workspace integration, and settings

- Default shell discovery probes installed shells without blocking on child process launches: on Windows in priority order `pwsh.exe` (PowerShell Core), `powershell.exe` (Windows PowerShell), and `cmd.exe`, plus optional quick-launch discovery of Git Bash and WSL (`wsl.exe`); on Linux and macOS in order `$SHELL` (when executable), `/bin/bash`, `/bin/zsh`, and `/bin/sh`.
- Users may configure an optional default shell override (`TerminalSettings.local_shell_program`, defaulting to `None` with `#[serde(default)]` for backward-compatible SQLite settings loading). Syntactically malformed values (blank whitespace or embedded NUL bytes) are rejected by `TerminalSettings::validate()` at settings validation time, whereas a syntactically valid path that is missing or not executable on the current host falls back cleanly during shell discovery to the OS default with an actionable notice.
- Local shells open inside the shared multi-tab and split-pane desktop workspace alongside remote SSH sessions, reusing `TerminalEngine`, `TerminalView`, themes, scrollback search, paste protection, OSC 52 controls, and Vietnamese IME while hiding SSH-only pane tools (`SFTP`, `Monitor`, remote `Editor`).
