# Project Agent Instructions

## Project

Torii is a native, cross-platform desktop SSH and server workflow client written in Rust with a GPU-accelerated UI, prioritizing Windows and Linux while keeping the architecture portable to macOS.

Core capabilities planned for the workspace cover:

- SSH client, SFTP file transfer, SSH agent integration, ProxyJump, port forwarding (`-L`, `-R`, `-D`), and Cloudflare Access over WebSocket TLS
- Native GPU-accelerated terminal emulation for remote SSH sessions and local shells (Windows ConPTY and Unix PTY)
- Lightweight built-in remote/local code editor for quick edits and save-back over SFTP
- Agentless server monitoring over SSH (CPU, memory, disk, network, processes, and NVIDIA GPUs)
- Remote desktop sessions over VNC and RDP
- Local SQLite persistence, OS keyring secret storage, backup/restore, and end-to-end encrypted sync

All changes must preserve clear boundaries between domain state, protocol/engine logic, and desktop UI presentation.

---

## Core Technology

Use the technologies selected by the project:

- Rust (Edition 2024, Cargo Workspace resolver 3)
- GPUI and `gpui-kit` (`gpui-component`) for native GPU desktop UI without an embedded WebView
- Async Rust (`tokio`) for network I/O, SSH/SFTP, monitoring probes, and remote desktop streams
- `xtask` (pure Rust workspace member) for repository quality checks and CI helpers

Do not introduce embedded WebView shells, JavaScript/Node runtimes, or competing GUI frameworks unless an approved architectural change explicitly requires it.

---

## Branch Model

`main` is the primary branch.

For solo development, small coherent checkpoints may be committed directly to `main` after passing all local checks. For larger features, risky refactors, or shared contract updates, create a short-lived branch from the latest `main`.

Naming conventions for branches:

- `feat/<feature>` for new functionality
- `fix/<bug>` for bug fixes
- `refactor/<scope>` for behavior-preserving refactors
- `test/<scope>` for integration, Docker lab, or benchmark work
- `docs/<scope>` for documentation-only changes

Examples:

```text
feat/ssh-connection-pool
feat/sftp-transfer-pipeline
feat/agentless-monitor
fix/conpty-resize
refactor/storage-schema
```

One branch should represent one coherent feature or checkpoint.

Do not create branches named after team members.

---

## Architecture Boundaries

The workspace follows a two-tier brand-agnostic monorepo layout (`apps/` + `crates/`) whose dependency direction points strictly downward from presentation to protocol/storage crates and down to the leaf domain contract crate:

```text
crates/domain (pure domain models, shared traits, typed errors)
    ↑
crates/{storage, sync, ssh, terminal, editor, monitor, remote}
    ↑
apps/desktop (GPUI + gpui-kit composition root)
```

Lower-level layers must never depend on UI or application orchestration layers, and sibling crates under `crates/` must not depend directly on one another (bind cross-capability interactions through traits in `crates/domain`).

The full planned directory tree and current repository state are maintained in [docs/architecture.md](docs/architecture.md) (Vietnamese counterpart: [docs/vi/architecture.md](docs/vi/architecture.md)).

### Domain Models and Storage

Shared domain contracts (server profiles, folders, identities, snippets, forwarding rules, settings, and storage schemas) must not be modified casually from an unrelated feature branch merely to simplify one implementation.

If a shared contract is genuinely insufficient:

1. Stop the feature-specific workaround.
2. Describe the missing requirement clearly.
3. Update the relevant contract under `docs/contracts/` and implement the shared change in a dedicated commit or branch.
4. Merge that change into `main`.
5. Rebase any open feature branches onto `main`.

### Shared Session and Resource Ownership

SSH connections, pooled channels, PTY handles, and database handles have explicit ownership and cancellation semantics.

Consumers borrowing a pooled SSH connection must not silently close the underlying transport or spawn duplicate unmanaged connections when a shared session pool is provided.

UI components must never open raw TCP sockets, invoke blocking filesystem/SQLite I/O on the UI thread, or duplicate protocol parsing logic that belongs in core or engine layers.

---

## Error Handling

Never swallow errors silently in production code (for example via careless `let _ = ...` on fallible I/O or broad error erasure).

Avoid `.unwrap()` and `.expect()` in library and runtime application code outside tests or statically proven invariants; return typed `Result<T, E>` values with actionable context.

Recoverable per-channel or per-probe failures (such as an unavailable `nvidia-smi` command on a server) must be surfaced explicitly as structured status rather than silently converted into misleading healthy values.

---

## Security Rules

Never log, print, serialize into telemetry, or commit raw passwords, private key material, passphrases, session cookies, or Cloudflare Access service-token secrets.

Store secrets exclusively in the OS credential store (Windows Credential Manager, Linux Secret Service, macOS Keychain) or encrypted sync payloads as defined by the storage contract.

Unit tests must never connect to arbitrary public Internet servers or real user infrastructure.

Use deterministic unit tests, in-memory fakes, loopback mocks, or controlled local Docker `sshd` / VNC / RDP containers for live integration tests.

Protect SFTP downloads and recursive transfers against path traversal (rejecting `.`, `..`, and path-escaping remote entry names).

---

## Testing Rules

Every functional change must include tests appropriate to its behavior, covering both success paths and failure, timeout, or cancellation paths.

Keep unit tests inside the owning crate alongside the module under test; place cross-crate integration suites (`tests/integration/`), immutable fixtures (`tests/fixtures/`), and controlled local Docker `sshd`/VNC/RDP labs (`tests/docker/`) under root `tests/`.

During development, run targeted crate tests first.

