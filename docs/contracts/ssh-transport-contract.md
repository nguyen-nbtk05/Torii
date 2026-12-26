# SSH transport and SFTP contract

**English** · [Tiếng Việt](../vi/contracts/ssh-transport-contract.md)

Status: Approved for M1 and M2.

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

## 4. SFTP, port forwarding, and batch snippet specification for M2

### Pipelined SFTP, path safety, and symlink policy

`crates/ssh` implements `domain::traits::RemoteFileStore` over `PooledSession::open_subsystem("sftp")` using `russh-sftp` so SFTP transfers share the server's pooled SSH transport and `crates/editor` binds only to `crates/domain`.

- Pipelined file transfers use a `64 KiB` chunk size, up to `32` concurrent in-flight chunk requests per transfer, up to `3` concurrent queued file transfers in the transfer queue, and a maximum recursive directory depth of `64`. Every transfer honors an explicit `CancellationToken` between chunk dispatches and removes incomplete temporary files on failure or cancellation.
- Local download path validation rejects empty filenames, `.`, `..`, embedded `/` or `\`, NUL bytes, Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1` through `COM9`, `LPT1` through `LPT9`, and trailing dots or spaces), and any joined target path escaping the canonical local destination root (`CVE-2019-6111`).
- Recursive operations inspect entries with `lstat` and never follow symbolic links: recursive download and upload skip symlinks and record `symlinks_skipped` in the transfer summary, recursive delete unlinks only the symlink entry itself without descending into its target, and the SFTP browser displays symlink targets for explicit manual navigation.
- Atomic remote file writes create a sibling temporary file (`.torii-tmp-<uuid>`) in the target directory, stream full bytes, preserve the original POSIX mode via `setstat`, commit via `posix-rename@openssh.com` when replacing an existing destination (using standard SFTP rename only when creating a new destination; if the destination already exists and the server lacks `posix-rename@openssh.com`, the temporary file is removed and `DomainError::AtomicWriteUnavailable` is returned so the UI can prompt for an explicitly confirmed in-place fallback), and clean up the temporary file on any error or cancellation. In-place writes (`write_file_in_place`) run only on explicit caller opt-in after user confirmation.

### Port forwarding (-L, -R, -D)

- All saved and runtime port-forwarding rules default to bind address `127.0.0.1`; binding to non-loopback interfaces (such as `0.0.0.0` or `::`) requires explicit user opt-in and a prominent security warning in the UI because unauthenticated listeners expose internal SSH-reachable targets to the local network.
- Local forwards (`-L`) bind a local TCP listener and open one `direct-tcpip` channel per accepted connection; remote forwards (`-R`) register an inbound route on `SshClientHandler`'s `forwarded-tcpip` dispatcher, request `tcpip_forward` from the server, pipe accepted remote channels to the configured local target, and send `cancel_tcpip_forward` on stop or cancel; dynamic forwards (`-D`) run an RFC 1928 SOCKS5 `CONNECT` server (`NO AUTH`) handling IPv4, IPv6, and `DOMAINNAME` addresses over `direct-tcpip` so DNS resolves on the remote SSH host.
- `ForwardManager` subscribes to pooled session disconnect signals: dropping the underlying SSH session immediately tears down all dependent listeners and active streams, transitions rules to `Disconnected { reason }`, and restarts rules marked `auto_start_on_connect` only after the server reconnects.

### Concurrent batch snippet execution

- Snippet templates support single-pass `{{var}}` placeholders matching `[A-Za-z0-9_]+`; every placeholder must receive an explicit value before execution, and substituted values are never re-scanned for nested placeholders.
- `BatchSnippetRunner` runs rendered commands across selected servers via `PooledSession::open_exec` with default max concurrency `8`, default per-server timeout `60` seconds, per-server stdout/stderr capture capped at `1 MiB` (marking `truncated = true` when exceeded), and independent per-server and batch `CancellationToken` handles.
