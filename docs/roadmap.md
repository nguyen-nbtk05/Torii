# Development roadmap

**English** · [Tiếng Việt](vi/roadmap.md)

Torii is organized into six milestones from workspace setup to remote desktop, sync, UI/UX polish, and v0.1 release readiness. See [system architecture](architecture.md) for crate boundaries, [the desktop design system](../DESIGN.md) for UI tokens and patterns, and `docs/contracts/` for shared technical invariants.

## 1. Milestone overview

| Milestone | Focus | Status | Deliverable |
| --- | --- | --- | --- |
| M0 | Workspace foundations, rules, CI, and architecture planning | Completed | Root Cargo workspace, `AGENTS.md`, skills, `xtask` quality/CI checks, GitHub Actions workflow, crate layout skeleton, and approved M1 contracts |
| M1 | Core storage, SSH engine, and GPUI terminal MVP | Completed | SQLite + OS keyring persistence, server/folder/identity management, SSH client (TCP, ProxyJump, Cloudflare Access WS, SSH agent), and GPU SSH terminal |
| M2 | Daily workflow tools | Completed | SFTP file manager with traversal protection, lightweight built-in code editor with save-back, port forwarding (`-L`/`-R`/`-D`), and batch snippets |
| M3 | Agentless monitoring and local shells | Completed | Agentless Linux/macOS/NVIDIA GPU monitoring over SSH with native charts, plus local shell support via Windows ConPTY and Unix PTY |
| M4 | Remote desktop and E2EE sync | Completed | Native VNC and RDP sessions rendered on GPUI canvas, encrypted backup/restore, opt-in local vault, and cross-device end-to-end encrypted sync (WebDAV/S3/Git) |
| M5 | UI/UX design system, real-world QA, and release readiness | Completed | Semantic `DESIGN.md` token engine and desktop UX polish (Command Palette, Privacy Redaction, KeepAlive session switching), real-world and Docker lab QA, Windows/Linux release packaging (`.zip`, `.AppImage`, `.deb`, `.rpm`, `.tar.gz`) with signed APT/RPM repositories, and dependency/security automation |

## 2. Reading milestone status

- "In progress" means work is underway in the repository; only checked-in code with passing tests counts as done.
- "Planned" means scope and dependencies are outlined, waiting on detailed design and implementation.
- "Completed" means automated formatting, Clippy lint, and `xtask` quality checks pass in CI, automated build, unit, and loopback protocol suites pass on both Linux and Windows CI, interactive desktop GPU views and optional local Docker labs are verified outside headless CI runners, and the docs match current behavior.

## 3. Milestone acceptance criteria

### M0: Foundations and governance

- Root Cargo workspace, `.gitignore`, `AGENTS.md`, `skills/`, `xtask` quality/CI checks, and `.github/workflows/test.yml` pass locally and in CI.
- Crate layout and shared M1 contracts under `docs/contracts/` are reviewed and approved before M1 implementation starts.

### M1: Core storage and SSH terminal MVP

- Server profiles, folders, and identities persist in SQLite, while secrets stay isolated in the OS credential store.
- SSH authentication supports passwords, private keys, and SSH agent with explicit host-key verification and connection pooling.
- The GPUI window renders an interactive SSH terminal on Windows and Linux.

### M2: SFTP, built-in editor, forwarding, and snippets

- SFTP listing, recursive upload/download/delete, progress tracking, cancellation, and path-traversal guards pass unit and local `sshd` tests.
- The built-in code editor opens remote files from SFTP, highlights syntax, and writes changes back over SFTP on save.
- Local (`-L`), remote (`-R`), and dynamic SOCKS5 (`-D`) port forwarding and batch snippet runs work over pooled SSH sessions.

### M3: Agentless monitor and local PTY

- Agentless monitor probes run in a single POSIX shell invocation per sample (with GPU probing on its own channel) and parse Linux, macOS, and NVIDIA metrics accurately.
- Local shells run through Windows ConPTY and Unix PTY with working resize and signal handling.

### M4: Remote desktop and E2EE sync

- VNC and RDP drivers stream frames onto the GPUI canvas with working keyboard, mouse, and clipboard support.
- Backup/restore and end-to-end encrypted sync run on user-chosen backends without locking into one cloud provider.

### M5: UI/UX design system, real-world QA, and release readiness

- `apps/desktop` routes all colors, spacing, typography, and corner radii through semantic tokens in `apps/desktop/src/theme/mod.rs` aligned with `DESIGN.md`, delivers Command Palette, Privacy Redaction, and KeepAlive session-switching polish, and passes Light/Dark and English/Vietnamese verification at the `940 × 600px` minimum window size.
- Interactive SSH, SFTP, built-in editor, monitor, local PTY, VNC/RDP, backup/restore, local vault, and E2EE sync workflows pass real-world dogfooding and controlled local Docker lab verification on Windows and Linux.
- Automated release builds produce verifiable Windows and Linux packages with checksums and signed APT/RPM repositories, backed by Dependabot, `cargo-audit`/`cargo-deny` CI checks, and `SECURITY.md`.
