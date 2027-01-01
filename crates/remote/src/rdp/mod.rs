//! Native RDP client driver built on IronRDP (`rustls-ring`, CredSSP/NLA, Display Control, CLIPRDR, RDPSND, RDPDR).

pub mod audio;
pub mod clipboard;
pub mod drives;
pub mod tls;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use domain::model::{
    AudioStatus, DisplayGeometry, FramebufferFormat, PointerButton, RemoteDesktopPhase,
    RemoteInputEvent,
};
use domain::{DomainError, DomainResult};
use ironrdp_cliprdr::CliprdrClient;
use ironrdp_connector::connection_activation::ConnectionActivationState;
use ironrdp_connector::sspi::generator::NetworkRequest;
use ironrdp_connector::{
    AudioPlaybackMode, BitmapConfig, ClientConnector, Config, ConnectorErrorKind, Credentials,
    DesktopSize, ServerName,
};
use ironrdp_core::WriteBuf;
use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_displaycontrol::pdu::{DisplayControlCapabilities, MonitorLayoutEntry};
use ironrdp_dvc::DrdynvcClient;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::gcc::{self, RdpVersion};
use ironrdp_pdu::input::fast_path::{FastPathInputEvent, KeyboardFlags as FastKeyboardFlags};
use ironrdp_pdu::input::mouse::PointerFlags;
use ironrdp_pdu::input::scan_code::{KeyboardFlags as SlowKeyboardFlags, ScanCodePdu};
use ironrdp_pdu::input::unicode::{KeyboardFlags as SlowUnicodeFlags, UnicodePdu};
use ironrdp_pdu::input::{InputEvent, InputEventPdu, MousePdu};
use ironrdp_pdu::rdp::capability_sets::{InputFlags, RailSupportLevel, client_codecs_capabilities};
use ironrdp_pdu::rdp::client_info::{PerformanceFlags, TimezoneInfo};
use ironrdp_pdu::rdp::headers::ShareDataPdu;
use ironrdp_rdpsnd::client::Rdpsnd;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput};
use ironrdp_svc::SvcProcessorMessages;
use ironrdp_tokio::{
    FramedWrite as _, NetworkClient, TokioFramed, connect_begin, connect_finalize,
    mark_as_upgraded, single_sequence_step,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::driver::{
    FrameBuffer, LatestFrameMailbox, RemoteByteStream, RemoteConnectFuture, RemoteDesktopCommand,
    RemoteDesktopConnectionConfig, RemoteDesktopDriver, RemoteDesktopEvent,
    RemoteDesktopSessionHandle, RemoteSessionChannels,
};
use crate::keymap::{rdp_ctrl_alt_del_sequence, rdp_scancode_for_key};

use self::audio::{SystemAudioProbe, initialize_rdp_audio_with_probe, toggled_audio_status};
use self::clipboard::{RdpClipboardAction, SharedLocalClipboard, ToriiCliprdrBackend};
use self::drives::{build_rdpdr_channel, prepare_shared_folders};
use self::tls::upgrade_rdp_stream_with_tofu;

const DEFAULT_RDP_WIDTH: u16 = 1280;
const DEFAULT_RDP_HEIGHT: u16 = 800;
const DISPLAY_CONTROL_MIN_DIM: u32 = 200;
const DISPLAY_CONTROL_MAX_DIM: u32 = 8192;
const DISPLAY_CONTROL_DEBOUNCE: Duration = Duration::from_millis(200);
const COMMAND_QUEUE_CAPACITY: usize = 256;

/// Native RDP driver backed by IronRDP and `rustls-ring`.
#[derive(Debug, Default, Clone)]
pub struct RdpDriver;

impl RdpDriver {
    pub fn new() -> Self {
        Self
    }
}

impl RemoteDesktopDriver for RdpDriver {
    fn connect_stream<'a>(
        &'a self,
        stream: Box<dyn RemoteByteStream>,
        config: RemoteDesktopConnectionConfig,
        cancel: CancellationToken,
    ) -> RemoteConnectFuture<'a> {
        Box::pin(connect_rdp_stream(stream, config, cancel))
    }
}

/// Clamp requested dimensions into `[200, 8192]` with even width and scale proportionally within server `DISPLAYCONTROL_CAPS_PDU` monitor area limits.
pub fn clamp_and_fit_display_size(
    requested_width: u32,
    requested_height: u32,
    caps: Option<DisplayControlCapabilities>,
) -> Result<(u32, u32), String> {
    let (width, height) =
        MonitorLayoutEntry::adjust_display_size(requested_width.max(1), requested_height.max(1));

    let Some(caps) = caps else {
        return Ok((width, height));
    };

    let max_area = caps.max_monitor_area();
    if max_area < u64::from(DISPLAY_CONTROL_MIN_DIM) * u64::from(DISPLAY_CONTROL_MIN_DIM) {
        return Err(format!(
            "server maximum monitor area ({max_area} px) is below the 200x200 minimum"
        ));
    }

    if u64::from(width).saturating_mul(u64::from(height)) <= max_area {
        return Ok((width, height));
    }

    let wide_width = u128::from(width);
    let wide_height = u128::from(height);
    let wide_area = u128::from(max_area);
    let scaled_w = ((wide_width * wide_width * wide_area) / (wide_width * wide_height)).isqrt();
    let mut candidate_w = u32::try_from(scaled_w).unwrap_or(DISPLAY_CONTROL_MAX_DIM);
    candidate_w = candidate_w.min(DISPLAY_CONTROL_MAX_DIM);
    // Round down to an even width so we stay proportional within `max_area`.
    candidate_w &= !1;
    let mut candidate_h = u32::try_from((u128::from(candidate_w) * wide_height) / wide_width)
        .unwrap_or(DISPLAY_CONTROL_MAX_DIM)
        .min(DISPLAY_CONTROL_MAX_DIM);

    if candidate_w < DISPLAY_CONTROL_MIN_DIM || candidate_h < DISPLAY_CONTROL_MIN_DIM {
        return Err(format!(
            "cannot resize proportionally to {requested_width}x{requested_height} within server area limit ({max_area} px)"
        ));
    }

    while u64::from(candidate_w).saturating_mul(u64::from(candidate_h)) > max_area {
        if candidate_w <= DISPLAY_CONTROL_MIN_DIM + 1 {
            return Err(format!(
                "cannot resize proportionally to {requested_width}x{requested_height} within server area limit ({max_area} px)"
            ));
        }
        candidate_w -= 2;
        candidate_h = u32::try_from((u128::from(candidate_w) * wide_height) / wide_width)
            .unwrap_or(DISPLAY_CONTROL_MAX_DIM)
            .min(DISPLAY_CONTROL_MAX_DIM);
        if candidate_h < DISPLAY_CONTROL_MIN_DIM {
            return Err(format!(
                "cannot resize proportionally to {requested_width}x{requested_height} within server area limit ({max_area} px)"
            ));
        }
    }

    let (fit_w, fit_h) = MonitorLayoutEntry::adjust_display_size(candidate_w, candidate_h);
    if u64::from(fit_w).saturating_mul(u64::from(fit_h)) > max_area {
        return Err(format!(
            "cannot resize to {requested_width}x{requested_height} within server area limit ({max_area} px)"
        ));
    }

    Ok((fit_w, fit_h))
}

