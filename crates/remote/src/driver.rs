//! Unified remote desktop driver interface, single-slot frame mailbox, and session handle.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::model::{
    AudioStatus, DisplayGeometry, FramebufferFormat, RemoteDesktopPhase, RemoteDesktopProfile,
    RemoteInputEvent, TlsCertificateInfo, TlsTrustDecision,
};
use domain::{DomainError, DomainResult, SecretString};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

/// Maximum pixel width/height supported across remote desktop framebuffers.
pub const MAX_FRAMEBUFFER_DIMENSION: u32 = 8_192;

/// Maximum clipboard text payload exchanged across VNC and RDP sessions (`1 MiB`).
pub const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;

/// Optional dirty sub-rectangle bounds attached to a framebuffer update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Complete packed `Bgra8` framebuffer snapshot ready for `gpui::RenderImage` upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameBuffer {
    pub width: u32,
    pub height: u32,
    pub format: FramebufferFormat,
    pub bgra: Vec<u8>,
    pub generation: u64,
    pub dirty_rect: Option<DirtyRect>,
}

impl FrameBuffer {
    /// Validate dimensions and packed `Bgra8` buffer byte length.
    pub fn validate(&self) -> DomainResult<()> {
        if self.width == 0
            || self.height == 0
            || self.width > MAX_FRAMEBUFFER_DIMENSION
            || self.height > MAX_FRAMEBUFFER_DIMENSION
        {
            return Err(DomainError::RemoteDesktopProtocol(format!(
                "framebuffer geometry {}x{} is out of bounds",
                self.width, self.height
            )));
        }
        let expected_len = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| {
                DomainError::RemoteDesktopProtocol("framebuffer byte size overflow".into())
            })?;
        if self.bgra.len() != expected_len {
            return Err(DomainError::RemoteDesktopProtocol(format!(
                "framebuffer byte length {} does not match {}x{} Bgra8 ({})",
                self.bgra.len(),
                self.width,
                self.height,
                expected_len
            )));
        }
        Ok(())
    }

    pub fn geometry(&self) -> DisplayGeometry {
        DisplayGeometry {
            width: self.width,
            height: self.height,
        }
    }
}

/// Bounded single-slot latest-frame mailbox decoupling off-UI decoding from UI repaint cadence.
///
/// Publishing a newer frame replaces any unconsumed stale frame without unbounded buffering.
#[derive(Clone, Default)]
pub struct LatestFrameMailbox {
    inner: Arc<MailboxInner>,
}

#[derive(Default)]
struct MailboxState {
    pending: Option<FrameBuffer>,
    geometry: Option<DisplayGeometry>,
    generation: u64,
}

#[derive(Default)]
struct MailboxInner {
    state: Mutex<MailboxState>,
    published_count: AtomicU64,
    notify: Notify,
}

impl LatestFrameMailbox {
    /// Construct an empty mailbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Publish a decoded frame, assigning a monotonic generation and overwriting any unconsumed
    /// pending frame.
    pub fn publish(&self, mut frame: FrameBuffer) -> DomainResult<u64> {
        frame.validate()?;
        let geometry = frame.geometry();

        let generation = {
            let mut guard =
                self.inner.state.lock().map_err(|_| {
                    DomainError::RemoteDesktopProtocol("mailbox lock poisoned".into())
                })?;
            guard.generation = guard.generation.saturating_add(1);
            let generation = guard.generation;
            frame.generation = generation;
            guard.pending = Some(frame);
            guard.geometry = Some(geometry);
            self.inner
                .published_count
                .store(generation, Ordering::Release);
            generation
        };
        self.inner.notify.notify_one();
        Ok(generation)
    }

    /// Take the latest pending frame if one is waiting without blocking.
    pub fn try_take(&self) -> Option<FrameBuffer> {
        let mut guard = self.inner.state.lock().ok()?;
        guard.pending.take()
    }

    /// Return the latest observed remote display geometry.
    pub fn geometry(&self) -> Option<DisplayGeometry> {
        self.inner
            .state
            .lock()
            .ok()
            .and_then(|guard| guard.geometry)
    }

    /// Return the total number of frames published into this mailbox.
    pub fn published_count(&self) -> u64 {
        self.inner.published_count.load(Ordering::Acquire)
    }

