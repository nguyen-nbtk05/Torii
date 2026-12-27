# Milestone M3 atomic task ledger

Authoritative companion to [PLAN.md](PLAN.md) ([Tiếng Việt](PLAN.vi.md)). Every task below defines its exact crate scope, non-negotiable invariants, failure traps to avoid, and mandatory acceptance tests. Do not check off a task until every invariant and test listed under it is implemented and passing.

## Global M3 engineering invariants

- Zero `.unwrap()`, `.expect()`, `panic!`, `todo!`, `unimplemented!`, `println!`, or silent `let _ =` error swallowing in production code outside `#[cfg(test)]`.
- Strict downward crate boundaries: `crates/domain` adds zero runtime I/O dependencies; `crates/monitor` depends ONLY on `crates/domain` (+ lightweight `tokio` sync/time/macros, NEVER `crates/ssh` or GPUI); `crates/terminal` stays completely free of GPUI; `apps/desktop` never runs blocking PTY, SQLite, filesystem, or network I/O on the GPUI UI thread.
- Follow semantic naming strictly (`cargo xtask quality naming`): never end Rust identifiers or inline doc tokens with arbitrary numbers (use `load_one_min`/`load_five_min`/`load_fifteen_min`, `PowerShellCore`, etc.).
- Every newly added field on persisted `AppSettings` or `TerminalSettings` (which carry `#[serde(deny_unknown_fields)]`) MUST have `#[serde(default)]` so existing M1/M2 SQLite `app_settings` rows load without failure.
- Propagate explicit cancellation handles through every SSH exec probe, monitor loop sleep/backoff, and local PTY lifecycle; never close a borrowed `PooledSession` transport when stopping a monitor pane.
- Keep `assets/locales/en.toml` and `assets/locales/vi.toml` at 100% key and placeholder parity using natural Vietnamese technical phrasing.
- Before committing any checkpoint, pass `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask quality`, and `cargo test --workspace --all-targets`.

---

## Checkpoint 1 — Close M2 and approve M3 contracts

