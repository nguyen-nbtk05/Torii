//! Native remote desktop protocol drivers (VNC and RDP) and input/keymap translation.

pub mod driver;
pub mod keymap;
pub mod rdp;
pub mod vnc;

pub use driver::{
    DirtyRect, FrameBuffer, LatestFrameMailbox, MAX_CLIPBOARD_BYTES, MAX_FRAMEBUFFER_DIMENSION,
    RemoteByteStream, RemoteConnectFuture, RemoteDesktopCommand, RemoteDesktopConnectionConfig,
    RemoteDesktopDriver, RemoteDesktopEvent, RemoteDesktopSessionHandle, RemoteSessionChannels,
    TlsTrustVerifier,
};
pub use keymap::{
    RdpKeyAction, RdpScancode, TranslatedKey, keysym_for_key, rdp_ctrl_alt_del_sequence,
    rdp_scancode_for_key, translate_key, unicode_char_to_keysym, vnc_ctrl_alt_del_sequence,
};
pub use rdp::{DisplayResizeScheduler, RdpDriver, clamp_and_fit_display_size};
pub use vnc::{EncodedRfbClipboard, VncDriver, decode_rfb_clipboard, encode_rfb_clipboard};
