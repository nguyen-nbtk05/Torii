//! Remote Desktop profile editor state and helpers (standalone, SSH-tunneled, and RDPDR shares).

use domain::model::{
    RemoteDesktopId, RemoteDesktopOptions, RemoteDesktopProfile, RemoteDesktopProtocol,
    RemoteDesktopTransport, SecretKeyRef, SecretKind, ServerId, ServerProfile, SharedFolderRule,
};
use domain::{DomainError, DomainResult};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, ElementId, Entity, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, px, relative, rems,
};
#[cfg(test)]
use remote::rdp::drives::is_root_shared_path_str;

use crate::app::i18n::I18n;
use crate::components::privacy::{PrivacyRedactionLevel, render_redactable_text};
use crate::components::ui::{
    inset_hairline, primary_pill_button, render_modal_overlay, soft_badge, ui_icon,
};
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::{
    FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX, FONT_HELP_PX, FONT_TITLE_PX, PAGE_PADDING_X_PX,
    RADIUS_CARD, RADIUS_PILL, RADIUS_SM, SPACE_MD, SPACE_SM, SPACE_XS, SPACE_XXL,
    TOP_BAR_HEIGHT_PX, UiPalette,
};

/// Return the default protocol port when toggling between VNC (`5900`) and RDP (`3389`).
pub const fn default_port_for_protocol(protocol: RemoteDesktopProtocol) -> u16 {
    match protocol {
        RemoteDesktopProtocol::Vnc => 5900,
        RemoteDesktopProtocol::Rdp => 3389,
    }
}

/// Detect filesystem root or UNC share-root directories configured for RDPDR sharing.
#[cfg(test)]
pub fn collect_root_share_paths(rules: &[SharedFolderRule]) -> Vec<String> {
    rules
        .iter()
        .filter(|rule| is_root_shared_path_str(&rule.local_path))
        .map(|rule| rule.local_path.clone())
        .collect()
}

/// Built Remote Desktop profile plus optional newly entered password and superseded secret ref
/// (which must only be removed after SQLite persistence succeeds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltRemoteDesktopProfile {
    pub profile: RemoteDesktopProfile,
    pub entered_password: Option<String>,
    pub superseded_secret_ref: Option<SecretKeyRef>,
}

struct RemoteDesktopFormDraft {
    editing_id: Option<RemoteDesktopId>,
    name: String,
    protocol: RemoteDesktopProtocol,
    host: String,
    port_raw: String,
    username: Option<String>,
    domain: Option<String>,
    entered_password: Option<String>,
    use_ssh_tunnel: bool,
    selected_server_id: Option<ServerId>,
    enable_clipboard: bool,
    enable_audio: bool,
    enable_dynamic_resize: bool,
    shared_folders: Vec<SharedFolderRule>,
    preserved_tls_fingerprint: Option<String>,
    preserved_secret_ref: Option<SecretKeyRef>,
    preserved_created_at_ms: i64,
}

/// Form input entities and draft options for creating or editing a [`RemoteDesktopProfile`].
pub struct RemoteDesktopForm {
    pub editing_id: Option<RemoteDesktopId>,
    pub name: Entity<InputState>,
    pub protocol: RemoteDesktopProtocol,
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub username: Entity<InputState>,
    pub domain: Entity<InputState>,
    pub password: Entity<InputState>,
    pub use_ssh_tunnel: bool,
    pub selected_server_id: Option<ServerId>,
    pub session_only_password: bool,
    pub enable_clipboard: bool,
    pub enable_audio: bool,
    pub enable_dynamic_resize: bool,
    pub shared_folders: Vec<SharedFolderRule>,
    pub share_name: Entity<InputState>,
    pub share_path: Entity<InputState>,
    pub share_read_only: bool,
    pub preserved_tls_fingerprint: Option<String>,
    pub preserved_secret_ref: Option<SecretKeyRef>,
    pub preserved_created_at_ms: i64,
    pub baseline_profile: Option<RemoteDesktopProfile>,
}

