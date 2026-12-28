# Remote desktop contract

**English** · [Tiếng Việt](../vi/contracts/remote-desktop-contract.md)

Status: Approved for M4.

## 1. Scope

This contract specifies native remote desktop sessions over open protocols (VNC over RFB 3.8 and RDP via IronRDP) rendered directly inside the GPUI desktop workspace on Windows and Linux while keeping protocol crates portable to macOS.

## 2. Core invariants

- VNC and RDP implementations sit behind one unified driver interface in `crates/remote` exposing lifecycle phases (`Connecting`, `Authenticating`, `Connected`, `Reconnecting`, `Failed`, `Closed`), display geometry metadata, packed `Bgra8` framebuffer updates, pointer/keyboard/scroll events, `Ctrl+Alt+Del`, audio mute controls, and bidirectional clipboard events.
- Remote desktop sessions can connect directly over TCP (`RemoteDesktopTransport::DirectTcp`) or tunnel through an existing SSH server (`RemoteDesktopTransport::SshTunnel { server_id }`) wired by `apps/desktop` without introducing any dependency from `crates/remote` onto `crates/ssh` or GPUI.
- Frame decoding, TLS/NLA handshakes, audio playback, drive redirection, and network I/O run strictly off the GPUI UI thread, delivering decoded frames through a single-slot mailbox so slow UI repaints never build up unbounded decoder memory.
- Proprietary remote desktop SDKs tied exclusively to Apple platforms are out of scope; integrations target open cross-platform protocols usable on Windows and Linux.

## 3. Driver architecture, framebuffer mailbox, and GPU memory