    /// Return `1` when a frame is currently pending in the single slot, otherwise `0`.
    pub fn pending_count(&self) -> usize {
        self.inner
            .state
            .lock()
            .map(|guard| usize::from(guard.pending.is_some()))
            .unwrap_or(0)
    }

    /// Await the next pending frame cleanly without losing notifications, aborting on `cancel`.
    pub async fn wait_take(&self, cancel: &CancellationToken) -> Option<FrameBuffer> {
        loop {
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if let Some(frame) = self.try_take() {
                return Some(frame);
            }
            if cancel.is_cancelled() {
                return None;
            }

            tokio::select! {
                biased;
                _ = cancel.cancelled() => return None,
                _ = notified => {}
            }
        }
    }
}

/// Asynchronous lifecycle, resize, clipboard, TLS, and audio status events emitted by drivers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteDesktopEvent {
    PhaseChanged(RemoteDesktopPhase),
    GeometryChanged(DisplayGeometry),
    FrameAvailable,
    ClipboardReceived(String),
    AudioStatusChanged(AudioStatus),
    Warning(String),
    TlsFingerprintLearned(String),
    Failed(String),
    Closed,
}

/// Control commands dispatched from the desktop UI to the background session driver task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteDesktopCommand {
    Input(RemoteInputEvent),
    Clipboard(String),
    CtrlAltDel,
    RequestResize { width: u32, height: u32 },
    SetAudioMuted(bool),
    RequestRefresh,
    Disconnect,
}

/// Async TLS server certificate TOFU/verification callback used by RDP drivers.
pub type TlsTrustVerifier = Arc<
    dyn Fn(TlsCertificateInfo) -> Pin<Box<dyn Future<Output = TlsTrustDecision> + Send>>
        + Send
        + Sync,
>;

/// Input configuration supplied when opening a VNC or RDP session over a caller stream.
#[derive(Clone)]
pub struct RemoteDesktopConnectionConfig {
    pub profile: RemoteDesktopProfile,
    pub password: Option<SecretString>,
    pub connect_timeout: Duration,
    pub tls_verifier: Option<TlsTrustVerifier>,
}

/// Marker trait for caller-supplied direct TCP or SSH-tunneled byte streams.
pub trait RemoteByteStream: AsyncRead + AsyncWrite + Unpin + Send + Sync + 'static {}

impl<T> RemoteByteStream for T where T: AsyncRead + AsyncWrite + Unpin + Send + Sync + 'static {}

/// Non-blocking control handle bound to one active remote desktop protocol session.
#[derive(Clone)]
pub struct RemoteDesktopSessionHandle {
    mailbox: LatestFrameMailbox,
    cmd_tx: mpsc::Sender<RemoteDesktopCommand>,
    cancel: CancellationToken,
}

impl RemoteDesktopSessionHandle {
    /// Construct a handle bound to an active driver loop.
    pub fn new(
        mailbox: LatestFrameMailbox,
        cmd_tx: mpsc::Sender<RemoteDesktopCommand>,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            mailbox,
            cmd_tx,
            cancel,
        }
    }

    /// Borrow the single-slot framebuffer mailbox associated with this session.
    pub fn frame_mailbox(&self) -> &LatestFrameMailbox {
        &self.mailbox
    }

    /// Enqueue a keyboard, text, pointer, or scroll input event without blocking the UI thread.
    pub fn send_input(&self, event: RemoteInputEvent) -> DomainResult<()> {
        self.try_dispatch(RemoteDesktopCommand::Input(event))
    }

    /// Send UTF-8/clipboard text from the local desktop to the remote session.
    pub fn send_clipboard(&self, text: String) -> DomainResult<()> {
        self.try_dispatch(RemoteDesktopCommand::Clipboard(text))
    }

    /// Transmit a synthetic `Ctrl+Alt+Del` secure attention chord.
    pub fn send_ctrl_alt_del(&self) -> DomainResult<()> {
        self.try_dispatch(RemoteDesktopCommand::CtrlAltDel)
    }

    /// Request a remote desktop resolution update (`width x height` pixels).
    pub fn request_resize(&self, width: u32, height: u32) -> DomainResult<()> {
        self.try_dispatch(RemoteDesktopCommand::RequestResize { width, height })
    }

    /// Update live audio playback mute state (honored when RDPSND audio is active).
    pub fn set_audio_muted(&self, muted: bool) -> DomainResult<()> {
        self.try_dispatch(RemoteDesktopCommand::SetAudioMuted(muted))
    }

    /// Request an immediate full framebuffer refresh.
    pub fn request_refresh(&self) -> DomainResult<()> {
        self.try_dispatch(RemoteDesktopCommand::RequestRefresh)
    }

    /// Request clean disconnection and cancel underlying transport I/O tasks.
    pub fn disconnect(&self) {
        drop(self.cmd_tx.try_send(RemoteDesktopCommand::Disconnect));
        self.cancel.cancel();
    }

    fn try_dispatch(&self, command: RemoteDesktopCommand) -> DomainResult<()> {
        if self.cancel.is_cancelled() {
            return Err(DomainError::RemoteDesktopProtocol(
                "remote desktop session is closed".into(),
            ));
        }
        self.cmd_tx.try_send(command).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => DomainError::RemoteDesktopProtocol(
                "remote desktop command queue is temporarily full".into(),
            ),
            mpsc::error::TrySendError::Closed(_) => {
                DomainError::RemoteDesktopProtocol("remote desktop session channel closed".into())
            }
        })
    }
}

