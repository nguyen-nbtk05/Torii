//! VNC and RDP remote desktop canvas, input forwarding, TLS TOFU, and toolbar view.

pub mod canvas;
pub mod profile_panel;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use domain::model::{
    AudioStatus, RemoteDesktopId, RemoteDesktopPhase, RemoteDesktopProfile, RemoteDesktopProtocol,
    RemoteDesktopTransport, RemoteInputEvent, ServerId, SharedFolderRule, TlsCertificateInfo,
    TlsTrustDecision,
};
use domain::traits::{BoxFuture, SecretStore};
use domain::{DomainError, DomainResult};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::scroll::{ScrollableElement, ScrollbarAxis};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Bounds, Context, ElementId, ElementInputHandler, EntityInputHandler,
    FocusHandle, Focusable, ImageSource, InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent,
    Keystroke, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Render, RenderImage, ScrollDelta, ScrollEvent,
    ScrollHandle, StatefulInteractiveElement, Styled, Subscription, UTF16Selection, Window,
    canvas as input_canvas, div, img, px, relative,
};
use remote::rdp::drives::{is_root_shared_path, is_root_shared_path_str};
use remote::{
    LatestFrameMailbox, RdpDriver, RemoteByteStream, RemoteDesktopConnectionConfig,
    RemoteDesktopDriver, RemoteDesktopEvent, RemoteDesktopSessionHandle, TlsTrustVerifier,
    VncDriver,
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use self::canvas::{
    CanvasScaleMode, accumulate_scroll_delta, compute_viewport_placement, frame_to_render_image,
    map_gpui_mouse_button, map_native_scrolled_pointer,
};
use crate::app::i18n::I18n;
use crate::app::state::{TabStatus, ToastTone};
use crate::app::workspace::PaneId;
use crate::app::{AppServices, UiEvent};
use crate::components::ui::{ui_button, ui_button_enabled};
use crate::theme::{
    FONT_HELP_PX, RADIUS_MD, RADIUS_PILL, SPACE_SM, SPACE_TIGHT, SPACE_XS, UiPalette,
};

pub use profile_panel::{
    RemoteDesktopEditorCallbacks, RemoteDesktopForm, render_remote_desktop_editor_modal,
    render_remote_desktop_manager,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const MIN_DYNAMIC_RESIZE_PX: u32 = 200;

/// Callback invoked when connecting an RDP profile whose shared folders include a filesystem root.
pub type RootShareConfirmCallback =
    Rc<dyn Fn(RemoteDesktopProfile, Vec<String>, &mut App) + 'static>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ResolvedSharedFolders {
    approved_rules: Vec<SharedFolderRule>,
    root_paths: Vec<String>,
    warnings: Vec<String>,
}

enum DriverUiMessage {
    Connected {
        generation: u64,
        handle: RemoteDesktopSessionHandle,
        mailbox: LatestFrameMailbox,
    },
    Event {
        generation: u64,
        event: RemoteDesktopEvent,
    },
    SharesResolved {
        connect_generation: u64,
        profile: Box<RemoteDesktopProfile>,
        resolved: ResolvedSharedFolders,
    },
    TlsMismatch {
        generation: u64,
        expected: String,
        presented: String,
    },
    ShareCheckFailed {
        connect_generation: u64,
        error: String,
    },
}

#[derive(Default, Clone, Copy)]
struct HeldModifiers {
    shift: bool,
    control: bool,
    alt: bool,
    platform: bool,
}

/// Interactive GPUI entity rendering a VNC/RDP session inside a workspace pane.
pub struct RemoteDesktopView {
    services: AppServices,
    workspace_id: u64,
    pane_id: PaneId,
    server_id: Option<ServerId>,
    locked_profile_id: Option<RemoteDesktopId>,
    selected_profile_id: Option<RemoteDesktopId>,
    profiles: Vec<RemoteDesktopProfile>,
    i18n: I18n,
    phase: RemoteDesktopPhase,
    audio_status: Option<AudioStatus>,
    last_error: Option<String>,
    scale_mode: CanvasScaleMode,
    audio_muted: bool,
    dynamic_resize: bool,
    session_dynamic_resize_supported: bool,
    focus_handle: FocusHandle,
    held_modifiers: HeldModifiers,
    pressed_keys: HashMap<String, String>,
    marked_text: Option<String>,
    focus_subscriptions: Option<(Subscription, Subscription)>,
    active_protocol: Option<RemoteDesktopProtocol>,
    handle: Option<RemoteDesktopSessionHandle>,
    mailbox: Option<LatestFrameMailbox>,
    frame_pending: bool,
    session_cancel: Option<CancellationToken>,
    session_generation: u64,
    current_image: Option<Arc<RenderImage>>,
    fb_dims: Option<(u32, u32)>,
    viewport_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    native_scroll_handle: ScrollHandle,
    scroll_remainder_x: f32,
    scroll_remainder_y: f32,
    last_resize_sent: Option<(u32, u32)>,
    last_pointer_remote: Option<(u32, u32)>,
    pending_connect_gen: u64,
    active_session_identity: Option<(RemoteDesktopId, String, u16, RemoteDesktopTransport)>,
    driver_tx: mpsc::UnboundedSender<DriverUiMessage>,
    on_request_root_confirm: RootShareConfirmCallback,
}

impl Focusable for RemoteDesktopView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl RemoteDesktopView {
    /// Construct a new Remote Desktop workspace pane entity.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        services: AppServices,
        workspace_id: u64,
        pane_id: PaneId,
        server_id: Option<ServerId>,
        locked_profile_id: Option<RemoteDesktopId>,
        profiles: Vec<RemoteDesktopProfile>,
        i18n: I18n,
        on_request_root_confirm: RootShareConfirmCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let (driver_tx, mut driver_rx) = mpsc::unbounded_channel();
        cx.spawn(async move |this, cx| {
            while let Some(msg) = driver_rx.recv().await {
                if this
                    .update(cx, |view, view_cx| view.handle_driver_message(msg, view_cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let selected_profile_id = pick_default_profile(server_id, locked_profile_id, &profiles);
        let dynamic_resize = selected_profile_id
            .and_then(|id| profiles.iter().find(|p| p.id == id))
            .is_none_or(|p| p.options.enable_dynamic_resize);

        let focus_handle = cx.focus_handle();
        cx.on_release(|view, app_cx| {
            view.teardown(app_cx);
        })
        .detach();

        Self {
            services,
            workspace_id,
            pane_id,
            server_id,
            locked_profile_id,
            selected_profile_id,
            profiles,
            i18n,
            phase: RemoteDesktopPhase::Closed,
            audio_status: None,
            last_error: None,
            scale_mode: CanvasScaleMode::Fit,
            audio_muted: false,
            dynamic_resize,
            session_dynamic_resize_supported: false,
            focus_handle,
            held_modifiers: HeldModifiers::default(),
            pressed_keys: HashMap::new(),
            marked_text: None,
            focus_subscriptions: None,
            active_protocol: None,
            handle: None,
            mailbox: None,
            frame_pending: false,
            session_cancel: None,
            session_generation: 0,
            current_image: None,
            fb_dims: None,
            viewport_bounds: Rc::new(Cell::new(None)),
            native_scroll_handle: ScrollHandle::default(),
            scroll_remainder_x: 0.0,
            scroll_remainder_y: 0.0,
            last_resize_sent: None,
            last_pointer_remote: None,
            pending_connect_gen: 0,
            active_session_identity: None,
            driver_tx,
            on_request_root_confirm,
        }
    }

    pub fn set_locale(&mut self, i18n: I18n, cx: &mut Context<Self>) {
        self.i18n = i18n;
        cx.notify();
    }

    pub fn set_profiles(&mut self, profiles: Vec<RemoteDesktopProfile>, cx: &mut Context<Self>) {
        if let Some((id, ..)) = self.active_session_identity.as_ref()
            && let Some(old) = self.profiles.iter().find(|profile| profile.id == *id)
            && profiles
                .iter()
                .find(|profile| profile.id == *id)
                .is_none_or(|current| {
                    (old.tls_fingerprint_sha256.is_some()
                        && old.tls_fingerprint_sha256 != current.tls_fingerprint_sha256)
                        || old
                            .options
                            .shared_folders
                            .iter()
                            .any(|share| !current.options.shared_folders.contains(share))
                })
        {
            self.teardown(cx);
            self.phase = RemoteDesktopPhase::Closed;
            self.notify_tab_status(TabStatus::Disconnected);
        }
        self.profiles = profiles;
        if self
            .selected_profile_id
            .is_none_or(|id| !self.profiles.iter().any(|p| p.id == id))
        {
            self.selected_profile_id =
                pick_default_profile(self.server_id, self.locked_profile_id, &self.profiles);
        }
        cx.notify();
    }

    pub fn select_profile(&mut self, profile_id: RemoteDesktopId, cx: &mut Context<Self>) -> bool {
        let active_id = self.active_session_identity.as_ref().map(|(id, ..)| *id);
        if !can_select_profile(
            self.locked_profile_id,
            active_id,
            self.session_is_active(),
            profile_id,
        ) {
            return false;
        }
        if self.selected_profile_id == Some(profile_id) {
            return true;
        }
        self.selected_profile_id = Some(profile_id);
        // Invalidate any in-flight share check for the previously selected
        // profile so its completion cannot start a session after reselection.
        self.pending_connect_gen = self.pending_connect_gen.wrapping_add(1);
        if let Some(profile) = self.profiles.iter().find(|p| p.id == profile_id) {
            self.dynamic_resize = profile.options.enable_dynamic_resize;
        }
        cx.notify();
        true
    }

    fn session_is_active(&self) -> bool {
        matches!(
            self.phase,
            RemoteDesktopPhase::Connecting
                | RemoteDesktopPhase::Authenticating
                | RemoteDesktopPhase::Connected
                | RemoteDesktopPhase::Reconnecting
        )
    }

    /// Trigger connection for `profile_id` (selecting it).
    pub fn connect_profile(&mut self, profile_id: RemoteDesktopId, cx: &mut Context<Self>) {
        self.select_profile(profile_id, cx);
        self.connect_selected(cx);
    }

    /// Trigger connection for the currently selected profile, validating & canonicalizing any RDP
    /// shared folders off the UI thread first and prompting when any canonical path resolves to a
    /// filesystem root.
    pub fn connect_selected(&mut self, cx: &mut Context<Self>) {
        let Some(profile_id) = self.selected_profile_id else {
            return;
        };
        let Some(profile) = self
            .profiles
            .iter()
            .find(|item| item.id == profile_id)
            .cloned()
        else {
            return;
        };

        if profile.protocol != RemoteDesktopProtocol::Rdp
            || profile.options.shared_folders.is_empty()
        {
            self.start_session(profile, cx);
            return;
        }

        self.pending_connect_gen = self.pending_connect_gen.wrapping_add(1);
        let connect_generation = self.pending_connect_gen;
        let shares = profile.options.shared_folders.clone();
        let i18n = self.i18n.clone();
        let driver_tx = self.driver_tx.clone();

        self.services.runtime.spawn(async move {
            match tokio::task::spawn_blocking(move || {
                resolve_and_check_shared_folders(&shares, &i18n)
            })
            .await
            {
                Ok(resolved) => {
                    drop(driver_tx.send(DriverUiMessage::SharesResolved {
                        connect_generation,
                        profile: Box::new(profile),
                        resolved,
                    }));
                }
                Err(err) => {
                    drop(driver_tx.send(DriverUiMessage::ShareCheckFailed {
                        connect_generation,
                        error: err.to_string(),
                    }));
                }
            }
        });
    }

    /// Complete an RDP connection after root-share confirmation only when the live profile still
    /// matches the exact peer identity and revision checked during confirmation.
    pub fn confirm_approved_share_connect(
        &mut self,
        approved_profile: RemoteDesktopProfile,
        cx: &mut Context<Self>,
    ) {
        let still_matches = self.profiles.iter().any(|current| {
            current.id == approved_profile.id
                && current.updated_at_ms == approved_profile.updated_at_ms
                && current.protocol == approved_profile.protocol
                && current.server_id == approved_profile.server_id
                && current.host == approved_profile.host
                && current.port == approved_profile.port
                && current.transport == approved_profile.transport
                && current.username == approved_profile.username
                && current.domain == approved_profile.domain
                && current.tls_fingerprint_sha256 == approved_profile.tls_fingerprint_sha256
        });
        if !still_matches {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n
                    .text("remote_desktop", "share_profile_changed")
                    .to_string(),
            );
            cx.notify();
            return;
        }
        if !self.select_profile(approved_profile.id, cx) {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n
                    .text("remote_desktop", "share_profile_changed")
                    .to_string(),
            );
            cx.notify();
            return;
        }
        self.start_session(approved_profile, cx);
    }

    /// Disconnect any active session and release GPU textures without blocking the UI thread.
    pub fn disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.disconnect_handle_only();
        self.release_image_with_window(window);
        self.fb_dims = None;
        self.phase = RemoteDesktopPhase::Closed;
        self.audio_status = None;
        self.last_resize_sent = None;
        self.scroll_remainder_x = 0.0;
        self.scroll_remainder_y = 0.0;
        self.held_modifiers = HeldModifiers::default();
        self.notify_tab_status(TabStatus::Disconnected);
        cx.notify();
    }

    /// Release active driver session and free cached GPU atlas memory when closing pane/tab.
    pub fn teardown(&mut self, cx: &mut App) {
        self.disconnect_handle_only();
        if let Some(previous) = self.current_image.take() {
            cx.drop_image(previous, None);
        }
        self.fb_dims = None;
        self.mailbox = None;
    }

    fn disconnect_handle_only(&mut self) {
        self.pending_connect_gen = self.pending_connect_gen.wrapping_add(1);
        self.session_generation = self.session_generation.wrapping_add(1);
        self.release_held_keys(false);
        self.active_session_identity = None;
        self.active_protocol = None;
        self.session_dynamic_resize_supported = false;
        if let Some(handle) = self.handle.take() {
            handle.disconnect();
        }
        if let Some(cancel) = self.session_cancel.take() {
            cancel.cancel();
        }
        self.mailbox = None;
        self.frame_pending = false;
    }

    fn replace_image(&mut self, next: Arc<RenderImage>, window: &mut Window) {
        if let Some(previous) = self.current_image.replace(next)
            && let Err(err) = window.drop_image(previous)
        {
            tracing::debug!(error = %err, "failed dropping superseded remote desktop frame");
        }
    }

    fn release_image_with_window(&mut self, window: &mut Window) {
        if let Some(previous) = self.current_image.take()
            && let Err(err) = window.drop_image(previous)
        {
            tracing::debug!(error = %err, "failed releasing remote desktop frame");
        }
    }

    fn start_session(&mut self, profile: RemoteDesktopProfile, cx: &mut Context<Self>) {
        self.disconnect_handle_only();
        self.session_generation = self.session_generation.wrapping_add(1);
        self.active_protocol = Some(profile.protocol);
        self.active_session_identity = Some((
            profile.id,
            profile.host.clone(),
            profile.port,
            profile.transport,
        ));
        let generation = self.session_generation;
        let cancel = CancellationToken::new();
        self.session_cancel = Some(cancel.clone());
        self.phase = RemoteDesktopPhase::Connecting;
        self.last_error = None;
        self.audio_status = None;
        self.dynamic_resize = profile.options.enable_dynamic_resize;
        self.session_dynamic_resize_supported =
            profile.protocol == RemoteDesktopProtocol::Rdp && profile.options.enable_dynamic_resize;
        self.last_resize_sent = None;
        self.scroll_remainder_x = 0.0;
        self.scroll_remainder_y = 0.0;
        self.held_modifiers = HeldModifiers::default();
        self.notify_tab_status(TabStatus::Connecting);
        cx.notify();

        let services = self.services.clone();
        let driver_tx = self.driver_tx.clone();

        services.runtime.clone().spawn(async move {
            let password = match &profile.secret_ref {
                Some(secret_ref) => match services.secrets.get(secret_ref).await {
                    Ok(secret) => Some(secret),
                    Err(DomainError::SecretNotFound) => None,
                    Err(err) => {
                        let msg = err.to_string();
                        drop(driver_tx.send(DriverUiMessage::Event {
                            generation,
                            event: RemoteDesktopEvent::Failed(msg),
                        }));
                        return;
                    }
                },
                None => None,
            };

            let stream: Box<dyn RemoteByteStream> = match open_remote_desktop_stream(
                &services,
                &profile,
                CONNECT_TIMEOUT,
                cancel.clone(),
            )
            .await
            {
                Ok(stream) => stream,
                Err(err) => {
                    let msg = err.to_string();
                    drop(driver_tx.send(DriverUiMessage::Event {
                        generation,
                        event: RemoteDesktopEvent::Failed(msg),
                    }));
                    return;
                }
            };

            let tls_verifier: Option<TlsTrustVerifier> =
                if profile.protocol == RemoteDesktopProtocol::Rdp {
                    let ui_tx = services.ui_tx.clone();
                    Some(Arc::new(
                        move |info: TlsCertificateInfo| -> BoxFuture<'static, TlsTrustDecision> {
                            let tx = ui_tx.clone();
                            Box::pin(async move {
                                let (responder, receiver) = oneshot::channel();
                                if tx
                                    .send(UiEvent::RemoteDesktopTlsVerifyRequested {
                                        prompt: info,
                                        responder,
                                    })
                                    .is_err()
                                {
                                    return TlsTrustDecision::Reject;
                                }
                                receiver.await.unwrap_or(TlsTrustDecision::Reject)
                            })
                        },
                    ))
                } else {
                    None
                };

            let config = RemoteDesktopConnectionConfig {
                profile: profile.clone(),
                password,
                connect_timeout: CONNECT_TIMEOUT,
                tls_verifier,
            };

            let connect_res = match profile.protocol {
                RemoteDesktopProtocol::Vnc => {
                    VncDriver::new()
                        .connect_stream(stream, config, cancel.clone())
                        .await
                }
                RemoteDesktopProtocol::Rdp => {
                    RdpDriver::new()
                        .connect_stream(stream, config, cancel.clone())
                        .await
                }
            };

            let (handle, mut events) = match connect_res {
                Ok(channels) => channels,
                Err(DomainError::RemoteDesktopTlsMismatch {
                    expected_fingerprint,
                    presented_fingerprint,
                }) => {
                    drop(driver_tx.send(DriverUiMessage::TlsMismatch {
                        generation,
                        expected: expected_fingerprint,
                        presented: presented_fingerprint,
                    }));
                    return;
                }
                Err(err) => {
                    let msg = err.to_string();
                    drop(driver_tx.send(DriverUiMessage::Event {
                        generation,
                        event: RemoteDesktopEvent::Failed(msg),
                    }));
                    return;
                }
            };

            let _session_guard = services.remote_desktops_registry.register(handle.clone());
            let mailbox = handle.frame_mailbox().clone();
            if driver_tx
                .send(DriverUiMessage::Connected {
                    generation,
                    handle: handle.clone(),
                    mailbox,
                })
                .is_err()
            {
                handle.disconnect();
                return;
            }

            while let Some(event) = events.recv().await {
                if cancel.is_cancelled() {
                    handle.disconnect();
                    break;
                }
                let is_terminal = matches!(event, RemoteDesktopEvent::Closed);
                if driver_tx
                    .send(DriverUiMessage::Event { generation, event })
                    .is_err()
                {
                    handle.disconnect();
                    break;
                }
                if is_terminal {
                    break;
                }
            }
        });
    }

    fn handle_driver_message(&mut self, msg: DriverUiMessage, cx: &mut Context<Self>) {
        match msg {
            DriverUiMessage::Connected {
                generation,
                handle,
                mailbox,
            } => {
                if generation != self.session_generation {
                    handle.disconnect();
                    return;
                }
                if self.audio_muted {
                    drop(handle.set_audio_muted(true));
                }
                self.handle = Some(handle);
                self.mailbox = Some(mailbox);
                self.frame_pending = true;
                cx.notify();
            }
            DriverUiMessage::Event { generation, event } => {
                if generation != self.session_generation {
                    return;
                }
                match event {
                    RemoteDesktopEvent::PhaseChanged(phase) => {
                        self.phase = phase;
                        match phase {
                            RemoteDesktopPhase::Connected => {
                                self.last_error = None;
                                self.notify_tab_status(TabStatus::Connected);
                            }
                            RemoteDesktopPhase::Connecting
                            | RemoteDesktopPhase::Authenticating
                            | RemoteDesktopPhase::Reconnecting => {
                                self.notify_tab_status(TabStatus::Connecting);
                            }
                            RemoteDesktopPhase::Closed => {
                                self.handle = None;
                                self.mailbox = None;
                                self.notify_tab_status(TabStatus::Disconnected);
                            }
                            RemoteDesktopPhase::Failed => {
                                self.handle = None;
                                self.mailbox = None;
                                let message = self.last_error.clone().unwrap_or_else(|| {
                                    self.i18n.text("remote_desktop", "phase_failed").to_string()
                                });
                                self.notify_tab_status(TabStatus::Error(message));
                            }
                        }
                    }
                    RemoteDesktopEvent::GeometryChanged(geom) => {
                        self.fb_dims = Some((geom.width, geom.height));
                    }
                    RemoteDesktopEvent::FrameAvailable => {
                        self.frame_pending = true;
                    }
                    RemoteDesktopEvent::AudioStatusChanged(status) => {
                        self.audio_muted = matches!(status, AudioStatus::Muted);
                        self.audio_status = Some(status);
                    }
                    RemoteDesktopEvent::Warning(warning) => {
                        self.emit_toast(ToastTone::Warning, warning);
                    }
                    RemoteDesktopEvent::Failed(message) => {
                        self.last_error = Some(message.clone());
                        self.emit_toast(
                            ToastTone::Error,
                            self.i18n.format(
                                "remote_desktop",
                                "failed_banner",
                                &[("message", &message)],
                            ),
                        );
                        self.phase = RemoteDesktopPhase::Failed;
                        self.handle = None;
                        self.mailbox = None;
                        self.notify_tab_status(TabStatus::Error(message));
                    }
                    RemoteDesktopEvent::Closed => {
                        if self.phase != RemoteDesktopPhase::Failed {
                            self.phase = RemoteDesktopPhase::Closed;
                            self.notify_tab_status(TabStatus::Disconnected);
                        }
                        self.handle = None;
                        self.mailbox = None;
                        self.active_session_identity = None;
                        self.session_dynamic_resize_supported = false;
                        self.held_modifiers = HeldModifiers::default();
                        self.pressed_keys.clear();
                        self.marked_text = None;
                        self.active_protocol = None;
                    }
                    RemoteDesktopEvent::ClipboardReceived(text) => {
                        if self
                            .services
                            .ui_tx
                            .send(UiEvent::WriteClipboard(text))
                            .is_err()
                        {
                            tracing::debug!("UI closed before remote desktop clipboard sync");
                        }
                    }
                    RemoteDesktopEvent::TlsFingerprintLearned(fingerprint_sha256) => {
                        if let Some((profile_id, host, port, transport)) =
                            self.active_session_identity.clone()
                            && self
                                .services
                                .ui_tx
                                .send(UiEvent::RemoteDesktopTlsLearned {
                                    profile_id,
                                    host,
                                    port,
                                    transport,
                                    fingerprint_sha256,
                                })
                                .is_err()
                        {
                            tracing::debug!("UI closed before saving learned TLS fingerprint");
                        }
                    }
                }
                cx.notify();
            }
            DriverUiMessage::TlsMismatch {
                generation,
                expected,
                presented,
            } => {
                if generation != self.session_generation {
                    return;
                }
                let message = format!(
                    "{}\n{}\n{}: {}\n{}: {}\n{}",
                    self.i18n.text("remote_desktop", "tls_mismatch_title"),
                    self.i18n.text("remote_desktop", "tls_mismatch_message"),
                    self.i18n.text("remote_desktop", "tls_expected_fingerprint"),
                    expected,
                    self.i18n
                        .text("remote_desktop", "tls_presented_fingerprint"),
                    presented,
                    self.i18n.text("remote_desktop", "tls_reset_help")
                );
                self.last_error = Some(message.clone());
                self.emit_toast(ToastTone::Error, message.clone());
                self.phase = RemoteDesktopPhase::Failed;
                self.handle = None;
                self.mailbox = None;
                self.notify_tab_status(TabStatus::Error(message));
                cx.notify();
            }
            DriverUiMessage::SharesResolved {
                connect_generation,
                profile,
                resolved,
            } => {
                if connect_generation != self.pending_connect_gen {
                    return;
                }
                let mut profile = *profile;
                if !self.profiles.iter().any(|current| current == &profile) {
                    self.emit_toast(
                        ToastTone::Warning,
                        self.i18n
                            .text("remote_desktop", "share_profile_changed")
                            .to_string(),
                    );
                    cx.notify();
                    return;
                }
                profile.options.shared_folders = resolved.approved_rules;
                if !resolved.root_paths.is_empty() {
                    (self.on_request_root_confirm)(profile, resolved.root_paths, cx);
                } else {
                    self.start_session(profile, cx);
                    if !resolved.warnings.is_empty() {
                        self.emit_toast(ToastTone::Warning, resolved.warnings.join("; "));
                        cx.notify();
                    }
                }
            }
            DriverUiMessage::ShareCheckFailed {
                connect_generation,
                error,
            } => {
                if connect_generation != self.pending_connect_gen {
                    return;
                }
                let message = self.i18n.format(
                    "remote_desktop",
                    "share_check_failed",
                    &[("reason", &error)],
                );
                self.last_error = Some(message.clone());
                self.emit_toast(ToastTone::Error, message.clone());
                self.phase = RemoteDesktopPhase::Failed;
                self.notify_tab_status(TabStatus::Error(message));
                cx.notify();
            }
        }
    }

    fn emit_toast(&self, tone: ToastTone, message: String) {
        if self
            .services
            .ui_tx
            .send(UiEvent::StatusToast { tone, message })
            .is_err()
        {
            tracing::debug!("UI channel closed before remote desktop status toast was delivered");
        }
    }

    fn notify_tab_status(&self, status: TabStatus) {
        if let Some(profile_id) = self.locked_profile_id {
            drop(
                self.services
                    .ui_tx
                    .send(UiEvent::RemoteDesktopTabStatusChanged { profile_id, status }),
            );
        }
    }

    fn pointer_to_remote(&self, window_pos: Point<Pixels>) -> Option<(u32, u32)> {
        let bounds = self.viewport_bounds.get()?;
        let (fb_w, fb_h) = self.fb_dims?;
        let local_x = f32::from(window_pos.x) - f32::from(bounds.origin.x);
        let local_y = f32::from(window_pos.y) - f32::from(bounds.origin.y);
        let placement = compute_viewport_placement(
            self.scale_mode,
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            fb_w,
            fb_h,
        );
        let (scroll_x, scroll_y) = if self.scale_mode == CanvasScaleMode::Native {
            let offset = self.native_scroll_handle.offset();
            (f32::from(offset.x), f32::from(offset.y))
        } else {
            (0.0, 0.0)
        };
        map_native_scrolled_pointer(local_x, local_y, scroll_x, scroll_y, placement, fb_w, fb_h)
    }

    fn dispatch_input(&self, event: RemoteInputEvent) -> bool {
        match &self.handle {
            Some(handle) => match handle.send_input(event) {
                Ok(()) => true,
                Err(err) => {
                    tracing::debug!(error = %err, "remote desktop input dispatch skipped");
                    false
                }
            },
            None => false,
        }
    }

    fn sync_modifier_transitions(&mut self, mods: &Modifiers) {
        // Only record a transition after the remote side accepted it; a rejected
        // transition stays pending and is retried on the next input event instead
        // of leaving the remote host with a modifier held forever.
        let updates = [
            ("shift", self.held_modifiers.shift, mods.shift),
            ("control", self.held_modifiers.control, mods.control),
            ("alt", self.held_modifiers.alt, mods.alt),
            ("platform", self.held_modifiers.platform, mods.platform),
        ];
        let mut next = self.held_modifiers;
        for (name, previous, current) in updates {
            if previous == current {
                continue;
            }
            let accepted = self.dispatch_input(RemoteInputEvent::Key {
                logical_key: name.to_string(),
                physical_code: None,
                pressed: current,
            });
            if accepted {
                match name {
                    "shift" => next.shift = current,
                    "control" => next.control = current,
                    "alt" => next.alt = current,
                    _ => next.platform = current,
                }
            }
        }
        self.held_modifiers = next;
    }

    fn release_held_keys(&mut self, retain_failed: bool) {
        let mut failed = Vec::new();
        for (physical_key, logical_key) in std::mem::take(&mut self.pressed_keys) {
            let accepted = self.dispatch_input(RemoteInputEvent::Key {
                logical_key: logical_key.clone(),
                physical_code: None,
                pressed: false,
            });
            if !accepted && retain_failed {
                failed.push((physical_key, logical_key));
            }
        }
        for (physical_key, logical_key) in failed {
            self.pressed_keys.insert(physical_key, logical_key);
        }
        self.sync_modifier_transitions(&Modifiers::default());
        if !retain_failed {
            self.held_modifiers = HeldModifiers::default();
            self.pressed_keys.clear();
        }
        self.marked_text = None;
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // While an IME composition is active, let the OS input handler commit the
        // marked text instead of leaking control keys to the remote host.
        if self.marked_text.is_some() {
            return;
        }
        if self.phase != RemoteDesktopPhase::Connected {
            return;
        }
        let key = &event.keystroke;
        self.sync_modifier_transitions(&key.modifiers);
        if is_modifier_key(&key.key) {
            cx.stop_propagation();
            return;
        }
        // Printable input is committed by the native IME handler; shortcut and navigation keys
        // keep paired down/up events with the keysym chosen on key-down.
        if is_remote_text_keystroke(key) && !self.pressed_keys.contains_key(&key.key) {
            return;
        }
        let already_tracked = self.pressed_keys.contains_key(&key.key);
        let logical_key = self
            .pressed_keys
            .entry(key.key.clone())
            .or_insert_with(|| {
                if self.active_protocol == Some(RemoteDesktopProtocol::Vnc) {
                    key.key_char
                        .as_ref()
                        .filter(|text| {
                            text.chars().count() == 1 && !text.chars().any(char::is_control)
                        })
                        .cloned()
                        .unwrap_or_else(|| key.key.clone())
                } else {
                    key.key.clone()
                }
            })
            .clone();
        let accepted = self.dispatch_input(RemoteInputEvent::Key {
            logical_key,
            physical_code: None,
            pressed: true,
        });
        if !accepted && !already_tracked {
            // The press never reached the remote host; forget it so a later repeat
            // can retry instead of believing the key is held remotely.
            self.pressed_keys.remove(&key.key);
        }
        cx.stop_propagation();
    }

    fn handle_key_up(&mut self, event: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.phase != RemoteDesktopPhase::Connected {
            return;
        }
        self.sync_modifier_transitions(&event.keystroke.modifiers);
        if let Some(logical_key) = self.pressed_keys.get(&event.keystroke.key).cloned() {
            let accepted = self.dispatch_input(RemoteInputEvent::Key {
                logical_key,
                physical_code: None,
                pressed: false,
            });
            if accepted {
                self.pressed_keys.remove(&event.keystroke.key);
            }
            // On failure the key stays tracked so blur cleanup (or a repeated
            // key-up) retries the release instead of stranding it remotely.
            cx.stop_propagation();
        }
    }

    fn handle_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if self.phase == RemoteDesktopPhase::Connected {
            self.sync_modifier_transitions(&event.modifiers);
        }
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        if self.phase != RemoteDesktopPhase::Connected {
            return;
        }
        let Some((x, y)) = self.pointer_to_remote(event.position) else {
            return;
        };
        let Some(button) = map_gpui_mouse_button(event.button) else {
            return;
        };
        self.last_pointer_remote = Some((x, y));
        self.dispatch_input(RemoteInputEvent::PointerButton {
            x,
            y,
            button,
            pressed: true,
        });
    }

    fn handle_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if self.phase != RemoteDesktopPhase::Connected {
            return;
        }
        let Some((x, y)) = self
            .pointer_to_remote(event.position)
            .or(self.last_pointer_remote)
        else {
            return;
        };
        let Some(button) = map_gpui_mouse_button(event.button) else {
            return;
        };
        self.dispatch_input(RemoteInputEvent::PointerButton {
            x,
            y,
            button,
            pressed: false,
        });
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if self.phase != RemoteDesktopPhase::Connected {
            return;
        }
        if let Some((x, y)) = self.pointer_to_remote(event.position) {
            self.last_pointer_remote = Some((x, y));
            self.dispatch_input(RemoteInputEvent::PointerMove { x, y });
        }
    }

    fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if self.phase != RemoteDesktopPhase::Connected || self.scale_mode == CanvasScaleMode::Native
        {
            return;
        }
        let Some((x, y)) = self.pointer_to_remote(event.position) else {
            return;
        };
        let (raw_dx, raw_dy) = match event.delta {
            ScrollDelta::Lines(offset) => (offset.x, offset.y),
            ScrollDelta::Pixels(offset) => (f32::from(offset.x) / 24.0, f32::from(offset.y) / 24.0),
        };
        let (delta_x, delta_y) = accumulate_scroll_delta(
            &mut self.scroll_remainder_x,
            &mut self.scroll_remainder_y,
            raw_dx,
            raw_dy,
        );
        if delta_x != 0 || delta_y != 0 {
            self.dispatch_input(RemoteInputEvent::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            });
        }
    }

    fn phase_label(&self) -> String {
        let key = match self.phase {
            RemoteDesktopPhase::Connecting => "phase_connecting",
            RemoteDesktopPhase::Authenticating => "phase_authenticating",
            RemoteDesktopPhase::Connected => "phase_connected",
            RemoteDesktopPhase::Reconnecting => "phase_reconnecting",
            RemoteDesktopPhase::Failed => "phase_failed",
            RemoteDesktopPhase::Closed => "phase_closed",
        };
        self.i18n.text("remote_desktop", key).to_string()
    }
}

