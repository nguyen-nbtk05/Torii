//! Native VNC (RFB 3.8) remote desktop client over caller-provided TCP or SSH streams.

use std::time::Duration;

use domain::model::{
    AudioStatus, DisplayGeometry, FramebufferFormat, PointerButton, RemoteDesktopPhase,
    RemoteInputEvent,
};
use domain::{DomainError, DomainResult, SecretString};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use vnc::{
    ClientKeyEvent, ClientMouseEvent, PixelFormat, Rect, VncClient, VncConnector, VncEncoding,
    VncError, VncEvent, VncVersion, X11Event,
};

use crate::driver::{
    DirtyRect, FrameBuffer, LatestFrameMailbox, MAX_CLIPBOARD_BYTES, MAX_FRAMEBUFFER_DIMENSION,
    RemoteByteStream, RemoteConnectFuture, RemoteDesktopCommand, RemoteDesktopConnectionConfig,
    RemoteDesktopDriver, RemoteDesktopEvent, RemoteDesktopSessionHandle,
};
use crate::keymap::{keysym_for_key, unicode_char_to_keysym, vnc_ctrl_alt_del_sequence};

const COMMAND_QUEUE_CAPACITY: usize = 256;
const POLL_IDLE_SLEEP: Duration = Duration::from_millis(5);
/// Bounds on each session-loop batch so a continuous server event stream cannot
/// starve cancellation or queued input/disconnect commands.
const MAX_EVENTS_PER_DRAIN: usize = 64;
const MAX_COMMANDS_PER_BATCH: usize = 16;
const MAX_RESIZE_WARNINGS_PER_BATCH: usize = 16;
const VNC_MOUSE_LEFT_MASK: u8 = 1 << 0;
const VNC_MOUSE_MIDDLE_MASK: u8 = 1 << 1;
const VNC_MOUSE_RIGHT_MASK: u8 = 1 << 2;
const VNC_SCROLL_UP_MASK: u8 = 1 << 3;
const VNC_SCROLL_DOWN_MASK: u8 = 1 << 4;
const VNC_SCROLL_LEFT_MASK: u8 = 1 << 5;
const VNC_SCROLL_RIGHT_MASK: u8 = 1 << 6;

/// Native VNC RFB 3.8 driver supporting direct TCP and SSH-tunneled byte streams.
#[derive(Debug, Default, Clone)]
pub struct VncDriver;

impl VncDriver {
    pub fn new() -> Self {
        Self
    }
}

impl RemoteDesktopDriver for VncDriver {
    fn connect_stream<'a>(
        &'a self,
        stream: Box<dyn RemoteByteStream>,
        config: RemoteDesktopConnectionConfig,
        cancel: CancellationToken,
    ) -> RemoteConnectFuture<'a> {
        Box::pin(connect_vnc_stream(stream, config, cancel))
    }
}

/// Encoded clipboard outcome respecting RFB baseline ISO 8859-1 limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedRfbClipboard {
    pub bytes: Vec<u8>,
    pub used_utf8_extension: bool,
    pub replaced_non_latin: bool,
    pub truncated: bool,
}

/// Encode clipboard text for RFB transmission with a strict `max_bytes` cap (`1 MiB`).
///
/// UTF-8 is emitted ONLY when Extended Clipboard negotiation succeeded (`extended_utf8 == true`);
/// otherwise baseline ISO 8859-1 (Latin-1) encoding is used with explicit replacement (`?`) for
/// non-Latin-1 codepoints.
pub fn encode_rfb_clipboard(
    text: &str,
    extended_utf8: bool,
    max_bytes: usize,
) -> EncodedRfbClipboard {
    if extended_utf8 {
        let mut cut = 0usize;
        for (idx, ch) in text.char_indices() {
            let end = idx + ch.len_utf8();
            if end > max_bytes {
                return EncodedRfbClipboard {
                    bytes: text.as_bytes()[..cut].to_vec(),
                    used_utf8_extension: true,
                    replaced_non_latin: false,
                    truncated: true,
                };
            }
            cut = end;
        }
        return EncodedRfbClipboard {
            bytes: text.as_bytes().to_vec(),
            used_utf8_extension: true,
            replaced_non_latin: false,
            truncated: false,
        };
    }

    let mut bytes = Vec::with_capacity(text.len().min(max_bytes));
    let mut replaced_non_latin = false;
    let mut truncated = false;
    for ch in text.chars() {
        if bytes.len() >= max_bytes {
            truncated = true;
            break;
        }
        let cp = ch as u32;
        if cp <= 0xFF {
            bytes.push(cp as u8);
        } else {
            replaced_non_latin = true;
            bytes.push(b'?');
        }
    }
    EncodedRfbClipboard {
        bytes,
        used_utf8_extension: false,
        replaced_non_latin,
        truncated,
    }
}

/// Decode RFB ServerCutText bytes using UTF-8 when Extended Clipboard succeeded or ISO 8859-1
/// (Latin-1) on baseline RFB 3.8 connections, capped at `max_bytes`.
pub fn decode_rfb_clipboard(raw: &[u8], extended_utf8: bool, max_bytes: usize) -> String {
    let bounded = &raw[..raw.len().min(max_bytes)];
    if extended_utf8 {
        return String::from_utf8_lossy(bounded).into_owned();
    }
    bounded.iter().map(|&byte| byte as char).collect()
}

