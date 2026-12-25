# SSH transport and SFTP contract

**English** · [Tiếng Việt](../vi/contracts/ssh-transport-contract.md)

Status: Draft (concrete Rust traits, error enums, and retry/timeout budgets will be finalized before M1 implementation).

## 1. Scope

This contract covers SSH client connections, authentication methods, transports, shared connection pooling, SFTP file operations, and port forwarding (`-L`, `-R`, `-D`).

## 2. Core invariants

- Supported transports are direct TCP, `ProxyJump` over an existing SSH bastion (`direct-tcpip`), and SSH over WebSocket TLS for Cloudflare Access tunnels without requiring an external `cloudflared` binary.
- Authentication supports passwords, OpenSSH private keys (including encrypted keys and RSA/Ed25519 algorithms), and system SSH agents (OpenSSH named pipe on Windows and `SSH_AUTH_SOCK` Unix domain socket on Linux/macOS) without extracting private keys from the agent.
- Host-key verification runs before sending credentials. Unknown or changed host keys are never accepted automatically; they require explicit approval under the user's host-key policy.
- One pooled SSH connection per server multiplexes shell, exec, SFTP, monitor, and forwarding channels; borrowers never close the shared underlying transport directly.
- SFTP transfers pipeline concurrent chunk requests for throughput, cancel between chunks on request, and reject `.`, `..`, or path-escaping remote filenames (`CVE-2019-6111`).
- Keepalive probes detect dead connections within bounded intervals and tear down dependent jump-host chains on close or cancellation.

## 3. Open design items

- Concrete async SSH and SFTP library abstractions and cancellation token boundaries.
- Interactive Cloudflare Access SSO flow (opening the OS default browser with a loopback callback listener) alongside service-token headers.
- Exact SFTP chunk size, in-flight window limits, and recursive depth limits.