/// Canonicalize RDP shared folder paths off the UI thread, catching symlink-to-root targets and
/// pinning approved canonical paths for the upcoming connection.
fn resolve_and_check_shared_folders(
    rules: &[SharedFolderRule],
    i18n: &I18n,
) -> ResolvedSharedFolders {
    let mut result = ResolvedSharedFolders::default();
    let mut seen_names = HashSet::new();

    for rule in rules {
        if let Err(err) = rule.validate() {
            result.warnings.push(i18n.format(
                "remote_desktop",
                "share_invalid",
                &[("name", &rule.name), ("reason", &err.to_string())],
            ));
            continue;
        }
        let clean_name = rule.name.trim().to_string();
        if !seen_names.insert(clean_name.to_ascii_lowercase()) {
            result.warnings.push(i18n.format(
                "remote_desktop",
                "share_duplicate",
                &[("name", &rule.name)],
            ));
            continue;
        }
        if is_root_shared_path_str(&rule.local_path) {
            result.root_paths.push(rule.local_path.clone());
        }
        match std::fs::canonicalize(Path::new(rule.local_path.trim())) {
            Ok(canonical) => {
                let canon_str = canonical.to_string_lossy().into_owned();
                if is_root_shared_path(&canonical)
                    && !result
                        .root_paths
                        .iter()
                        .any(|existing| existing == &canon_str)
                {
                    result.root_paths.push(canon_str.clone());
                }
                result.approved_rules.push(SharedFolderRule {
                    name: clean_name,
                    local_path: canon_str,
                    read_only: rule.read_only,
                });
            }
            Err(err) => {
                result.warnings.push(i18n.format(
                    "remote_desktop",
                    "share_unavailable",
                    &[("name", &rule.name), ("reason", &err.to_string())],
                ));
            }
        }
    }
    result
}