- [x] **1.1 Sync merged M2, update roadmap/architecture, approve M3 bilingual contracts, and publish M3 `PLAN.md`, `PLAN.vi.md`, and `TASKS.md`**
  - **Scope:** `docs/roadmap.md`, `docs/vi/roadmap.md`, `docs/architecture.md`, `docs/vi/architecture.md`, `docs/contracts/monitor-contract.md`, `docs/vi/contracts/monitor-contract.md`, `docs/contracts/terminal-and-editor-contract.md`, `docs/vi/contracts/terminal-and-editor-contract.md`, `PLAN.md`, `PLAN.vi.md`, `TASKS.md`.
  - **Invariants:** M2 marked Completed after merged PR CI pass; single-line Markdown prose rule and symmetric EN-VI heading structure verified by `cargo xtask quality`.
  - **Acceptance tests:** `cargo xtask quality`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace --all-targets` pass cleanly.

---

## Checkpoint 2 — `crates/domain` M3 contracts & settings

- [x] **2.1 Add M3 monitor and local PTY domain models, `CommandRunner` trait, and `DomainError` variants**
  - **Scope:** `crates/domain/src/model/{monitor.rs,pty.rs,mod.rs}`, `crates/domain/src/traits/{command.rs,mod.rs}`, `crates/domain/src/error.rs`, `crates/domain/src/lib.rs`.
  - **Invariants:**
    - Monitor models: `RemoteOsKind::{Linux, Darwin, Windows, Unknown}`, `MonitorPhase::{Connecting, Connected, Checking { since_ms }, Unavailable { reason }, Failed { message }, Paused, Closed}`, `SystemSummary` (`hostname`, `os_release`, `kernel_name`, `uptime_secs`, `load_one_min`, `load_five_min`, `load_fifteen_min`, `running_procs`, `total_procs`), `CpuUsage` (`total_percent`, `user_percent`, `system_percent`, `iowait_percent`, `nice_percent`, `per_core: Vec<CoreUsage>`), `MemoryUsage` (`total_kib`, `used_kib`, `available_kib`, `cached_kib`, `buffers_kib`, `swap_total_kib`, `swap_used_kib`), `DiskMount`, `NetworkInterfaceRate`, `TopProcess` (`pid: u32`, `user`, `command`, `cpu_percent: Option<f32>`, `memory_percent: Option<f32>`, `resident_kib: Option<u64>`), `TopProcesses { by_cpu, by_memory }`, `GpuMetric`, `GpuStatus::{Probing, Available { driver_version, devices }, Unavailable, Error { message }}`, `MonitorSample`, and `MonitorHistoryPoint`.
    - Local PTY models: `LocalShellKind::{PowerShellCore, WindowsPowerShell, Cmd, GitBash, Wsl, Bash, Zsh, Fish, Sh, Custom}`, `LocalShellProfile`, and `LocalPtyConfig` with `validate()` rejecting empty `program`, zero `cols` or `rows`, or NUL bytes in `program`, `args`, `working_dir`, or `env`.
    - `CommandOutput { stdout: Vec<u8>, stderr: Vec<u8>, exit_code: Option<u32>, truncated: bool }` and object-safe `CommandRunner` (`run_command`, `is_alive`) using `BoxFuture` and `&dyn CancellationSignal` (zero `tokio` or `russh` dependencies in `crates/domain`).
    - Typed `DomainError` variants: `MonitorUnavailable(String)`, `PtySpawnFailed(String)`, `PtyIo(String)`.
  - **Acceptance tests:** Unit tests in `crates/domain` covering `LocalPtyConfig::validate()` (valid configs, empty program, zero dimensions, NUL in program/arg/env), `Arc<dyn CommandRunner>` object safety, and `cargo xtask quality` boundary check confirming `crates/domain` adds zero runtime I/O deps.

- [x] **2.2 Extend `AppSettings` and `TerminalSettings` with backward-compatible M3 settings**
  - **Scope:** `crates/domain/src/model/settings.rs`, `crates/domain/src/lib.rs`.
  - **Invariants:**
    - Add `MonitorSettings { interval_secs: u16, history_capacity: usize }` (`#[serde(deny_unknown_fields)]`, defaults `interval_secs = 2`, `history_capacity = 120`; `validate()` enforcing `1..=60` seconds and `10..=600` samples) to `AppSettings` with `#[serde(default)]`.
    - Add `#[serde(default)] pub local_shell_program: Option<String>` to `TerminalSettings` (`validate()` allowing `None` or a non-empty trimmed path without NUL bytes).
    - Call `self.monitor.validate()` from `AppSettings::validate()`.
  - **Acceptance tests:** Unit tests verifying: (a) legacy M1/M2 `AppSettings` JSON lacking both `monitor` and `local_shell_program` deserializes with exact defaults (`2s`, `120`, `None`), (b) unknown fields on `AppSettings`, `TerminalSettings`, and `MonitorSettings` are still rejected, and (c) out-of-range `interval_secs` (`0`, `61`), `history_capacity` (`9`, `601`), and blank/NUL `local_shell_program` fail `validate()`.

---

## Checkpoint 3 — `crates/ssh`: `PooledSession` `CommandRunner` adapter

- [x] **3.1 Implement `PooledCommandRunner` over `PooledSession::open_exec`**
  - **Scope:** `crates/ssh/src/pool/mod.rs` (or `crates/ssh/src/monitor_runner.rs`), `crates/ssh/src/lib.rs`, `crates/ssh/tests/loopback_ssh.rs`.
  - **Invariants:**
    - Implements `domain::traits::CommandRunner` borrowing a `PooledSession` (dropping the runner NEVER closes the underlying SSH transport).
    - Opens an exec channel with `PooledSession::open_exec`, immediately sends `channel.eof()` so remote probes never stall awaiting stdin, bridges `&dyn CancellationSignal` into a child `CancellationToken` (polling/waking cleanly without busy spinning), and races against `session.cancellation_token()` and the timeout `deadline`.
    - Enforces `max_output_bytes` strictly across combined `stdout + stderr` so an unbounded remote flood cannot OOM Torii, setting `truncated = true` cleanly while draining or closing the channel.
    - Distinguishes normal `ChannelMsg::Close` from a dropped SSH session (`!session.is_alive()` or `session_cancel.is_cancelled()` returns `DomainError::Transport`), and closes ONLY the exec channel with a bounded 2-second timeout on error, timeout, or cancellation.
  - **Acceptance tests:** Loopback `russh::server` tests verifying: (a) two concurrent `run_command` calls on one `PooledSession` run simultaneously without blocking each other (simulating core probe + slow GPU probe), (b) output exceeding `max_output_bytes` sets `truncated = true` with bounded memory, (c) explicit cancellation and timeout abort promptly and leave the pooled SSH session alive for subsequent calls, and (d) server-initiated disconnect returns `DomainError::Transport` rather than empty `Ok`.