/// Debouncing scheduler (`>= 200ms`) for dynamic RDP Display Control resize PDUs.
#[derive(Debug)]
pub struct DisplayResizeScheduler {
    debounce: Duration,
    last_sent_at: Option<Instant>,
    pending: Option<(u32, u32)>,
    pending_since: Option<Instant>,
    last_sent_size: Option<(u32, u32)>,
}

impl DisplayResizeScheduler {
    pub fn new(debounce: Duration) -> Self {
        Self {
            debounce: debounce.max(DISPLAY_CONTROL_DEBOUNCE),
            last_sent_at: None,
            pending: None,
            pending_since: None,
            last_sent_size: None,
        }
    }

    /// Record a requested resize; latest size wins before emitting over Display Control.
    pub fn request(&mut self, width: u32, height: u32, now: Instant) {
        self.pending = Some((width, height));
        self.pending_since.get_or_insert(now);
    }

    /// Peek at the debounced, fitted resize target without consuming `pending` until transmission succeeds.
    pub fn peek_ready_at(
        &self,
        now: Instant,
        caps: Option<DisplayControlCapabilities>,
    ) -> Result<Option<(u32, u32)>, String> {
        let Some((req_w, req_h)) = self.pending else {
            return Ok(None);
        };
        if let Some(last_sent) = self.last_sent_at
            && now.saturating_duration_since(last_sent) < self.debounce
        {
            return Ok(None);
        }
        if let Some(since) = self.pending_since
            && self.last_sent_at.is_none()
            && now.saturating_duration_since(since) < Duration::from_millis(25)
        {
            return Ok(None);
        }

        let (fit_w, fit_h) = clamp_and_fit_display_size(req_w, req_h, caps)?;
        if self.last_sent_size == Some((fit_w, fit_h)) {
            return Ok(None);
        }
        Ok(Some((fit_w, fit_h)))
    }

    /// Drop any staged resize request (for instance after rejecting unsupported server caps).
    pub fn clear_pending(&mut self) {
        self.pending = None;
        self.pending_since = None;
    }

    /// Commit a resize target after Display Control encoded a layout PDU.
    pub fn mark_sent(&mut self, now: Instant, size: (u32, u32)) {
        self.pending = None;
        self.pending_since = None;
        self.last_sent_at = Some(now);
        self.last_sent_size = Some(size);
    }

    /// Pop a sanitized resize request once the debounce interval has elapsed since the previous emit.
    pub fn take_ready_at(
        &mut self,
        now: Instant,
        caps: Option<DisplayControlCapabilities>,
    ) -> Result<Option<(u32, u32)>, String> {
        let Some((fit_w, fit_h)) = self.peek_ready_at(now, caps).inspect_err(|_| {
            self.clear_pending();
        })?
        else {
            if self.pending.is_some()
                && let Some(last) = self.last_sent_size
                && let Ok(fitted) = self
                    .pending
                    .map(|(w, h)| clamp_and_fit_display_size(w, h, caps))
                    .transpose()
                && fitted == Some(last)
            {
                let elapsed_ok = self
                    .last_sent_at
                    .is_none_or(|t| now.saturating_duration_since(t) >= self.debounce)
                    && self.pending_since.is_none_or(|t| {
                        self.last_sent_at.is_some()
                            || now.saturating_duration_since(t) >= Duration::from_millis(25)
                    });
                if elapsed_ok {
                    self.clear_pending();
                }
            }
            return Ok(None);
        };
        self.mark_sent(now, (fit_w, fit_h));
        Ok(Some((fit_w, fit_h)))
    }
}

async fn run_cancellable<T>(
    cancel: &CancellationToken,
    fut: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        res = fut => Some(res),
    }
}