Before considering a checkpoint complete, run:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace
```

Do not merge a feature with failing relevant tests, compiler/clippy warnings, or a failing quality check.

---

## Commit Rules

Commit when a coherent implementation checkpoint is complete and its relevant tests pass.

Do not commit every trivial edit, and do not combine unrelated work into one commit.

Examples of coherent checkpoints:

- one domain model or migration group
- one SSH transport or SFTP operation unit
- one agentless monitor parser set
- one terminal/editor component
- one documentation contract or CI workflow update

---

## Pull Request Rules

When working on a feature branch, it may be proposed for merge into `main` when:

- the intended feature scope is complete
- formatting, Clippy, and `cargo xtask quality` pass cleanly
- targeted tests and the full workspace test suite pass on Linux and Windows
- no unrelated files are modified
- shared contracts were not modified accidentally
- the branch is based on a sufficiently current `main`

CI must pass before merge.

After merge, delete the completed feature branch.

---

## Shared Contract Changes

Shared contracts include:

- files under `docs/contracts/` and `docs/vi/contracts/`
- `crates/domain/` (shared domain models, error types, and cross-crate traits)
- database schema migrations and secret-store interfaces in `crates/storage/`
- `xtask/policy.toml`

Feature branches must not casually modify shared contracts; prefer a dedicated branch and PR when a shared contract must evolve.

---

## Agent Working Procedure

Before implementing a task:

1. Read this file.
2. Read the relevant contract under `docs/contracts/`.
3. Read the current implementation from the repository.
4. Identify which files the task legitimately owns.
5. Identify shared contracts the task must not change.
6. Implement the smallest coherent solution.
7. Add or update deterministic tests.
8. Run targeted tests.
9. Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask quality`, and `cargo test --workspace`.
10. Review `git status` and `git diff` for unrelated modifications.
11. Commit only after the checkpoint is coherent and all checks pass.
12. Push directly to `main` (or open a PR into `main` when using a feature branch) only after the checkpoint or feature scope is complete.

If a requested feature conflicts with an existing shared contract, do not silently work around the contract; surface the conflict first.

---

## Project Roadmap

The current implementation roadmap is maintained in [docs/roadmap.md](docs/roadmap.md) (Vietnamese counterpart: [docs/vi/roadmap.md](docs/vi/roadmap.md)).

Before planning work that spans multiple features or milestones:

1. Read `docs/roadmap.md`.
2. Identify the active milestone and dependencies.
3. Confirm whether the requested work belongs to an existing feature branch or requires a new branch.
4. Follow the relevant contract and skill for implementation details.
5. Do not infer project progress from directory structure alone; verify against actual source code, tests, and git history.

The roadmap describes sequencing and milestone status; it does not override `AGENTS.md`, `docs/contracts/`, repository source code, or passing tests.

---

## Naming and Versioned Contracts

These rules apply to Rust identifiers (variables, parameters, fields, constants, functions, structs, enums, traits, type aliases, modules, tests), crate names, directory names, filenames, CLI commands, and maintained documentation.

Do not place a product or brand prefix (such as a temporary project name) in front of folder names, source filenames, or internal workspace crate names; name directories, files, and crates strictly after their architectural role (for example `apps/desktop`, `crates/domain`, `crates/ssh`, `src/sampler.rs`), and keep product branding isolated to user-facing display metadata and the `[[bin]]` configuration of `apps/desktop`. Name the leaf domain crate `crates/domain` rather than `crates/core` so it never shadows Rust's built-in `::core` crate.

Name each item for its responsibility, action, scope, or supported behavioral difference. Do not distinguish implementations with temporary work or revision codes such as V1, R2, Rev3, CP1, D01, Q03, or Stage4, and do not use trailing number counters such as `client2` or `session3` to distinguish otherwise equivalent items. A number may remain when it expresses real technical meaning, such as a protocol or standard version (`ssh2`, `socks5`, `ipv4`, `ipv6`, `sha256`, `ed25519`, `utf8`, `rfc4253`), HTTP status code, or explicit schema identifier.

Do not replace a revision code with a vague time label such as New, Latest, Final, or Updated. Use Legacy only when a component actually supports historical behavior that remains in scope.

When multiple representations remain supported, name each by its domain difference and select its contract explicitly through a field, enum variant, schema version number, or registry key.

Before changing a public identifier, update every import, reference, test, and maintained document consistently.

Run `cargo xtask quality naming` before committing. Configure frozen paths and narrow, reasoned exceptions in `xtask/policy.toml`; never add blanket directory exemptions.

---

## Documentation Conventions and Bilingual Parity

Keep behavior with the same responsibility in one cohesive module rather than splitting arbitrarily by file length alone.

Write each Markdown prose paragraph on one physical line, separated from the next paragraph by a blank line. Apply this rule to both English and Vietnamese documentation while preserving multi-line structure for headings, lists, tables, blockquotes, and fenced code blocks.

Keep permanent documentation focused on current system behavior, architecture, contracts, and main milestone status. Do not embed temporary work codes (`V01`, `V02`, `CP1`, `CP2`), pull-request numbers, or implementation diaries inside maintained documentation.

Integrate behavioral updates into existing sections and revise or remove superseded statements instead of appending contradicting sections.

Maintain English and Vietnamese documentation pairs with equivalent meaning, scope, heading structure, and limitations. Vietnamese documentation must use natural technical Vietnamese, explain unavoidable technical terms on first use, and preserve literal code identifiers, commands, paths, protocol names, and standard names.

Follow [the documentation editorial skill](skills/documentation-editorial/SKILL.md) whenever creating, editing, synchronizing, or reviewing maintained documentation, and verify with `cargo xtask quality`.