/// Pick the best initial profile matching the workspace's locked profile ID or linked SSH server.
fn pick_default_profile(
    server_id: Option<ServerId>,
    locked_profile_id: Option<RemoteDesktopId>,
    profiles: &[RemoteDesktopProfile],
) -> Option<RemoteDesktopId> {
    if let Some(id) = locked_profile_id {
        return profiles.iter().any(|item| item.id == id).then_some(id);
    }
    if let Some(sid) = server_id
        && let Some(linked) = profiles.iter().find(|item| item.server_id == Some(sid))
    {
        return Some(linked.id);
    }
    profiles.first().map(|item| item.id)
}

/// Establish either a direct TCP socket or a multiplexed SSH `direct-tcpip` tunnel stream
/// without taking exclusive ownership over the shared SSH connection pool.
pub(crate) async fn open_remote_desktop_stream(
    services: &AppServices,
    profile: &RemoteDesktopProfile,
    connect_timeout: Duration,
    cancel: CancellationToken,
) -> DomainResult<Box<dyn RemoteByteStream>> {
    match profile.transport {
        RemoteDesktopTransport::DirectTcp => {
            let connect_fut = tokio::net::TcpStream::connect((profile.host.as_str(), profile.port));
            let stream = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(DomainError::Cancelled),
                res = tokio::time::timeout(connect_timeout, connect_fut) => match res {
                    Ok(Ok(stream)) => stream,
                    Ok(Err(err)) => {
                        return Err(DomainError::Transport(format!(
                            "failed connecting TCP to {}:{}: {err}",
                            profile.host, profile.port
                        )));
                    }
                    Err(_) => {
                        return Err(DomainError::Timeout(format!(
                            "TCP connect to {}:{} timed out",
                            profile.host, profile.port
                        )));
                    }
                }
            };
            Ok(Box::new(stream))
        }
        RemoteDesktopTransport::SshTunnel { server_id } => {
            let session = services.pool.acquire(server_id, cancel.clone()).await?;
            let stream = session
                .open_direct_tcpip_stream(&profile.host, profile.port, connect_timeout, cancel)
                .await?;
            Ok(Box::new(stream))
        }
    }
}