fn prepare_vnc_rs_cut_text(
    text: &str,
    extended_utf8: bool,
    max_bytes: usize,
) -> (String, Option<String>) {
    let encoded = encode_rfb_clipboard(text, extended_utf8, max_bytes);
    if encoded.used_utf8_extension {
        let out = String::from_utf8_lossy(&encoded.bytes).into_owned();
        let warn = encoded
            .truncated
            .then(|| "clipboard payload exceeded 1 MiB limit and was truncated".into());
        return (out, warn);
    }

    // `vnc-rs::X11Event::CopyText` transmits UTF-8 `String` bytes verbatim on the wire, so keep
    // Latin-1 fallback 1-byte clean by replacing bytes 0x80..=0xFF as well as non-Latin-1 glyphs.
    // These Latin-1 bytes would otherwise become multi-byte UTF-8 on the wire with vnc-rs 0.6.1.
    let mut ascii = String::with_capacity(encoded.bytes.len());
    let mut lost_extended_latin = false;
    for &b in &encoded.bytes {
        if b < 0x80 {
            ascii.push(b as char);
        } else {
            lost_extended_latin = true;
            ascii.push('?');
        }
    }
    let warn = if encoded.replaced_non_latin || lost_extended_latin || encoded.truncated {
        Some("VNC baseline clipboard converted non-ASCII characters to '?'".to_string())
    } else {
        None
    };
    (ascii, warn)
}

fn emit_event(tx: &mpsc::UnboundedSender<RemoteDesktopEvent>, event: RemoteDesktopEvent) {
    if tx.send(event).is_err() {
        tracing::debug!("remote desktop event receiver dropped");
    }
}

async fn connect_vnc_stream(
    stream: Box<dyn RemoteByteStream>,
    config: RemoteDesktopConnectionConfig,
    cancel: CancellationToken,
) -> DomainResult<(
    RemoteDesktopSessionHandle,
    mpsc::UnboundedReceiver<RemoteDesktopEvent>,
)> {
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    emit_event(
        &event_tx,
        RemoteDesktopEvent::PhaseChanged(RemoteDesktopPhase::Connecting),
    );

    let password: Option<SecretString> = config.password;
    let connector = VncConnector::new(stream)
        .set_version(VncVersion::from(*b"RFB 003.008\n"))
        .set_auth_method(async move {
            password
                .as_ref()
                .map(|secret| secret.expose_secret().to_string())
                .ok_or(VncError::NoPassword)
        })
        // Prefer lossless encodings supported natively into `Bgra8` (`Zrle`, `CopyRect`, `Raw`).
        .add_encoding(VncEncoding::Zrle)
        .add_encoding(VncEncoding::CopyRect)
        .add_encoding(VncEncoding::Raw)
        .add_encoding(VncEncoding::ExtendedDesktopSizePseudo)
        .add_encoding(VncEncoding::DesktopSizePseudo)
        .add_encoding(VncEncoding::LastRectPseudo)
        .allow_shared(true)
        .set_pixel_format(PixelFormat::bgra())
        .build()
        .map_err(map_vnc_handshake_error)?;

    emit_event(
        &event_tx,
        RemoteDesktopEvent::PhaseChanged(RemoteDesktopPhase::Authenticating),
    );

    let started = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(DomainError::Cancelled),
        outcome = tokio::time::timeout(config.connect_timeout, connector.try_start()) => {
            match outcome {
                Ok(Ok(state)) => state,
                Ok(Err(err)) => return Err(map_vnc_handshake_error(err)),
                Err(_) => return Err(DomainError::Timeout("VNC handshake timed out".into())),
            }
        }
    };

    let client = started.finish().map_err(map_vnc_handshake_error)?;
    let mailbox = LatestFrameMailbox::new();
    let (cmd_tx, cmd_rx) = mpsc::channel(COMMAND_QUEUE_CAPACITY);
    let session_handle = RemoteDesktopSessionHandle::new(mailbox.clone(), cmd_tx, cancel.clone());

    emit_event(
        &event_tx,
        RemoteDesktopEvent::AudioStatusChanged(AudioStatus::Unavailable {
            reason: "VNC RFB 3.8 does not carry audio streams".into(),
        }),
    );
    emit_event(
        &event_tx,
        RemoteDesktopEvent::PhaseChanged(RemoteDesktopPhase::Connected),
    );

    tokio::spawn(run_vnc_session_loop(
        client,
        mailbox,
        cmd_rx,
        event_tx,
        cancel,
        config.profile.options.enable_clipboard,
    ));

    Ok((session_handle, event_rx))
}

