# Milestone M3 execution plan

**English** · [Tiếng Việt](PLAN.vi.md) · [Atomic task ledger](TASKS.md)

This file tracks the implementation sequence, locked architectural choices, and checkpoint status for Milestone M3 (agentless server monitoring and local shells). Authoritative specifications live in [system architecture](docs/architecture.md), [development roadmap](docs/roadmap.md), [agentless server monitor contract](docs/contracts/monitor-contract.md), and [terminal and built-in editor contract](docs/contracts/terminal-and-editor-contract.md). Detailed per-task invariants, edge cases, and mandatory acceptance tests live in [TASKS.md](TASKS.md); once M3 passes on Windows and Linux CI, both `PLAN.md` and `TASKS.md` will be replaced for M4.

## Locked decisions for M3

- Agentless monitor scope: support Linux (`/proc` and BusyBox containers), macOS (`Darwin`), and optional NVIDIA GPUs (`nvidia-smi` on an isolated second exec channel) strictly read-only in M3 (Top Processes toggles CPU vs memory sort without remote kill actions). Keep `RemoteOsKind` extensible with a `Windows` variant while transitioning non-POSIX hosts cleanly to `MonitorPhase::Unavailable` without reconnect retry spam.
- Cross-crate decoupling: `crates/monitor` runs remote probes strictly through `domain::traits::CommandRunner` (implemented by `crates/ssh` over `PooledSession::open_exec`), keeping `crates/monitor` free of `crates/ssh` and GPUI dependencies and never closing shared pooled SSH transports.
- Sampling cadence, ring buffer, and backoff: default `2` seconds (selectable `1s`/`2s`/`5s`/`10s` plus Pause/Resume, persisted in `AppSettings.monitor` with `#[serde(default)]`); first `Baseline` round waits only `1` second before sampling round two; per-channel timeout `max(10s, interval * 2)` and `1 MiB` output cap; ring buffer defaulting to `120` samples (configurable `10..=600`, ~4 minutes at `2s`, never recording synthetic zeroes on failed rounds); `Checking { since_ms }` on a single timeout preserving last valid values; linear backoff `min(30s, 5s * failures)` on repeated transient errors.
- Local PTY stack and shell discovery: wrap `portable-pty` (`0.9`, MIT) inside `crates/terminal/src/pty/` for Windows ConPTY and Unix PTY (`openpty`), bridging blocking PTY I/O and child reaping off the GPUI and Tokio async worker threads into M1's bounded output queue (`bounded_output_channel`, `OutputSender`, `OutputReceiver`). Auto-discover shells in priority order (`pwsh.exe` → `powershell.exe` → `cmd.exe`, plus quick-launch detection of Git Bash and WSL on Windows; `$SHELL` → `/bin/bash` → `/bin/zsh` → `/bin/sh` on Linux/macOS) with an optional `TerminalSettings.local_shell_program` override (`#[serde(default)]`).
- Desktop UI integration: unlock `PaneTool::Monitor` in the split-pane workspace using `gpui-kit`'s native GPU `AreaChart` and `LineChart` (with explicit unique `ElementId`s and appear replay disabled on live ticks), and host local shells inside the shared multi-tab and split-pane workspace (accessible from Sidebar `Local Shell` plus a Local Machine card/row on `Home` and `Servers`), reusing `TerminalEngine`, `TerminalView`, themes, scrollback search, paste protection, OSC 52, and Vietnamese IME with 100% `en`/`vi` localization parity.

## Implementation checklist

Every checkpoint below maps to granular acceptance tasks in [TASKS.md](TASKS.md); do not mark a checkpoint complete until all of its atomic tasks and required tests pass.

- [x] 1. Close M2 and publish M3 plan: sync merged M2 on `main`, mark M2 completed and M3 in progress in `docs/roadmap.md` and `docs/architecture.md`, approve bilingual M3 monitor and local PTY contracts, and publish `PLAN.md`, `PLAN.vi.md`, and `TASKS.md`.
- [ ] 2. Build `crates/domain` M3 contracts: add `MonitorSample`/`MonitorPhase`/`GpuStatus`/`RemoteOsKind` models, `LocalShellProfile`/`LocalPtyConfig` models, object-safe `CommandRunner` trait, backward-compatible `MonitorSettings` and `TerminalSettings.local_shell_program` (`#[serde(default)]`), and M3 `DomainError` variants.
- [ ] 3. Build `crates/ssh` `CommandRunner` adapter: implement `PooledCommandRunner` over `PooledSession::open_exec` with immediate stdin EOF, `1 MiB` bounded capture, cancellation/timeout cleanup, disconnect detection, and concurrent dual-channel loopback tests.
- [ ] 4. Build `crates/monitor`: implement `LC_ALL=C` single-channel POSIX probe and isolated `nvidia-smi` probe, pure stateless parsers for Linux `/proc`, BusyBox `ps`/`df`, macOS `Darwin` (`vm_stat` dynamic page sizes), and NVIDIA CSV, plus `MonitorSampler`, `MonitorRingBuffer` (`120` samples), `MonitorController`, and fixture unit tests.
- [ ] 5. Build `crates/terminal/src/pty`: integrate `portable-pty` with cross-platform shell discovery (`pwsh`/PowerShell/CMD/Git Bash/WSL on Windows; `$SHELL`/Bash/Zsh/sh on Unix), split non-blocking `LocalPtySession` (`LocalPtyReader`/`LocalPtyWriter`), resize, EOF, clean child reaping, and cross-platform PTY integration tests.
- [ ] 6. Build `apps/desktop` M3 views and Docker lab tests: update `assets/locales/{en,vi}.toml`, build `views/monitor/` native GPU chart dashboard, unlock `PaneTool::Monitor`, integrate Local Machine card/row and `WorkspaceTabTarget::Local` split shells, add Monitor/Local Shell Settings controls, add `tests/integration/monitor_docker_lab.rs` (wired through the `desktop` composition root so sibling crates stay isolated), and verify on Windows and Linux CI.

## Verification gate per checkpoint

Run all four checks from the repository root before each commit:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Run the optional real OpenSSH Docker lab once Checkpoint 6 adds `tests/integration/monitor_docker_lab.rs` to verify live Linux monitoring over OpenSSH:

```bash
docker compose -f tests/docker/sshd/docker-compose.yml up -d --build
TORII_DOCKER_SSH=1 cargo test -p desktop --test monitor_docker_lab -- --ignored
docker compose -f tests/docker/sshd/docker-compose.yml down -v
```