async fn send_graceful_shutdown<S>(active_stage: &mut ActiveStage, framed: &mut TokioFramed<S>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + Sync + 'static,
{
    if let Ok(outputs) = active_stage.graceful_shutdown()
        && tokio::time::timeout(Duration::from_secs(2), async {
            for out in outputs {
                if let ActiveStageOutput::ResponseFrame(frame) = out
                    && let Err(err) = framed.write_all(&frame).await
                {
                    tracing::debug!(error = %err, "RDP graceful shutdown write error");
                    break;
                }
            }
        })
        .await
        .is_err()
    {
        tracing::debug!("RDP graceful shutdown write timed out");
    }
}

/// Minimal `NetworkClient` for CredSSP NTLM authentication without pulling `reqwest` into `crates/remote`.
struct NTLMOnlyNetworkClient;

impl NetworkClient for NTLMOnlyNetworkClient {
    async fn send(
        &mut self,
        _network_request: &NetworkRequest,
    ) -> ironrdp_connector::ConnectorResult<Vec<u8>> {
        Err(ironrdp_connector::general_err!(
            "external KDC network lookups are not supported in Torii desktop NLA mode"
        ))
    }
}

#[expect(
    deprecated,
    reason = "ironrdp_connector::Config requires naming all struct fields including enable_audio_playback"
)]
fn build_connector_config(config: &RemoteDesktopConnectionConfig, audio_enabled: bool) -> Config {
    let username = config.profile.username.clone().unwrap_or_default();
    let password = config
        .password
        .as_ref()
        .map(|secret| secret.expose_secret().to_owned())
        .unwrap_or_default();

    let codecs = client_codecs_capabilities(&["remotefx:on"])
        .unwrap_or_else(|_| ironrdp_pdu::rdp::capability_sets::BitmapCodecs(Vec::new()));

    Config {
        desktop_size: DesktopSize {
            width: DEFAULT_RDP_WIDTH,
            height: DEFAULT_RDP_HEIGHT,
        },
        monitor_layout: None,
        desktop_scale_factor: 100,
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        monitor_extended_layout: None,
        relative_mouse_input: false,
        enable_tls: true,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        credentials: Credentials::UsernamePassword { username, password },
        domain: config.profile.domain.clone(),
        client_build: 0,
        client_name: "Torii".into(),
        keyboard_type: gcc::KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_layout: 0x0409,
        keyboard_functional_keys_count: 12,
        connection_type: gcc::ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: Some(BitmapConfig {
            lossy_compression: false,
            color_depth: 32,
            codecs,
            drawing_orders: false,
        }),
        dig_product_id: String::new(),
        client_dir: String::new(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
        platform: current_platform_type(),
        hardware_id: None,
        request_data: None,
        autologon: false,
        enable_audio_playback: audio_enabled,
        enable_audio_capture: false,
        redirect_multiple_audio_devices: false,
        audio_playback_mode: Some(if audio_enabled {
            AudioPlaybackMode::Client
        } else {
            AudioPlaybackMode::Disabled
        }),
        performance_flags: PerformanceFlags::default(),
        license_cache: None,
        timezone_info: TimezoneInfo::default(),
        dynamic_time_zone: None,
        compression_type: None,
        enable_server_pointer: true,
        pointer_software_rendering: true,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: false,
        // `0x0008_0004` corresponds to `RdpVersion::V5_PLUS` without tripping numeric suffix lints.
        rdp_version: RdpVersion::from(0x0008_0004),
    }
}

fn current_platform_type() -> ironrdp_pdu::rdp::capability_sets::MajorPlatformType {
    #[cfg(windows)]
    {
        ironrdp_pdu::rdp::capability_sets::MajorPlatformType::WINDOWS
    }
    #[cfg(target_os = "macos")]
    {
        ironrdp_pdu::rdp::capability_sets::MajorPlatformType::MACINTOSH
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        ironrdp_pdu::rdp::capability_sets::MajorPlatformType::UNIX
    }
}

fn emit_event(tx: &mpsc::UnboundedSender<RemoteDesktopEvent>, event: RemoteDesktopEvent) {
    if tx.send(event).is_err() {
        tracing::debug!("RDP event receiver dropped");
    }
}

fn supports_fastpath_input(flags: InputFlags) -> bool {
    // Bit `0x0020` represents `FASTPATH_INPUT_2` in `[MS-RDPBCGR] 2.2.7.1.6`.
    flags.intersects(InputFlags::FASTPATH_INPUT | InputFlags::from_bits_retain(0x0020))
}

fn map_connector_error(err: ironrdp_connector::ConnectorError) -> DomainError {
    let message = err.report().to_string();
    match err.kind() {
        ConnectorErrorKind::AccessDenied
        | ConnectorErrorKind::Credssp(_)
        | ConnectorErrorKind::EntraAuth(_)
        | ConnectorErrorKind::Rdstls(_) => DomainError::RemoteDesktopAuthFailed(message),
        _ => DomainError::RemoteDesktopProtocol(message),
    }
}

async fn connect_rdp_stream(
    stream: Box<dyn RemoteByteStream>,
    config: RemoteDesktopConnectionConfig,
    cancel: CancellationToken,
) -> DomainResult<RemoteSessionChannels> {
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let worker_cancel = cancel.clone();

    // IronRDP's `ironrdp_async` connection helpers hold `&dyn PduHint` across `.await` points
    // without HRTB `Send` compatibility on boxed futures, so each RDP session runs inside a
    // dedicated single-thread Tokio runtime + `LocalSet` while publishing frames lock-free.
    std::thread::Builder::new()
        .name("torii-rdp-session".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    if ready_tx
                        .send(Err(DomainError::RemoteDesktopProtocol(format!(
                            "failed to initialize RDP runtime: {err}"
                        ))))
                        .is_err()
                    {
                        tracing::debug!("RDP connect waiter dropped before runtime error");
                    }
                    return;
                }
            };
            let local = tokio::task::LocalSet::new();
            local.block_on(&rt, async move {
                match establish_rdp_connection(stream, config, worker_cancel.clone()).await {
                    Ok((session, event_rx, loop_ctx)) => {
                        if ready_tx.send(Ok((session, event_rx))).is_err() {
                            worker_cancel.cancel();
                            return;
                        }
                        run_rdp_session_loop(loop_ctx).await;
                    }
                    Err(err) => {
                        if ready_tx.send(Err(err)).is_err() {
                            tracing::debug!("RDP connect waiter dropped before error");
                        }
                    }
                }
            });
        })
        .map_err(|err| {
            DomainError::RemoteDesktopProtocol(format!("failed to spawn RDP session thread: {err}"))
        })?;

    tokio::select! {
        _ = cancel.cancelled() => Err(DomainError::Cancelled),
        res = ready_rx => res.map_err(|_| {
            DomainError::RemoteDesktopProtocol("RDP session thread terminated unexpectedly".into())
        })?,
    }
}