fn is_modifier_key(key: &str) -> bool {
    matches!(
        key,
        "shift" | "control" | "ctrl" | "alt" | "platform" | "super" | "win" | "cmd"
    )
}

fn is_remote_text_keystroke(key: &Keystroke) -> bool {
    let mods = &key.modifiers;
    !mods.control
        && !mods.alt
        && !mods.platform
        && (key.key.chars().count() == 1
            || key.key == "space"
            || key
                .key_char
                .as_ref()
                .is_some_and(|text| !text.is_empty() && !text.chars().any(char::is_control)))
}

impl EntityInputHandler for RemoteDesktopView {
    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.phase == RemoteDesktopPhase::Connected
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let text: Vec<u16> = self.marked_text.as_deref()?.encode_utf16().collect();
        let start = range.start.min(text.len());
        let end = range.end.min(text.len()).max(start);
        *adjusted = Some(start..end);
        String::from_utf16(&text[start..end]).ok()
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let len = self
            .marked_text
            .as_ref()
            .map_or(0, |text| text.encode_utf16().count());
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_text
            .as_ref()
            .map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_text = None;
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.marked_text = None;
        if self.phase == RemoteDesktopPhase::Connected && !text.is_empty() {
            self.dispatch_input(RemoteInputEvent::Text(text.to_owned()));
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _selection: Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let updated = match (self.marked_text.as_deref(), range) {
            (Some(existing), Some(range)) => {
                let mut utf16: Vec<u16> = existing.encode_utf16().collect();
                let start = range.start.min(utf16.len());
                let end = range.end.min(utf16.len()).max(start);
                utf16.splice(start..end, text.encode_utf16());
                String::from_utf16(&utf16).unwrap_or_else(|_| text.to_owned())
            }
            _ => text.to_owned(),
        };
        self.marked_text = (!updated.is_empty()).then_some(updated);
    }