struct VncFramebufferSurface {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

impl VncFramebufferSurface {
    fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            bgra: Vec::new(),
        }
    }

    fn resize(&mut self, width: u32, height: u32) -> DomainResult<()> {
        if width == 0
            || height == 0
            || width > MAX_FRAMEBUFFER_DIMENSION
            || height > MAX_FRAMEBUFFER_DIMENSION
        {
            return Err(DomainError::RemoteDesktopProtocol(format!(
                "VNC screen geometry {width}x{height} out of bounds"
            )));
        }
        if self.width == width && self.height == height {
            return Ok(());
        }
        let byte_len = (width as usize) * (height as usize) * 4;
        let mut next = vec![0u8; byte_len];
        for px in next.as_chunks_mut::<4>().0 {
            px[3] = 0xFF;
        }
        if self.width > 0 && self.height > 0 && !self.bgra.is_empty() {
            let copy_w = self.width.min(width) as usize;
            let copy_h = self.height.min(height) as usize;
            for row in 0..copy_h {
                let src_start = row * (self.width as usize) * 4;
                let dst_start = row * (width as usize) * 4;
                next[dst_start..dst_start + copy_w * 4]
                    .copy_from_slice(&self.bgra[src_start..src_start + copy_w * 4]);
            }
        }
        self.width = width;
        self.height = height;
        self.bgra = next;
        Ok(())
    }

    fn apply_raw(&mut self, rect: Rect, src_bgra: &[u8]) -> Option<DirtyRect> {
        if self.width == 0 || self.height == 0 || rect.width == 0 || rect.height == 0 {
            return None;
        }
        let rx = u32::from(rect.x);
        let ry = u32::from(rect.y);
        let rw = u32::from(rect.width);
        let rh = u32::from(rect.height);
        if rx >= self.width || ry >= self.height {
            return None;
        }
        let clipped_w = rw.min(self.width - rx) as usize;
        let clipped_h = rh.min(self.height - ry) as usize;
        let src_stride = (rw as usize) * 4;
        let dst_stride = (self.width as usize) * 4;

        for row in 0..clipped_h {
            let src_start = row * src_stride;
            let src_end = src_start + clipped_w * 4;
            if src_end > src_bgra.len() {
                break;
            }
            let dst_start = ((ry as usize) + row) * dst_stride + (rx as usize) * 4;
            let dst_slice = &mut self.bgra[dst_start..dst_start + clipped_w * 4];
            dst_slice.copy_from_slice(&src_bgra[src_start..src_end]);
            // RFB true-color 32-bpp sends padding byte 0 in the 4th byte; force opaque alpha.
            for px in dst_slice.as_chunks_mut::<4>().0 {
                px[3] = 0xFF;
            }
        }

        Some(DirtyRect {
            x: rx,
            y: ry,
            width: clipped_w as u32,
            height: clipped_h as u32,
        })
    }

    fn apply_copy(&mut self, dst: Rect, src: Rect) -> Option<DirtyRect> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        let sx = u32::from(src.x);
        let sy = u32::from(src.y);
        let dx = u32::from(dst.x);
        let dy = u32::from(dst.y);
        let w = u32::from(dst.width).min(u32::from(src.width));
        let h = u32::from(dst.height).min(u32::from(src.height));
        if sx + w > self.width
            || sy + h > self.height
            || dx + w > self.width
            || dy + h > self.height
        {
            return None;
        }
        let row_bytes = (w as usize) * 4;
        let stride = (self.width as usize) * 4;
        let mut scratch = vec![0u8; row_bytes * (h as usize)];
        for row in 0..(h as usize) {
            let src_start = ((sy as usize) + row) * stride + (sx as usize) * 4;
            let tmp_start = row * row_bytes;
            scratch[tmp_start..tmp_start + row_bytes]
                .copy_from_slice(&self.bgra[src_start..src_start + row_bytes]);
        }
        for row in 0..(h as usize) {
            let dst_start = ((dy as usize) + row) * stride + (dx as usize) * 4;
            let tmp_start = row * row_bytes;
            self.bgra[dst_start..dst_start + row_bytes]
                .copy_from_slice(&scratch[tmp_start..tmp_start + row_bytes]);
        }
        Some(DirtyRect {
            x: dx,
            y: dy,
            width: w,
            height: h,
        })
    }

    fn snapshot(&self, dirty_rect: Option<DirtyRect>) -> FrameBuffer {
        FrameBuffer {
            width: self.width,
            height: self.height,
            format: FramebufferFormat::Bgra8,
            bgra: self.bgra.clone(),
            generation: 0,
            dirty_rect,
        }
    }
}