---

## Checkpoint 4 — `crates/monitor`: Probes, stateless parsers & counter-delta sampler

- [x] **4.1 Build `LC_ALL=C` POSIX core probe, isolated `nvidia-smi` probe, and section splitter**
  - **Scope:** `crates/monitor/Cargo.toml`, `crates/monitor/src/probes/{mod.rs,posix.rs,nvidia.rs}`, `crates/monitor/src/parsers/{mod.rs,sections.rs}`.
  - **Invariants:**
    - `crates/monitor` depends ONLY on `domain` and lightweight `tokio` (`sync`, `time`, `macros`) — zero `ssh`, `russh`, or `gpui`.
    - Core POSIX probe runs via `/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '...'` with zero `sleep` (so `csh`/`tcsh`, `fish`, and POSIX login shells all execute cleanly), emitting exact full-line markers `===TORII_SECTION:<name>===` for `platform`, `uptime`, `cpu`, `mem`, `loadavg`, `disks`, `net`, `procs-cpu`, `procs-mem` (plus `hostname` and `os-release` only when `include_static == true`).
    - GPU probe runs independently via `/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '...'`, checking `command -v nvidia-smi` and emitting `===TORII_NO_GPU===` when absent or querying `driver_version,uuid,name,memory.total,memory.used,utilization.gpu,utilization.memory,temperature.gpu,fan.speed` in `csv,noheader,nounits` format.
    - `split_sections(&str)` splits strictly on exact marker lines, ignoring MOTD/profile noise before the first marker and tolerating `\r\n` line endings cleanly.
  - **Acceptance tests:** Unit tests verifying `include_static = true` vs `false` probe scripts start with `/usr/bin/env LC_ALL=C LANG=C /bin/sh -c`, contain zero `sleep`, and include all expected markers; `split_sections` tests with MOTD noise, CRLF, missing sections, and empty sections.

- [x] **4.2 Build pure stateless parsers for Linux `/proc`, BusyBox, macOS `Darwin`, and NVIDIA CSV**
  - **Scope:** `crates/monitor/src/parsers/{linux.rs,darwin.rs,nvidia.rs}`.
  - **Invariants:**
    - All parsers are pure functions over `&str` with zero panics on malformed, truncated, or unexpected lines.
    - **Linux (`linux.rs`):** parses `/proc/stat` aggregate + per-core jiffies, `/proc/meminfo` (preferring `MemAvailable` when present and `<= MemTotal`, falling back to `MemFree + Buffers + Cached`, plus `SwapTotal`/`SwapFree`), `/proc/uptime`, `/proc/loadavg` (`load_one_min`, `load_five_min`, `load_fifteen_min`, `running/total` procs), `df -kP` (skipping virtual pseudo-filesystems such as `tmpfs`/`devtmpfs`/`squashfs`/`proc`/`sysfs` and non-root `overlay` mounts while preserving the `/` root filesystem even when backed by `overlay` inside containers, and handling mount points with spaces), `/proc/net/dev` (excluding loopback `lo` from external throughput totals), `/etc/os-release` (`PRETTY_NAME` with unquoting), and GNU + BusyBox `ps` (keeping absent `%CPU`/`%MEM` columns as `None`, never fabricating `0.0`).
    - **macOS (`darwin.rs`):** parses `sw_vers`, `kern.boottime`, `vm.loadavg`, `vm_stat` reading the dynamic page size (`4096` Intel vs `16384` Apple Silicon) from the header line, `hw.memsize`, `vm.swapusage`, `df -kP`, `netstat -ibn` deduplicating `Link#` interface rows, and BSD `ps`.
    - **NVIDIA (`nvidia.rs`):** parses `nvidia-smi` CSV rows handling `[N/A]` / `[Not Supported]` for temperature and fan speed as `None`, distinguishing `===TORII_NO_GPU===` (`GpuStatus::Unavailable`) from non-empty failure text (`GpuStatus::Error`).
  - **Acceptance tests:** Comprehensive fixture-backed unit tests for Ubuntu/Debian `/proc`, Alpine/BusyBox minimal `ps` + `df` (including an `overlay` root `/` mount alongside non-root `overlay`/`tmpfs` mounts), macOS Intel (`4096`) + Apple Silicon (`16384`) `vm_stat`, NVIDIA desktop + datacenter (`[N/A]`) + missing sentinel + runtime failure output, malformed lines, and mount points containing spaces.