impl RemoteDesktopForm {
    /// Construct a blank form initialized with `.masked(true)` password input.
    pub fn new(i18n: &I18n, window: &mut Window, cx: &mut App) -> Self {
        Self {
            editing_id: None,
            name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("remote_desktop", "profile_name").to_string())
            }),
            protocol: RemoteDesktopProtocol::Rdp,
            host: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("remote_desktop", "host").to_string())
            }),
            port: cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value("3389")
                    .placeholder(i18n.text("remote_desktop", "port").to_string())
            }),
            username: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("remote_desktop", "username").to_string())
            }),
            domain: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("remote_desktop", "domain").to_string())
            }),
            password: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(i18n.text("remote_desktop", "password_label").to_string())
            }),
            use_ssh_tunnel: false,
            selected_server_id: None,
            session_only_password: false,
            enable_clipboard: true,
            enable_audio: true,
            enable_dynamic_resize: true,
            shared_folders: Vec::new(),
            share_name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("remote_desktop", "share_name").to_string())
            }),
            share_path: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(i18n.text("remote_desktop", "share_path").to_string())
            }),
            share_read_only: true,
            preserved_tls_fingerprint: None,
            preserved_secret_ref: None,
            preserved_created_at_ms: 0,
            baseline_profile: None,
        }
    }

    pub fn refresh_placeholders(&self, i18n: &I18n, window: &mut Window, cx: &mut App) {
        self.name.update(cx, |input, cx| {
            input.set_placeholder(
                i18n.text("remote_desktop", "profile_name").to_string(),
                window,
                cx,
            );
        });
        self.host.update(cx, |input, cx| {
            input.set_placeholder(i18n.text("remote_desktop", "host").to_string(), window, cx);
        });
        self.port.update(cx, |input, cx| {
            input.set_placeholder(i18n.text("remote_desktop", "port").to_string(), window, cx);
        });
        self.username.update(cx, |input, cx| {
            input.set_placeholder(
                i18n.text("remote_desktop", "username").to_string(),
                window,
                cx,
            );
        });
        self.domain.update(cx, |input, cx| {
            input.set_placeholder(
                i18n.text("remote_desktop", "domain").to_string(),
                window,
                cx,
            );
        });
        self.password.update(cx, |input, cx| {
            input.set_placeholder(
                i18n.text("remote_desktop", "password_label").to_string(),
                window,
                cx,
            );
        });
        self.share_name.update(cx, |input, cx| {
            input.set_placeholder(
                i18n.text("remote_desktop", "share_name").to_string(),
                window,
                cx,
            );
        });
        self.share_path.update(cx, |input, cx| {
            input.set_placeholder(
                i18n.text("remote_desktop", "share_path").to_string(),
                window,
                cx,
            );
        });
    }

    /// Populate fields for editing an existing [`RemoteDesktopProfile`]; password input stays blank.
    pub fn load_profile(
        &mut self,
        profile: &RemoteDesktopProfile,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.editing_id = Some(profile.id);
        self.protocol = profile.protocol;
        self.use_ssh_tunnel = matches!(profile.transport, RemoteDesktopTransport::SshTunnel { .. });
        self.selected_server_id = match profile.transport {
            RemoteDesktopTransport::SshTunnel { server_id } => Some(server_id),
            RemoteDesktopTransport::DirectTcp => profile.server_id,
        };
        self.enable_clipboard = profile.options.enable_clipboard;
        self.enable_audio = profile.options.enable_audio;
        self.enable_dynamic_resize = profile.options.enable_dynamic_resize;
        self.shared_folders = profile.options.shared_folders.clone();
        self.preserved_tls_fingerprint = profile.tls_fingerprint_sha256.clone();
        self.preserved_secret_ref = profile.secret_ref.clone();
        self.preserved_created_at_ms = profile.created_at_ms;
        self.baseline_profile = Some(profile.clone());

        let name = profile.name.clone();
        let host = profile.host.clone();
        let port = profile.port.to_string();
        let username = profile.username.clone().unwrap_or_default();
        let domain = profile.domain.clone().unwrap_or_default();
        self.name.update(cx, |i, cx| i.set_value(name, window, cx));
        self.host.update(cx, |i, cx| i.set_value(host, window, cx));
        self.port.update(cx, |i, cx| i.set_value(port, window, cx));
        self.username
            .update(cx, |i, cx| i.set_value(username, window, cx));
        self.domain
            .update(cx, |i, cx| i.set_value(domain, window, cx));
        self.password
            .update(cx, |i, cx| i.set_value("", window, cx));
    }

    /// Clear editable inputs after save or cancel, wiping sensitive password text immediately.
    pub fn reset(&mut self, default_server: Option<ServerId>, window: &mut Window, cx: &mut App) {
        self.editing_id = None;
        self.protocol = RemoteDesktopProtocol::Rdp;
        self.use_ssh_tunnel = false;
        self.selected_server_id = default_server;
        self.enable_clipboard = true;
        self.enable_audio = true;
        self.enable_dynamic_resize = true;
        self.shared_folders.clear();
        self.share_read_only = true;
        self.preserved_tls_fingerprint = None;
        self.preserved_secret_ref = None;
        self.preserved_created_at_ms = 0;
        self.baseline_profile = None;

        self.name.update(cx, |i, cx| i.set_value("", window, cx));
        self.host.update(cx, |i, cx| i.set_value("", window, cx));
        self.port
            .update(cx, |i, cx| i.set_value("3389", window, cx));
        self.username
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.domain.update(cx, |i, cx| i.set_value("", window, cx));
        self.password
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.share_name
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.share_path
            .update(cx, |i, cx| i.set_value("", window, cx));
    }

    /// Clear only the masked password input (called immediately after reading it to save).
    pub fn clear_password<T>(&self, window: &mut Window, cx: &mut Context<T>) {
        self.password
            .update(cx, |i, cx| i.set_value("", window, cx));
    }

    /// Build a validated [`RemoteDesktopProfile`], optional freshly entered password, and any
    /// superseded secret reference to clean up only after persistence succeeds.
    pub fn build_profile(
        &self,
        now_ms: i64,
        i18n: &I18n,
        cx: &App,
    ) -> DomainResult<BuiltRemoteDesktopProfile> {
        let raw_password = self.password.read(cx).value().to_string();
        let draft = RemoteDesktopFormDraft {
            editing_id: self.editing_id,
            name: self.name.read(cx).value().trim().to_string(),
            protocol: self.protocol,
            host: self.host.read(cx).value().trim().to_string(),
            port_raw: self.port.read(cx).value().trim().to_string(),
            username: non_empty_trimmed(&self.username.read(cx).value()),
            domain: non_empty_trimmed(&self.domain.read(cx).value()),
            entered_password: (!raw_password.is_empty()).then_some(raw_password),
            use_ssh_tunnel: self.use_ssh_tunnel,
            selected_server_id: self.selected_server_id,
            enable_clipboard: self.enable_clipboard,
            enable_audio: self.enable_audio,
            enable_dynamic_resize: self.enable_dynamic_resize,
            shared_folders: self.shared_folders.clone(),
            preserved_tls_fingerprint: self.preserved_tls_fingerprint.clone(),
            preserved_secret_ref: self.preserved_secret_ref.clone(),
            preserved_created_at_ms: self.preserved_created_at_ms,
        };
        build_profile_from_draft(self.baseline_profile.as_ref(), draft, now_ms, i18n)
    }
}

