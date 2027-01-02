<div align="center">

<img src="assets/icons/app-icon.svg" alt="Torii" width="112" height="112" />

# Torii

</div>

**English** · [Tiếng Việt](README.vi.md)

Torii is a cross-platform desktop SSH client and server management workspace built in Rust with GPUI and `gpui-kit`. It renders natively on the GPU without an embedded WebView or JavaScript runtime.

## Installation

Prebuilt binaries are published on [GitHub Releases](https://github.com/nguyen-nbtk05/Torii/releases), alongside signed APT and RPM repositories on [GitHub Pages](https://nguyen-nbtk05.github.io/Torii/) for updates through `apt upgrade` or `dnf upgrade`.

### Debian and Ubuntu (APT)

Add the signing key and APT source (requires `amd64` with `glibc` 2.39 or newer, such as Debian 13+ and Ubuntu 24.04+):

```bash
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://nguyen-nbtk05.github.io/Torii/pubkey.gpg | sudo gpg --dearmor --yes -o /etc/apt/keyrings/torii.gpg && sudo chmod a+r /etc/apt/keyrings/torii.gpg
echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/torii.gpg] https://nguyen-nbtk05.github.io/Torii/apt stable main" | sudo tee /etc/apt/sources.list.d/torii.list > /dev/null
sudo apt update && sudo apt install torii
```

### Fedora and RHEL (DNF / RPM)

Import the GPG key and save `torii.repo` into `/etc/yum.repos.d/` (requires `x86_64` with `glibc` 2.39 or newer, such as Fedora 40+ and RHEL 10+):

```bash
sudo rpm --import https://nguyen-nbtk05.github.io/Torii/pubkey.gpg
sudo curl -fsSL https://nguyen-nbtk05.github.io/Torii/rpm/torii.repo -o /etc/yum.repos.d/torii.repo
sudo dnf install torii
```

### Standalone archives and Windows

Download the 64-bit Windows installer (`-setup.exe`), Windows portable `.zip`, or Linux packages (`.AppImage`, `.deb`, `.rpm`, `.tar.gz`) from [GitHub Releases](https://github.com/nguyen-nbtk05/Torii/releases), and check file hashes against `SHA256SUMS.txt`.

Linux builds are compiled on Ubuntu 24.04 (`glibc` 2.39+ baseline) and need a Vulkan-capable GPU driver, Fontconfig, and Wayland or X11 libraries (`.deb` and `.rpm` pull these in automatically). On Windows, install the 64-bit Microsoft Visual C++ Redistributable if it is not already on the machine.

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
