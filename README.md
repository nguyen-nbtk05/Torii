<div align="center">

<img src="assets/icons/app-icon.svg" alt="Torii" width="112" height="112" />

# Torii

</div>

**English** · [Tiếng Việt](README.vi.md)

Torii is a cross-platform desktop SSH client and server management workspace built in Rust with GPUI and `gpui-kit`. It renders natively on the GPU without an embedded WebView or JavaScript runtime.

## Building from source

You need Git and a Rust toolchain that supports Edition 2024, along with `rustfmt` and `clippy`.

Run the workspace checks from the repository root:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

`cargo xtask quality` is pure Rust and checks naming rules, links, and English/Vietnamese heading parity.

Prebuilt Windows portable archives require the 64-bit Microsoft Visual C++ Redistributable if it is not already installed on the host machine.

## Documentation

| Topic | Document |
| --- | --- |
| Workspace layout and crate dependency rules | [System architecture](docs/architecture.md) |
| Milestone sequence and acceptance criteria | [Development roadmap](docs/roadmap.md) |
| Local SQLite storage, OS keyring, backups, and E2EE sync | [Storage and secrets contract](docs/contracts/storage-and-secrets-contract.md) |
| SSH transports, auth, pooling, SFTP, and port forwarding | [SSH transport contract](docs/contracts/ssh-transport-contract.md) |
| Agentless SSH probes and metric parsing | [Monitor contract](docs/contracts/monitor-contract.md) |
| Terminal emulation, local PTY, and built-in code editor | [Terminal and editor contract](docs/contracts/terminal-and-editor-contract.md) |
| VNC and RDP session drivers | [Remote desktop contract](docs/contracts/remote-desktop-contract.md) |
| Branching, testing, and coding rules | [Project agent instructions](AGENTS.md) |
| Contributing workflow and pull request checks | [Contributing guide](CONTRIBUTING.md) |
| Vulnerability reporting and security boundaries | [Security policy](SECURITY.md) |

## License

MIT, see [LICENSE](LICENSE) and [Cargo.toml](Cargo.toml).