async fn establish_rdp_connection(
    stream: Box<dyn RemoteByteStream>,
    config: RemoteDesktopConnectionConfig,
    cancel: CancellationToken,
) -> DomainResult<(
    RemoteDesktopSessionHandle,
    mpsc::UnboundedReceiver<RemoteDesktopEvent>,
    RdpLoopContext<ironrdp_tls::TlsStream<Box<dyn RemoteByteStream>>>,
)> {
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    emit_event(
        &event_tx,
        RemoteDesktopEvent::PhaseChanged(RemoteDesktopPhase::Connecting),
    );

    let host = config.profile.host.clone();
    let port = config.profile.port;
    let saved_fp = config.profile.tls_fingerprint_sha256.clone();
    let tls_verifier = config.tls_verifier.clone();
    let options = config.profile.options.clone();
    let connect_timeout = config.connect_timeout;

    let muted_flag = Arc::new(AtomicBool::new(false));
    let (audio_handler, initial_audio_status) = initialize_rdp_audio_with_probe(
        options.enable_audio,
        Arc::clone(&muted_flag),
        &SystemAudioProbe,
    );

    let prepared_folders = if options.shared_folders.is_empty() {
        drives::PreparedSharedFolders::default()
    } else {
        prepare_shared_folders(&options.shared_folders)
    };
    for warning in prepared_folders.warnings {
        emit_event(&event_tx, RemoteDesktopEvent::Warning(warning));
    }

    let shared_clipboard = SharedLocalClipboard::default();
    let (clip_action_tx, clip_action_rx) = mpsc::unbounded_channel();

    let display_caps: Arc<StdMutex<Option<DisplayControlCapabilities>>> =
        Arc::new(StdMutex::new(None));
    let display_caps_writer = Arc::clone(&display_caps);

    let connector_config = build_connector_config(&config, options.enable_audio);
    let client_addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut connector = ClientConnector::new(connector_config, client_addr);

    if options.enable_dynamic_resize {
        let display_control = DisplayControlClient::new(move |caps| {
            match display_caps_writer.lock() {
                Ok(mut guard) => *guard = Some(caps),
                Err(poisoned) => *poisoned.into_inner() = Some(caps),
            }
            Ok(Vec::new())
        });
        let drdynvc = DrdynvcClient::new().with_dynamic_channel(display_control);
        connector.attach_static_channel(drdynvc);
    }

    if options.enable_clipboard {
        let backend = ToriiCliprdrBackend::new(shared_clipboard.clone(), clip_action_tx);
        connector.attach_static_channel(CliprdrClient::new(Box::new(backend)));
    }

    if options.enable_audio || !prepared_folders.valid.is_empty() {
        connector.attach_static_channel(Rdpsnd::new(audio_handler));
    }

    if !prepared_folders.valid.is_empty() {
        let mut warnings = Vec::new();
        match build_rdpdr_channel(&prepared_folders.valid, "ToriiDesktop", &mut warnings) {
            Ok(rdpdr) => connector.attach_static_channel(rdpdr),
            Err(err) => {
                emit_event(&event_tx, RemoteDesktopEvent::Warning(err));
            }
        }
        for warning in warnings {
            emit_event(&event_tx, RemoteDesktopEvent::Warning(warning));
        }
    }

    let mut framed = TokioFramed::new(stream);
    let event_tx_hs = event_tx.clone();
    let handshake_fut = async move {
        let should_upgrade =
            tokio::time::timeout(connect_timeout, connect_begin(&mut framed, &mut connector))
                .await
                .map_err(|_| DomainError::Timeout("RDP negotiation timed out".into()))?
                .map_err(map_connector_error)?;

        let (mut tls_framed, server_public_key, tls_outcome) = upgrade_rdp_stream_with_tofu(
            framed,
            host.clone(),
            port,
            saved_fp,
            tls_verifier,
            connect_timeout,
        )
        .await?;

        if tls_outcome.should_save {
            emit_event(
                &event_tx_hs,
                RemoteDesktopEvent::TlsFingerprintLearned(tls_outcome.presented_fingerprint),
            );
        }

        let upgraded = mark_as_upgraded(should_upgrade, &mut connector);
        let mut net_client = NTLMOnlyNetworkClient;
        let outcome = tokio::time::timeout(
            connect_timeout,
            connect_finalize(
                upgraded,
                connector,
                &mut tls_framed,
                &mut net_client,
                ServerName::new(host),
                server_public_key,
                None,
            ),
        )
        .await
        .map_err(|_| DomainError::Timeout("RDP authentication timed out".into()))?
        .map_err(map_connector_error)?;

        let conn_res = outcome.into_connected().map_err(map_connector_error)?;
        Ok::<_, DomainError>((tls_framed, conn_res))
    };

    let (tls_framed, conn_res) = tokio::select! {
        _ = cancel.cancelled() => {
            emit_event(&event_tx, RemoteDesktopEvent::PhaseChanged(RemoteDesktopPhase::Closed));
            emit_event(&event_tx, RemoteDesktopEvent::Closed);
            return Err(DomainError::Cancelled);
        }
        res = handshake_fut => res?,
    };

    let mailbox = LatestFrameMailbox::new();
    let (cmd_tx, cmd_rx) = mpsc::channel(COMMAND_QUEUE_CAPACITY);

    emit_event(
        &event_tx,
        RemoteDesktopEvent::GeometryChanged(DisplayGeometry {
            width: u32::from(conn_res.desktop_size.width),
            height: u32::from(conn_res.desktop_size.height),
        }),
    );
    emit_event(
        &event_tx,
        RemoteDesktopEvent::AudioStatusChanged(initial_audio_status.clone()),
    );
    emit_event(
        &event_tx,
        RemoteDesktopEvent::PhaseChanged(RemoteDesktopPhase::Connected),
    );

    let session = RemoteDesktopSessionHandle::new(mailbox.clone(), cmd_tx, cancel.clone());
    let loop_ctx = RdpLoopContext {
        framed: tls_framed,
        conn_res,
        mailbox,
        cmd_rx,
        event_tx,
        clip_action_rx,
        shared_clipboard,
        display_caps,
        muted_flag,
        audio_status: initial_audio_status,
        clipboard_enabled: options.enable_clipboard,
        resize_enabled: options.enable_dynamic_resize,
        cancel,
    };

    Ok((session, event_rx, loop_ctx))
}

struct RdpLoopContext<S>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + Sync + 'static,
{
    framed: TokioFramed<S>,
    conn_res: ironrdp_connector::ConnectionResult,
    mailbox: LatestFrameMailbox,
    cmd_rx: mpsc::Receiver<RemoteDesktopCommand>,
    event_tx: mpsc::UnboundedSender<RemoteDesktopEvent>,
    clip_action_rx: mpsc::UnboundedReceiver<RdpClipboardAction>,
    shared_clipboard: SharedLocalClipboard,
    display_caps: Arc<StdMutex<Option<DisplayControlCapabilities>>>,
    muted_flag: Arc<AtomicBool>,
    audio_status: AudioStatus,
    clipboard_enabled: bool,
    resize_enabled: bool,
    cancel: CancellationToken,
}

