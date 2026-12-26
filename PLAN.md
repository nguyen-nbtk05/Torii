# Milestone M1 execution plan

**English** · [Tiếng Việt](PLAN.vi.md)

This file tracks the implementation sequence, crate choices, and verification status for the active milestone (closing M0 and completing M1). Authoritative specifications live in [system architecture](docs/architecture.md), [development roadmap](docs/roadmap.md), and the three approved M1 contracts: [storage and secrets](docs/contracts/storage-and-secrets-contract.md), [SSH transport](docs/contracts/ssh-transport-contract.md), and [terminal and editor](docs/contracts/terminal-and-editor-contract.md). Once M1 passes on Windows and Linux CI, this file will be replaced with the M2 plan.

## Locked decisions for M1

- Core crate stack: `gpui-kit` (GPUI + `gpui-component`), `russh` + `tokio-tungstenite`, `alacritty_terminal`, `rusqlite` (`bundled`), and `keyring`.
- Missing OS keyring fallback on minimal Linux: return `DomainError::KeyringUnavailable` on persistent writes, never write plaintext secrets to disk, and allow ephemeral in-memory session credentials or system SSH agent auth.
- Host-key management: store keys in the SQLite `host_keys` table with `exact` and `hashed_hmac_sha1` host patterns plus `trusted` and `revoked` states (prompt on unknown, block with MITM warning on mismatch, unconditionally reject revoked keys), plus one-way import from `~/.ssh/known_hosts` with monotonic revocation for supported exact and `|1|` hashed entries and fail-closed rollback on any unsupported `@revoked` pattern (including wildcard `*`/`?`, negated `!`, or malformed hashes).
- Cloudflare Access WebSocket TLS: ship both Service Token headers and Interactive Browser SSO (Cloudflare Access CLI edge token transfer with `cf-access-metadata-request: true`, JWKS verification, long-polling `login.cloudflareaccess.org/transfer/<pub>` with `service-public-key` NaCl box decryption, and `Cf-Access-Token` + `Cookie: CF_Authorization=...` WebSocket headers) in M1.
- Desktop UI scope for M1: left navigation sidebar (`Home`/Quick Connect, `Servers`/Folders, `Identities`, `Settings`) and a multi-tab SSH workspace with `en` and `vi` localization from `assets/locales/` plus Vietnamese IME support. Split panes are deferred to early M2.
- Two-layer SSH tests: default tests run against in-process loopback `russh::server` and WebSocket-to-SSH mocks inside `cargo test --workspace` on both Windows and Linux CI; opt-in tests use `tests/docker/sshd/` to verify real OpenSSH interoperability.

## Implementation checklist

- [x] 1. Close M0 and publish M1 plan: approve M1 slices of the three bilingual contracts, mark M0 completed and M1 in progress on the roadmap, and add `PLAN.md` and `PLAN.vi.md`.
- [x] 2. Build `crates/domain`: domain models (`ServerProfile`, `Folder`, `Identity`, `HostKeyRecord`, `AppSettings`, `TerminalSettings`), zeroizing redacted `SecretString`, `DomainError` hierarchy, and cross-crate traits (`SecretStore`, repositories, `HostKeyVerifier`, SSH session handles).
- [x] 3. Build `crates/storage`: `rusqlite` (`bundled`) on a dedicated background worker thread, `PRAGMA user_version = 1` migration with typed non-secret JSON columns, corruption quarantine into distinct `torii.db.corrupt.<utc_timestamp>` (`-wal`, `-shm`) files, `OsKeyringSecretStore` + `SessionSecretCache`, CRUD repositories (including atomic `ReplaceStored` across exact and hashed rows), and one-way `~/.ssh/known_hosts` importer enforcing monotonic revocation and fail-closed rejection of any unsupported `@revoked` pattern (wildcard, negated, or malformed).
- [x] 4. Build `crates/ssh` (TCP, ProxyJump, Agent, Pool, and tests): direct TCP, recursive `ProxyJump` over `direct-tcpip` with cycle detection, password/OpenSSH key/SSH agent auth (Windows named pipe and Unix `SSH_AUTH_SOCK`), pre-auth host-key verification matching exact and hashed entries with revocation enforcement, `SessionPool` + keepalive, loopback `russh::server` tests, and `tests/docker/sshd/` lab.
- [ ] 5. Build `crates/ssh` (Cloudflare Access WebSocket TLS): `WebSocketStreamAdapter` over `tokio-tungstenite`, Service Token auth, Interactive Browser SSO via Cloudflare Access CLI edge token transfer (metadata `HEAD` + JWKS verification + `login.cloudflareaccess.org/transfer/<pub>` long-poll + `service-public-key` NaCl box decryption + `Cf-Access-Token` and `Cookie: CF_Authorization=...`), and loopback WebSocket-to-SSH tests.
- [ ] 6. Build `crates/terminal`: headless `alacritty_terminal` engine, immutable 24-bit RGB `TerminalFrameSnapshot`, bounded backpressure channel, scrollback search, multi-line paste protection, OSC 52 policy, and bundled TOML themes in `assets/themes/`.
- [ ] 7. Build `apps/desktop` and CI updates: install Linux native dependencies for `gpui-kit` in `.github/workflows/test.yml`, load `assets/locales/{en,vi}.toml`, wire the Tokio async bridge, build `home`, `servers`, `identities`, `workspace`, `terminal` (with Vietnamese IME), `settings`, host-key/paste dialogs, and verify on Windows and Linux.

## Verification gate per checkpoint

Run all four checks from the repository root before each commit:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Run the optional real OpenSSH Docker lab when verifying OpenSSH interoperability (from step 4 onward):

```bash
docker compose -f tests/docker/sshd/docker-compose.yml up -d --build
TORII_DOCKER_SSH=1 cargo test --test ssh_docker_lab -- --ignored
docker compose -f tests/docker/sshd/docker-compose.yml down -v
```