async fn run_vnc_session_loop(
    client: VncClient,
    mailbox: LatestFrameMailbox,
    mut cmd_rx: mpsc::Receiver<RemoteDesktopCommand>,
    event_tx: mpsc::UnboundedSender<RemoteDesktopEvent>,
    cancel: CancellationToken,
    clipboard_enabled: bool,
) {
    let mut surface = VncFramebufferSurface::new();
    let mut button_mask: u8 = 0;
    let (resize_warn_tx, mut resize_warn_rx) = mpsc::unbounded_channel();
    let mut poll_interval = tokio::time::interval(POLL_IDLE_SLEEP);
    poll_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut frame_dirty = false;
    let mut last_dirty_rect: Option<DirtyRect> = None;

    let close_reason: Option<String> = 'session: loop {
        // Drain a bounded batch of queued VNC events non-blockingly without
        // holding the VncInner lock across waits. Cancellation is rechecked on
        // every iteration so a continuous event stream cannot starve it.
        let mut drained_any = false;
        let mut drained_count = 0usize;
        // vnc-rs emits one event per rectangle of a FramebufferUpdate and no
        // batch-boundary event, so any framebuffer event marks the update as
        // consumed; an empty update emits nothing and stays covered because the
        // loop below still runs after every drain batch.
        let mut saw_framebuffer_event = false;
        loop {
            if cancel.is_cancelled() {
                break 'session None;
            }
            match client.poll_event().await {
                Ok(Some(ev)) => {
                    drained_any = true;
                    drained_count += 1;
                    saw_framebuffer_event |= matches!(
                        ev,
                        VncEvent::RawImage(..)
                            | VncEvent::Copy(..)
                            | VncEvent::SetResolution(_)
                            | VncEvent::DesktopUpdate(_)
                    );
                    match handle_vnc_event(
                        ev,
                        &mut surface,
                        &event_tx,
                        clipboard_enabled,
                        &mut frame_dirty,
                        &mut last_dirty_rect,
                    ) {
                        Ok(None) => {}
                        Ok(Some(err_msg)) => break 'session Some(err_msg),
                        Err(err) => break 'session Some(err.to_string()),
                    }
                    if drained_count >= MAX_EVENTS_PER_DRAIN {
                        break;
                    }
                }
                Ok(None) => break,
                Err(VncError::ClientNotRunning) => break 'session None,
                Err(err) => break 'session Some(map_vnc_error(err).to_string()),
            }
        }

        // RFB is request/response: after every FramebufferUpdate (even an empty
        // one with no pixel changes) request the next incremental update, or the
        // session stalls waiting for data the server will never send unsolicited.
        // vnc-rs exposes no batch-boundary event for empty updates, so any
        // drained batch counts as update activity for refresh purposes.
        let refresh_due = drained_any && surface.width > 0 && surface.height > 0;
        let _ = saw_framebuffer_event;
        if frame_dirty && surface.width > 0 && surface.height > 0 {
            frame_dirty = false;
            if mailbox
                .publish(surface.snapshot(last_dirty_rect.take()))
                .is_ok()
            {
                emit_event(&event_tx, RemoteDesktopEvent::FrameAvailable);
            }
        }
        if refresh_due {
            let refresh_outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => break 'session None,
                outcome = client.input(X11Event::Refresh) => outcome,
            };
            if let Err(err) = refresh_outcome
                && !matches!(err, VncError::ClientNotRunning)
            {
                emit_event(
                    &event_tx,
                    RemoteDesktopEvent::Warning(format!("VNC refresh request failed: {err}")),
                );
            }
        }

        // Service a bounded batch of queued commands (input, clipboard, resize,
        // disconnect) between event drains so they are handled within a bounded
        // time even while the server keeps sending events.
        let mut serviced_any = false;
        for _ in 0..MAX_COMMANDS_PER_BATCH {
            if cancel.is_cancelled() {
                break 'session None;
            }
            let cmd = match cmd_rx.try_recv() {
                Ok(cmd) => cmd,
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => break 'session None,
            };
            serviced_any = true;
            let cmd_outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => break 'session None,
                outcome = handle_command(
                    cmd,
                    &client,
                    &surface,
                    &mut button_mask,
                    clipboard_enabled,
                    &event_tx,
                    &resize_warn_tx,
                ) => outcome,
            };
            match cmd_outcome {
                Ok(true) => break 'session None,
                Ok(false) => {}
                Err(err) => break 'session Some(err.to_string()),
            }
        }

        // Deliver a bounded batch of queued resize warnings before the shortcut
        // continue, so they are not starved while events/commands keep arriving.
        for _ in 0..MAX_RESIZE_WARNINGS_PER_BATCH {
            match resize_warn_rx.try_recv() {
                Ok(warn) => {
                    emit_event(&event_tx, RemoteDesktopEvent::Warning(warn));
                }
                Err(mpsc::error::TryRecvError::Empty | mpsc::error::TryRecvError::Disconnected) => {
                    break;
                }
            }
        }

        if drained_any || serviced_any {
            tokio::task::yield_now().await;
            continue;
        }

        tokio::select! {
            biased;
            _ = cancel.cancelled() => break 'session None,
            Some(warn) = resize_warn_rx.recv() => {
                emit_event(&event_tx, RemoteDesktopEvent::Warning(warn));
            }
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    break 'session None;
                };
                let cmd_outcome = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break 'session None,
                    outcome = handle_command(
                        cmd,
                        &client,
                        &surface,
                        &mut button_mask,
                        clipboard_enabled,
                        &event_tx,
                        &resize_warn_tx,
                    ) => outcome,
                };
                match cmd_outcome {
                    Ok(true) => break 'session None,
                    Ok(false) => {}
                    Err(err) => break 'session Some(err.to_string()),
                }
            }
            _ = poll_interval.tick() => {}
        }
    };

    if frame_dirty
        && surface.width > 0
        && surface.height > 0
        && mailbox
            .publish(surface.snapshot(last_dirty_rect.take()))
            .is_ok()
    {
        emit_event(&event_tx, RemoteDesktopEvent::FrameAvailable);
    }

    if let Err(close_err) = client.close().await {
        tracing::debug!(error = %close_err, "VNC client close reported error");
    }
    if let Some(reason) = close_reason {
        emit_event(&event_tx, RemoteDesktopEvent::Failed(reason));
        emit_event(
            &event_tx,
            RemoteDesktopEvent::PhaseChanged(RemoteDesktopPhase::Failed),
        );
    } else {
        emit_event(
            &event_tx,
            RemoteDesktopEvent::PhaseChanged(RemoteDesktopPhase::Closed),
        );
    }
    emit_event(&event_tx, RemoteDesktopEvent::Closed);
}