    fn bounds_for_range(
        &mut self,
        _range: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for RemoteDesktopView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_subscriptions.is_none() {
            let blur = cx.on_blur(&self.focus_handle, window, |view, _, _| {
                view.release_held_keys(true)
            });
            let activation = cx.observe_window_activation(window, |view, window, _| {
                if !window.is_window_active() {
                    view.release_held_keys(true);
                }
            });
            self.focus_subscriptions = Some((blur, activation));
        }
        if self.frame_pending {
            self.frame_pending = false;
            if let Some(mailbox) = &self.mailbox
                && let Some(frame) = mailbox.try_take()
            {
                let (w, h) = (frame.width, frame.height);
                match frame_to_render_image(frame) {
                    Ok(image) => {
                        self.fb_dims = Some((w, h));
                        self.replace_image(image, window);
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "skipped malformed framebuffer upload");
                    }
                }
            }
        }

        let palette = UiPalette::of(cx);
        let i18n = &self.i18n;
        let active_profile = self
            .selected_profile_id
            .and_then(|id| self.profiles.iter().find(|p| p.id == id))
            .cloned();
        let is_connected = self.phase == RemoteDesktopPhase::Connected;
        let is_active = !matches!(
            self.phase,
            RemoteDesktopPhase::Closed | RemoteDesktopPhase::Failed
        );

