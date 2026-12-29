//! Home screen with Quick Connect bar and recent server cards.

pub mod quick_connect;

use domain::model::{LocalShellProfile, ServerId, ServerProfile, TransportKind};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{App, Entity, IntoElement, ParentElement, Styled, div, px, relative, rems};

use crate::app::i18n::I18n;
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::{UiPalette, accent_color};

/// Selected Quick Connect transport mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickTransportMode {
    DirectTcp,
    ProxyJump,
    CloudflareAccessWs,
}

/// Form input entities owned by the Home Quick Connect view.
pub struct QuickConnectForm {
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub username: Entity<InputState>,
    pub password: Entity<InputState>,
    pub cf_hostname: Entity<InputState>,
    pub mode: QuickTransportMode,
    pub selected_jump_server: Option<ServerId>,
}

/// Render the Home view containing Quick Connect and saved recent servers.
#[allow(clippy::too_many_arguments)]
pub fn render_home_view(
    form: &QuickConnectForm,
    servers: &[ServerProfile],
    i18n: &I18n,
    is_dark: bool,
    on_select_mode: ValueCallback<QuickTransportMode>,
    on_select_jump: ValueCallback<Option<ServerId>>,
    on_quick_connect: ActionCallback,
    on_connect_server: ValueCallback<ServerId>,
    local_shells: &[LocalShellProfile],
    has_local_tab: bool,
    on_open_local: ValueCallback<usize>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let palette = UiPalette::resolve(is_dark);
    let accent = accent_color(is_dark);

    let mode_buttons = [
        (
            QuickTransportMode::DirectTcp,
            "qc-mode-direct",
            i18n.text("home", "transport_direct"),
        ),
        (
            QuickTransportMode::ProxyJump,
            "qc-mode-jump",
            i18n.text("home", "transport_proxy_jump"),
        ),
        (
            QuickTransportMode::CloudflareAccessWs,
            "qc-mode-cf",
            i18n.text("home", "transport_cloudflare"),
        ),
    ];

    let mut mode_row = h_flex().gap(rems(0.5));
    for (mode, id, label) in mode_buttons {
        let cb = on_select_mode.clone();
        let active = form.mode == mode;
        let btn = Button::new(id).label(label);
        let btn = if active { btn.primary() } else { btn.ghost() };
        mode_row = mode_row.child(btn.on_click(move |_event, window, cx| cb(mode, window, cx)));
    }

    let quick_connect_cb = on_quick_connect;
    let mut quick_card = v_flex()
        .w_full()
        .p(rems(1.25))
        .gap(rems(1.0))
        .rounded(px(10.0))
        .bg(theme.muted)
        .border(px(1.0))
        .border_color(theme.border)
        .child(
            v_flex()
                .gap(rems(0.25))
                .child(
                    div()
                        .text_xl()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(theme.foreground)
                        .child(i18n.text("home", "title").to_string()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(i18n.text("home", "subtitle").to_string()),
                ),
        )
        .child(mode_row)
        .child(
            h_flex()
                .gap(rems(0.5))
                .items_center()
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.host)),
                )
                .child(div().w(px(96.0)).child(Input::new(&form.port)))
                .child(div().w(px(160.0)).child(Input::new(&form.username)))
                .child(
                    div()
                        .w(px(180.0))
                        .child(Input::new(&form.password).mask_toggle()),
                )
                .child(
                    Button::new("qc-connect-btn")
                        .primary()
                        .label(i18n.text("common", "connect"))
                        .on_click(move |_event, window, cx| quick_connect_cb(window, cx)),
                ),
        );

    if form.mode == QuickTransportMode::ProxyJump {
        let mut bastion_row = h_flex().gap(rems(0.5)).items_center().flex_wrap().child(
            div()
                .w(px(200.0))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(i18n.text("servers", "jump_server").to_string()),
        );
        for server in servers {
            let sid = server.id;
            let cb = on_select_jump.clone();
            let active = form.selected_jump_server == Some(sid);
            let btn = Button::new(gpui_kit::ElementId::Name(format!("qc-jump-{sid}").into()))
                .label(server.name.clone());
            let btn = if active { btn.primary() } else { btn.ghost() };
            bastion_row = bastion_row
                .child(btn.on_click(move |_event, window, cx| cb(Some(sid), window, cx)));
        }
        quick_card = quick_card.child(bastion_row);
    }

    if form.mode == QuickTransportMode::CloudflareAccessWs {
        quick_card = quick_card.child(
            h_flex()
                .gap(rems(0.5))
                .items_center()
                .child(
                    div()
                        .w(px(200.0))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(i18n.text("servers", "cf_hostname").to_string()),
                )
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.cf_hostname)),
                ),
        );
    }

    let mut recent_list = v_flex().gap(rems(0.5)).w_full();
    if servers.is_empty() {
        recent_list = recent_list.child(
            div()
                .p(rems(1.0))
                .rounded(px(8.0))
                .border(px(1.0))
                .border_color(theme.border)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(i18n.text("home", "no_servers").to_string()),
        );
    } else {
        for server in servers.iter().take(12) {
            let server_id = server.id;
            let connect_cb = on_connect_server.clone();
            let transport_badge = match &server.transport {
                TransportKind::DirectTcp => i18n.text("home", "transport_direct"),
                TransportKind::ProxyJump { .. } => i18n.text("home", "transport_proxy_jump"),
                TransportKind::CloudflareAccessWs { .. } => {
                    i18n.text("home", "transport_cloudflare")
                }
            };
            recent_list = recent_list.child(
                h_flex()
                    .w_full()
                    .p(rems(0.75))
                    .items_center()
                    .justify_between()
                    .rounded(px(8.0))
                    .bg(theme.background)
                    .border(px(1.0))
                    .border_color(theme.border)
                    .child(
                        v_flex()
                            .gap(rems(0.25))
                            .child(
                                h_flex()
                                    .gap(rems(0.5))
                                    .items_center()
                                    .child(div().w(px(8.0)).h(px(8.0)).rounded(px(4.0)).bg(accent))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child(server.name.clone()),
                                    ),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!("{}:{} · {}", server.host, server.port, transport_badge),
                            )),
                    )
                    .child(
                        Button::new(gpui_kit::ElementId::Name(
                            format!("home-connect-{server_id}").into(),
                        ))
                        .primary()
                        .label(i18n.text("common", "connect"))
                        .on_click(move |_event, window, cx| connect_cb(server_id, window, cx)),
                    ),
            );
        }
    }

    let mut local_card = h_flex()
        .w_full()
        .flex_wrap()
        .p(rems(1.0))
        .gap(rems(0.75))
        .items_center()
        .rounded(px(10.0))
        .bg(theme.muted)
        .border(px(1.0))
        .border_color(theme.border)
        .child(
            div()
                .w(px(10.0))
                .h(px(10.0))
                .rounded(px(5.0))
                .bg(if has_local_tab {
                    palette.success
                } else {
                    theme.muted_foreground
                }),
        )
        .child(
            div()
                .text_base()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(i18n.text("local", "title").to_string()),
        );
    for (index, profile) in local_shells.iter().enumerate() {
        let cb = on_open_local.clone();
        local_card = local_card.child(
            Button::new(gpui_kit::ElementId::Name(
                format!("home-local-shell-{index}").into(),
            ))
            .ghost()
            .label(profile.display_name.clone())
            .on_click(move |_event, window, cx| cb(index, window, cx)),
        );
    }

    v_flex()
        .size_full()
        .p(rems(1.5))
        .gap(rems(1.5))
        .child(quick_card)
        .child(local_card)
        .child(
            v_flex()
                .gap(rems(0.75))
                .w_full()
                .child(
                    div()
                        .text_base()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(i18n.text("home", "recent_servers").to_string()),
                )
                .child(recent_list),
        )
        .overflow_y_scrollbar()
}