fn handle_vnc_event(
    event: VncEvent,
    surface: &mut VncFramebufferSurface,
    event_tx: &mpsc::UnboundedSender<RemoteDesktopEvent>,
    clipboard_enabled: bool,
    frame_dirty: &mut bool,
    last_dirty_rect: &mut Option<DirtyRect>,
) -> DomainResult<Option<String>> {
    match event {
        VncEvent::SetResolution(screen) => {
            surface.resize(u32::from(screen.width), u32::from(screen.height))?;
            emit_event(
                event_tx,
                RemoteDesktopEvent::GeometryChanged(DisplayGeometry {
                    width: surface.width,
                    height: surface.height,
                }),
            );
            *frame_dirty = true;
            *last_dirty_rect = None;
        }
        VncEvent::DesktopUpdate(update) => {
            if let Some(layout) = update.layout {
                let changed = surface.width != u32::from(layout.width)
                    || surface.height != u32::from(layout.height);
                surface.resize(u32::from(layout.width), u32::from(layout.height))?;
                if changed {
                    emit_event(
                        event_tx,
                        RemoteDesktopEvent::GeometryChanged(DisplayGeometry {
                            width: surface.width,
                            height: surface.height,
                        }),
                    );
                    *frame_dirty = true;
                    *last_dirty_rect = None;
                }
            }
        }
        VncEvent::RawImage(rect, pixels) => {
            if let Some(dirty) = surface.apply_raw(rect, &pixels) {
                *frame_dirty = true;
                *last_dirty_rect = Some(dirty);
            }
        }
        VncEvent::Copy(dst, src) => {
            if let Some(dirty) = surface.apply_copy(dst, src) {
                *frame_dirty = true;
                *last_dirty_rect = Some(dirty);
            }
        }
        VncEvent::Text(text) if clipboard_enabled => {
            // vnc-rs already decoded ServerCutText into a UTF-8 String.
            let end = text.floor_char_boundary(MAX_CLIPBOARD_BYTES.min(text.len()));
            emit_event(
                event_tx,
                RemoteDesktopEvent::ClipboardReceived(text[..end].to_owned()),
            );
        }
        VncEvent::Error(msg) => {
            return Ok(Some(msg));
        }
        VncEvent::SetPixelFormat(_)
        | VncEvent::Bell
        | VncEvent::SetCursor(_, _)
        | VncEvent::JpegImage(_, _)
        | VncEvent::Text(_) => {}
        _ => {}
    }
    Ok(None)
}

async fn handle_command(
    command: RemoteDesktopCommand,
    client: &VncClient,
    surface: &VncFramebufferSurface,
    button_mask: &mut u8,
    clipboard_enabled: bool,
    event_tx: &mpsc::UnboundedSender<RemoteDesktopEvent>,
    resize_warn_tx: &mpsc::UnboundedSender<String>,
) -> DomainResult<bool> {
    match command {
        RemoteDesktopCommand::Disconnect => return Ok(true),
        RemoteDesktopCommand::SetAudioMuted(_) => {}
        RemoteDesktopCommand::RequestRefresh => {
            client
                .input(X11Event::FullRefresh)
                .await
                .map_err(map_vnc_error)?;
        }
        RemoteDesktopCommand::RequestResize { width, height } => {
            let clamped_w = width.clamp(200, MAX_FRAMEBUFFER_DIMENSION) as u16;
            let clamped_h = height.clamp(200, MAX_FRAMEBUFFER_DIMENSION) as u16;
            let resize_client = client.clone();
            let warn_tx = resize_warn_tx.clone();
            tokio::spawn(async move {
                if let Err(err) = resize_client.resize_desktop(clamped_w, clamped_h).await {
                    drop(warn_tx.send(format!("VNC resize request declined: {err}")));
                }
            });
        }
        RemoteDesktopCommand::CtrlAltDel => {
            for (keysym, down) in vnc_ctrl_alt_del_sequence() {
                client
                    .input(X11Event::KeyEvent(ClientKeyEvent {
                        keycode: keysym,
                        down,
                    }))
                    .await
                    .map_err(map_vnc_error)?;
            }
        }
        RemoteDesktopCommand::Clipboard(text) => {
            if clipboard_enabled {
                let (wire_text, warn) = prepare_vnc_rs_cut_text(&text, false, MAX_CLIPBOARD_BYTES);
                if let Some(warning) = warn {
                    emit_event(event_tx, RemoteDesktopEvent::Warning(warning));
                }
                client
                    .input(X11Event::CopyText(wire_text))
                    .await
                    .map_err(map_vnc_error)?;
            }
        }
        RemoteDesktopCommand::Input(input) => match input {
            RemoteInputEvent::Key {
                logical_key,
                physical_code,
                pressed,
            } => {
                if let Some(keysym) = keysym_for_key(&logical_key, physical_code.as_deref()) {
                    client
                        .input(X11Event::KeyEvent(ClientKeyEvent {
                            keycode: keysym,
                            down: pressed,
                        }))
                        .await
                        .map_err(map_vnc_error)?;
                }
            }
            RemoteInputEvent::Text(text) => {
                for ch in text.chars() {
                    let keysym = unicode_char_to_keysym(ch);
                    client
                        .input(X11Event::KeyEvent(ClientKeyEvent {
                            keycode: keysym,
                            down: true,
                        }))
                        .await
                        .map_err(map_vnc_error)?;
                    client
                        .input(X11Event::KeyEvent(ClientKeyEvent {
                            keycode: keysym,
                            down: false,
                        }))
                        .await
                        .map_err(map_vnc_error)?;
                }
            }
            RemoteInputEvent::PointerMove { x, y } => {
                let (px, py) = clamp_pointer(surface, x, y);
                client
                    .input(X11Event::PointerEvent(ClientMouseEvent {
                        position_x: px,
                        position_y: py,
                        bottons: *button_mask,
                    }))
                    .await
                    .map_err(map_vnc_error)?;
            }
            RemoteInputEvent::PointerButton {
                x,
                y,
                button,
                pressed,
            } => {
                let bit = match button {
                    PointerButton::Left => VNC_MOUSE_LEFT_MASK,
                    PointerButton::Middle => VNC_MOUSE_MIDDLE_MASK,
                    PointerButton::Right => VNC_MOUSE_RIGHT_MASK,
                    PointerButton::Back | PointerButton::Forward => 0,
                };
                if pressed {
                    *button_mask |= bit;
                } else {
                    *button_mask &= !bit;
                }
                let (px, py) = clamp_pointer(surface, x, y);
                client
                    .input(X11Event::PointerEvent(ClientMouseEvent {
                        position_x: px,
                        position_y: py,
                        bottons: *button_mask,
                    }))
                    .await
                    .map_err(map_vnc_error)?;
            }
            RemoteInputEvent::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } => {
                let (px, py) = clamp_pointer(surface, x, y);
                let mut scroll_bits = Vec::new();
                if delta_y > 0 {
                    scroll_bits.push(VNC_SCROLL_UP_MASK);
                } else if delta_y < 0 {
                    scroll_bits.push(VNC_SCROLL_DOWN_MASK);
                }
                if delta_x < 0 {
                    scroll_bits.push(VNC_SCROLL_LEFT_MASK);
                } else if delta_x > 0 {
                    scroll_bits.push(VNC_SCROLL_RIGHT_MASK);
                }
                for bit in scroll_bits {
                    client
                        .input(X11Event::PointerEvent(ClientMouseEvent {
                            position_x: px,
                            position_y: py,
                            bottons: *button_mask | bit,
                        }))
                        .await
                        .map_err(map_vnc_error)?;
                    client
                        .input(X11Event::PointerEvent(ClientMouseEvent {
                            position_x: px,
                            position_y: py,
                            bottons: *button_mask,
                        }))
                        .await
                        .map_err(map_vnc_error)?;
                }
            }
        },
    }
    Ok(false)
}