async fn run_rdp_session_loop<S>(ctx: RdpLoopContext<S>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + Sync + 'static,
{
    let RdpLoopContext {
        mut framed,
        conn_res,
        mailbox,
        mut cmd_rx,
        event_tx,
        mut clip_action_rx,
        shared_clipboard,
        display_caps,
        muted_flag,
        mut audio_status,
        clipboard_enabled,
        resize_enabled,
        cancel,
    } = ctx;

    let activation_factory = conn_res.activation_factory;
    let mut input_flags = conn_res.input_flags;
    let mut refresh_rect_support = conn_res.refresh_rect_support;
    let mut suppress_output_support = conn_res.suppress_output_support;

    let mut image = DecodedImage::new(
        PixelFormat::BgrA32,
        conn_res.desktop_size.width,
        conn_res.desktop_size.height,
    );
    let mut active_stage = ActiveStageBuilder {
        static_channels: conn_res.static_channels,
        user_channel_id: conn_res.user_channel_id,
        io_channel_id: conn_res.io_channel_id,
        message_channel_id: conn_res.message_channel_id,
        share_id: conn_res.share_id,
        compression_type: conn_res.compression_type,
        enable_server_pointer: conn_res.enable_server_pointer,
        pointer_software_rendering: conn_res.pointer_software_rendering,
    }
    .build();

    let mut resize_scheduler = DisplayResizeScheduler::new(DISPLAY_CONTROL_DEBOUNCE);
    let mut resize_tick = tokio::time::interval(Duration::from_millis(50));
    resize_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut cliprdr_ready = false;
    let mut pending_local_announce = false;
    let mut write_buf = WriteBuf::new();

    let close_reason: Option<String> = 'session: loop {
        // No `biased` ordering: a continuously ready read_pdu must not starve
        // clipboard, command, or resize branches; tokio picks randomly among
        // ready branches while cancellation stays selectable.
        tokio::select! {
            _ = cancel.cancelled() => {
                send_graceful_shutdown(&mut active_stage, &mut framed).await;
                break 'session None;
            }
            pdu_res = framed.read_pdu() => {
                match pdu_res {
                    Ok((action, frame)) => {
                        match active_stage.process(&mut image, action, &frame, None) {
                            Ok(outputs) => {
                                for output in outputs {
                                    match output {
                                        ActiveStageOutput::ResponseFrame(resp) => {
                                            let Some(res) = run_cancellable(&cancel, framed.write_all(&resp)).await else {
                                                break 'session None;
                                            };
                                            if let Err(err) = res {
                                                break 'session Some(format!("RDP write failed: {err}"));
                                            }
                                        }
                                        ActiveStageOutput::GraphicsUpdate(_) => {
                                            publish_decoded_image(&image, &mailbox, &event_tx);
                                        }
                                        ActiveStageOutput::Terminate(reason) => {
                                            match reason {
                                                ironrdp_session::GracefulDisconnectReason::UserInitiated
                                                | ironrdp_session::GracefulDisconnectReason::ServerInitiated => {
                                                    break 'session None;
                                                }
                                                ironrdp_session::GracefulDisconnectReason::Other(msg) => {
                                                    break 'session Some(msg);
                                                }
                                            }
                                        }
                                        ActiveStageOutput::DeactivateAll => {
                                            let mut seq = activation_factory.create();
                                            let Some(reactivate_res) = run_cancellable(&cancel, async {
                                                loop {
                                                    write_buf.clear();
                                                    single_sequence_step(&mut framed, &mut seq, &mut write_buf)
                                                        .await
                                                        .map_err(|err| format!("RDP reactivation failed: {err}"))?;
                                                    if let ConnectionActivationState::Finalized {
                                                        desktop_size,
                                                        share_id,
                                                        input_flags: new_input_flags,
                                                        static_channel_chunk_size,
                                                        enable_server_pointer,
                                                        pointer_software_rendering,
                                                        refresh_rect_support: new_refresh,
                                                        suppress_output_support: new_suppress,
                                                        window_support_level,
                                                        ..
                                                    } = seq.connection_activation_state()
                                                    {
                                                        return Ok((
                                                            desktop_size,
                                                            share_id,
                                                            new_input_flags,
                                                            static_channel_chunk_size,
                                                            enable_server_pointer,
                                                            pointer_software_rendering,
                                                            new_refresh,
                                                            new_suppress,
                                                            window_support_level,
                                                        ));
                                                    }
                                                }
                                            }).await else {
                                                break 'session None;
                                            };

                                            match reactivate_res {
                                                Ok((
                                                    desktop_size,
                                                    share_id,
                                                    new_input_flags,
                                                    static_channel_chunk_size,
                                                    enable_server_pointer,
                                                    pointer_software_rendering,
                                                    new_refresh,
                                                    new_suppress,
                                                    window_support_level,
                                                )) => {
                                                    if !active_stage.reactivate(
                                                        activation_factory.io_channel_id(),
                                                        activation_factory.user_channel_id(),
                                                        share_id,
                                                        enable_server_pointer,
                                                        pointer_software_rendering,
                                                        static_channel_chunk_size,
                                                    ) {
                                                        break 'session Some("RDP reactivation rejected chunk size".into());
                                                    }
                                                    active_stage.set_window_support_level(window_support_level);
                                                    input_flags = new_input_flags;
                                                    refresh_rect_support = new_refresh;
                                                    suppress_output_support = new_suppress;
                                                    if image.width() != desktop_size.width || image.height() != desktop_size.height {
                                                        image = DecodedImage::new(
                                                            PixelFormat::BgrA32,
                                                            desktop_size.width,
                                                            desktop_size.height,
                                                        );
                                                        emit_event(
                                                            &event_tx,
                                                            RemoteDesktopEvent::GeometryChanged(DisplayGeometry {
                                                                width: u32::from(desktop_size.width),
                                                                height: u32::from(desktop_size.height),
                                                            }),
                                                        );
                                                    }
                                                }
                                                Err(err) => break 'session Some(err),
                                            }
                                        }
                                        ActiveStageOutput::ServerRedirection(_) => {
                                            break 'session Some("RDP server requested cluster redirection (unsupported)".into());
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Err(err) => break 'session Some(format!("RDP session error: {err}")),
                        }
                    }
                    Err(err) => {
                        if err.kind() == std::io::ErrorKind::UnexpectedEof {
                            break 'session None;
                        }
                        break 'session Some(format!("RDP read failed: {err}"));
                    }
                }
            }
            Some(clip_action) = clip_action_rx.recv() => {
                match clip_action {
                    RdpClipboardAction::Ready => {
                        cliprdr_ready = true;
                        if pending_local_announce {
                            pending_local_announce = false;
                            let Some(res) = run_cancellable(
                                &cancel,
                                send_cliprdr_copy_offer(&mut active_stage, &mut framed),
                            )
                            .await
                            else {
                                break 'session None;
                            };
                            if let Err(err) = res {
                                emit_event(&event_tx, RemoteDesktopEvent::Warning(err));
                            }
                        }
                    }
                    RdpClipboardAction::RequestInitialFormatList => {
                        if let Some(cliprdr) = active_stage.get_svc_processor_mut::<CliprdrClient>() {
                            let formats = vec![ironrdp_cliprdr::pdu::ClipboardFormat::new(
                                ironrdp_cliprdr::pdu::ClipboardFormatId::CF_UNICODETEXT,
                            )];
                            if let Ok(msgs) = cliprdr.initiate_copy(&formats) {
                                let svc_msgs: SvcProcessorMessages<CliprdrClient> = msgs;
                                if let Ok(frame) = active_stage.process_svc_processor_messages(svc_msgs) {
                                    let Some(res) = run_cancellable(&cancel, framed.write_all(&frame)).await else {
                                        break 'session None;
                                    };
                                    if let Err(err) = res {
                                        break 'session Some(format!("RDP clipboard write failed: {err}"));
                                    }
                                }
                            }
                        }
                    }
                    RdpClipboardAction::InitiatePaste(format_id) => {
                        if let Some(cliprdr) = active_stage.get_svc_processor_mut::<CliprdrClient>()
                            && let Ok(msgs) = cliprdr.initiate_paste(format_id)
                            && let Ok(frame) = active_stage.process_svc_processor_messages(msgs)
                        {
                            let Some(res) = run_cancellable(&cancel, framed.write_all(&frame)).await else {
                                break 'session None;
                            };
                            if let Err(err) = res {
                                break 'session Some(format!("RDP clipboard paste failed: {err}"));
                            }
                        }
                    }
                    RdpClipboardAction::SubmitFormatData(resp) => {
                        if let Some(cliprdr) = active_stage.get_svc_processor::<CliprdrClient>()
                            && let Ok(msgs) = cliprdr.submit_format_data(resp)
                            && let Ok(frame) = active_stage.process_svc_processor_messages(msgs)
                        {
                            let Some(res) = run_cancellable(&cancel, framed.write_all(&frame)).await else {
                                break 'session None;
                            };
                            if let Err(err) = res {
                                break 'session Some(format!("RDP clipboard response failed: {err}"));
                            }
                        }
                    }
                    RdpClipboardAction::RemoteTextReceived(text) => {
                        emit_event(&event_tx, RemoteDesktopEvent::ClipboardReceived(text));
                    }
                    RdpClipboardAction::Warning(msg) => {
                        emit_event(&event_tx, RemoteDesktopEvent::Warning(msg));
                    }
                }
            }
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    RemoteDesktopCommand::Disconnect => {
                        send_graceful_shutdown(&mut active_stage, &mut framed).await;
                        break 'session None;
                    }
                    RemoteDesktopCommand::Input(event) => {
                        let use_fastpath = supports_fastpath_input(input_flags);
                        let Some(res) = run_cancellable(
                            &cancel,
                            send_rdp_input(
                                &mut active_stage,
                                &mut image,
                                &mut framed,
                                &event,
                                use_fastpath,
                            ),
                        )
                        .await
                        else {
                            break 'session None;
                        };
                        match res {
                            Ok(true) => {
                                publish_decoded_image(&image, &mailbox, &event_tx);
                            }
                            Ok(false) => {}
                            Err(err) => break 'session Some(err),
                        }
                    }
                    RemoteDesktopCommand::CtrlAltDel => {
                        let use_fastpath = supports_fastpath_input(input_flags);
                        let events = ctrl_alt_del_fastpath_events();
                        let Some(res) = run_cancellable(
                            &cancel,
                            send_fastpath_or_slowpath(
                                &mut active_stage,
                                &mut image,
                                &mut framed,
                                &events,
                                use_fastpath,
                            ),
                        )
                        .await
                        else {
                            break 'session None;
                        };
                        match res {
                            Ok(true) => {
                                publish_decoded_image(&image, &mailbox, &event_tx);
                            }
                            Ok(false) => {}
                            Err(err) => break 'session Some(err),
                        }
                    }
                    RemoteDesktopCommand::Clipboard(text) => {
                        if !clipboard_enabled {
                            emit_event(
                                &event_tx,
                                RemoteDesktopEvent::Warning("clipboard redirection is disabled".into()),
                            );
                            continue;
                        }
                        if shared_clipboard.set_text(text) {
                            emit_event(
                                &event_tx,
                                RemoteDesktopEvent::Warning("RDP clipboard payload exceeded 1 MiB limit and was truncated".into()),
                            );
                        }
                        if cliprdr_ready {
                            let Some(res) = run_cancellable(
                                &cancel,
                                send_cliprdr_copy_offer(&mut active_stage, &mut framed),
                            )
                            .await
                            else {
                                break 'session None;
                            };
                            if let Err(err) = res {
                                emit_event(&event_tx, RemoteDesktopEvent::Warning(err));
                            }
                        } else {
                            pending_local_announce = true;
                        }
                    }
                    RemoteDesktopCommand::RequestResize { width, height } => {
                        if resize_enabled {
                            resize_scheduler.request(width, height, Instant::now());
                        }
                    }
                    RemoteDesktopCommand::SetAudioMuted(muted) => {
                        muted_flag.store(muted, Ordering::Release);
                        audio_status = toggled_audio_status(&audio_status, muted);
                        emit_event(
                            &event_tx,
                            RemoteDesktopEvent::AudioStatusChanged(audio_status.clone()),
                        );
                    }
                    RemoteDesktopCommand::RequestRefresh => {
                        if let Ok(frames) = active_stage.request_full_redraw(
                            image.width(),
                            image.height(),
                            refresh_rect_support,
                            suppress_output_support,
                        ) {
                            for frame in frames {
                                let Some(res) = run_cancellable(&cancel, framed.write_all(&frame)).await else {
                                    break 'session None;
                                };
                                if let Err(err) = res {
                                    break 'session Some(format!("RDP refresh failed: {err}"));
                                }
                            }
                        }
                    }
                }
            }
            _ = resize_tick.tick(), if resize_enabled => {
                let caps = match display_caps.lock() {
                    Ok(guard) => *guard,
                    Err(poisoned) => *poisoned.into_inner(),
                };
                let now = Instant::now();
                match resize_scheduler.peek_ready_at(now, caps) {
                    Ok(Some((w, h))) => {
                        if let Some(encoded_res) = active_stage.encode_resize(w, h, None, None) {
                            resize_scheduler.mark_sent(now, (w, h));
                            match encoded_res {
                                Ok(frame) => {
                                    let Some(res) = run_cancellable(&cancel, framed.write_all(&frame)).await else {
                                        break 'session None;
                                    };
                                    if let Err(err) = res {
                                        emit_event(
                                            &event_tx,
                                            RemoteDesktopEvent::Warning(format!("RDP resize send failed: {err}")),
                                        );
                                    }
                                }
                                Err(err) => {
                                    emit_event(
                                        &event_tx,
                                        RemoteDesktopEvent::Warning(format!("RDP resize encoding failed: {err}")),
                                    );
                                }
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(err_msg) => {
                        resize_scheduler.clear_pending();
                        emit_event(&event_tx, RemoteDesktopEvent::Warning(err_msg));
                    }
                }
            }
        }
    };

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

fn publish_decoded_image(
    image: &DecodedImage,
    mailbox: &LatestFrameMailbox,
    event_tx: &mpsc::UnboundedSender<RemoteDesktopEvent>,
) {
    if image.width() == 0 || image.height() == 0 {
        return;
    }
    let mut bgra = image.data().to_vec();
    for px in bgra.as_chunks_mut::<4>().0 {
        px[3] = 0xFF;
    }
    let frame = FrameBuffer {
        width: u32::from(image.width()),
        height: u32::from(image.height()),
        format: FramebufferFormat::Bgra8,
        bgra,
        generation: 0,
        dirty_rect: None,
    };
    if mailbox.publish(frame).is_ok() {
        emit_event(event_tx, RemoteDesktopEvent::FrameAvailable);
    }
}

async fn send_cliprdr_copy_offer<S>(
    active_stage: &mut ActiveStage,
    framed: &mut TokioFramed<S>,
) -> Result<(), String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + Sync + 'static,
{
    let Some(cliprdr) = active_stage.get_svc_processor_mut::<CliprdrClient>() else {
        return Ok(());
    };
    let formats = vec![ironrdp_cliprdr::pdu::ClipboardFormat::new(
        ironrdp_cliprdr::pdu::ClipboardFormatId::CF_UNICODETEXT,
    )];
    let msgs = cliprdr
        .initiate_copy(&formats)
        .map_err(|err| format!("failed to build CLIPRDR FormatList: {err}"))?;
    let frame = active_stage
        .process_svc_processor_messages(msgs)
        .map_err(|err| format!("failed to encode CLIPRDR FormatList: {err}"))?;
    framed
        .write_all(&frame)
        .await
        .map_err(|err| format!("failed to write CLIPRDR FormatList: {err}"))
}

fn translate_to_fastpath_events(event: &RemoteInputEvent) -> Vec<FastPathInputEvent> {
    match event {
        RemoteInputEvent::Key {
            logical_key,
            physical_code,
            pressed,
        } => {
            if let Some(scancode) = rdp_scancode_for_key(logical_key, physical_code.as_deref()) {
                let mut flags = FastKeyboardFlags::empty();
                if !pressed {
                    flags.insert(FastKeyboardFlags::RELEASE);
                }
                if scancode.extended {
                    flags.insert(FastKeyboardFlags::EXTENDED);
                }
                return vec![FastPathInputEvent::KeyboardEvent(flags, scancode.code)];
            }
            let mut units = Vec::new();
            for ch in logical_key.chars() {
                if !ch.is_control() {
                    let mut flags = FastKeyboardFlags::empty();
                    if !pressed {
                        flags.insert(FastKeyboardFlags::RELEASE);
                    }
                    let mut buf = [0u16; 2];
                    for unit in ch.encode_utf16(&mut buf) {
                        units.push(FastPathInputEvent::UnicodeKeyboardEvent(flags, *unit));
                    }
                }
            }
            units
        }
        RemoteInputEvent::Text(text) => {
            let mut units = Vec::new();
            let mut buf = [0u16; 2];
            for ch in text.chars() {
                if !ch.is_control() {
                    for unit in ch.encode_utf16(&mut buf) {
                        units.push(FastPathInputEvent::UnicodeKeyboardEvent(
                            FastKeyboardFlags::empty(),
                            *unit,
                        ));
                        units.push(FastPathInputEvent::UnicodeKeyboardEvent(
                            FastKeyboardFlags::RELEASE,
                            *unit,
                        ));
                    }
                }
            }
            units
        }
        RemoteInputEvent::PointerMove { x, y } => {
            vec![FastPathInputEvent::MouseEvent(MousePdu {
                flags: PointerFlags::MOVE,
                number_of_wheel_rotation_units: 0,
                x_position: (*x).min(u32::from(u16::MAX)) as u16,
                y_position: (*y).min(u32::from(u16::MAX)) as u16,
            })]
        }
        RemoteInputEvent::PointerButton {
            x,
            y,
            button,
            pressed,
        } => {
            let mut flags = match button {
                PointerButton::Left => PointerFlags::LEFT_BUTTON,
                PointerButton::Right => PointerFlags::RIGHT_BUTTON,
                PointerButton::Middle => PointerFlags::MIDDLE_BUTTON_OR_WHEEL,
                PointerButton::Back | PointerButton::Forward => return Vec::new(),
            };
            if *pressed {
                flags.insert(PointerFlags::DOWN);
            }
            vec![FastPathInputEvent::MouseEvent(MousePdu {
                flags,
                number_of_wheel_rotation_units: 0,
                x_position: (*x).min(u32::from(u16::MAX)) as u16,
                y_position: (*y).min(u32::from(u16::MAX)) as u16,
            })]
        }
        RemoteInputEvent::Scroll {
            delta_x,
            delta_y,
            x,
            y,
        } => {
            let x_pos = (*x).min(u32::from(u16::MAX)) as u16;
            let y_pos = (*y).min(u32::from(u16::MAX)) as u16;
            let mut out = Vec::new();
            for units in wheel_rotation_chunks(*delta_y) {
                out.push(FastPathInputEvent::MouseEvent(MousePdu {
                    flags: PointerFlags::VERTICAL_WHEEL,
                    number_of_wheel_rotation_units: units,
                    x_position: x_pos,
                    y_position: y_pos,
                }));
            }
            for units in wheel_rotation_chunks(*delta_x) {
                out.push(FastPathInputEvent::MouseEvent(MousePdu {
                    flags: PointerFlags::HORIZONTAL_WHEEL,
                    number_of_wheel_rotation_units: units,
                    x_position: x_pos,
                    y_position: y_pos,
                }));
            }
            out
        }
    }
}

/// Scale scroll steps by the classic 120-units-per-notch wheel delta and split the
/// total into chunks inside the signed 9-bit per-event range (-256..=255) so large
/// deltas are preserved across multiple wheel events instead of being clamped.
fn wheel_rotation_chunks(delta_steps: i32) -> Vec<i16> {
    let mut remaining = i64::from(delta_steps) * 120;
    let mut chunks = Vec::new();
    while remaining > 0 {
        let chunk = remaining.min(255);
        chunks.push(chunk as i16);
        remaining -= chunk;
    }
    while remaining < 0 {
        let chunk = remaining.max(-256);
        chunks.push(chunk as i16);
        remaining -= chunk;
    }
    chunks
}

fn ctrl_alt_del_fastpath_events() -> Vec<FastPathInputEvent> {
    rdp_ctrl_alt_del_sequence()
        .into_iter()
        .map(|(scancode, pressed)| {
            let mut flags = FastKeyboardFlags::empty();
            if !pressed {
                flags.insert(FastKeyboardFlags::RELEASE);
            }
            if scancode.extended {
                flags.insert(FastKeyboardFlags::EXTENDED);
            }
            FastPathInputEvent::KeyboardEvent(flags, scancode.code)
        })
        .collect()
}

fn fastpath_to_slowpath_event(event: &FastPathInputEvent) -> Option<InputEvent> {
    match *event {
        FastPathInputEvent::KeyboardEvent(flags, code) => {
            let mut slow_flags = SlowKeyboardFlags::empty();
            if flags.contains(FastKeyboardFlags::RELEASE) {
                slow_flags.insert(SlowKeyboardFlags::RELEASE | SlowKeyboardFlags::DOWN);
            }
            if flags.contains(FastKeyboardFlags::EXTENDED) {
                slow_flags.insert(SlowKeyboardFlags::EXTENDED);
            }
            // Bits `0x04` (fast-path) and `0x0200` (slow-path) encode extended E1 key prefix.
            if flags.contains(FastKeyboardFlags::from_bits_retain(0x04)) {
                slow_flags.insert(SlowKeyboardFlags::from_bits_retain(0x0200));
            }
            Some(InputEvent::ScanCode(ScanCodePdu {
                flags: slow_flags,
                key_code: u16::from(code),
            }))
        }
        FastPathInputEvent::UnicodeKeyboardEvent(flags, unit) => {
            let mut slow_flags = SlowUnicodeFlags::empty();
            if flags.contains(FastKeyboardFlags::RELEASE) {
                slow_flags.insert(SlowUnicodeFlags::RELEASE);
            }
            Some(InputEvent::Unicode(UnicodePdu {
                flags: slow_flags,
                unicode_code: unit,
            }))
        }
        FastPathInputEvent::MouseEvent(mouse) => Some(InputEvent::Mouse(mouse)),
        _ => None,
    }
}

async fn send_rdp_input<S>(
    active_stage: &mut ActiveStage,
    image: &mut DecodedImage,
    framed: &mut TokioFramed<S>,
    event: &RemoteInputEvent,
    use_fastpath: bool,
) -> Result<bool, String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + Sync + 'static,
{
    let events = translate_to_fastpath_events(event);
    send_fastpath_or_slowpath(active_stage, image, framed, &events, use_fastpath).await
}

async fn send_fastpath_or_slowpath<S>(
    active_stage: &mut ActiveStage,
    image: &mut DecodedImage,
    framed: &mut TokioFramed<S>,
    events: &[FastPathInputEvent],
    use_fastpath: bool,
) -> Result<bool, String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + Sync + 'static,
{
    if events.is_empty() {
        return Ok(false);
    }

    if use_fastpath {
        let outputs = active_stage
            .process_fastpath_input(image, events)
            .map_err(|err| format!("RDP fast-path input encoding failed: {err}"))?;
        let mut image_changed = false;
        for output in outputs {
            match output {
                ActiveStageOutput::ResponseFrame(frame) => {
                    framed
                        .write_all(&frame)
                        .await
                        .map_err(|err| format!("RDP input write failed: {err}"))?;
                }
                ActiveStageOutput::GraphicsUpdate(_) => image_changed = true,
                _ => {}
            }
        }
        return Ok(image_changed);
    }

    let slow_events: Vec<InputEvent> = events
        .iter()
        .filter_map(fastpath_to_slowpath_event)
        .collect();
    if slow_events.is_empty() {
        return Ok(false);
    }
    // Keep software-pointer rendering in sync on the slow path too, exactly like
    // process_fastpath_input does, so the changed image can be published now.
    let pointer_output = active_stage
        .process_input_pointer(image, events)
        .map_err(|err| format!("RDP slow-path pointer processing failed: {err}"))?;
    let image_changed = matches!(pointer_output, Some(ActiveStageOutput::GraphicsUpdate(_)));
    let mut buf = WriteBuf::new();
    active_stage
        .encode_static(&mut buf, ShareDataPdu::Input(InputEventPdu(slow_events)))
        .map_err(|err| format!("RDP slow-path input encoding failed: {err}"))?;
    framed
        .write_all(buf.filled())
        .await
        .map_err(|err| format!("RDP input write failed: {err}"))?;
    Ok(image_changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_deltas_scale_by_120_and_split_beyond_single_event_range() {
        assert!(wheel_rotation_chunks(0).is_empty());
        assert_eq!(wheel_rotation_chunks(1), vec![120]);
        assert_eq!(wheel_rotation_chunks(2), vec![240]);
        assert_eq!(wheel_rotation_chunks(3), vec![255, 105]);
        assert_eq!(wheel_rotation_chunks(-1), vec![-120]);
        assert_eq!(wheel_rotation_chunks(-3), vec![-256, -104]);
        let total: i32 = wheel_rotation_chunks(10)
            .iter()
            .map(|v| i32::from(*v))
            .sum();
        assert_eq!(total, 1200);
    }

    #[test]
    fn display_control_clamps_axes_keeps_even_width_and_scales_within_area_caps() {
        // Clamp below minimum and enforce even width.
        let small = clamp_and_fit_display_size(121, 150, None).unwrap();
        assert_eq!(small, (200, 200));

        let odd = clamp_and_fit_display_size(1367, 768, None).unwrap();
        assert_eq!(odd, (1366, 768));

        // Exceeds DISPLAYCONTROL_CAPS_PDU 1920x1080 area -> proportional downscale with even width.
        let caps = DisplayControlCapabilities::new(1, 1920, 1080).unwrap();
        let fitted = clamp_and_fit_display_size(3840, 2160, Some(caps)).unwrap();
        assert_eq!(fitted.0 % 2, 0);
        assert!(fitted.0 >= 200 && fitted.1 >= 200);
        assert!(u64::from(fitted.0) * u64::from(fitted.1) <= caps.max_monitor_area());

        // Caps smaller than 200x200 are explicitly rejected.
        let tiny_caps = DisplayControlCapabilities::new(1, 100, 100).unwrap();
        assert!(clamp_and_fit_display_size(800, 600, Some(tiny_caps)).is_err());

        // Caps that would crush a 16:9 size into 200x200 (1:1 distortion) return Err instead.
        let min_square_caps = DisplayControlCapabilities::new(1, 200, 200).unwrap();
        assert!(clamp_and_fit_display_size(3840, 2160, Some(min_square_caps)).is_err());
    }

    #[test]
    fn display_resize_scheduler_retains_pending_until_mark_sent() {
        let mut sched = DisplayResizeScheduler::new(Duration::from_millis(200));
        let start = Instant::now();
        sched.request(1920, 1080, start);
        let ready = sched
            .peek_ready_at(start + Duration::from_millis(30), None)
            .unwrap();
        assert_eq!(ready, Some((1920, 1080)));
        // Before `mark_sent` (when DVC is not ready yet), a subsequent tick with server caps still sees it.
        let caps = DisplayControlCapabilities::new(1, 1600, 900).unwrap();
        let refitted = sched
            .peek_ready_at(start + Duration::from_millis(50), Some(caps))
            .unwrap();
        assert_eq!(refitted, Some((1600, 900)));

        sched.mark_sent(start + Duration::from_millis(50), (1600, 900));
        assert_eq!(
            sched
                .peek_ready_at(start + Duration::from_millis(60), Some(caps))
                .unwrap(),
            None
        );
    }

    #[test]
    fn display_resize_scheduler_debounces_and_coalesces_requests() {
        let mut sched = DisplayResizeScheduler::new(Duration::from_millis(200));
        let start_time = Instant::now();
        sched.request(1001, 700, start_time);
        sched.request(1203, 800, start_time + Duration::from_millis(5));
        assert_eq!(
            sched
                .take_ready_at(start_time + Duration::from_millis(10), None)
                .unwrap(),
            None
        );

        let emitted = sched
            .take_ready_at(start_time + Duration::from_millis(40), None)
            .unwrap();
        assert_eq!(emitted, Some((1202, 800)));

        // Next resize inside 200ms window waits until full 200ms debounce passes.
        sched.request(1400, 900, start_time + Duration::from_millis(100));
        assert_eq!(
            sched
                .take_ready_at(start_time + Duration::from_millis(150), None)
                .unwrap(),
            None
        );
        let second = sched
            .take_ready_at(start_time + Duration::from_millis(250), None)
            .unwrap();
        assert_eq!(second, Some((1400, 900)));
    }

    #[test]
    fn map_connector_error_preserves_underlying_source_chain() {
        let root_cause = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "RSA public key modulus is shorter than 512 bits",
        );
        let err = ironrdp_connector::ConnectorError::new(
            "ClientNewLicenseRequest",
            ConnectorErrorKind::Custom,
        )
        .with_source(root_cause);
        let mapped = map_connector_error(err);
        let DomainError::RemoteDesktopProtocol(message) = mapped else {
            panic!("expected RemoteDesktopProtocol error, got {mapped:?}");
        };
        assert!(
            message.contains("ClientNewLicenseRequest"),
            "missing context: {message}"
        );
        assert!(
            message.contains("RSA public key modulus is shorter than 512 bits"),
            "missing root cause in report: {message}"
        );
    }
}
