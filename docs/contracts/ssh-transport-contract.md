# SSH transport and SFTP contract

**English** · [Tiếng Việt](../vi/contracts/ssh-transport-contract.md)

Status: Approved for M1 (SFTP chunking, port forwarding, and batch snippet budgets remain Draft until M2).

## 1. Scope

This contract covers SSH client connections, authentication methods, transports, shared connection pooling, SFTP file operations, and port forwarding (`-L`, `-R`, `-D`).

## 2. Core invariants

- Supported transports are direct TCP, `ProxyJump` over an existing SSH bastion (`direct-tcpip`), and SSH over WebSocket TLS for Cloudflare Access tunnels without requiring an external `cloudflared` binary.
- Authentication supports passwords, OpenSSH private keys (including encrypted keys and RSA/Ed25519 algorithms), and system SSH agents (OpenSSH named pipe on Windows and `SSH_AUTH_SOCK` Unix domain socket on Linux/macOS) without extracting private keys from the agent.
- Host-key verification runs before sending credentials. Unknown or changed host keys are never accepted automatically; they require explicit approval under the user's host-key policy.
- One pooled SSH connection per server multiplexes shell, exec, SFTP, monitor, and forwarding channels; borrowers never close the shared underlying transport directly.
- SFTP transfers pipeline concurrent chunk requests for throughput, cancel between chunks on request, and reject `.`, `..`, or path-escaping remote filenames (`CVE-2019-6111`).
- Keepalive probes detect dead connections within bounded intervals and tear down dependent jump-host chains on close or cancellation.

## 3. Transport, authentication, and pooling specification for M1

### Transports, timeouts, and cancellation

`crates/ssh` implements asynchronous SSH over Tokio using `russh` with explicit `CancellationToken` propagation through TCP connect, WebSocket upgrade, SSH handshake, authentication, and channel open.

- Default operational budgets are 15 seconds for TCP or WebSocket connect, 15 seconds for SSH handshake, 30 seconds between keepalive probes, and 3 consecutive missed keepalive replies before declaring a session dead.
- `ProxyJump` resolves jump chains recursively through `ServerRepository`, rejects cycles with `DomainError::ProxyJumpCycle`, borrows or establishes each bastion through `SessionPool`, opens a `direct-tcpip` channel to the next hop, and tears down dependent channels on close or cancellation.
- `SessionPool` holds one authenticated session handle per `ServerId` and issues `PooledSession` handles for opening interactive shell channels (`open_shell` with PTY dimensions and `TERM`). Dropping a channel or `PooledSession` never closes the shared transport while other borrowers remain active.

### Host-key verification and authentication

- Host-key checks run inside `check_server_key` before sending any authentication payload. Lookups query `HostKeyRepository` for both exact `(host, port, algorithm)` rows and `host_pattern_kind = 'hashed_hmac_sha1'` rows whose HMAC-SHA1 matches the canonical OpenSSH target (`host` for port `22`, `[host]:port` otherwise) for `algorithm`, then compare SHA-256 fingerprints.
- Revoked host keys (`trust_state = 'revoked'`, including imported exact and hashed OpenSSH `@revoked` entries) are checked first and rejected unconditionally with `DomainError::HostKeyRevoked`, never offering `TrustAndSave` or `TrustOnce`.
- Unknown host keys invoke `HostKeyVerifier` and proceed on `TrustAndSave` (persisted to SQLite) or `TrustOnce` (kept in memory for the current run); `Reject` aborts with `DomainError::HostKeyRejected`.
- Changed host keys block automatic connection with `HostKeyCheckResult::Mismatch`, surfacing both stored and presented SHA-256 fingerprints, and proceed only on explicit `ReplaceStored` (which atomically removes all previously `trusted` exact and matching `hashed_hmac_sha1` rows for that host, port, and algorithm before saving the replacement key).
- System SSH agent auth connects to `\\.\pipe\openssh-ssh-agent` via Tokio named pipes on Windows and to `SSH_AUTH_SOCK` via Unix domain sockets on Linux and macOS, delegating signing requests without reading private key material.

### Cloudflare Access WebSocket TLS

- `WebSocketStreamAdapter` adapts `tokio-tungstenite` binary WebSocket frames into `tokio::io::AsyncRead` and `tokio::io::AsyncWrite` so `russh::client::connect_stream` runs directly over `wss://<hostname>` without invoking `cloudflared`.
- Service Token authentication attaches `CF-Access-Client-Id` and `CF-Access-Client-Secret` (loaded from `SecretStore`) to the WebSocket HTTP upgrade request.
- Interactive Browser SSO follows Cloudflare Access's CLI edge token transfer protocol: the client sends a no-redirect `HEAD` request to `https://<hostname>` with header `cf-access-metadata-request: true`, verifies the `cf-access-metadata` JWT against Cloudflare Access JWKS (`https://<auth_domain>/cdn-cgi/access/certs`) to obtain the Access auth domain, `aud`, and FedRAMP flag, generates an ephemeral NaCl box (X25519) keypair from the OS CSPRNG (never stored on disk), encodes its 32-byte public key with `base64url`, requests OS browser launch through a `UrlLauncher` trait to `/cdn-cgi/access/cli?edge_token_transfer=true&send_org_token=true&aud=<aud>&token=<base64url_client_pub>&redirect_url=<...>`, long-polls `GET https://login.cloudflareaccess.org/transfer/<base64url_client_pub>` (or `https://login.fed.cloudflareaccess.org/transfer/<base64url_client_pub>` for FedRAMP domains) under a bounded timeout and `CancellationToken` until HTTP 200 returns a standard base64-encoded ciphertext body (24-byte nonce prefix followed by NaCl box ciphertext) and a `base64url`-encoded 32-byte peer key in the `service-public-key` response header, base64-decodes both values, validates key and nonce lengths, decrypts locally with NaCl box using the ephemeral private key and `service-public-key`, unmarshals the decrypted JSON envelope (`{"app_token": "...", "org_token": "..."}`), selects the non-empty `app_token` (discarding `org_token` in M1), validates `app_token` signature against the Access JWKS along with its `aud` and unexpired `exp` claims, wraps `app_token` in `SecretString` (cached in memory or OS keyring as `cloudflare_jwt` with expiry), and authenticates the `wss://<hostname>` WebSocket HTTP upgrade with `Cf-Access-Token: <jwt>` and `Cookie: CF_Authorization=<jwt>`.

## 4. Open design items for M2

- Exact SFTP chunk size, in-flight pipeline window limits, and recursive directory depth limits.
- Listener lifecycle for local (`-L`), remote (`-R`), and dynamic SOCKS5 (`-D`) port forwards, plus concurrency limits for batch snippet execution.
