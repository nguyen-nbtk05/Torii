# System architecture

**English** · [Tiếng Việt](vi/architecture.md)

Torii is a native desktop SSH and server workflow client written in Rust with GPUI and `gpui-kit`. It targets Windows and Linux first and keeps its core crates portable to macOS.

## 1. Design goals

- Render the desktop UI natively on the GPU without an embedded WebView or JavaScript runtime.
- Separate domain contracts, persistence, sync, protocol engines, and GPU views into distinct layers.
- Share one authenticated SSH session pool per server across terminal, SFTP, monitoring, and port forwarding channels.
- Store credentials only in the OS keyring and never log secrets or private key material.
- Run deterministic unit tests across every non-UI crate without connecting to external Internet hosts.
- Name directories, source files, and internal crates by architectural role so product branding stays limited to user-facing metadata and binary configuration.

## 2. Layered architecture and crate dependencies

```mermaid
flowchart TB
    DESKTOP["apps/desktop (GPUI + gpui-kit)"]

    STORAGE["crates/storage (SQLite, OS Keyring, Backup)"]
    SYNC["crates/sync (E2EE Sync)"]
    SSH["crates/ssh (SSH, SFTP, ProxyJump, CF WS, -L/-R/-D)"]
    TERM["crates/terminal (Emulator, ConPTY/Unix PTY, Themes)"]
    EDIT["crates/editor (Buffer, Highlight, SFTP Save-back)"]
    MON["crates/monitor (Agentless Probes & Parsers)"]
    REMOTE["crates/remote (VNC & RDP Drivers)"]

    DOMAIN["crates/domain (Pure Models, Traits, Errors)"]

    DESKTOP --> STORAGE
    DESKTOP --> SYNC
    DESKTOP --> SSH
    DESKTOP --> TERM
    DESKTOP --> EDIT
    DESKTOP --> MON
    DESKTOP --> REMOTE
    DESKTOP --> DOMAIN

    STORAGE --> DOMAIN
    SYNC --> DOMAIN
    SSH --> DOMAIN
    TERM --> DOMAIN
    EDIT --> DOMAIN
    MON --> DOMAIN
    REMOTE --> DOMAIN
```

Dependencies point downward from `apps/desktop` to the library crates under `crates/` and terminate at `crates/domain`. Lower layers never depend on UI views, window state, or application orchestration.

Dependency invariants:

- `crates/domain` holds pure domain models, identifiers, shared traits, and structured error types without heavy I/O dependencies (`tokio`, SQLite, or GPUI), so every crate builds and tests fast in isolation.
- Sibling crates under `crates/` do not depend on one another directly; cross-crate interactions (such as `monitor` running SSH probes or `editor` saving remote files over SFTP) go through traits defined in `crates/domain`.
- `apps/desktop` is the single composition root that wires `storage`, `sync`, `ssh`, `terminal`, `editor`, `monitor`, and `remote` into the GPUI desktop interface.
- The leaf crate uses the name `crates/domain` instead of `crates/core` so it does not shadow Rust's built-in `::core` crate in imports or procedural macros.

## 3. Layer and crate responsibilities

| Crate or layer | Responsibility | Owning contract |
| --- | --- | --- |
| `crates/domain` | Pure domain models (servers, folders, identities, snippets, forwarding rules, host keys, remote desktop profiles, settings, backup, sync), shared traits, and typed domain errors | Shared contract across all layers |
| `crates/storage` | Local SQLite persistence (`PRAGMA user_version` migrations, corruption recovery), OS keyring secret storage, repositories, and encrypted local backup/restore | [Storage and secrets contract](contracts/storage-and-secrets-contract.md) |
| `crates/sync` | Independent end-to-end encrypted (E2EE) client-side crypto, tombstone merge logic, and user-chosen backends (WebDAV, S3-compatible storage, Git) | [Storage and secrets contract](contracts/storage-and-secrets-contract.md) |
| `crates/ssh` | Direct TCP, ProxyJump (`direct-tcpip`), Cloudflare Access WebSocket TLS, SSH agent auth, host-key verification, connection pooling, SFTP transfer pipeline, port forwarding (`-L`/`-R`/`-D`), and batch snippet execution | [SSH transport contract](contracts/ssh-transport-contract.md) |
| `crates/terminal` | Terminal emulator grid state, scrollback search, backpressure, Windows ConPTY / Unix PTY abstraction, color themes, keybindings, paste protection, and OSC 52 controls | [Terminal and editor contract](contracts/terminal-and-editor-contract.md) |
| `crates/editor` | Lightweight built-in code editor text buffer, undo/redo, Tree-sitter syntax highlighting, search/replace, and verified SFTP save-back workflow | [Terminal and editor contract](contracts/terminal-and-editor-contract.md) |
| `crates/monitor` | Agentless POSIX shell probes (`LC_ALL=C`), isolated `nvidia-smi` probing, stateless parsers for Linux/BusyBox/macOS/GPU metrics, and counter-delta sampling | [Monitor contract](contracts/monitor-contract.md) |
| `crates/remote` | Unified remote desktop driver trait, cross-platform keymap translation, and native VNC and RDP session drivers | [Remote desktop contract](contracts/remote-desktop-contract.md) |
| `apps/desktop` | GPUI + `gpui-kit` desktop application: windowing, global app state, theme tokens, reusable internal components, feature views, and minimal Windows/Linux platform glue | Composition root integrating all contracts |