- `crates/remote` exposes `FrameBuffer` (`width`, `height`, packed `bgra: Vec<u8>` in `FramebufferFormat::Bgra8`, monotonic `generation: u64`, and optional dirty-rectangle bounds) paired with a bounded single-slot `LatestFrameMailbox`. Each new decoded frame replaces any unconsumed pending frame and wakes the UI view once so rendering stays responsive under 15–60 FPS video traffic without unbounded queueing.
- Protocol decoders convert incoming pixel buffers into packed `Bgra8` on background async/worker tasks so the GPUI canvas can construct `gpui::RenderImage` directly without performing per-pixel channel swizzling on the UI thread (IronRDP's `DecodedImage` outputs `PixelFormat::BgrA32` directly).
- **GPU VRAM release invariant:** `gpui::RenderImage` uploads textures into the window sprite atlas keyed by `ImageId`. The desktop remote-desktop canvas MUST invoke `window.drop_image(previous)` whenever swapping in a newer `Arc<RenderImage>` and on pane close or view drop so continuous streaming never leaks GPU VRAM.
- `RemoteDesktopSessionHandle` supports explicit non-blocking control operations (`send_input`, `send_clipboard`, `send_ctrl_alt_del`, `request_resize`, `set_audio_muted`, `request_refresh`, and `disconnect`) backed by explicit cancellation so closing a pane or exiting Torii terminates sockets and worker tasks cleanly without closing a borrowed SSH session pool transport.

## 4. Input translation and scaling

- `crates/remote/src/keymap.rs` provides a deterministic cross-platform key translation table mapping logical key names and physical key codes into both X11 KeySyms (`u32`, for VNC RFB key events) and AT Set 1 / RDP scancodes with extended-key flags (`(u8, bool)`, for RDP FastPath input), including modifiers, function keys (`F1`–`F12`), arrows, navigation cluster, `Ctrl+Alt+Del`, and Unicode fallback (`0x0100_0000 | codepoint` for VNC; `UnicodeKeyboardEvent` for RDP).
- The desktop canvas supports both `Fit` (aspect-ratio-preserving letterbox scaling with exact inverse pointer coordinate mapping clamped to remote desktop bounds) and `1:1` (native scrollable pixels) display modes, capturing keyboard focus and wheel/button events cleanly without stealing global workspace shortcuts unintentionally.

## 5. VNC protocol specification (RFB 3.8)

- `crates/remote/src/vnc/` wraps `vnc-rs` over any caller-provided `AsyncRead + AsyncWrite + Unpin + Send + 'static` stream under explicit connect timeout and cancellation.
- Negotiates RFB 3.8 pixel format and encodings (`Raw`, `CopyRect`, `ZRLE`, and `Tight` where supported), supports `None` and `VncAuth` password authentication (passing credentials strictly via `SecretString`), maintains a persistent framebuffer surface updated incrementally into `Bgra8`, handles desktop resize events and explicit full-refresh requests, and bridges RFB clipboard cut-text bidirectionally with a strict `1 MiB` payload cap: baseline RFB 3.8 cut-text specifies ISO 8859-1 (Latin-1). With the current `vnc-rs` string API, outgoing baseline text is limited to ASCII and other characters are replaced explicitly, including Latin-1 bytes `0x80..=0xFF`. Incoming text is already decoded by the driver and truncated on a UTF-8 character boundary. UTF-8 clipboard exchange activates when Extended Clipboard negotiation succeeds.

## 6. RDP protocol specification (IronRDP)

- `crates/remote/src/rdp/` wraps `ironrdp-connector`, `ironrdp-session`, `ironrdp-tokio`, `ironrdp-tls` (`rustls-ring`, zero OpenSSL dependency), `ironrdp-graphics`, `ironrdp-cliprdr`, `ironrdp-displaycontrol`, `ironrdp-rdpsnd`, `ironrdp-rdpsnd-native`, `ironrdp-rdpdr`, and `ironrdp-rdpdr-native` over any caller-provided async byte stream.
- Supports TLS and CredSSP/NLA authentication (`username`, optional `domain`, and `SecretString` password) and renders `DecodedImage` (`PixelFormat::BgrA32`) straight into `LatestFrameMailbox`.
- **Dynamic resize (`ironrdp-displaycontrol`):** When `enable_dynamic_resize` is active, store `MaxNumMonitors`, `MaxMonitorAreaFactorA`, and `MaxMonitorAreaFactorB` advertised by the server's `DISPLAYCONTROL_CAPS_PDU`. Desktop viewport changes are debounced (`>= 200 ms`), clamped to even pixel widths within per-axis RDP bounds (`200..=8192`), and constrained so total layout area does not exceed the server's advertised monitor-area limit (`MaxNumMonitors * MaxMonitorAreaFactorA * MaxMonitorAreaFactorB`) by scaling down while preserving aspect ratio (or declining with an explicit status reason if the limit cannot fit minimum dimensions).
- **Bidirectional clipboard (`ironrdp-cliprdr`):** Bridges UTF-16LE / UTF-8 text formats through `RemoteDesktopEvent::ClipboardReceived` and `send_clipboard` with a strict `1 MiB` decoded-text cap; `crates/remote` never calls host OS clipboard APIs directly.
- **Audio playback (`ironrdp-rdpsnd` + `ironrdp-rdpsnd-native`):** Built with `default-features = false` (pure-Rust PCM/ADPCM playback over `cpal`, requiring `libasound2-dev` on Linux CI without C `cmake` or `libopus`). Honors live mute toggling; when audio is disabled or no audio output device exists (such as headless Linux or CI), initialization degrades explicitly to `AudioStatus::Unavailable { reason }` rather than failing the RDP session.
- **Opt-in local folder redirection (`ironrdp-rdpdr` + `ironrdp-rdpdr-native`):** Strictly opt-in per profile (`shared_folders` empty by default). Before attaching each `SharedFolderRule`, `crates/remote` validates a non-empty share name without path separators or NUL bytes and checks canonical directory existence; missing folders surface an explicit per-share warning status rather than failing login, sharing filesystem roots (`/`, `C:\`) requires an explicit UI confirmation warning, `read_only = true` enforces read-only access where supported, and `shared_folders` stays device-local (excluded from cross-device E2EE sync so consent and host paths never carry silently to another machine). When applying a synced profile revision, local sharing permissions are retained only for the same profile and RDP peer. Changes to the protocol, host, port, linked server, transport, username, domain, or saved TLS fingerprint clear sharing permissions and require renewed local consent.

## 7. Security, TLS verification, and transport decoupling

- **RDP TLS certificate verification:** Torii never silently ignores server certificate mismatches. During TLS negotiation, `crates/remote` computes the peer X.509 certificate SHA-256 fingerprint, compares it against `RemoteDesktopProfile.tls_fingerprint_sha256`, requests explicit TOFU confirmation via an async verifier callback when no fingerprint is stored yet, and fails closed with `DomainError::RemoteDesktopTlsMismatch` when a stored fingerprint changes. The profile editor displays the stored fingerprint and lets the user clear it explicitly, revoking local sharing consent on save before another TOFU verification. Network connection timeouts exclude the user’s confirmation wait.
- **Credential isolation:** VNC and RDP passwords are stored exclusively under `SecretKind::RemoteDesktopPassword` in `SecretStore` (or `SessionSecretCache` for ephemeral sessions), masked in UI inputs, cleared from input buffers after save, and never written to SQLite or logs.
- **SSH tunnel decoupling:** When `RemoteDesktopTransport::SshTunnel { server_id }` is configured, `apps/desktop` borrows the pooled SSH session (or opens an ephemeral loopback tunnel targeting the profile's remote `host:port`), hands the resulting byte stream or loopback socket to `crates/remote`, and tears down only the tunnel channel when the remote desktop pane closes. If the referenced `server_id` no longer exists, connection fails cleanly with `DomainError::NotFound`.

## 8. Test expectations

- Deterministic unit tests in `crates/remote` cover X11 KeySym and RDP scancode `keymap` tables, `LatestFrameMailbox` stale-frame coalescing, loopback RFB 3.8 mock server handshake/auth/framebuffer/input/Latin-1 clipboard/cancellation, RDP TLS fingerprint verification (match, TOFU prompt, mismatch rejection), Display Control per-axis + `DISPLAYCONTROL_CAPS_PDU` monitor-area resize clamping and debouncing, CLIPRDR `utf16le` codec and `1 MiB` size cap, RDPSND graceful fallback on headless hosts, and RDPDR shared-folder validation.
- Desktop unit tests verify `PaneTool::RemoteDesktop` workspace transitions and `Fit`/`1:1` inverse pointer coordinate math.
- Optional opt-in local Docker VNC/RDP integration suites (`tests/docker/vnc/`, `tests/docker/rdp/`, `tests/integration/remote_docker_lab.rs`) bind exclusively to `127.0.0.1` and stay `#[ignore]` during headless CI.
