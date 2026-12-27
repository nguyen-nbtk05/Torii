# Milestone M2 execution plan

**English** · [Tiếng Việt](PLAN.vi.md) · [Atomic task ledger](TASKS.md)

This file tracks the implementation sequence, locked architectural choices, and checkpoint status for Milestone M2 (daily workflow tools). Authoritative specifications live in [system architecture](docs/architecture.md), [development roadmap](docs/roadmap.md), and the three approved M1/M2 contracts: [storage and secrets](docs/contracts/storage-and-secrets-contract.md), [SSH transport](docs/contracts/ssh-transport-contract.md), and [terminal and editor](docs/contracts/terminal-and-editor-contract.md). Detailed per-task invariants, edge cases, and mandatory acceptance tests live in [TASKS.md](TASKS.md); once M2 passes on Windows and Linux CI, both `PLAN.md` and `TASKS.md` will be replaced for M3.

## Locked decisions for M2

- SFTP subsystem stack: use `russh-sftp` over `PooledSession::open_subsystem("sftp")` implementing `domain::traits::RemoteFileStore`, keeping `crates/editor` decoupled from `crates/ssh`. Pipeline transfers at `64 KiB` chunks with `32` max in-flight requests per transfer, `3` max concurrent queued transfers, and `64` max recursive depth.
- Path traversal and symlink safety: reject `.`, `..`, embedded `/` or `\`, NUL bytes, Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, trailing dots/spaces), and any target escaping the canonical local root (`CVE-2019-6111`). Inspect recursive operations via `lstat` without following symlinks (skip with `symlinks_skipped` count on recursive upload/download; unlink only the symlink on recursive delete; show symlink target badge for manual browsing).
- Built-in code editor boundary: `crates/editor` owns UI-independent buffers, `2 MiB` soft open guard, binary/NUL detection, UTF-8 + `Lf`/`Crlf` preservation, language/shebang mapping, search/replace models, and verified SFTP save-back (`mtime`/`size` + SHA-256 conflict detection, atomic sibling `.torii-tmp-<uuid>` write with POSIX mode preservation and `posix-rename@openssh.com`, returning `AtomicWriteUnavailable` for existing destinations when atomic replace is unsupported so the UI prompts explicit confirmation before `write_file_in_place` on symlinks, non-writable parent directories, or servers without `posix-rename@openssh.com`). `apps/desktop` hosts `gpui-kit`'s native `InputState::code_editor` and `highlighter` widgets (enabling the required `tree-sitter` / `tree-sitter-*` / `syntect` features on `gpui-kit`).
- Port forwarding (`-L`, `-R`, `-D`): default bind host `127.0.0.1` with explicit opt-in and security warning badge for non-loopback addresses (`0.0.0.0`/`::`); RFC 1928 SOCKS5 `CONNECT` (`NO AUTH`) supporting IPv4, IPv6, and `DOMAINNAME` remote DNS resolution; immediate listener teardown and `Disconnected { reason }` status on pooled SSH disconnect, plus optional persisted `auto_start_on_connect`.
- Concurrent batch snippets: single-pass `{{var}}` placeholder substitution (`[A-Za-z0-9_]+`, prompted once with rendered preview before execution), concurrent multi-server `exec` runner (`8` default concurrency, `60s` default timeout, `1 MiB` per-server stdout/stderr cap with `truncated` flag, per-server and batch `CancellationToken`), plus "Send to active terminal" honoring M1 `paste_protection`.
- Workspace UI and split panes: upgrade `apps/desktop/src/views/workspace/` to flexible horizontal/vertical split panes (`gpui-kit` `dock`/`resizable`) with per-server tool switcher (**Terminal / SFTP / Editor**, reserving slots for M3 Monitor and M4 Remote Desktop), collapsible bottom Transfer Queue drawer, double-click SFTP-to-Editor flow, and global sidebar views for **Port Forwards** and **Snippets** with 100% `en`/`vi` localization parity.

## Implementation checklist

Every checkpoint below maps to granular acceptance tasks in [TASKS.md](TASKS.md); do not mark a checkpoint complete until all of its atomic tasks and required tests pass.

- [x] 1. Close M1 and publish M2 plan: verify M1 green on Windows and Linux CI, update `docs/roadmap.md`, `docs/architecture.md`, and the three bilingual contracts to approve M2 scope, and publish `PLAN.md`, `PLAN.vi.md`, and `TASKS.md`.
- [x] 2. Build `crates/domain` M2 contracts and `crates/storage` schema version 2: add M2 domain models (`Snippet`, `PortForwardRule`, SFTP types), `RemoteFileStore`/`SnippetRepository`/`PortForwardRepository` traits, M2 `DomainError` variants, forward SQLite migration `PRAGMA user_version = 2` (`snippets`, `port_forwards`), typed repositories, and clean up small M1 polish items listed in `TASKS.md`.
- [x] 3. Build `crates/ssh/src/sftp`: implement `RemoteFileStore` over `russh-sftp` with `path_guard` (`CVE-2019-6111` + Windows reserved names), pipelined chunk transfer (`64 KiB` / `32` in-flight), bounded transfer queue (`3` concurrent), `lstat` depth-bounded recursive ops, atomic sibling temp-file save-back, and loopback SFTP tests.
- [x] 4. Build `crates/editor`: implement headless buffer (`Lf`/`Crlf`, `2 MiB` soft limit, binary/NUL guard), filename/shebang language classifier, search/replace model, `RemoteDocumentSession` conflict detection + atomic/in-place save-back state machine, and deterministic fake-store tests.
- [x] 5. Build `crates/ssh/src/forward`: add `forwarded-tcpip` inbound router to `SshClientHandler` and `tcpip_forward`/`cancel_tcpip_forward` to `PooledSession`, implement `-L` local forward, `-R` remote forward, `-D` RFC 1928 SOCKS5 proxy, `ForwardManager` disconnect teardown + `auto_start_on_connect`, and loopback forwarding tests.
- [x] 6. Build `crates/ssh/src/snippet`: implement single-pass `{{var}}` template parser/renderer, concurrent `BatchSnippetRunner` (`8` concurrency, `60s` timeout, `1 MiB` output cap, individual/batch cancel), and unit + loopback `exec` tests.
- [ ] 7. Build `apps/desktop` M2 views and Docker lab extensions: enable `gpui-kit` syntax-highlighting features, update `assets/locales/{en,vi}.toml`, build split-pane workspace, SFTP browser + transfer queue drawer, built-in code editor view + conflict/fallback modals, Port Forwards and Snippets views, extend `tests/docker/sshd/` + `tests/integration/ssh_docker_lab.rs`, and verify on Windows and Linux CI (desktop views, drag-and-drop upload, reserved M3/M4 pane slots, unit tests, locales, build, and all 3 live Docker OpenSSH lab tests including SFTP atomic write, `-L`/`-R`/`-D`, and batch `exec` pass locally; manual GUI/IME checks and Windows/Linux CI remain pending).

## Verification gate per checkpoint

Run all four checks from the repository root before each commit:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Run the optional real OpenSSH Docker lab when verifying OpenSSH SFTP, forwarding, and `exec` interoperability:

```bash
docker compose -f tests/docker/sshd/docker-compose.yml up -d --build
TORII_DOCKER_SSH=1 cargo test -p ssh --test ssh_docker_lab -- --ignored
docker compose -f tests/docker/sshd/docker-compose.yml down -v
```
