# Terminal and built-in editor contract

**English** · [Tiếng Việt](../vi/contracts/terminal-and-editor-contract.md)

Status: Draft (terminal backend traits, keybinding formats, and editor sync states will be finalized before M1 and M2 implementation).

## 1. Scope

This contract covers GPU-rendered terminal sessions (SSH and local PTY) and the lightweight built-in code editor for quick SFTP edits and save-back.

## 2. Core invariants

- Terminal emulation runs natively on GPUI without a WebView or JavaScript bridge, and separates byte-stream transport (SSH channel or local PTY) from terminal grid state.
- Local shell sessions put Windows ConPTY and Unix PTY behind one cross-platform interface with explicit resize, EOF, and child-process cleanup semantics.
- Terminal output backpressure caps memory growth under heavy output without blocking keyboard input or UI rendering.
- When enabled, paste protection prompts before sending multi-line clipboard text, and OSC 52 clipboard read/write access follows explicit user settings.
- The built-in code editor opens remote SFTP files on demand with syntax highlighting, line numbers, search/replace, dirty-state tracking, and atomic or verified save-back to the remote server, without loading a full IDE runtime.

## 3. Open design items

- Exact terminal grid/VTE engine selection, font fallback/IME handling on Windows and Linux, and theme import format.
- Maximum file size threshold for opening remote files in the built-in editor vs prompting download.
- Handling remote file modification conflicts when saving back over SFTP.