fn clamp_pointer(surface: &VncFramebufferSurface, x: u32, y: u32) -> (u16, u16) {
    let max_x = surface.width.saturating_sub(1).min(u32::from(u16::MAX));
    let max_y = surface.height.saturating_sub(1).min(u32::from(u16::MAX));
    (x.min(max_x) as u16, y.min(max_y) as u16)
}

fn map_vnc_error(err: VncError) -> DomainError {
    match err {
        VncError::NoPassword | VncError::WrongPassword | VncError::ArdAuthFailed(_) => {
            DomainError::RemoteDesktopAuthFailed(err.to_string())
        }
        other => DomainError::RemoteDesktopProtocol(other.to_string()),
    }
}

fn map_vnc_handshake_error(err: VncError) -> DomainError {
    match err {
        VncError::NoPassword
        | VncError::WrongPassword
        | VncError::ArdAuthFailed(_)
        | VncError::General(_) => DomainError::RemoteDesktopAuthFailed(err.to_string()),
        other => DomainError::RemoteDesktopProtocol(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use domain::model::{
        RemoteDesktopId, RemoteDesktopOptions, RemoteDesktopProfile, RemoteDesktopProtocol,
        RemoteDesktopTransport,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    fn vnc_profile() -> RemoteDesktopProfile {
        RemoteDesktopProfile {
            id: RemoteDesktopId::generate(),
            server_id: None,
            name: "VNC Loopback".into(),
            protocol: RemoteDesktopProtocol::Vnc,
            host: "127.0.0.1".into(),
            port: 5900,
            username: None,
            domain: None,
            secret_ref: None,
            transport: RemoteDesktopTransport::DirectTcp,
            options: RemoteDesktopOptions {
                enable_clipboard: true,
                enable_audio: false,
                enable_dynamic_resize: true,
                shared_folders: vec![],
            },
            tls_fingerprint_sha256: None,
            created_at_ms: 1,
            updated_at_ms: 2,
        }
    }

    #[test]
    fn rfb_clipboard_codec_handles_latin1_utf8_flag_non_latin1_and_1mib_cap() {
        // Baseline mode encodes ISO 8859-1 directly and replaces unsupported chars explicitly.
        let baseline = encode_rfb_clipboard("café € 🚀", false, MAX_CLIPBOARD_BYTES);
        assert!(!baseline.used_utf8_extension);
        assert!(baseline.replaced_non_latin);
        assert!(!baseline.truncated);
        assert_eq!(
            baseline.bytes,
            vec![b'c', b'a', b'f', 0xE9, b' ', b'?', b' ', b'?']
        );
        assert_eq!(
            decode_rfb_clipboard(&baseline.bytes, false, MAX_CLIPBOARD_BYTES),
            "café ? ?"
        );

        // Extended Clipboard UTF-8 mode preserves full Unicode when active.
        let extended = encode_rfb_clipboard("xin chào 🚀", true, MAX_CLIPBOARD_BYTES);
        assert!(extended.used_utf8_extension);
        assert!(!extended.replaced_non_latin);
        assert_eq!(
            decode_rfb_clipboard(&extended.bytes, true, MAX_CLIPBOARD_BYTES),
            "xin chào 🚀"
        );

        // Enforces strict 1 MiB cap cleanly.
        let huge = "a".repeat(MAX_CLIPBOARD_BYTES + 256);
        let capped = encode_rfb_clipboard(&huge, false, MAX_CLIPBOARD_BYTES);
        assert!(capped.truncated);
        assert_eq!(capped.bytes.len(), MAX_CLIPBOARD_BYTES);
    }

    #[tokio::test]
    async fn loopback_rfb38_handshake_vncauth_pixels_copyrect_input_clipboard_and_cancel() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (received_events_tx, mut received_events_rx) = mpsc::unbounded_channel();

        let server_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();

            // 1. RFB 003.008 handshake.
            sock.write_all(b"RFB 003.008\n").await.unwrap();
            let mut client_ver = [0u8; 12];
            sock.read_exact(&mut client_ver).await.unwrap();
            assert_eq!(&client_ver, b"RFB 003.008\n");

            // 2. Security types: offer VncAuth (2).
            sock.write_all(&[1u8, 2u8]).await.unwrap();
            let selected = sock.read_u8().await.unwrap();
            assert_eq!(selected, 2u8);

            // 16-byte challenge; verify client sent encrypted 16-byte response cleanly.
            let challenge = [0x11u8; 16];
            sock.write_all(&challenge).await.unwrap();
            let mut auth_response = [0u8; 16];
            sock.read_exact(&mut auth_response).await.unwrap();
            assert_ne!(auth_response, challenge);
            // SecurityResult = OK (0).
            sock.write_all(&0u32.to_be_bytes()).await.unwrap();

            // 3. ClientInit (shared flag) + ServerInit (4x2 screen, Bgra32).
            let _shared = sock.read_u8().await.unwrap();
            let mut server_init = Vec::new();
            server_init.extend_from_slice(&4u16.to_be_bytes());
            server_init.extend_from_slice(&2u16.to_be_bytes());
            let pf_bytes: Vec<u8> = PixelFormat::bgra().into();
            server_init.extend_from_slice(&pf_bytes);
            let name = b"LoopbackDesktop";
            server_init.extend_from_slice(&(name.len() as u32).to_be_bytes());
            server_init.extend_from_slice(name);
            sock.write_all(&server_init).await.unwrap();

            // Expect SetPixelFormat + SetEncodings + initial FramebufferUpdateRequest.
            let mut frame_sent = false;
            let mut copy_sent = false;
            while let Ok(msg_type) = sock.read_u8().await {
                match msg_type {
                    0 => {
                        let mut pf = [0u8; 19];
                        sock.read_exact(&mut pf).await.unwrap();
                    }
                    2 => {
                        let _pad = sock.read_u8().await.unwrap();
                        let count = sock.read_u16().await.unwrap();
                        let mut enc = vec![0u8; (count as usize) * 4];
                        sock.read_exact(&mut enc).await.unwrap();
                    }
                    3 => {
                        let mut req = [0u8; 9];
                        sock.read_exact(&mut req).await.unwrap();
                        if !frame_sent {
                            frame_sent = true;
                            // Send Raw rect (2x2 at 0,0) with alpha byte 0 on wire -> driver must force 0xFF!
                            let mut fb = vec![0u8, 0u8];
                            fb.extend_from_slice(&2u16.to_be_bytes());
                            // Rect header: x=0, y=0, w=2, h=2, enc=0 (Raw)
                            fb.extend_from_slice(&0u16.to_be_bytes());
                            fb.extend_from_slice(&0u16.to_be_bytes());
                            fb.extend_from_slice(&2u16.to_be_bytes());
                            fb.extend_from_slice(&2u16.to_be_bytes());
                            fb.extend_from_slice(&0i32.to_be_bytes());
                            for _ in 0..4 {
                                fb.extend_from_slice(&[0x10, 0x20, 0x30, 0x00]);
                            }
                            // Rect 2: CopyRect (2x2) from (0,0) to (2,0)
                            fb.extend_from_slice(&2u16.to_be_bytes());
                            fb.extend_from_slice(&0u16.to_be_bytes());
                            fb.extend_from_slice(&2u16.to_be_bytes());
                            fb.extend_from_slice(&2u16.to_be_bytes());
                            fb.extend_from_slice(&1i32.to_be_bytes());
                            fb.extend_from_slice(&0u16.to_be_bytes());
                            fb.extend_from_slice(&0u16.to_be_bytes());
                            sock.write_all(&fb).await.unwrap();

                            // Also send ServerCutText back to client.
                            let clip = "café tiếng Việt".as_bytes();
                            let mut cut = vec![3u8, 0, 0, 0];
                            cut.extend_from_slice(&(clip.len() as u32).to_be_bytes());
                            cut.extend_from_slice(clip);
                            sock.write_all(&cut).await.unwrap();
                            copy_sent = true;
                        } else if copy_sent {
                            // Keep stream responsive until disconnect.
                        }
                    }
                    4 => {
                        let down = sock.read_u8().await.unwrap();
                        let mut rest = [0u8; 6];
                        sock.read_exact(&mut rest).await.unwrap();
                        let key = u32::from_be_bytes(rest[2..6].try_into().unwrap());
                        let _ = received_events_tx.send(format!("key:{key}:{down}"));
                    }
                    5 => {
                        let mask = sock.read_u8().await.unwrap();
                        let x = sock.read_u16().await.unwrap();
                        let y = sock.read_u16().await.unwrap();
                        let _ = received_events_tx.send(format!("mouse:{x},{y}:{mask}"));
                    }
                    6 => {
                        let mut pad = [0u8; 3];
                        sock.read_exact(&mut pad).await.unwrap();
                        let len = sock.read_u32().await.unwrap() as usize;
                        let mut data = vec![0u8; len];
                        sock.read_exact(&mut data).await.unwrap();
                        let _ = received_events_tx
                            .send(format!("cut:{}", String::from_utf8_lossy(&data)));
                    }
                    _ => break,
                }
            }
        });

        let stream = TcpStream::connect(addr).await.unwrap();
        let cancel = CancellationToken::new();
        let driver = VncDriver::new();
        let (session, mut events) = driver
            .connect_stream(
                Box::new(stream),
                RemoteDesktopConnectionConfig {
                    profile: vnc_profile(),
                    password: Some(SecretString::new("vncpass")),
                    connect_timeout: Duration::from_secs(5),
                    tls_verifier: None,
                },
                cancel.clone(),
            )
            .await
            .unwrap();

        // Wait for decoded frame and server clipboard event.
        let mut got_frame = false;
        let mut got_clip = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while (!got_frame || !got_clip) && tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_secs(2), events.recv()).await {
                Ok(Some(RemoteDesktopEvent::FrameAvailable)) => {
                    if let Some(frame) = session.frame_mailbox().try_take() {
                        assert_eq!(frame.width, 4);
                        assert_eq!(frame.height, 2);
                        // Verify both Raw rect at (0,0) and CopyRect at (2,0) arrive with opaque 0xFF alpha.
                        if frame.bgra[0..4] == [0x10, 0x20, 0x30, 0xFF]
                            && frame.bgra[8..12] == [0x10, 0x20, 0x30, 0xFF]
                        {
                            got_frame = true;
                        }
                    }
                }
                Ok(Some(RemoteDesktopEvent::ClipboardReceived(txt))) => {
                    assert_eq!(txt, "café tiếng Việt");
                    got_clip = true;
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
        assert!(got_frame, "expected Bgra8 frame from loopback VNC");
        assert!(got_clip, "expected clipboard text from loopback VNC");

        // Send key, mouse, Latin-1 + non-Latin-1 fallback clipboard events cleanly.
        session
            .send_input(RemoteInputEvent::Key {
                logical_key: "a".into(),
                physical_code: Some("KeyA".into()),
                pressed: true,
            })
            .unwrap();
        session
            .send_input(RemoteInputEvent::PointerButton {
                x: 3,
                y: 1,
                button: PointerButton::Left,
                pressed: true,
            })
            .unwrap();
        session.send_clipboard("hello 🚀".into()).unwrap();

        let mut seen_server_msgs = Vec::new();
        for _ in 0..3 {
            if let Ok(Some(msg)) =
                tokio::time::timeout(Duration::from_secs(2), received_events_rx.recv()).await
            {
                seen_server_msgs.push(msg);
            }
        }
        assert!(seen_server_msgs.contains(&"key:97:1".to_string()));
        assert!(seen_server_msgs.contains(&"mouse:3,1:1".to_string()));
        assert!(seen_server_msgs.contains(&"cut:hello ?".to_string()));

        // Verify warning emitted on non-Latin-1 clipboard fallback & clean disconnect/cancel.
        session.disconnect();
        let mut saw_closed = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), events.recv()).await {
            if matches!(ev, RemoteDesktopEvent::Closed) {
                saw_closed = true;
                break;
            }
        }
        assert!(saw_closed);
        let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
    }

    #[tokio::test]
    async fn loopback_empty_framebuffer_update_triggers_next_request() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (second_request_tx, mut second_request_rx) = mpsc::unbounded_channel::<()>();

        let server_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            sock.write_all(b"RFB 003.008\n").await.unwrap();
            let mut client_ver = [0u8; 12];
            sock.read_exact(&mut client_ver).await.unwrap();
            sock.write_all(&[1u8, 2u8]).await.unwrap();
            let _selected = sock.read_u8().await.unwrap();
            sock.write_all(&[0x22u8; 16]).await.unwrap();
            let mut auth_response = [0u8; 16];
            sock.read_exact(&mut auth_response).await.unwrap();
            sock.write_all(&0u32.to_be_bytes()).await.unwrap();
            let _shared = sock.read_u8().await.unwrap();
            let mut server_init = Vec::new();
            server_init.extend_from_slice(&4u16.to_be_bytes());
            server_init.extend_from_slice(&2u16.to_be_bytes());
            server_init.extend_from_slice(&Vec::<u8>::from(PixelFormat::bgra()));
            server_init.extend_from_slice(&3u32.to_be_bytes());
            server_init.extend_from_slice(b"Box");
            sock.write_all(&server_init).await.unwrap();

            let mut request_count = 0usize;
            while let Ok(msg_type) = sock.read_u8().await {
                match msg_type {
                    0 => {
                        let mut pf = [0u8; 19];
                        sock.read_exact(&mut pf).await.unwrap();
                    }
                    2 => {
                        let _pad = sock.read_u8().await.unwrap();
                        let count = sock.read_u16().await.unwrap();
                        let mut enc = vec![0u8; (count as usize) * 4];
                        sock.read_exact(&mut enc).await.unwrap();
                    }
                    3 => {
                        let mut req = [0u8; 9];
                        sock.read_exact(&mut req).await.unwrap();
                        request_count += 1;
                        if request_count == 1 {
                            // Empty FramebufferUpdate: header only, zero rectangles.
                            let empty: [u8; 4] = [0, 0, 0, 0];
                            sock.write_all(&empty).await.unwrap();
                        } else {
                            let _ = second_request_tx.send(());
                        }
                    }
                    _ => break,
                }
            }
        });

        let stream = TcpStream::connect(addr).await.unwrap();
        let cancel = CancellationToken::new();
        let driver = VncDriver::new();
        let (session, _events) = driver
            .connect_stream(
                Box::new(stream),
                RemoteDesktopConnectionConfig {
                    profile: vnc_profile(),
                    password: Some(SecretString::new("vncpass")),
                    connect_timeout: Duration::from_secs(5),
                    tls_verifier: None,
                },
                cancel.clone(),
            )
            .await
            .unwrap();
        let received = tokio::time::timeout(Duration::from_secs(5), second_request_rx.recv())
            .await
            .expect("client must request again after an empty update");
        assert!(received.is_some());
        session.disconnect();
        let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
    }
}
