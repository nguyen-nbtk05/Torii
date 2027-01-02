# Agentless server monitor contract

**English** · [Tiếng Việt](../vi/contracts/monitor-contract.md)

Status: Approved for M3.

## 1. Scope

This contract covers agentless telemetry collection over SSH for Linux and macOS servers, including CPU, memory, swap, filesystem capacity, network throughput, load averages, uptime, top processes, optional host battery telemetry, and optional NVIDIA GPU metrics.

## 2. Core invariants

- Monitoring installs no agent on target servers and runs every probe via `/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '...'` so non-POSIX login shells (such as `fish`, `csh`, or `tcsh`) and non-English locales cannot break execution or parsing.
- One sampling round gathers core OS sections in a single exec channel separated by unique full-line markers, while GPU probing (`nvidia-smi`) runs on a separate channel so a slow or missing GPU tool never stalls core metrics.
- When a server has no `nvidia-smi`, the monitor disables further GPU probes for the rest of that connection; reconnecting resets cached static metadata and counter baselines.
- CPU utilization and network rates come from counter deltas between consecutive rounds, with no `sleep` on the remote host. The first round records a baseline without emitting placeholder zero rates.
- Parsers are pure, stateless functions over raw text payloads, so Linux, BusyBox, macOS, and NVIDIA edge cases can be verified with deterministic unit tests.

## 3. Probe protocol, parsing, and sampling specification for M3

### Cross-crate boundary and dual-channel probes

`crates/monitor` runs remote commands exclusively through `domain::traits::CommandRunner` (implemented by `crates/ssh` over `PooledSession::open_exec`) so monitoring never depends directly on `crates/ssh` or GPUI and never closes a borrowed pooled SSH transport.

- Every probe invokes `/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '...'` with immediate stdin EOF so non-POSIX login shells (including `csh`, `tcsh`, and `fish`) and non-English locales cannot reject the command syntax, alter output formatting, or stall the channel.
- Core OS sections are emitted inside a single exec channel delimited by exact full-line markers `===TORII_SECTION:<name>===` (`platform`, `uptime`, `cpu`, `mem`, `loadavg`, `disks`, `mounts`, `net`, `procs-cpu`, `procs-mem`, `battery`, plus `hostname` and `os-release` fetched once per connection until non-empty). Any stray shell preamble or MOTD lines before the first marker are ignored.
- Optional host battery telemetry is collected in the `battery` section from Linux `/sys/class/power_supply/*` (filtering to present `type=Battery` supplies and ignoring peripheral `scope=Device` batteries) and macOS `pmset -g batt`. Hosts without a system battery emit an empty `batteries` list and the desktop UI omits the battery card completely rather than showing placeholder zeroes or unavailable notices.
- GPU telemetry runs on an independent asynchronous exec task (never blocking core OS round publication on a `join`) invoking `/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '...'` around `nvidia-smi --query-gpu=driver_version,uuid,name,memory.total,memory.used,utilization.gpu,utilization.memory,temperature.gpu,fan.speed --format=csv,noheader,nounits`, emitting the sentinel `===TORII_NO_GPU===` when `nvidia-smi` is absent. Overlapping GPU probes are prevented while an earlier probe is still in flight; once `RemoteOsKind::Darwin` or `===TORII_NO_GPU===` is observed, further GPU probes are disabled until `reset_connection()` runs after a reconnect; transient `nvidia-smi` runtime errors surface explicitly as `GpuStatus::Error` rather than misleading zeroes.
- Each exec channel enforces a per-round timeout of `max(10s, interval * 2)` and caps combined stdout and stderr capture at `1 MiB` (`1,048,576` bytes).

### Target platforms, read-only scope, and BusyBox fallbacks

- M3 supports Linux (`/proc` and BusyBox containers), macOS (`Darwin` using `sysctl`, `vm_stat`, `df`, `netstat`, and BSD `ps`), and optional NVIDIA GPUs. Monitoring in M3 is strictly read-only: top processes support toggling between CPU and memory sort order without remote signal/kill execution.
- Hosts that cannot run the POSIX status script (such as Windows OpenSSH servers or restricted `internal-sftp` accounts) transition to `MonitorPhase::Unavailable` when the SSH session remains alive after an empty core probe; polling stops automatically without reconnect loops and exposes a manual Retry action. `RemoteOsKind` reserves a `Windows` variant so optional Windows OpenSSH probes can plug in later without modifying POSIX parsers or desktop views.
- On minimal containers using BusyBox `ps` where `%CPU` or `%MEM` columns are absent, missing per-process numeric fields stay `None` (rendered as `—` in the UI) instead of fabricated zeroes, and both CPU and memory process lists derive cleanly from the available `ps` output. Disk filtering skips virtual pseudo-filesystems (`tmpfs`, `devtmpfs`, `squashfs`, `proc`, `sysfs`) and non-root `overlay` mounts while preserving the `/` root mount even when backed by `overlay` inside containers. On macOS, `vm_stat` page sizes are parsed dynamically from the `page size of <bytes> bytes` header so both Intel (`4096`) and Apple Silicon (`16384`) report accurate memory totals.

### Sampling cadence, ring buffer, and error backoff

- Default sampling interval is `2` seconds (persisted in `AppSettings.monitor` with selectable UI presets `1s`, `2s`, `5s`, and `10s`, plus Pause and Resume). After the initial `Baseline` round, the sampler waits only `1` second before capturing the second round so real CPU and network delta rates appear quickly without sleeping on the remote host.
- Counter deltas clamp utilization to `0.0..=100.0`, handle counter resets or wraparound with saturating subtraction, and prefer remote `/proc/uptime` elapsed time when available (falling back to monotonic client `Instant` deltas on macOS).
- `MonitorRingBuffer` retains valid samples up to the configured `AppSettings.monitor.history_capacity` (default `120`, ~4 minutes at `2` seconds, configurable within `10..=600`) covering CPU%, Memory%, total Network RX/TX rates, and per-GPU utilization; failed or timed-out rounds never append synthetic zero points.
- A single timeout while the SSH link remains active enters `MonitorPhase::Checking { since_ms }` preserving the last valid readings; repeated transient errors transition to `MonitorPhase::Failed` and back off linearly using `min(30s, 5s * failures)`, resetting to zero failures on the next valid sample.
