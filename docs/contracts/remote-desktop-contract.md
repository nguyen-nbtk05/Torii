# Remote desktop contract

**English** · [Tiếng Việt](../vi/contracts/remote-desktop-contract.md)

Status: Draft (VNC/RDP driver traits, pixel formats, and input translation tables will be finalized before M4 implementation).

## 1. Scope

This contract covers native remote desktop sessions over open protocols (VNC and RDP) integrated directly into the GPUI desktop application.

## 2. Core invariants

- VNC and RDP implementations sit behind one remote-desktop driver interface exposing lifecycle phases (connecting, authenticating, connected, failed, closed), display/resolution metadata, decoded framebuffer updates, pointer/keyboard/scroll events, and bidirectional clipboard events.
- Remote desktop sessions can connect directly over TCP or tunnel through an existing SSH port forward managed by the transport layer.
- Frame decoding and network I/O run off the UI thread and pass decoded image buffers to the GPUI canvas without blocking user input.
- Proprietary remote desktop SDKs tied exclusively to Apple platforms are out of scope; integrations focus on open cross-platform protocols usable on Windows and Linux.

## 3. Open design items

- Pixel format negotiation, damage-region incremental updates, and GPU texture upload strategy in GPUI.
- Keyboard scancode and key-symbol mapping across Windows, Linux Wayland/X11, and remote Linux/Windows/macOS hosts.
- Multi-monitor selection, dynamic resize, and RDP audio/drive redirection scope.