        let mut profile_bar = h_flex()
            .w_full()
            .flex_wrap()
            .gap(px(SPACE_XS))
            .px(px(SPACE_SM))
            .py(px(SPACE_XS))
            .bg(palette.window)
            .border_b(px(1.0))
            .border_color(palette.hairline);

        for profile in &self.profiles {
            if let Some(locked) = self.locked_profile_id
                && profile.id != locked
            {
                continue;
            }
            let pid = profile.id;
            let active = self.selected_profile_id == Some(pid);
            let mut label = profile.name.clone();
            if self.server_id.is_some() && profile.server_id == self.server_id {
                label.push_str(" ★");
            }
            profile_bar = profile_bar.child(
                ui_button(ElementId::Name(
                    format!("rd-pane-{}-{}-pick-{pid}", self.workspace_id, self.pane_id).into(),
                ))
                .label(label)
                .when(active, ButtonVariants::primary)
                .when(!active, ButtonVariants::ghost)
                .on_click(cx.listener(move |view, _e, _w, cx| {
                    view.select_profile(pid, cx);
                })),
            );
        }

        let id_base = format!("rd-{}-{}", self.workspace_id, self.pane_id);
        let shared_count = active_profile
            .as_ref()
            .map(|p| p.options.shared_folders.len())
            .unwrap_or(0);
        let is_rdp = active_profile
            .as_ref()
            .is_some_and(|p| p.protocol == RemoteDesktopProtocol::Rdp);

        let fullscreen_active = window.is_fullscreen();
        let phase_dot_color = match self.phase {
            RemoteDesktopPhase::Connected => palette.success,
            RemoteDesktopPhase::Connecting
            | RemoteDesktopPhase::Authenticating
            | RemoteDesktopPhase::Reconnecting => palette.warning,
            RemoteDesktopPhase::Failed => palette.danger,
            RemoteDesktopPhase::Closed => palette.ink_tertiary,
        };
        let toolbar_divider = || {
            div()
                .w(px(1.0))
                .h(px(18.0))
                .mx(px(2.0))
                .flex_none()
                .bg(palette.hairline)
        };
        let refresh_label = i18n.text("remote_desktop", "refresh_frame").to_string();
        let clipboard_label = i18n.text("remote_desktop", "send_clipboard").to_string();
        let fullscreen_label = i18n
            .text(
                "remote_desktop",
                if fullscreen_active {
                    "exit_fullscreen"
                } else {
                    "fullscreen"
                },
            )
            .to_string();