## 4. Workspace directory structure

The workspace uses a two-tier monorepo layout that separates runnable applications (`apps/`) from library crates (`crates/`), alongside shared assets (`assets/`), integration suites and Docker labs (`tests/`), bilingual documentation (`docs/`), agent skills (`skills/`), and pure-Rust tooling (`xtask/`). Directory names, source filenames, and internal crate names do not carry a product or brand prefix.

```text
.
├── Cargo.toml                       # Cargo workspace root (resolver = "3", edition = "2024")
├── Cargo.lock                       # Locked dependencies for the desktop application
├── .gitignore
├── AGENTS.md                        # Repository rules and agent operating procedure
├── DESIGN.md                        # Desktop UI/UX design system, tokens, and interaction rules
├── .cargo/
│   └── config.toml                  # `cargo xtask` alias
├── .github/
│   ├── dependabot.yml               # Grouped automated dependency updates (Cargo, Actions, Docker)
│   └── workflows/
│       └── test.yml                 # CI jobs: code-quality, linux-tests, windows-tests, pr-checks
│
├── apps/                            # Runnable application binaries
│   └── desktop/                     # Native GPU desktop app (GPUI + gpui-kit)
│       ├── Cargo.toml               # Package `desktop`; product binary name configured in [[bin]]
│       └── src/
│           ├── main.rs              # Entry point, async runtime and GPUI app bootstrap
│           ├── app/                 # Global state, keymap actions, session orchestration
│           ├── theme/               # Design tokens and Light/Dark theme bridging gpui-kit
│           ├── components/          # Internal reusable UI widgets (dock, split pane, dialogs)
│           ├── views/               # Feature views:
│           │   ├── home/            # Home screen and Quick Connect
│           │   ├── servers/         # Server tree and folders
│           │   ├── workspace/       # Per-server shell with 5-tool toolbar switcher
│           │   ├── terminal/        # GPU terminal view
│           │   ├── file_transfer/   # SFTP browser and transfer queue
│           │   ├── editor/          # Lightweight built-in code editor view
│           │   ├── monitor/         # Agentless server monitor charts and process list
│           │   ├── remote_desktop/  # VNC / RDP canvas and input toolbar
│           │   ├── identities/      # Shared identities and SSH keys
│           │   ├── port_forward/    # Port forwarding rules (-L / -R / -D)
│           │   ├── snippets/        # Batch snippets management and execution
│           │   └── settings/        # Application, terminal, backup, and sync settings
│           └── platform/            # Minimal OS-specific desktop integration
│               ├── windows.rs       # Windows windowing, tray, and clipboard helpers
│               └── linux.rs         # Linux Wayland/X11, tray, and desktop helpers
│
├── crates/                          # Reusable domain, storage, sync, and protocol libraries
│   ├── domain/                      # Layer 0 shared contract: models, traits, errors
│   │   └── src/
│   │       ├── model/               # Server, Folder, Identity, Snippet, PortForward, HostKey, Settings
│   │       ├── error.rs             # Typed domain error hierarchy
│   │       └── traits/              # SecretStore, CommandRunner, RemoteFileStore, SyncBackend
│   ├── storage/                     # SQLite persistence, OS keyring, and local backups
│   │   └── src/
│   │       ├── db/                  # SQLite connection, migrations, corruption recovery
│   │       ├── keyring/             # Windows Credential Manager, Linux Secret Service, macOS Keychain
│   │       ├── repositories/        # Typed persistence queries per domain entity
│   │       └── backup/              # Encrypted backup export and restore
│   ├── sync/                        # Independent E2EE multi-device sync
│   │   └── src/
│   │       ├── crypto/              # Client-side AEAD encryption and key derivation
│   │       ├── merge/               # Tombstone tracking and conflict resolution
│   │       └── backends/            # WebDAV, S3-compatible storage, and Git backends
│   ├── ssh/                         # SSH, SFTP, ProxyJump, Cloudflare Access WS, forwarding
│   │   └── src/
│   │       ├── transport/           # Direct TCP, ProxyJump, Cloudflare Access WebSocket TLS
│   │       ├── auth/                # Password, OpenSSH private keys, SSH Agent, HostKey verification
│   │       ├── pool/                # Shared SSH connection pool and keepalive monitor
│   │       ├── sftp/                # Pipelined SFTP operations and path-traversal guards
│   │       ├── forward/             # Local (-L), Remote (-R), and Dynamic SOCKS5 (-D)
│   │       └── snippet/             # Concurrent batch snippet runner
│   ├── terminal/                    # Terminal emulation and local PTY
│   │   └── src/
│   │       ├── emulator/            # Terminal grid, scrollback search, output backpressure
│   │       ├── pty/                 # Cross-platform local PTY (Windows ConPTY / Unix PTY)
│   │       └── config/              # Themes, font config, keybindings, paste protection, OSC 52
│   ├── editor/                      # Lightweight remote/local code editor core
│   │   └── src/
│   │       ├── buffer/              # Text buffer, undo/redo, dirty tracking, line endings
│   │       ├── highlight/           # Tree-sitter syntax highlighting
│   │       ├── search/              # Find and replace
│   │       └── sync_back/           # Remote file open and verified save-back coordination
│   ├── monitor/                     # Agentless server monitoring over SSH
│   │   └── src/
│   │       ├── probes/              # Single-line POSIX shell scripts (LC_ALL=C) and GPU probe
│   │       ├── parsers/             # Stateless Linux /proc, BusyBox, Darwin, and NVIDIA parsers
│   │       └── sampler.rs           # Counter-delta rate calculation and history ring buffer
│   └── remote/                      # Native remote desktop drivers
│       └── src/
│           ├── driver.rs            # Unified lifecycle, framebuffer, input, and clipboard trait
│           ├── keymap.rs            # Cross-platform keyboard scancode and symbol translation
│           ├── vnc/                 # VNC driver (direct TCP or SSH-tunneled)
│           └── rdp/                 # RDP driver
│
├── assets/                          # Shared packaged application resources
│   ├── icons/                       # Application icons (.ico, .png, .svg)
│   ├── themes/                      # Bundled default terminal color themes
│   └── locales/                     # Application UI translations (en, vi)
│
├── tests/                           # Workspace integration tests, frozen fixtures, and Docker labs
│   ├── fixtures/                    # Immutable test inputs (protected by xtask/policy.toml)
│   ├── docker/                      # Controlled local sshd, VNC, and RDP containers
│   └── integration/                 # Cross-crate end-to-end test suites
│
├── docs/                            # English technical docs, contracts, and Vietnamese mirror (docs/vi/)
├── skills/                          # Repository workflow skills for AI agents
└── xtask/                           # Pure-Rust quality checks and CI helper commands
```

