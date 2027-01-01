# Security policy

## Supported versions

Security fixes are maintained on the `main` branch and included in active `0.1.x` releases.

| Version | Supported |
| --- | --- |
| `0.1.x` / `main` | Yes |

## Reporting a vulnerability

Do not open public GitHub issues, pull requests, or discussions for suspected security vulnerabilities.

Report vulnerabilities privately through [GitHub Security Advisories](https://github.com/nguyen-nbtk05/Torii/security/advisories/new) with reproduction steps, affected platform and version, potential impact, and any suggested mitigation.

Maintainers aim to acknowledge private reports within 72 hours, confirm impact during triage, and coordinate a patched release before public disclosure.

## Security architecture and scope

Torii enforces explicit security boundaries across local storage, remote transport, file transfer, and cross-device sync:

- Secrets such as SSH passwords, private key passphrases, Cloudflare Access tokens, remote desktop passwords, and sync credentials are kept out of SQLite plaintext and stored exclusively in the OS credential store or an opt-in Argon2id + XChaCha20-Poly1305 encrypted local vault, as specified in the [storage and secrets contract](docs/contracts/storage-and-secrets-contract.md).
- SSH connections require explicit host-key verification and support TOFU or pinned verification for remote desktop TLS certificates, as defined in the [SSH transport contract](docs/contracts/ssh-transport-contract.md) and [remote desktop contract](docs/contracts/remote-desktop-contract.md).
- SFTP transfers normalize POSIX paths and reject path-traversal entry names (`.`, `..`, or path-escaping segments) before touching the local filesystem.
- End-to-end encrypted sync encrypts records client-side with a user-held passphrase before writing to WebDAV, S3-compatible, or Git remotes.

## Out of scope

The following scenarios fall outside Torii's threat model unless caused by a bug in Torii itself:

- Physical or privileged local compromise of an already unlocked user desktop session or OS keyring.
- Vulnerabilities resulting from user-approved insecure choices such as accepting an untrusted host key or disabling TLS certificate verification on a remote desktop profile.
- Denial-of-service conditions caused solely by untrusted local input files without security boundary violation.