fn build_profile_from_draft(
    baseline: Option<&RemoteDesktopProfile>,
    draft: RemoteDesktopFormDraft,
    now_ms: i64,
    i18n: &I18n,
) -> DomainResult<BuiltRemoteDesktopProfile> {
    if draft.name.is_empty() || draft.host.is_empty() {
        return Err(DomainError::Validation(
            i18n.text("remote_desktop", "validation_required").into(),
        ));
    }
    let port: u16 = draft
        .port_raw
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| {
            DomainError::Validation(i18n.text("remote_desktop", "invalid_port").into())
        })?;
    let transport = if draft.use_ssh_tunnel {
        let server_id = draft.selected_server_id.ok_or_else(|| {
            DomainError::Validation(i18n.text("remote_desktop", "tunnel_missing_server").into())
        })?;
        RemoteDesktopTransport::SshTunnel { server_id }
    } else {
        RemoteDesktopTransport::DirectTcp
    };

    let (secret_ref, superseded_secret_ref) = if draft.entered_password.is_some() {
        (
            Some(SecretKeyRef::generate(SecretKind::RemoteDesktopPassword)),
            draft.preserved_secret_ref,
        )
    } else {
        (draft.preserved_secret_ref, None)
    };

    let tls_fingerprint_sha256 = match baseline {
        Some(orig)
            if orig.protocol != draft.protocol
                || orig.host != draft.host
                || orig.port != port
                || orig.transport != transport =>
        {
            None
        }
        _ => draft.preserved_tls_fingerprint,
    };

    let created_at_ms = if draft.editing_id.is_some() {
        draft.preserved_created_at_ms
    } else {
        now_ms
    };
    let mut profile = RemoteDesktopProfile {
        id: draft.editing_id.unwrap_or_else(RemoteDesktopId::generate),
        server_id: draft.selected_server_id,
        name: draft.name,
        protocol: draft.protocol,
        host: draft.host,
        port,
        username: draft.username,
        domain: draft.domain,
        secret_ref,
        transport,
        options: RemoteDesktopOptions {
            enable_clipboard: draft.enable_clipboard,
            enable_audio: draft.enable_audio,
            enable_dynamic_resize: draft.enable_dynamic_resize,
            shared_folders: if draft.protocol == RemoteDesktopProtocol::Rdp {
                draft.shared_folders.clone()
            } else {
                Vec::new()
            },
        },
        tls_fingerprint_sha256,
        created_at_ms,
        updated_at_ms: baseline.map_or(now_ms, |profile| {
            now_ms.max(profile.updated_at_ms.saturating_add(1))
        }),
    };

    if let Some(orig) = baseline {
        let mut local_candidate = orig.clone();
        local_candidate.options.shared_folders = draft.shared_folders;
        profile = profile.with_local_shared_folders(Some(&local_candidate));
    }
    profile.validate()?;

    Ok(BuiltRemoteDesktopProfile {
        profile,
        entered_password: draft.entered_password,
        superseded_secret_ref,
    })
}

