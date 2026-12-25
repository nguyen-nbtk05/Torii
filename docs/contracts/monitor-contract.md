# Agentless server monitor contract

**English** · [Tiếng Việt](../vi/contracts/monitor-contract.md)

Status: Draft (exact probe command format, parser types, and sampling intervals will be finalized before M3 implementation).

## 1. Scope

This contract covers agentless telemetry collection over SSH for Linux and macOS servers, including CPU, memory, swap, filesystem capacity, network throughput, load averages, uptime, top processes, and optional NVIDIA GPU metrics.

## 2. Core invariants

- Monitoring installs no agent on target servers and runs every probe under `LC_ALL=C` and `LANG=C` via `/usr/bin/env /bin/sh -c '...'` so non-POSIX login shells (such as `fish` or `csh`) and non-English locales cannot break parsing.
- One sampling round gathers core OS sections in a single exec channel separated by unique full-line markers, while GPU probing (`nvidia-smi`) runs on a separate channel so a slow or missing GPU tool never stalls core metrics.
- When a server has no `nvidia-smi`, the monitor disables further GPU probes for the rest of that connection; reconnecting resets cached static metadata and counter baselines.
- CPU utilization and network rates come from counter deltas between consecutive rounds, with no `sleep` on the remote host. The first round records a baseline without emitting placeholder zero rates.
- Parsers are pure, stateless functions over raw text payloads, so Linux, BusyBox, macOS, and NVIDIA edge cases can be verified with deterministic unit tests.

## 3. Open design items

- Exact section marker syntax, per-channel command timeouts, and backoff strategy on transient SSH errors.
- Target ring-buffer history length for GPUI monitor charts and optional Windows SSH host support.
- Process list column fallback rules for minimal containers using BusyBox `ps`.