- [x] **4.3 Build `MonitorSampler`, `MonitorRingBuffer`, and `MonitorController`**
  - **Scope:** `crates/monitor/src/{sampler.rs,lib.rs}`.
  - **Invariants:**
    - `MonitorSampler` + `MonitorController` run core OS probes independently from an asynchronous GPU probe task (NEVER waiting on GPU completion via `tokio::join!` before publishing core OS metrics; at most one in-flight GPU probe runs at a time, updating the latest `GpuStatus` asynchronously and disabling future GPU probes once `RemoteOsKind::Darwin` or `GpuStatus::Unavailable` is observed); `reset_connection()` clears cached static metadata, counter baselines, and re-enables `probes_graphics = true`.
    - First valid round returns `SamplerRound::Baseline` without emitting synthetic `0.0` CPU or network rates; subsequent rounds compute counter deltas with saturating subtraction, `0.0..=100.0` clamping, and remote uptime delta preferred over monotonic client clock fallback.
    - When core probe returns no `platform` section while `runner.is_alive()` is true (non-POSIX host like Windows OpenSSH), emits `SamplerRound::Unavailable` and stops retrying automatically until manual retry.
    - `MonitorRingBuffer` caps retained history at the configured `capacity` (default `120`, valid `10..=600`), storing only valid `Connected` rounds (never appending zeroes on errors/timeouts).
    - `MonitorController` runs an async loop obeying live `interval_secs` changes (`1s`/`2s`/`5s`/`10s`), `Pause`/`Resume`, manual `Retry`, `1s` fast follow-up after `Baseline`, `max(10s, interval * 2)` per-channel timeout, `Checking { since_ms }` on a single timeout while link stays alive, linear backoff `min(30s, 5s * failures)` on repeated transient errors, and immediate exit on `CancellationToken`.
  - **Acceptance tests:** Deterministic fake-`CommandRunner` tests covering: `Baseline` → `Status` delta math, counter reset/wraparound clamping, GPU channel disabled after `===TORII_NO_GPU===` and re-enabled after `reset_connection()`, a hung GPU probe allowing multiple core OS rounds to publish promptly without blocking on the GPU timeout, non-POSIX empty output -> `Unavailable` stopping retries, single timeout -> `Checking` preserving last sample, repeated failures -> `Failed` with capped backoff, Pause/Resume + interval update, and `MonitorRingBuffer` eviction at configured capacity (`120` default and custom capacities within `10..=600`).

---

## Checkpoint 5 — `crates/terminal/src/pty`: Cross-platform local PTY & shell discovery

- [x] **5.1 Add `portable-pty` and implement cross-platform shell discovery**
  - **Scope:** `Cargo.toml`, `crates/terminal/Cargo.toml`, `crates/terminal/src/pty/{mod.rs,discovery.rs}`.
  - **Invariants:**
    - Add `portable-pty = "0.9"` without adding any GPUI dependency to `crates/terminal`.
    - `discover_local_shells(custom_override: Option<&str>)` discovers installed shells without spawning child processes:
      - Windows: `pwsh.exe` (`PowerShellCore`) → `powershell.exe` (`WindowsPowerShell`) → `cmd.exe` (`Cmd`), plus Git Bash (`GitBash`) and `wsl.exe` (`Wsl`) when present on disk/`PATH`.
      - Linux/macOS: validated executable `$SHELL` → `/bin/bash` → `/bin/zsh` → `/bin/sh` (deduplicated by canonical path).
    - A syntactically valid `custom_override` (blank/NUL strings are already rejected earlier by `TerminalSettings::validate()`) becomes the preferred default profile when it exists and is executable; if the configured path is missing or not executable on the current host, discovery falls back cleanly to the OS default and reports a structured fallback status with an actionable notice (never panics or breaks startup).
  - **Acceptance tests:** Pure unit tests verifying discovery priority ordering, deduplication, custom override precedence, missing custom override fallback, and `TERM=xterm-256color` / `COLORTERM=truecolor` default environment injection.