fn non_empty_trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Callbacks for the Remote Desktop management page (create/edit/delete/connect profiles).
pub struct RemoteDesktopEditorCallbacks {
    pub on_open_new: ActionCallback,
    pub on_set_protocol: ValueCallback<RemoteDesktopProtocol>,
    pub on_set_ssh_tunnel: ValueCallback<bool>,
    pub on_select_server: ValueCallback<Option<ServerId>>,
    pub on_toggle_clipboard: ActionCallback,
    pub on_toggle_audio: ActionCallback,
    pub on_toggle_dynamic_resize: ActionCallback,
    pub on_toggle_share_read_only: ActionCallback,
    pub on_clear_certificate: ActionCallback,
    pub on_add_share: ActionCallback,
    pub on_remove_share: ValueCallback<usize>,
    pub on_toggle_session_only: ActionCallback,
    pub on_save_profile: ActionCallback,
    pub on_save_and_connect: ActionCallback,
    pub on_cancel_edit: ActionCallback,
    pub on_edit_profile: ValueCallback<RemoteDesktopId>,
    pub on_connect_profile: ValueCallback<RemoteDesktopId>,
    pub on_delete_profile: ValueCallback<RemoteDesktopId>,
}

/// Render the Remote Desktop profiles paper card and floating top CTA (editor modal is
/// rendered on the top-level window shell via [`render_remote_desktop_editor_modal`]).
#[allow(clippy::too_many_arguments)]
pub fn render_remote_desktop_manager(
    profiles: &[RemoteDesktopProfile],
    redaction: PrivacyRedactionLevel,
    i18n: &I18n,
    callbacks: &RemoteDesktopEditorCallbacks,
    cx: &App,
) -> impl IntoElement {
    let palette = UiPalette::of(cx);
    let open_new_cb = callbacks.on_open_new.clone();
    let top_bar = h_flex()
        .w_full()
        .h(px(TOP_BAR_HEIGHT_PX))
        .px(px(PAGE_PADDING_X_PX))
        .items_center()
        .justify_end()
        .flex_none()
        .child(primary_pill_button(
            "rd-open-add-modal",
            IconName::Plus,
            i18n.text("remote_desktop", "add_profile").to_string(),
            palette,
            open_new_cb.clone(),
        ));

    let mut list = v_flex()
        .w_full()
        .rounded(px(RADIUS_CARD))
        .bg(palette.surface)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.card_shadow())
        .overflow_hidden();
    if profiles.is_empty() {
        list = list.child(
            v_flex()
                .w_full()
                .p(px(SPACE_XXL))
                .gap(px(SPACE_MD))
                .items_center()
                .justify_center()
                .child(ui_icon(IconName::Monitor, 28.0, palette.ink_tertiary))
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX))
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("remote_desktop", "empty_state").to_string()),
                )
                .child(primary_pill_button(
                    "rd-empty-add",
                    IconName::Plus,
                    i18n.text("remote_desktop", "add_profile").to_string(),
                    palette,
                    open_new_cb,
                )),
        );
    } else {
        for (idx, profile) in profiles.iter().enumerate() {
            if idx > 0 {
                list = list.child(inset_hairline(palette));
            }
            let pid = profile.id;
            let conn_cb = callbacks.on_connect_profile.clone();
            let edit_cb = callbacks.on_edit_profile.clone();
            let del_cb = callbacks.on_delete_profile.clone();
            let proto = match profile.protocol {
                RemoteDesktopProtocol::Rdp => i18n.text("remote_desktop", "rdp"),
                RemoteDesktopProtocol::Vnc => i18n.text("remote_desktop", "vnc"),
            };
            let transport_label = match profile.transport {
                RemoteDesktopTransport::DirectTcp => {
                    i18n.text("remote_desktop", "transport_direct")
                }
                RemoteDesktopTransport::SshTunnel { .. } => {
                    i18n.text("remote_desktop", "transport_ssh_tunnel")
                }
            };
            let endpoint = format!("{}:{}", profile.host, profile.port);
            list = list.child(
                h_flex()
                    .w_full()
                    .min_h(px(60.0))
                    .px(px(18.0))
                    .py(px(10.0))
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_MD))
                    .hover(move |s| s.bg(palette.row_hover))
                    .child(
                        v_flex()
                            .gap(px(3.0))
                            .child(
                                h_flex()
                                    .gap(px(8.0))
                                    .items_center()
                                    .child(ui_icon(IconName::Monitor, 15.0, palette.accent))
                                    .child(render_redactable_text(
                                        &profile.name,
                                        redaction.hides_names(),
                                        FONT_TITLE_PX + 0.5,
                                        palette.ink_primary,
                                        true,
                                        palette,
                                    ))
                                    .child(soft_badge(
                                        proto.to_string(),
                                        palette.accent,
                                        palette.accent_fill,
                                    )),
                            )
                            .child(
                                h_flex()
                                    .gap(px(SPACE_XS + 2.0))
                                    .items_center()
                                    .child(div().font_family("JetBrains Mono").child(
                                        render_redactable_text(
                                            &endpoint,
                                            redaction.hides_addresses(),
                                            FONT_CODE_PX,
                                            palette.ink_secondary,
                                            false,
                                            palette,
                                        ),
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(FONT_HELP_PX))
                                            .text_color(palette.ink_tertiary)
                                            .child(format!("· {transport_label}")),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .items_center()
                            .child(
                                h_flex()
                                    .id(ElementId::Name(format!("rd-connect-{pid}").into()))
                                    .h(px(26.0))
                                    .px(px(12.0))
                                    .items_center()
                                    .rounded(px(RADIUS_PILL))
                                    .bg(palette.control_fill)
                                    .cursor_pointer()
                                    .text_size(px(FONT_HELP_PX + 1.0))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(palette.ink_primary)
                                    .hover(move |s| {
                                        s.bg(palette.accent).text_color(palette.on_accent)
                                    })
                                    .on_click(move |_e, w, cx| conn_cb(pid, w, cx))
                                    .child(i18n.text("remote_desktop", "connect").to_string()),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(format!("rd-edit-{pid}").into()))
                                    .w(px(26.0))
                                    .h(px(26.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(RADIUS_SM))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(palette.control_fill))
                                    .on_click(move |_e, w, cx| edit_cb(pid, w, cx))
                                    .child(ui_icon(IconName::Pencil, 13.0, palette.ink_secondary)),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(format!("rd-delete-{pid}").into()))
                                    .w(px(26.0))
                                    .h(px(26.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(RADIUS_SM))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(palette.control_fill))
                                    .on_click(move |_e, w, cx| del_cb(pid, w, cx))
                                    .child(ui_icon(IconName::Trash, 13.0, palette.danger)),
                            ),
                    ),
            );
        }
    }

    let scroll_body = v_flex()
        .w_full()
        .px(px(PAGE_PADDING_X_PX))
        .pt(px(SPACE_XS))
        .pb(px(SPACE_XXL))
        .gap(px(SPACE_MD))
        .child(
            div()
                .text_size(px(FONT_DISPLAY_PX))
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(palette.ink_primary)
                .child(i18n.text("remote_desktop", "title").to_string()),
        )
        .child(list);

    v_flex()
        .relative()
        .size_full()
        .bg(palette.window)
        .overflow_hidden()
        .child(top_bar)
        .child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .w_full()
                .child(scroll_body)
                .overflow_y_scrollbar(),
        )
}