/// Unified session handle and event stream returned when connecting a remote desktop driver.
pub type RemoteSessionChannels = (
    RemoteDesktopSessionHandle,
    mpsc::UnboundedReceiver<RemoteDesktopEvent>,
);

/// Boxed asynchronous connection future returned by remote desktop drivers.
pub type RemoteConnectFuture<'a> =
    Pin<Box<dyn Future<Output = DomainResult<RemoteSessionChannels>> + Send + 'a>>;

/// Unified asynchronous driver interface implemented by native VNC and RDP drivers.
pub trait RemoteDesktopDriver: Send + Sync {
    fn connect_stream<'a>(
        &'a self,
        stream: Box<dyn RemoteByteStream>,
        config: RemoteDesktopConnectionConfig,
        cancel: CancellationToken,
    ) -> RemoteConnectFuture<'a>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn latest_frame_mailbox_overwrites_stale_frames_and_preserves_monotonic_generations() {
        let mailbox = LatestFrameMailbox::new();

        let alpha = FrameBuffer {
            width: 2,
            height: 2,
            format: FramebufferFormat::Bgra8,
            bgra: vec![1; 16],
            generation: 0,
            dirty_rect: None,
        };
        let bravo = FrameBuffer {
            width: 2,
            height: 2,
            format: FramebufferFormat::Bgra8,
            bgra: vec![2; 16],
            generation: 0,
            dirty_rect: Some(DirtyRect {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            }),
        };

        let gen_alpha = mailbox.publish(alpha).unwrap();
        let gen_bravo = mailbox.publish(bravo).unwrap();
        assert!(gen_bravo > gen_alpha);
        assert_eq!(mailbox.published_count(), 2);
        // Only the latest unconsumed frame stays resident in the single slot.
        assert_eq!(mailbox.pending_count(), 1);

        let taken = mailbox.try_take().unwrap();
        assert_eq!(taken.generation, gen_bravo);
        assert_eq!(taken.bgra, vec![2; 16]);
        assert_eq!(mailbox.pending_count(), 0);
        assert!(mailbox.try_take().is_none());

        // Rejects mismatched buffer dimensions before overwriting valid mailbox geometry.
        let invalid = FrameBuffer {
            width: 4,
            height: 4,
            format: FramebufferFormat::Bgra8,
            bgra: vec![0; 8],
            generation: 0,
            dirty_rect: None,
        };
        assert!(mailbox.publish(invalid).is_err());
        assert_eq!(
            mailbox.geometry(),
            Some(DisplayGeometry {
                width: 2,
                height: 2
            })
        );
    }

    #[tokio::test]
    async fn mailbox_wait_take_unblocks_on_cancel_without_hanging() {
        let mailbox = LatestFrameMailbox::new();
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            cancel_trigger.cancel();
        });
        assert!(mailbox.wait_take(&cancel).await.is_none());
    }
}