- [ ] **5.2 Implement split non-blocking `LocalPtySession` (`LocalPtyReader`/`LocalPtyWriter`) with clean reaping**
  - **Scope:** `crates/terminal/src/pty/session.rs`, `crates/terminal/src/lib.rs`.
  - **Invariants:**
    - Spawns PTY via `portable_pty::native_pty_system().openpty(...)` and drops the slave PTY handle immediately in the parent after child spawn so the parent never holds the slave open. Detect shell exit independently via a dedicated child exit watcher (`child.wait()`) rather than relying solely on PTY reader EOF (because a background descendant process may inherit and retain the slave handle after the shell exits), surfacing shell exit cleanly and closing the master handle (terminating remaining holders on explicit close).
    - Dedicated blocking reader thread pumps chunks (`<= 16 KiB`) into M1's bounded output queue (`bounded_output_channel`, `OutputSender`, `OutputReceiver`); dedicated blocking writer/control thread processes `Write(Bytes)`, `Resize { cols, rows }`, and `Close` so neither GPUI nor Tokio async workers ever block on OS PTY calls.
    - `close()` and `Drop` cleanly drop master PTY, terminate still-running child processes (`kill()` after short grace window), and reap exit status (`wait()`) on a background thread so zero zombies (Unix) or orphaned shells (Windows) remain.
  - **Acceptance tests:** Real cross-platform PTY integration tests in `crates/terminal` running on BOTH Windows and Linux CI: (a) spawn OS shell (`cmd.exe /C echo torii-pty-ok` on Windows; `/bin/sh -c 'printf torii-pty-ok'` on Unix), verify echoed bytes and clean exit status, (b) verify shell exit is detected promptly even when a background descendant process retains the slave PTY handle, (c) call `resize(120, 40)` on a live PTY without error, and (d) spawn a long-running shell command and verify `close()` terminates and reaps it cleanly within 2 seconds.

---

## Checkpoint 6 — `apps/desktop` M3 views, localization & Docker lab tests

- [x] **6.1 Update `assets/locales/en.toml` and `assets/locales/vi.toml` for Monitor and Local Shells**
  - **Scope:** `assets/locales/en.toml`, `assets/locales/vi.toml`, `apps/desktop/src/app/i18n.rs`.
  - **Invariants:**
    - Add natural, idiomatic English and Vietnamese entries for all Monitor cards, intervals, statuses (`Connecting`, `Connected`, `Checking`, `Paused`, `Unavailable`, `Failed`, `No NVIDIA GPU detected`), Local Shell actions (`Local Shell`, `Local Machine`, shell picker labels), and new Settings fields (`Default local shell`, `Default monitor interval`).
    - Respect the bilingual glossary (`trình quản lý khóa hệ thống (OS Keyring)`, `chuyển tiếp cổng`, `shell`, `bể kết nối dùng chung`).
  - **Acceptance tests:** `en_and_vi_catalogs_have_full_key_and_placeholder_parity` passes with zero missing keys or mismatched placeholders.