Tests and packaged resources are split by scope:

- Unit tests sit inside each crate next to the modules they cover, so each crate stays fast to test on its own.
- Shared packaging assets (icons, default terminal themes, and UI localization catalogs) live in `assets/` at the repository root.
- Cross-crate integration tests, immutable fixtures (`tests/fixtures/`), and local Docker labs (`tests/docker/`) go under `tests/` at the repository root.

## 5. Current repository state

Milestones M0 through M5 are completed with automated formatting, Clippy lint, `xtask` quality checks, and `cargo-audit`/`cargo-deny` security checks passing in CI, and automated build, unit, and loopback protocol suites passing on both Linux and Windows headless CI (with interactive GPUI desktop rendering and opt-in local Docker OpenSSH, VNC, and RDP interoperability verified locally): `crates/domain` (core, workflow, monitoring, local PTY, remote desktop, backup, and E2EE sync models and traits), `crates/storage` (SQLite schema version 3, corruption quarantine, chunked OS keyring, opt-in Master Password local vault, encrypted `.torii-backup` export/restore, `known_hosts` importer, and entity/tombstone/sync-state repositories), `crates/sync` (client-side AEAD encryption, sentinel canary, deterministic tombstone merge engine, and WebDAV, S3-compatible SigV4, and Git CLI backends), `crates/ssh` (direct TCP, `ProxyJump`, SSH agent, host-key verification, Cloudflare Access WebSocket TLS, shared connection pool, pooled `CommandRunner`, pipelined SFTP, `-L`/`-R`/`-D` port forwarding, concurrent batch snippet execution), `crates/terminal` (headless `alacritty_terminal` engine, backpressure, search, paste protection, OSC 52, bundled themes, and cross-platform Windows ConPTY and Unix PTY local shells), `crates/editor` (headless text buffer, language detection, search/replace, verified SFTP save-back), `crates/monitor` (agentless `LC_ALL=C` POSIX and isolated `nvidia-smi` probes, stateless Linux/BusyBox/macOS/NVIDIA parsers, counter-delta sampler, history ring buffer, and async controller), `crates/remote` (unified remote desktop driver, single-slot `Bgra8` framebuffer mailbox, cross-platform keymap translation, native RFB 3.8 VNC driver, and native IronRDP driver with NLA, TLS SHA-256 TOFU, dynamic resize, clipboard, pure-Rust audio, and opt-in folder sharing), and `apps/desktop` (GPUI + `gpui-kit` desktop client integrating all feature views, semantic design tokens aligned with [the desktop design system](../DESIGN.md), Command Palette, Privacy Redaction, `en` and `vi` localization, and IME support). Automated release packaging builds verifiable Windows `.zip` and Linux `.AppImage`, `.deb`, `.rpm`, and `.tar.gz` artifacts with `SHA256SUMS.txt` alongside signed static APT and RPM repositories on GitHub Pages; see [the development roadmap](roadmap.md) for milestone criteria.