        let mut toolbar = h_flex()
            .w_full()
            .min_h(px(44.0))
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_TIGHT))
            .px(px(SPACE_SM))
            .py(px(SPACE_TIGHT))
            .bg(palette.surface)
            .border_b(px(1.0))
            .border_color(palette.hairline)
            .child(
                h_flex()
                    .h(px(32.0))
                    .px(px(10.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.pill)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .child(
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(RADIUS_PILL))
                            .bg(phase_dot_color),
                    )
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(palette.ink_primary)
                            .whitespace_nowrap()
                            .child(self.phase_label()),
                    ),
            )
            .child(
                ui_button_enabled(
                    ElementId::Name(format!("{id_base}-connect").into()),
                    active_profile.is_some(),
                )
                .compact()
                .label(if is_active {
                    i18n.text("remote_desktop", "disconnect")
                } else {
                    i18n.text("remote_desktop", "connect")
                })
                .when(!is_active, ButtonVariants::primary)
                .when(is_active, ButtonVariants::danger)
                .on_click(cx.listener(move |view, _e, window, cx| {
                    if is_active {
                        view.disconnect(window, cx);
                    } else {
                        view.connect_selected(cx);
                    }
                })),
            )
            .child(toolbar_divider())
            .child(
                ui_button(ElementId::Name(format!("{id_base}-fit").into()))
                    .compact()
                    .label(i18n.text("remote_desktop", "fit_mode"))
                    .when(
                        self.scale_mode == CanvasScaleMode::Fit,
                        ButtonVariants::primary,
                    )
                    .when(
                        self.scale_mode != CanvasScaleMode::Fit,
                        ButtonVariants::ghost,
                    )
                    .on_click(cx.listener(|view, _e, _w, cx| {
                        view.scale_mode = CanvasScaleMode::Fit;
                        view.native_scroll_handle.set_offset(Point::default());
                        cx.notify();
                    })),
            )
            .child(
                ui_button(ElementId::Name(format!("{id_base}-native").into()))
                    .compact()
                    .label(i18n.text("remote_desktop", "native_mode"))
                    .when(
                        self.scale_mode == CanvasScaleMode::Native,
                        ButtonVariants::primary,
                    )
                    .when(
                        self.scale_mode != CanvasScaleMode::Native,
                        ButtonVariants::ghost,
                    )
                    .on_click(cx.listener(|view, _e, _w, cx| {
                        view.scale_mode = CanvasScaleMode::Native;
                        cx.notify();
                    })),
            )
            .child(toolbar_divider())
            .child(
                ui_button_enabled(
                    ElementId::Name(format!("{id_base}-cad").into()),
                    is_connected,
                )
                .compact()
                .ghost()
                .label(i18n.text("remote_desktop", "ctrl_alt_del"))
                .on_click(cx.listener(|view, _e, _w, _cx| {
                    if let Some(handle) = &view.handle {
                        drop(handle.send_ctrl_alt_del());
                    }
                })),
            );

        if is_rdp {
            toolbar = toolbar.child(
                ui_button_enabled(
                    ElementId::Name(format!("{id_base}-dynresize").into()),
                    !is_active || self.session_dynamic_resize_supported,
                )
                .compact()
                .label(i18n.text("remote_desktop", "dynamic_resize"))
                .when(self.dynamic_resize, ButtonVariants::primary)
                .when(!self.dynamic_resize, ButtonVariants::ghost)
                .on_click(cx.listener(move |view, _e, _w, cx| {
                    if is_active && !view.session_dynamic_resize_supported {
                        return;
                    }
                    view.dynamic_resize = !view.dynamic_resize;
                    view.last_resize_sent = None;
                    cx.notify();
                })),
            );
        }

        toolbar = toolbar
            .child(toolbar_divider())
            .child(
                ui_button_enabled(
                    ElementId::Name(format!("{id_base}-refresh").into()),
                    is_connected,
                )
                .ghost()
                .icon(Icon::new(IconName::RefreshCw).size(px(15.0)))
                .accessibility_label(refresh_label.clone())
                .tooltip(refresh_label)
                .on_click(cx.listener(|view, _e, _w, _cx| {
                    if let Some(handle) = &view.handle {
                        drop(handle.request_refresh());
                    }
                })),
            )
            .child(
                ui_button_enabled(
                    ElementId::Name(format!("{id_base}-clip").into()),
                    is_connected,
                )
                .ghost()
                .icon(Icon::new(IconName::ClipboardPaste).size(px(15.0)))
                .accessibility_label(clipboard_label.clone())
                .tooltip(clipboard_label)
                .on_click(cx.listener(|view, _e, _w, cx| {
                    if let Some(handle) = &view.handle
                        && let Some(text) = cx.read_from_clipboard().and_then(|c| c.text())
                    {
                        drop(handle.send_clipboard(text));
                    }
                })),
            );

        if is_rdp {
            let audio_label = i18n
                .text(
                    "remote_desktop",
                    if self.audio_muted {
                        "unmute_audio"
                    } else {
                        "mute_audio"
                    },
                )
                .to_string();
            toolbar = toolbar.child(
                ui_button(ElementId::Name(format!("{id_base}-mute").into()))
                    .icon(
                        Icon::new(if self.audio_muted {
                            IconName::VolumeX
                        } else {
                            IconName::Volume
                        })
                        .size(px(15.0)),
                    )
                    .accessibility_label(audio_label.clone())
                    .tooltip(audio_label)
                    .when(self.audio_muted, ButtonVariants::primary)
                    .when(!self.audio_muted, ButtonVariants::ghost)
                    .on_click(cx.listener(|view, _e, _w, cx| {
                        view.audio_muted = !view.audio_muted;
                        if let Some(handle) = &view.handle {
                            drop(handle.set_audio_muted(view.audio_muted));
                        }
                        cx.notify();
                    })),
            );
        }

        toolbar = toolbar.child(
            ui_button(ElementId::Name(format!("{id_base}-fullscreen").into()))
                .ghost()
                .icon(
                    Icon::new(if fullscreen_active {
                        IconName::Minimize
                    } else {
                        IconName::Maximize
                    })
                    .size(px(15.0)),
                )
                .accessibility_label(fullscreen_label.clone())
                .tooltip(fullscreen_label)
                .on_click(|_e, window, _cx| {
                    window.toggle_fullscreen();
                }),
        );

        if is_rdp && shared_count > 0 {
            let count_text = shared_count.to_string();
            toolbar = toolbar.child(
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.pill)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_primary)
                    .child(i18n.format(
                        "remote_desktop",
                        "shared_badge",
                        &[("count", &count_text)],
                    )),
            );
        }

        if let Some(AudioStatus::Unavailable { reason }) = &self.audio_status {
            toolbar = toolbar.child(
                div()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .child(i18n.format(
                        "remote_desktop",
                        "audio_unavailable",
                        &[("reason", reason)],
                    )),
            );
        }

        let root = v_flex()
            .size_full()
            .overflow_hidden()
            .bg(palette.window)
            .child(profile_bar)
            .child(toolbar);

        let viewport_cell = self.viewport_bounds.clone();
        let measured = self.viewport_bounds.get();
        let body: AnyElement = if let Some(image) = self.current_image.clone() {
            let (fb_w, fb_h) = self.fb_dims.unwrap_or((1280, 800));
            let (cw, ch) = measured
                .map(|b| (f32::from(b.size.width), f32::from(b.size.height)))
                .unwrap_or((fb_w as f32, fb_h as f32));
            let placement = compute_viewport_placement(self.scale_mode, cw, ch, fb_w, fb_h);
            let frame_el = div()
                .ml(px(placement.origin_x))
                .mt(px(placement.origin_y))
                .w(px(placement.rendered_width))
                .h(px(placement.rendered_height))
                .child(img(ImageSource::Render(image)).size_full());

            let input_view = cx.entity().clone();
            let input_focus = self.focus_handle.clone();
            let input_handler = input_canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    window.handle_input(
                        &input_focus,
                        ElementInputHandler::new(bounds, input_view),
                        cx,
                    );
                },
            )
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full();
            let surface = div()
                .id(ElementId::Name(format!("{id_base}-surface").into()))
                .track_focus(&self.focus_handle)
                .relative()
                .child(input_handler)
                .key_context("RemoteDesktop")
                .size_full()
                .bg(palette.terminal_bg)
                .on_key_down(cx.listener(Self::handle_key_down))
                .on_key_up(cx.listener(Self::handle_key_up))
                .on_modifiers_changed(cx.listener(Self::handle_modifiers_changed))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
                .on_mouse_down(MouseButton::Right, cx.listener(Self::handle_mouse_down))
                .on_mouse_down(MouseButton::Middle, cx.listener(Self::handle_mouse_down))
                .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
                .on_mouse_up(MouseButton::Right, cx.listener(Self::handle_mouse_up))
                .on_mouse_up(MouseButton::Middle, cx.listener(Self::handle_mouse_up))
                .on_mouse_move(cx.listener(Self::handle_mouse_move))
                .on_scroll(cx.listener(Self::handle_scroll_wheel));

            if self.scale_mode == CanvasScaleMode::Native {
                surface
                    .overflow_scroll()
                    .track_scroll(&self.native_scroll_handle)
                    .scrollbar(&self.native_scroll_handle, ScrollbarAxis::Both)
                    .child(frame_el)
                    .into_any_element()
            } else {
                surface.overflow_hidden().child(frame_el).into_any_element()
            }
        } else {
            let empty_text = if active_profile.is_none() {
                i18n.text("remote_desktop", "no_profile_selected")
            } else if is_active {
                i18n.text("remote_desktop", "waiting_for_frame")
            } else {
                i18n.text("remote_desktop", "phase_closed")
            };
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(palette.terminal_bg)
                .text_sm()
                .text_color(palette.terminal_fg)
                .child(empty_text.to_string())
                .into_any_element()
        };

        let view_weak = cx.entity().downgrade();
        let dyn_resize_enabled = self.dynamic_resize
            && self.scale_mode == CanvasScaleMode::Fit
            && self.phase == RemoteDesktopPhase::Connected
            && is_rdp;
        let last_sent = self.last_resize_sent;

        root.child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .size_full()
                .p(px(SPACE_SM))
                .child(
                    div()
                        .size_full()
                        .rounded(px(RADIUS_MD))
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .overflow_hidden()
                        .on_children_prepainted(move |children_bounds, window, _cx| {
                            if let Some(bounds) = children_bounds.first().copied() {
                                if f32::from(bounds.size.width) < 2.0
                                    || f32::from(bounds.size.height) < 2.0
                                {
                                    return;
                                }
                                let prev = viewport_cell.replace(Some(bounds));
                                let size_changed = prev.is_none_or(|b| {
                                    (f32::from(b.size.width) - f32::from(bounds.size.width)).abs()
                                        > 1.0
                                        || (f32::from(b.size.height)
                                            - f32::from(bounds.size.height))
                                        .abs()
                                            > 1.0
                                });
                                if size_changed || dyn_resize_enabled {
                                    let target_w = (f32::from(bounds.size.width).round() as u32)
                                        .max(MIN_DYNAMIC_RESIZE_PX);
                                    let target_h = (f32::from(bounds.size.height).round() as u32)
                                        .max(MIN_DYNAMIC_RESIZE_PX);
                                    let needs_resize = dyn_resize_enabled
                                        && last_sent != Some((target_w, target_h));
                                    if size_changed || needs_resize {
                                        let weak = view_weak.clone();
                                        window.on_next_frame(move |_window, cx| {
                                            drop(weak.update(cx, |view, view_cx| {
                                                if dyn_resize_enabled
                                                    && view.dynamic_resize
                                                    && view.scale_mode == CanvasScaleMode::Fit
                                                    && view.phase == RemoteDesktopPhase::Connected
                                                    && view.last_resize_sent
                                                        != Some((target_w, target_h))
                                                    && let Some(handle) = &view.handle
                                                    && handle
                                                        .request_resize(target_w, target_h)
                                                        .is_ok()
                                                {
                                                    view.last_resize_sent =
                                                        Some((target_w, target_h));
                                                }
                                                if size_changed {
                                                    view_cx.notify();
                                                }
                                            }));
                                        });
                                    }
                                }
                            }
                        })
                        .child(body),
                ),
        )
    }
}