- [x] **6.2 Build `views/monitor/` native GPU chart dashboard and unlock `PaneTool::Monitor`**
  - **Scope:** `apps/desktop/src/views/monitor/mod.rs`, `apps/desktop/src/app/{workspace.rs,mod.rs}`, `apps/desktop/src/views/workspace/mod.rs`.
  - **Invariants:**
    - Unlock `PaneTool::Monitor` on remote workspace panes (keep only `Remote Desktop (M4)` disabled).
    - Render responsive scrollable Monitor dashboard (2 columns at `>= 760px`, 1 column when narrow) with System/Load header, CPU (`AreaChart` `0.0..=100.0` + expandable per-core bars), Memory/Swap (`AreaChart` `0.0..=100.0` + progress bars), Network RX/TX (`LineChart`/`AreaChart` + interface table), Disks (human-readable units + warning highlight `>= 85%`), Top Processes (read-only By CPU / By Memory toggle showing `—` for `None` BusyBox columns), and NVIDIA GPU cards (per-GPU chart + VRAM/temp/fan when `Available`, muted note when `Unavailable`, error banner when `Error`).
    - Every `gpui-kit` chart MUST use an explicit unique `ElementId` and disable appear-animation replay across live ticks so charts never flicker every 2 seconds.
    - Toolbar provides interval selector (`1s`/`2s`/`5s`/`10s`), Pause/Resume, and Retry; closing the monitor pane cancels `MonitorController` immediately without disconnecting the pooled SSH session; SSH reconnect resets sampler state cleanly.
  - **Acceptance tests:** Desktop unit tests for `PaneTool::Monitor` workspace transitions, unit formatting helpers (`B/s`, `KiB/s`, `MiB/s`, `GiB`), and `MonitorView` state transitions (`Connecting` -> `Connected` -> `Checking` -> `Unavailable` / `Failed` / `Paused`).

- [ ] **6.3 Integrate Local Shells into Workspace, Sidebar, Home, Servers, and Settings**
  - **Scope:** `apps/desktop/src/app/{state.rs,workspace.rs,mod.rs}`, `apps/desktop/src/views/{workspace,home,servers,settings}/mod.rs`, `apps/desktop/src/components/sidebar.rs`, `apps/desktop/src/main.rs`.
  - **Invariants:**
    - Generalize workspace tabs to support `WorkspaceTabTarget::Local { profile }` alongside `WorkspaceTabTarget::Remote { server_id, is_ephemeral }`.
    - Local tabs wire `LocalPtySession` into the exact same `TerminalEngine`, `TerminalView`, bounded output queue (`bounded_output_channel`, `OutputSender`, `OutputReceiver`), split reader/writer tasks, themes, scrollback search, paste protection, OSC 52, and Vietnamese IME; local panes allow horizontal/vertical local terminal splits and hide SSH-only tools (`SFTP`, `Monitor`, remote `Editor`).
    - Add quick **Local Shell** button in Sidebar and **Local Machine** card/row on `Home` and `Servers` (showing live green indicator dot when any local terminal tab is open + shell profile quick-pick menu).
    - Add **Default local shell** and **Default monitor interval** controls to `Settings` persisted through `AppSettings`.
    - Closing a local tab or exiting Torii tears down all active `LocalPtySession`s cleanly alongside `ForwardManager::shutdown()` and `SessionPool::shutdown()` with zero blocking calls on the GPUI thread.
  - **Acceptance tests:** Desktop unit tests covering local tab creation, splitting local panes, hiding SSH-only tools on local panes, preserving sibling tabs on close, and persisting M3 Settings fields; full `cargo test --workspace --all-targets` green on Windows and Linux CI.

- [ ] **6.4 Add live Linux monitoring Docker OpenSSH integration test**
  - **Scope:** `tests/integration/monitor_docker_lab.rs`, `apps/desktop/Cargo.toml` (`[[test]] name = "monitor_docker_lab"`).
  - **Invariants:**
    - Wire the cross-crate `monitor + ssh` Docker integration test strictly through `apps/desktop/Cargo.toml` (the composition root that already depends on `ssh` and `monitor`), never adding `monitor` to `crates/ssh/Cargo.toml` `[dependencies]` or `[dev-dependencies]` because `xtask` enforces sibling isolation across all dependency sections.
    - Add `#[ignore]` opt-in test (`TORII_DOCKER_SSH=1`) running `MonitorSampler` + `PooledCommandRunner` for two rounds (`Baseline` → `Status`) against the live Docker OpenSSH Linux container, asserting real hostname, OS release, CPU% in `0.0..=100.0`, `total_kib > 0`, non-empty disks/interfaces/top processes, and `GpuStatus::Unavailable` disabling GPU probe on the second round.
  - **Acceptance tests:** `cargo xtask quality` and `cargo test -p xtask` pass boundary checks cleanly, `cargo test --workspace --all-targets` compiles `monitor_docker_lab` cleanly, and opt-in `TORII_DOCKER_SSH=1 cargo test -p desktop --test monitor_docker_lab -- --ignored` passes when Docker is available.
