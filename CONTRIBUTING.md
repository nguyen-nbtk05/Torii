# Contributing to Torii

**English** · [Tiếng Việt](CONTRIBUTING.vi.md)

Bug reports, documentation updates, and pull requests are welcome. Read [system architecture](docs/architecture.md), [development roadmap](docs/roadmap.md), and [project agent instructions](AGENTS.md) before making structural changes.

## 1. Prerequisites and local setup

You need Git and a Rust toolchain supporting Edition 2024 with the `rustfmt` and `clippy` components installed.

Clone the repository and verify the baseline passes on your machine:

```bash
git clone https://github.com/nguyen-nbtk05/Torii.git
cd Torii
cargo xtask quality
cargo test --workspace --all-targets
```

## 2. Branching and pull requests

Target pull requests against `main` using one coherent scope per branch.

- Use descriptive prefixes: `feat/<feature>`, `fix/<bug>`, `refactor/<scope>`, `test/<scope>`, or `docs/<scope>`.
- Keep shared contract updates (`docs/contracts/`, `docs/vi/contracts/`, `crates/domain/`, and `xtask/policy.toml`) in dedicated pull requests instead of mixing them into unrelated feature work.
- Rebase onto the latest `main` before opening or updating a pull request, and delete the feature branch after merge.

## 3. Coding and security standards

- Preserve the downward crate dependency direction (`apps/desktop` to `crates/*` to `crates/domain`). Sibling crates under `crates/` must not depend directly on one another; bind cross-crate calls through traits in `crates/domain`.
- Return typed `Result<T, E>` errors with actionable context. Avoid `.unwrap()` and `.expect()` outside tests or statically proven invariants, and do not discard fallible I/O errors silently.
- Never log, print, serialize, or commit raw passwords, private keys, passphrases, or Cloudflare Access tokens. Store secrets only through the OS credential store or encrypted sync payloads.
- Keep unit tests deterministic with in-memory fakes, loopback mocks, or controlled local Docker labs under `tests/docker/`. Tests must never connect to arbitrary public Internet hosts.
- Name modules, crates, and identifiers by architectural role. Do not add product or brand prefixes to internal directories, files, or workspace crate names, and do not use temporary revision tags or trailing numeric counters.

## 4. Documentation and bilingual parity

- Keep English and Vietnamese documentation pairs synchronized in meaning, scope, and heading hierarchy.
- Write each Markdown prose paragraph on a single physical line separated by blank lines while keeping standard multi-line formatting for headings, lists, tables, blockquotes, and fenced code blocks.
- Follow [the documentation editorial guide](skills/documentation-editorial/SKILL.md) when editing maintained docs.

## 5. Required checks before submitting

Run all four checks from the repository root and confirm they exit with status `0` before pushing:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Pull requests require all four GitHub Actions jobs (`Code Quality`, `Linux Tests`, `Windows Tests`, and `PR checks`) to pass before merge.

## 6. Reporting issues and security vulnerabilities

Open a GitHub Issue for bugs or feature proposals, including your operating system, steps to reproduce, and relevant logs with any secrets removed.

Do not disclose security vulnerabilities (such as credential leaks, host-key verification bypasses, or SFTP path traversal) in public issues. Report them privately through GitHub Security Advisories on the repository.