/// Render the floating Add/Edit Remote Desktop profile modal across the full window shell.
pub fn render_remote_desktop_editor_modal(
    servers: &[ServerProfile],
    form: &RemoteDesktopForm,
    keyring_unavailable: bool,
    i18n: &I18n,
    callbacks: &RemoteDesktopEditorCallbacks,
    cx: &App,
) -> AnyElement {
    let palette = UiPalette::of(cx);
    let vnc_cb = callbacks.on_set_protocol.clone();
    let rdp_cb = callbacks.on_set_protocol.clone();
    let direct_cb = callbacks.on_set_ssh_tunnel.clone();
    let tunnel_cb = callbacks.on_set_ssh_tunnel.clone();
    let toggle_clip = callbacks.on_toggle_clipboard.clone();
    let toggle_audio = callbacks.on_toggle_audio.clone();
    let toggle_resize = callbacks.on_toggle_dynamic_resize.clone();
    let toggle_ro = callbacks.on_toggle_share_read_only.clone();
    let add_share = callbacks.on_add_share.clone();
    let save_cb = callbacks.on_save_profile.clone();
    let cancel_cb = callbacks.on_cancel_edit.clone();
    let toggle_sess = callbacks.on_toggle_session_only.clone();

    let protocol_row = h_flex()
        .gap(rems(0.5))
        .child(
            Button::new("rd-proto-rdp")
                .label(i18n.text("remote_desktop", "rdp"))
                .when(
                    form.protocol == RemoteDesktopProtocol::Rdp,
                    ButtonVariants::primary,
                )
                .when(
                    form.protocol != RemoteDesktopProtocol::Rdp,
                    ButtonVariants::ghost,
                )
                .on_click(move |_e, w, cx| rdp_cb(RemoteDesktopProtocol::Rdp, w, cx)),
        )
        .child(
            Button::new("rd-proto-vnc")
                .label(i18n.text("remote_desktop", "vnc"))
                .when(
                    form.protocol == RemoteDesktopProtocol::Vnc,
                    ButtonVariants::primary,
                )
                .when(
                    form.protocol != RemoteDesktopProtocol::Vnc,
                    ButtonVariants::ghost,
                )
                .on_click(move |_e, w, cx| vnc_cb(RemoteDesktopProtocol::Vnc, w, cx)),
        );

    let transport_row = h_flex()
        .gap(rems(0.5))
        .child(
            Button::new("rd-transport-direct")
                .label(i18n.text("remote_desktop", "transport_direct"))
                .when(!form.use_ssh_tunnel, ButtonVariants::primary)
                .when(form.use_ssh_tunnel, ButtonVariants::ghost)
                .on_click(move |_e, w, cx| direct_cb(false, w, cx)),
        )
        .child(
            Button::new("rd-transport-tunnel")
                .label(i18n.text("remote_desktop", "transport_ssh_tunnel"))
                .when(form.use_ssh_tunnel, ButtonVariants::primary)
                .when(!form.use_ssh_tunnel, ButtonVariants::ghost)
                .on_click(move |_e, w, cx| tunnel_cb(true, w, cx)),
        );

    let mut server_row = h_flex().gap(rems(0.5)).flex_wrap().child(
        Button::new("rd-server-none")
            .label(i18n.text("remote_desktop", "standalone"))
            .when(form.selected_server_id.is_none(), ButtonVariants::primary)
            .when(form.selected_server_id.is_some(), ButtonVariants::ghost)
            .on_click({
                let cb = callbacks.on_select_server.clone();
                move |_e, w, cx| cb(None, w, cx)
            }),
    );
    for server in servers {
        let sid = server.id;
        let cb = callbacks.on_select_server.clone();
        let active = form.selected_server_id == Some(sid);
        server_row = server_row.child(
            Button::new(ElementId::Name(format!("rd-server-{sid}").into()))
                .label(server.name.clone())
                .when(active, ButtonVariants::primary)
                .when(!active, ButtonVariants::ghost)
                .on_click(move |_e, w, cx| cb(Some(sid), w, cx)),
        );
    }

    let options_row = h_flex()
        .gap(rems(0.5))
        .flex_wrap()
        .child(
            Button::new("rd-opt-clip")
                .label(i18n.text("remote_desktop", "options_clipboard"))
                .when(form.enable_clipboard, ButtonVariants::primary)
                .when(!form.enable_clipboard, ButtonVariants::ghost)
                .on_click(move |_e, w, cx| toggle_clip(w, cx)),
        )
        .child(
            Button::new("rd-opt-audio")
                .label(i18n.text("remote_desktop", "options_audio"))
                .when(form.enable_audio, ButtonVariants::primary)
                .when(!form.enable_audio, ButtonVariants::ghost)
                .on_click(move |_e, w, cx| toggle_audio(w, cx)),
        )
        .child(
            Button::new("rd-opt-resize")
                .label(i18n.text("remote_desktop", "options_dynamic_resize"))
                .when(form.enable_dynamic_resize, ButtonVariants::primary)
                .when(!form.enable_dynamic_resize, ButtonVariants::ghost)
                .on_click(move |_e, w, cx| toggle_resize(w, cx)),
        );

    let modal_title = i18n
        .text(
            "remote_desktop",
            if form.editing_id.is_some() {
                "edit_profile"
            } else {
                "add_profile"
            },
        )
        .to_string();

    let mut form_body = v_flex()
        .w_full()
        .gap(px(SPACE_MD))
        .child(protocol_row)
        .child(
            h_flex()
                .gap(rems(0.5))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.name)),
                )
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.host)),
                )
                .child(div().w(px(110.0)).child(Input::new(&form.port))),
        )
        .child(
            h_flex()
                .gap(rems(0.5))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.username)),
                )
                .when(form.protocol == RemoteDesktopProtocol::Rdp, |row| {
                    row.child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .child(Input::new(&form.domain)),
                    )
                })
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.password).mask_toggle()),
                ),
        )
        .child(transport_row)
        .child(
            v_flex()
                .gap(rems(0.25))
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("remote_desktop", "tunnel_server").to_string()),
                )
                .child(server_row),
        )
        .child(options_row);

    if form.protocol == RemoteDesktopProtocol::Rdp {
        if let Some(fingerprint) = &form.preserved_tls_fingerprint {
            let clear = callbacks.on_clear_certificate.clone();
            form_body = form_body.child(
                v_flex()
                    .gap(rems(0.25))
                    .child(
                        div().text_xs().text_color(palette.ink_secondary).child(
                            i18n.text("remote_desktop", "tls_expected_fingerprint")
                                .to_string(),
                        ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.ink_primary)
                            .child(fingerprint.clone()),
                    )
                    .child(
                        Button::new("rd-clear-certificate")
                            .ghost()
                            .label(i18n.text("remote_desktop", "tls_clear_certificate"))
                            .on_click(move |_, window, cx| clear(window, cx)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.ink_secondary)
                            .child(i18n.text("remote_desktop", "tls_clear_warning").to_string()),
                    ),
            );
        } else if form
            .baseline_profile
            .as_ref()
            .is_some_and(|profile| profile.tls_fingerprint_sha256.is_some())
        {
            form_body = form_body.child(
                div()
                    .text_xs()
                    .text_color(palette.ink_secondary)
                    .child(i18n.text("remote_desktop", "tls_clear_pending").to_string()),
            );
        }
        let mut shares_list = v_flex().gap(rems(0.35));
        if form.shared_folders.is_empty() {
            shares_list = shares_list.child(
                div()
                    .text_xs()
                    .text_color(palette.ink_secondary)
                    .child(i18n.text("remote_desktop", "share_empty").to_string()),
            );
        } else {
            for (idx, rule) in form.shared_folders.iter().enumerate() {
                let remove_cb = callbacks.on_remove_share.clone();
                let ro_text = if rule.read_only { "RO" } else { "RW" };
                shares_list = shares_list.child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .px(rems(0.5))
                        .py(rems(0.25))
                        .rounded(px(RADIUS_SM))
                        .bg(palette.surface_elevated)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.ink_primary)
                                .child(format!("{} -> {} ({ro_text})", rule.name, rule.local_path)),
                        )
                        .child(
                            Button::new(ElementId::Name(format!("rd-share-rm-{idx}").into()))
                                .ghost()
                                .label(i18n.text("remote_desktop", "remove_share"))
                                .on_click(move |_e, w, cx| remove_cb(idx, w, cx)),
                        ),
                );
            }
        }
        form_body = form_body.child(
            v_flex()
                .gap(rems(0.5))
                .p(rems(0.6))
                .rounded(px(RADIUS_SM + 2.0))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(palette.ink_primary)
                        .child(i18n.text("remote_desktop", "shared_folders").to_string()),
                )
                .child(shares_list)
                .child(
                    h_flex()
                        .gap(rems(0.5))
                        .child(div().w(px(140.0)).child(Input::new(&form.share_name)))
                        .child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .child(Input::new(&form.share_path)),
                        )
                        .child(
                            Button::new("rd-share-ro")
                                .label(i18n.text("remote_desktop", "share_read_only"))
                                .when(form.share_read_only, ButtonVariants::primary)
                                .when(!form.share_read_only, ButtonVariants::ghost)
                                .on_click(move |_e, w, cx| toggle_ro(w, cx)),
                        )
                        .child(
                            Button::new("rd-share-add")
                                .label(i18n.text("remote_desktop", "add_share"))
                                .on_click(move |_e, w, cx| add_share(w, cx)),
                        ),
                ),
        );
    }

    if keyring_unavailable || form.session_only_password {
        form_body = form_body.child(
            h_flex()
                .gap(rems(0.5))
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .text_color(UiPalette::of(cx).warning)
                        .child(i18n.text("app", "keyring_unavailable_notice").to_string()),
                )
                .child(
                    Button::new("rd-session-only")
                        .label(i18n.text("remote_desktop", "session_only_password"))
                        .when(form.session_only_password, ButtonVariants::primary)
                        .when(!form.session_only_password, ButtonVariants::ghost)
                        .on_click(move |_e, w, cx| toggle_sess(w, cx)),
                ),
        );
    }

    let modal_cancel = cancel_cb.clone();
    let save_connect_cb = callbacks.on_save_and_connect.clone();
    let footer = h_flex()
        .gap(px(SPACE_SM))
        .items_center()
        .justify_end()
        .child(
            Button::new("rd-cancel-edit")
                .ghost()
                .label(i18n.text("common", "cancel"))
                .on_click(move |_e, w, cx| cancel_cb(w, cx)),
        )
        .child(
            Button::new("rd-save-profile")
                .label(i18n.text("common", "save"))
                .on_click(move |_e, w, cx| save_cb(w, cx)),
        )
        .child(
            Button::new("rd-save-connect-profile")
                .primary()
                .label(i18n.text("common", "save_and_connect"))
                .on_click(move |_e, w, cx| save_connect_cb(w, cx)),
        )
        .into_any_element();

    render_modal_overlay(
        "rd-editor-modal",
        modal_title,
        640.0,
        form_body.into_any_element(),
        Some(footer),
        palette,
        modal_cancel,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_share_warning_detector_identifies_root_paths() {
        let rules = vec![
            SharedFolderRule {
                name: "safe".into(),
                local_path: "/home/alice/projects".into(),
                read_only: true,
            },
            SharedFolderRule {
                name: "unix-root".into(),
                local_path: "/".into(),
                read_only: true,
            },
            SharedFolderRule {
                name: "win-drive".into(),
                local_path: r"C:\".into(),
                read_only: false,
            },
            SharedFolderRule {
                name: "unc-share".into(),
                local_path: r"\\files\public".into(),
                read_only: true,
            },
        ];
        assert_eq!(
            collect_root_share_paths(&rules),
            vec!["/", r"C:\", r"\\files\public"]
        );
        assert_eq!(default_port_for_protocol(RemoteDesktopProtocol::Vnc), 5900);
        assert_eq!(default_port_for_protocol(RemoteDesktopProtocol::Rdp), 3389);
    }

    #[test]
    fn edit_guards_rotate_secret_refs_and_clear_tls_and_shares_on_target_change() {
        let orig_secret = SecretKeyRef::generate(SecretKind::RemoteDesktopPassword);
        let baseline = RemoteDesktopProfile {
            id: RemoteDesktopId::generate(),
            server_id: None,
            name: "Prod Win".into(),
            protocol: RemoteDesktopProtocol::Rdp,
            host: "win1.internal".into(),
            port: 3389,
            username: Some("alice".into()),
            domain: Some("CORP".into()),
            secret_ref: Some(orig_secret.clone()),
            transport: RemoteDesktopTransport::DirectTcp,
            options: RemoteDesktopOptions {
                enable_clipboard: true,
                enable_audio: true,
                enable_dynamic_resize: true,
                shared_folders: vec![SharedFolderRule {
                    name: "docs".into(),
                    local_path: "/home/alice/docs".into(),
                    read_only: true,
                }],
            },
            tls_fingerprint_sha256: Some("aa:bb:cc".into()),
            created_at_ms: 100,
            updated_at_ms: 100,
        };

        // Rename + password rotation on same peer keeps TLS fingerprint & shared folders,
        // allocates fresh SecretKeyRef, and records old ref as superseded.
        let rename_only = build_profile_from_draft(
            Some(&baseline),
            RemoteDesktopFormDraft {
                editing_id: Some(baseline.id),
                name: "Prod Win Renamed".into(),
                protocol: RemoteDesktopProtocol::Rdp,
                host: "win1.internal".into(),
                port_raw: "3389".into(),
                username: Some("alice".into()),
                domain: Some("CORP".into()),
                entered_password: Some("rotated-pw".into()),
                use_ssh_tunnel: false,
                selected_server_id: None,
                enable_clipboard: true,
                enable_audio: false,
                enable_dynamic_resize: true,
                shared_folders: baseline.options.shared_folders.clone(),
                preserved_tls_fingerprint: baseline.tls_fingerprint_sha256.clone(),
                preserved_secret_ref: baseline.secret_ref.clone(),
                preserved_created_at_ms: baseline.created_at_ms,
            },
            200,
            &I18n::default(),
        )
        .expect("valid rename");
        assert_eq!(
            rename_only.profile.tls_fingerprint_sha256.as_deref(),
            Some("aa:bb:cc")
        );
        assert_eq!(
            rename_only.profile.options.shared_folders,
            baseline.options.shared_folders
        );
        assert_ne!(rename_only.profile.secret_ref.as_ref(), Some(&orig_secret));
        assert_eq!(rename_only.superseded_secret_ref, Some(orig_secret));

        // Changing host clears BOTH pinned TLS fingerprint and prior shared folders.
        let changed_host = build_profile_from_draft(
            Some(&baseline),
            RemoteDesktopFormDraft {
                editing_id: Some(baseline.id),
                name: "Prod Win".into(),
                protocol: RemoteDesktopProtocol::Rdp,
                host: "win2.internal".into(),
                port_raw: "3389".into(),
                username: Some("alice".into()),
                domain: Some("CORP".into()),
                entered_password: None,
                use_ssh_tunnel: false,
                selected_server_id: None,
                enable_clipboard: true,
                enable_audio: true,
                enable_dynamic_resize: true,
                shared_folders: baseline.options.shared_folders.clone(),
                preserved_tls_fingerprint: baseline.tls_fingerprint_sha256.clone(),
                preserved_secret_ref: baseline.secret_ref.clone(),
                preserved_created_at_ms: baseline.created_at_ms,
            },
            200,
            &I18n::default(),
        )
        .expect("valid host edit");
        assert_eq!(changed_host.profile.tls_fingerprint_sha256, None);
        assert!(changed_host.profile.options.shared_folders.is_empty());

        // An explicit certificate reset on the same endpoint revokes folder sharing.
        let cleared = build_profile_from_draft(
            Some(&baseline),
            RemoteDesktopFormDraft {
                editing_id: Some(baseline.id),
                name: baseline.name.clone(),
                protocol: baseline.protocol,
                host: baseline.host.clone(),
                port_raw: baseline.port.to_string(),
                username: baseline.username.clone(),
                domain: baseline.domain.clone(),
                entered_password: None,
                use_ssh_tunnel: false,
                selected_server_id: None,
                enable_clipboard: true,
                enable_audio: true,
                enable_dynamic_resize: true,
                shared_folders: baseline.options.shared_folders.clone(),
                preserved_tls_fingerprint: None,
                preserved_secret_ref: baseline.secret_ref.clone(),
                preserved_created_at_ms: baseline.created_at_ms,
            },
            200,
            &I18n::default(),
        )
        .unwrap();
        assert!(cleared.profile.tls_fingerprint_sha256.is_none());
        assert!(cleared.profile.options.shared_folders.is_empty());

        // Changing username keeps TLS fingerprint (same endpoint) but clears shared folders.
        let changed_user = build_profile_from_draft(
            Some(&baseline),
            RemoteDesktopFormDraft {
                editing_id: Some(baseline.id),
                name: "Prod Win".into(),
                protocol: RemoteDesktopProtocol::Rdp,
                host: "win1.internal".into(),
                port_raw: "3389".into(),
                username: Some("bob".into()),
                domain: Some("CORP".into()),
                entered_password: None,
                use_ssh_tunnel: false,
                selected_server_id: None,
                enable_clipboard: true,
                enable_audio: true,
                enable_dynamic_resize: true,
                shared_folders: baseline.options.shared_folders.clone(),
                preserved_tls_fingerprint: baseline.tls_fingerprint_sha256.clone(),
                preserved_secret_ref: baseline.secret_ref.clone(),
                preserved_created_at_ms: baseline.created_at_ms,
            },
            200,
            &I18n::default(),
        )
        .expect("valid user edit");
        assert_eq!(
            changed_user.profile.tls_fingerprint_sha256.as_deref(),
            Some("aa:bb:cc")
        );
        assert!(changed_user.profile.options.shared_folders.is_empty());
    }
}