/// Pure eligibility guard for selecting a remote desktop profile inside a pane.
pub(crate) fn can_select_profile(
    locked_profile_id: Option<RemoteDesktopId>,
    active_session_id: Option<RemoteDesktopId>,
    session_active: bool,
    target_id: RemoteDesktopId,
) -> bool {
    if locked_profile_id.is_some_and(|locked| locked != target_id) {
        return false;
    }
    if session_active && active_session_id.is_some_and(|active| active != target_id) {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use domain::model::{RemoteDesktopOptions, RemoteDesktopProtocol};

    use super::*;
    use crate::app::runtime::AsyncRuntime;

    #[test]
    fn tunnel_missing_bastion_or_cancelled_connect_fails_cleanly_without_pool_teardown() {
        let rt = AsyncRuntime::new().expect("runtime");
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = storage::StorageHandle::open_in_memory().expect("storage");
        let (services, _ui_rx) = AppServices::build_with_data_dir(
            rt.clone(),
            storage,
            dir.path(),
            &Default::default(),
            None,
        );

        let missing_server = ServerId::generate();
        let tunnel_profile = RemoteDesktopProfile {
            id: RemoteDesktopId::generate(),
            server_id: Some(missing_server),
            name: "Tunneled RDP".into(),
            protocol: RemoteDesktopProtocol::Rdp,
            host: "10.1.0.8".into(),
            port: 3389,
            username: None,
            domain: None,
            secret_ref: None,
            transport: RemoteDesktopTransport::SshTunnel {
                server_id: missing_server,
            },
            options: RemoteDesktopOptions::default(),
            tls_fingerprint_sha256: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        };

        let cancel = CancellationToken::new();
        let cancelled = AtomicBool::new(false);
        rt.block_on(async {
            let err = open_remote_desktop_stream(
                &services,
                &tunnel_profile,
                Duration::from_millis(200),
                cancel.clone(),
            )
            .await
            .err()
            .expect("missing server should error");
            assert!(matches!(err, DomainError::NotFound(_)));

            let direct_profile = RemoteDesktopProfile {
                transport: RemoteDesktopTransport::DirectTcp,
                server_id: None,
                ..tunnel_profile
            };
            cancel.cancel();
            let cancel_err = open_remote_desktop_stream(
                &services,
                &direct_profile,
                Duration::from_millis(200),
                cancel,
            )
            .await
            .err()
            .expect("cancelled connect should error");
            cancelled.store(
                matches!(cancel_err, DomainError::Cancelled),
                Ordering::Release,
            );
            services.pool.shutdown().await;
        });
        assert!(cancelled.load(Ordering::Acquire));
    }

    #[test]
    fn locked_profile_selector_never_falls_back_and_canonical_share_check_resolves() {
        let first = RemoteDesktopId::generate();
        let second = RemoteDesktopId::generate();
        let missing = RemoteDesktopId::generate();
        let make = |id| RemoteDesktopProfile {
            id,
            server_id: None,
            name: "Host".into(),
            protocol: RemoteDesktopProtocol::Rdp,
            host: "127.0.0.1".into(),
            port: 3389,
            username: None,
            domain: None,
            secret_ref: None,
            transport: RemoteDesktopTransport::DirectTcp,
            options: RemoteDesktopOptions::default(),
            tls_fingerprint_sha256: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        };
        let profiles = vec![make(first), make(second)];
        assert_eq!(
            pick_default_profile(None, Some(second), &profiles),
            Some(second)
        );
        assert_eq!(pick_default_profile(None, Some(missing), &profiles), None);

        let dir = tempfile::tempdir().expect("tempdir");
        let existing_sub = dir.path().join("work");
        std::fs::create_dir_all(&existing_sub).expect("mkdir");
        let missing_sub = dir.path().join("does-not-exist");
        let resolved = resolve_and_check_shared_folders(
            &[
                SharedFolderRule {
                    name: "work".into(),
                    local_path: existing_sub.to_string_lossy().into_owned(),
                    read_only: true,
                },
                SharedFolderRule {
                    name: "gone".into(),
                    local_path: missing_sub.to_string_lossy().into_owned(),
                    read_only: true,
                },
            ],
            &I18n::default(),
        );
        assert_eq!(resolved.approved_rules.len(), 1);
        assert!(resolved.root_paths.is_empty());
        assert_eq!(resolved.warnings.len(), 1);
    }
    #[test]
    fn printable_shifted_unicode_keys_use_ime_and_shortcuts_keep_key_events() {
        let shifted = Keystroke {
            key: "a".into(),
            key_char: Some("A".into()),
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
        };
        assert!(is_remote_text_keystroke(&shifted));
        let unicode = Keystroke {
            key: "a".into(),
            key_char: Some("ấ".into()),
            modifiers: Modifiers::default(),
        };
        assert!(is_remote_text_keystroke(&unicode));
        let shortcut = Keystroke {
            key: "c".into(),
            key_char: None,
            modifiers: Modifiers {
                control: true,
                ..Default::default()
            },
        };
        assert!(!is_remote_text_keystroke(&shortcut));
        assert!(!is_remote_text_keystroke(&Keystroke {
            key: "enter".into(),
            key_char: Some("\n".into()),
            modifiers: Modifiers::default()
        }));
        assert!(is_modifier_key("alt"));
    }

    #[test]
    fn can_select_profile_respects_locked_pane_and_active_session() {
        let a = RemoteDesktopId::generate();
        let b = RemoteDesktopId::generate();
        assert!(can_select_profile(None, None, false, a));
        assert!(can_select_profile(Some(a), None, false, a));
        assert!(!can_select_profile(Some(a), None, false, b));
        assert!(!can_select_profile(None, Some(a), true, b));
        assert!(can_select_profile(None, Some(a), true, a));
        assert!(can_select_profile(None, Some(a), false, b));
    }
}
