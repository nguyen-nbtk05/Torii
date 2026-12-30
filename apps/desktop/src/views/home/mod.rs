//! Home screen matching `DESIGN.md`:
//!
//! - **Empty state** (no saved servers): vertically centered white rounded Torii logo card on soft
//!   pastel backdrop (`empty_backdrop`) with subtle ambient dots, borderless Quick Connect pill,
//!   `"Did you mean ...?"` autocomplete suggestion chip, single `Open Local Terminal` pill, and
//!   subtle version footer.
//! - **Populated state**: cool-mist canvas with floating `+ New Server` top pill, borderless Quick
//!   Connect pill, `Servers N` + `Show All` header, shadow-lifted `#F3F3F5` `r=16px` `ServerCard`
//!   grid (`h=144px`), and final dashed `+ New Server` ghost card.

pub mod quick_connect;

use std::collections::{HashMap, HashSet, VecDeque};

use domain::model::{
    Folder, Identity, LocalShellProfile, MonitorSample, ServerId, ServerProfile, TransportKind,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, App, Bounds, BoxShadow, Corners, ElementId, Entity,
    InteractiveElement, IntoElement, ParentElement, SpringAnimation, StatefulInteractiveElement,
    Styled, canvas, div, fill, point, px, relative, size,
};

use self::quick_connect::{compute_grid_columns, parse_quick_connect_input, suggest_quick_connect};
use crate::app::i18n::I18n;
use crate::app::workspace::PaneTool;
use crate::components::privacy::{PrivacyRedactionLevel, render_redactable_text};
use crate::components::ui::{primary_pill_button, torii_svg_mark, ui_icon};
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::motion::{
    HOME_BACKDROP_LOOP_SECS, evaluate_star_frame, home_backdrop_animation, home_backdrop_stars,
    page_arrival_animation, spring_meter,
};
use crate::theme::{
    CONTROL_HEIGHT_PX, FONT_AXIS_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_HELP_PX, FONT_LABEL_PX,
    FONT_TITLE_PX, PAGE_PADDING_X_PX, RADIUS_CARD, RADIUS_LG, RADIUS_MD, RADIUS_PILL, RADIUS_SM,
    SERVER_CARD_GAP_PX, SERVER_CARD_HEIGHT_PX, SERVER_CARD_MIN_WIDTH_PX, SPACE_MD, SPACE_SM,
    SPACE_XL, SPACE_XS, SPACE_XXL, TOP_BAR_HEIGHT_PX, UiPalette,
};

/// Selected Quick Connect transport mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickTransportMode {
    DirectTcp,
    ProxyJump,
    CloudflareAccessWs,
}

/// Form input entities owned by the Home Quick Connect view.
pub struct QuickConnectForm {
    pub command: Entity<InputState>,
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub username: Entity<InputState>,
    pub password: Entity<InputState>,
    pub cf_hostname: Entity<InputState>,
    pub mode: QuickTransportMode,
    pub selected_jump_server: Option<ServerId>,
    pub options_expanded: bool,
}

/// Props passed to [`render_home_view`].
pub struct HomeViewProps<'a> {
    pub form: &'a QuickConnectForm,
    pub servers: &'a [ServerProfile],
    pub folders: &'a [Folder],
    pub identities: &'a [Identity],
    pub connected_servers: &'a HashSet<ServerId>,
    pub latest_samples: &'a HashMap<ServerId, MonitorSample>,
    pub recent_commands: &'a VecDeque<String>,
    pub local_shells: &'a [LocalShellProfile],
    pub has_local_tab: bool,
    pub keyring_unavailable: bool,
    pub redaction: PrivacyRedactionLevel,
    pub container_width_px: f32,
    pub i18n: &'a I18n,
    pub on_select_mode: ValueCallback<QuickTransportMode>,
    pub on_select_jump: ValueCallback<Option<ServerId>>,
    pub on_toggle_options: ActionCallback,
    pub on_quick_connect: ActionCallback,
    pub on_apply_suggestion: ValueCallback<String>,
    pub on_run_recent_command: ValueCallback<String>,
    pub on_connect_server_tool: ValueCallback<(ServerId, PaneTool)>,
    pub on_edit_server: ValueCallback<ServerId>,
    pub on_new_server: ActionCallback,
    pub on_show_all_servers: ActionCallback,
    pub on_open_local: ValueCallback<usize>,
}

/// Shared shadow-lifted `ServerCard` (`minWidth 260px`, `h=144px`, `r=16px`) reused across
/// Home and Servers `Cards` mode.
#[allow(clippy::too_many_arguments)]
pub fn render_server_card(
    id_prefix: &str,
    server: &ServerProfile,
    folder_name: Option<&str>,
    identity_label: &str,
    missing_identity: bool,
    connected: bool,
    sample: Option<&MonitorSample>,
    redaction: PrivacyRedactionLevel,
    i18n: &I18n,
    on_connect_tool: ValueCallback<(ServerId, PaneTool)>,
    on_edit_server: ValueCallback<ServerId>,
    cx: &App,
) -> AnyElement {
    let palette = UiPalette::of(cx);
    let sid = server.id;
    let endpoint = match &server.username {
        Some(user) if !user.is_empty() => format!("{user}@{}:{}", server.host, server.port),
        _ => format!("{}:{}", server.host, server.port),
    };

    let open_term = on_connect_tool.clone();
    let open_sftp = on_connect_tool.clone();
    let open_mon = on_connect_tool;
    let edit_cb = on_edit_server;

    let transport_text = match &server.transport {
        TransportKind::DirectTcp => i18n.text("home", "transport_direct"),
        TransportKind::ProxyJump { .. } => i18n.text("home", "transport_proxy_jump"),
        TransportKind::CloudflareAccessWs { .. } => i18n.text("home", "transport_cloudflare"),
    };

    let meta_row_one: AnyElement = if let Some(sample) = sample {
        let cpu_pct = f64::from(sample.cpu.total_percent).clamp(0.0, 100.0);
        let mem_pct = if sample.memory.total_kib > 0 {
            ((sample.memory.used_kib as f64 / sample.memory.total_kib as f64) * 100.0)
                .clamp(0.0, 100.0)
        } else {
            0.0
        };
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(SPACE_SM))
            .child(mini_usage_bar(
                format!("{id_prefix}-mini-cpu-{sid}"),
                "CPU",
                cpu_pct,
                palette,
            ))
            .child(mini_usage_bar(
                format!("{id_prefix}-mini-mem-{sid}"),
                "MEM",
                mem_pct,
                palette,
            ))
            .into_any_element()
    } else {
        let (left_label, right_value) = if let Some(folder) = folder_name {
            (i18n.text("snippets", "folder"), folder)
        } else {
            (i18n.text("servers", "col_transport"), transport_text)
        };
        card_meta_row(left_label, right_value, palette.ink_secondary, palette)
    };

    let meta_row_two = card_meta_row(
        i18n.text("servers", "col_identity"),
        if missing_identity {
            i18n.text("home", "missing_identity_warning")
        } else {
            identity_label
        },
        if missing_identity {
            palette.warning
        } else {
            palette.ink_secondary
        },
        palette,
    );

    v_flex()
        .id(ElementId::Name(format!("{id_prefix}-card-{sid}").into()))
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0))
        .min_w(px(SERVER_CARD_MIN_WIDTH_PX))
        .h(px(SERVER_CARD_HEIGHT_PX))
        .p(px(14.0))
        .justify_between()
        .rounded(px(RADIUS_CARD))
        .bg(palette.surface)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.card_shadow())
        .hover(move |s| {
            s.border_color(palette.accent.opacity(0.42))
                .shadow(palette.card_hover_shadow())
        })
        .child(
            // Header: Server name + connected dot + `···` edit menu + monospace address.
            v_flex()
                .gap(px(2.0))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_XS))
                        .child(
                            h_flex()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .gap(px(6.0))
                                .items_center()
                                .overflow_hidden()
                                .when(connected, |row| {
                                    row.child(
                                        div()
                                            .w(px(7.0))
                                            .h(px(7.0))
                                            .flex_none()
                                            .rounded(px(RADIUS_PILL))
                                            .bg(palette.success),
                                    )
                                })
                                .child(render_redactable_text(
                                    &server.name,
                                    redaction.hides_names(),
                                    FONT_TITLE_PX + 1.5,
                                    palette.ink_primary,
                                    true,
                                    palette,
                                )),
                        )
                        .child(
                            div()
                                .id(ElementId::Name(format!("{id_prefix}-more-{sid}").into()))
                                .w(px(24.0))
                                .h(px(24.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(RADIUS_PILL))
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.row_hover))
                                .on_click(move |_ev, window, cx| edit_cb(sid, window, cx))
                                .child(ui_icon(IconName::Ellipsis, 14.0, palette.ink_tertiary)),
                        ),
                )
                .child(div().font_family("JetBrains Mono").overflow_hidden().child(
                    render_redactable_text(
                        &endpoint,
                        redaction.hides_addresses(),
                        FONT_CODE_PX - 0.5,
                        palette.ink_secondary,
                        false,
                        palette,
                    ),
                )),
        )
        .child(
            // Metadata block: 2 calm rows.
            v_flex()
                .w_full()
                .gap(px(4.0))
                .child(meta_row_one)
                .child(meta_row_two),
        )
        .child(
            // Action pill row: Indigo `Connect` + soft `Files` + soft `Monitor`.
            h_flex()
                .w_full()
                .gap(px(6.0))
                .items_center()
                .child(
                    h_flex()
                        .id(ElementId::Name(format!("{id_prefix}-term-{sid}").into()))
                        .h(px(28.0))
                        .px(px(12.0))
                        .gap(px(5.0))
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_PILL))
                        .bg(palette.accent)
                        .cursor_pointer()
                        .hover(move |s| s.bg(palette.accent_hover))
                        .on_click(move |_ev, window, cx| {
                            open_term((sid, PaneTool::Terminal), window, cx);
                        })
                        .child(ui_icon(IconName::SquareTerminal, 13.0, palette.on_accent))
                        .child(
                            div()
                                .text_size(px(FONT_HELP_PX + 0.5))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(palette.on_accent)
                                .child(i18n.text("common", "connect").to_string()),
                        ),
                )
                .child(card_secondary_pill(
                    format!("{id_prefix}-sftp-{sid}"),
                    IconName::Folder,
                    i18n.text("servers", "files"),
                    palette,
                    move |window, cx| open_sftp((sid, PaneTool::Sftp), window, cx),
                ))
                .child(card_secondary_pill(
                    format!("{id_prefix}-mon-{sid}"),
                    IconName::Gauge,
                    i18n.text("servers", "monitor"),
                    palette,
                    move |window, cx| open_mon((sid, PaneTool::Monitor), window, cx),
                )),
        )
        .into_any_element()
}

fn card_meta_row(
    label: &str,
    value: &str,
    value_color: gpui_kit::Hsla,
    palette: UiPalette,
) -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(SPACE_SM))
        .child(
            div()
                .text_size(px(FONT_AXIS_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_tertiary)
                .child(label.to_uppercase()),
        )
        .child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(value_color)
                .overflow_hidden()
                .whitespace_nowrap()
                .child(value.to_string()),
        )
        .into_any_element()
}

fn card_secondary_pill(
    id: String,
    icon: IconName,
    label: &str,
    palette: UiPalette,
    on_click: impl Fn(&mut gpui_kit::Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .id(ElementId::Name(id.into()))
        .h(px(28.0))
        .px(px(10.0))
        .gap(px(5.0))
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_PILL))
        .bg(palette.control_fill)
        .cursor_pointer()
        .hover(move |s| s.bg(palette.sub_selected))
        .on_click(move |_ev, window, cx| on_click(window, cx))
        .child(ui_icon(icon, 13.0, palette.ink_secondary))
        .child(
            div()
                .text_size(px(FONT_HELP_PX + 0.5))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_primary)
                .child(label.to_string()),
        )
}

fn mini_usage_bar(id: String, label: &str, pct: f64, palette: UiPalette) -> impl IntoElement {
    let fill_color = palette.threshold_color(pct);
    let fill_ratio = (pct / 100.0).clamp(0.0, 1.0) as f32;
    v_flex()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0))
        .gap(px(2.0))
        .child(
            h_flex()
                .justify_between()
                .child(
                    div()
                        .text_size(px(FONT_AXIS_PX))
                        .text_color(palette.ink_tertiary)
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(FONT_AXIS_PX))
                        .text_color(palette.ink_secondary)
                        .child(format!("{pct:.0}%")),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(4.0))
                .rounded(px(RADIUS_PILL))
                .bg(palette.control_fill)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .rounded(px(RADIUS_PILL))
                        .bg(fill_color)
                        .with_spring(
                            ElementId::Name(id.into()),
                            SpringAnimation::new(spring_meter())
                                .to(fill_ratio)
                                .with_epsilon(0.002),
                            |el, value| el.w(relative(value.clamp(0.0, 1.0))),
                        ),
                ),
        )
}

/// Dashed `+ New Server` ghost card matching the Fork Home grid trailing tile.
fn render_new_server_ghost_card(
    i18n: &I18n,
    palette: UiPalette,
    on_new_server: ActionCallback,
) -> AnyElement {
    v_flex()
        .id("home-new-server-ghost-card")
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0))
        .min_w(px(SERVER_CARD_MIN_WIDTH_PX))
        .h(px(SERVER_CARD_HEIGHT_PX))
        .gap(px(6.0))
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_CARD))
        .border(px(1.5))
        .border_dashed()
        .border_color(palette.dashed_border)
        .cursor_pointer()
        .hover(move |s| {
            s.border_color(palette.accent)
                .bg(palette.accent_fill.opacity(0.45))
        })
        .on_click(move |_ev, window, cx| on_new_server(window, cx))
        .child(ui_icon(IconName::Plus, 20.0, palette.ink_secondary))
        .child(
            div()
                .text_size(px(FONT_BODY_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(i18n.text("home", "new_server").to_string()),
        )
        .into_any_element()
}

/// Render the redesigned Home view (centered Empty State vs populated 3-column `ServerCard` grid).
pub fn render_home_view(props: HomeViewProps<'_>, cx: &App) -> impl IntoElement + use<> {
    let HomeViewProps {
        form,
        servers,
        folders,
        identities,
        connected_servers,
        latest_samples,
        recent_commands,
        local_shells,
        has_local_tab,
        keyring_unavailable,
        redaction,
        container_width_px,
        i18n,
        on_select_mode,
        on_select_jump,
        on_toggle_options,
        on_quick_connect,
        on_apply_suggestion,
        on_run_recent_command,
        on_connect_server_tool,
        on_edit_server,
        on_new_server,
        on_show_all_servers,
        on_open_local,
    } = props;

    let palette = UiPalette::of(cx);
    let cmd_value = form.command.read(cx).value().to_string();
    let parsed = parse_quick_connect_input(&cmd_value);
    let has_text = !cmd_value.trim().is_empty();
    let suggestion = suggest_quick_connect(&cmd_value, recent_commands, servers);
    let is_empty = servers.is_empty();

    // Top floating bar: right-aligned primary Indigo `+ New Server` pill flush with page margin.
    let top_bar = h_flex()
        .w_full()
        .h(px(TOP_BAR_HEIGHT_PX))
        .px(px(PAGE_PADDING_X_PX))
        .items_center()
        .justify_end()
        .flex_none()
        .child(primary_pill_button(
            "home-top-new-server",
            IconName::Plus,
            i18n.text("home", "new_server").to_string(),
            palette,
            on_new_server.clone(),
        ));

    // Borderless floating Quick Connect Hero Pill (`max_w=556px`, `h=54px`, `r=9999px`).
    let connect_cb = on_quick_connect;
    let pill_bg = if is_empty {
        palette.surface_elevated
    } else {
        palette.surface
    };
    let hero_capsule = h_flex()
        .w_full()
        .max_w(px(556.0))
        .h(px(54.0))
        .pl(px(18.0))
        .pr(px(10.0))
        .gap(px(10.0))
        .items_center()
        .rounded(px(RADIUS_PILL))
        .bg(pill_bg)
        .border(px(if parsed.is_some() { 1.5 } else { 1.0 }))
        .border_color(if parsed.is_some() {
            palette.accent
        } else {
            palette.hairline
        })
        .shadow(palette.hero_shadow())
        .child(ui_icon(
            IconName::SquareTerminal,
            18.0,
            palette.ink_secondary,
        ))
        .child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .font_family("JetBrains Mono")
                .child(Input::new(&form.command).appearance(false)),
        )
        .child(
            div()
                .id("qc-hero-connect-btn")
                .w(px(34.0))
                .h(px(34.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_PILL))
                .bg(if parsed.is_some() {
                    palette.accent
                } else {
                    palette.accent_muted
                })
                .cursor_pointer()
                .hover(move |s| s.bg(palette.accent_hover))
                .on_click(move |_ev, window, cx| connect_cb(window, cx))
                .child(ui_icon(IconName::ArrowRight, 16.0, palette.on_accent)),
        );

    // Fixed-height feedback slot below Quick Connect: parsed pills + `"Did you mean ...?"` chip.
    let mut feedback_slot = h_flex()
        .min_h(px(CONTROL_HEIGHT_PX))
        .gap(px(SPACE_SM))
        .items_center()
        .justify_center()
        .flex_wrap();

    if let Some(parsed) = &parsed {
        if let Some(user) = &parsed.username {
            feedback_slot = feedback_slot.child(token_pill(
                i18n.text("home", "pill_user"),
                user,
                palette.accent,
                palette,
            ));
        }
        feedback_slot = feedback_slot
            .child(token_pill(
                i18n.text("home", "pill_host"),
                &parsed.host,
                palette.series_secondary,
                palette,
            ))
            .child(token_pill(
                i18n.text("home", "pill_port"),
                &parsed.port.to_string(),
                palette.ink_secondary,
                palette,
            ));
    }

    if let Some(suggested) = &suggestion {
        let apply_cb = on_apply_suggestion;
        let suggested_val = suggested.clone();
        let prompt_text = i18n.format("home", "did_you_mean", &[("command", suggested)]);
        feedback_slot = feedback_slot.child(
            h_flex()
                .id("qc-did-you-mean-chip")
                .h(px(26.0))
                .px(px(10.0))
                .gap(px(6.0))
                .items_center()
                .rounded(px(RADIUS_MD))
                .bg(palette.pill)
                .border(px(1.0))
                .border_color(palette.hairline)
                .shadow(palette.pill_shadow())
                .cursor_pointer()
                .hover(move |s| s.bg(palette.surface_elevated))
                .on_click(move |_ev, window, cx| apply_cb(suggested_val.clone(), window, cx))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_primary)
                        .child(prompt_text),
                )
                .with_animation(
                    "qc-did-you-mean-reveal",
                    page_arrival_animation(),
                    |el, delta| el.opacity(delta),
                ),
        );
    } else if has_text && parsed.is_none() {
        feedback_slot = feedback_slot.child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.warning)
                .child(i18n.text("home", "invalid_command").to_string()),
        );
    } else if !has_text {
        if is_empty && !local_shells.is_empty() {
            let open_local_cb = on_open_local;
            feedback_slot = feedback_slot.child(
                h_flex()
                    .id("home-open-local-terminal")
                    .h(px(30.0))
                    .px(px(12.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_MD))
                    .bg(palette.pill)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .shadow(palette.pill_shadow())
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.surface_elevated))
                    .on_click(move |_ev, window, cx| open_local_cb(0, window, cx))
                    .when(has_local_tab, |row| {
                        row.child(
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded(px(RADIUS_PILL))
                                .bg(palette.success),
                        )
                    })
                    .child(ui_icon(IconName::Terminal, 13.0, palette.ink_primary))
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX + 0.5))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_primary)
                            .child(i18n.text("home", "open_local_terminal").to_string()),
                    )
                    .child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(palette.control_fill)
                            .text_size(px(FONT_AXIS_PX))
                            .text_color(palette.ink_secondary)
                            .child("Ctrl+N"),
                    ),
            );
        }
        feedback_slot = feedback_slot.child(
            h_flex()
                .id("qc-toggle-options")
                .h(px(26.0))
                .px(px(10.0))
                .gap(px(5.0))
                .items_center()
                .rounded(px(RADIUS_PILL))
                .cursor_pointer()
                .hover(move |s| s.bg(palette.row_hover))
                .on_click(move |_ev, window, cx| on_toggle_options(window, cx))
                .child(ui_icon(
                    IconName::SlidersHorizontal,
                    12.0,
                    palette.ink_tertiary,
                ))
                .child(
                    div()
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("home", "options_toggle").to_string()),
                ),
        );
    }

    // Expandable transport / password drawer shared by empty and populated states.
    let options_drawer: Option<AnyElement> = if form.options_expanded
        || form.mode != QuickTransportMode::DirectTcp
    {
        let mut mode_row = h_flex().gap(px(SPACE_SM)).items_center().flex_wrap();
        for (mode, id, label) in [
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
        ] {
            let cb = on_select_mode.clone();
            let active = form.mode == mode;
            let btn = Button::new(id)
                .label(label)
                .when(active, ButtonVariants::primary)
                .when(!active, ButtonVariants::ghost);
            mode_row = mode_row.child(btn.on_click(move |_ev, window, cx| cb(mode, window, cx)));
        }

        let mut drawer = v_flex()
            .w_full()
            .max_w(px(556.0))
            .p(px(SPACE_MD))
            .gap(px(SPACE_SM))
            .rounded(px(RADIUS_CARD))
            .bg(palette.surface)
            .border(px(1.0))
            .border_color(palette.hairline)
            .shadow(palette.card_shadow())
            .child(mode_row)
            .child(
                h_flex()
                    .gap(px(SPACE_SM))
                    .items_center()
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_basis(relative(0.0))
                            .child(Input::new(&form.host)),
                    )
                    .child(div().w(px(76.0)).child(Input::new(&form.port)))
                    .child(div().w(px(120.0)).child(Input::new(&form.username)))
                    .child(
                        div()
                            .w(px(140.0))
                            .child(Input::new(&form.password).mask_toggle()),
                    ),
            );

        if form.mode == QuickTransportMode::ProxyJump {
            let mut bastion_row = h_flex().gap(px(SPACE_SM)).items_center().flex_wrap().child(
                div()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .child(i18n.text("servers", "jump_server").to_string()),
            );
            for server in servers {
                let sid = server.id;
                let cb = on_select_jump.clone();
                let active = form.selected_jump_server == Some(sid);
                let btn = Button::new(ElementId::Name(format!("qc-jump-{sid}").into()))
                    .label(server.name.clone())
                    .when(active, ButtonVariants::primary)
                    .when(!active, ButtonVariants::ghost);
                bastion_row = bastion_row
                    .child(btn.on_click(move |_ev, window, cx| cb(Some(sid), window, cx)));
            }
            drawer = drawer.child(bastion_row);
        }

        if form.mode == QuickTransportMode::CloudflareAccessWs {
            drawer = drawer.child(
                h_flex()
                    .gap(px(SPACE_SM))
                    .items_center()
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(i18n.text("servers", "cf_hostname").to_string()),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_basis(relative(0.0))
                            .child(Input::new(&form.cf_hostname)),
                    ),
            );
        }
        Some(
            drawer
                .with_animation(
                    "qc-options-drawer-reveal",
                    page_arrival_animation(),
                    |el, delta| el.opacity(delta).mt(px((1.0 - delta) * 4.0)),
                )
                .into_any_element(),
        )
    } else {
        None
    };

    // Empty Home State (Rayon 3.1 calm centered canvas with 30 FPS drifting ambient starfield).
    if is_empty {
        let version_label = i18n.format(
            "home",
            "version_footer",
            &[("version", env!("CARGO_PKG_VERSION"))],
        );

        let empty_canvas = v_flex()
            .relative()
            .size_full()
            .bg(palette.empty_backdrop)
            .overflow_hidden()
            .child(render_home_drifting_backdrop(palette));

        let mut center_hero = v_flex()
            .flex_grow(1.0)
            .w_full()
            .px(px(SPACE_XXL))
            .items_center()
            .justify_center()
            .gap(px(14.0))
            .child(
                div()
                    .w(px(68.0))
                    .h(px(68.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_CARD))
                    .bg(palette.surface_elevated)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .shadow(palette.hero_shadow())
                    .child(torii_svg_mark(38.0, palette.accent)),
            )
            .child(
                div()
                    .text_size(px(FONT_TITLE_PX))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.ink_primary)
                    .child(i18n.text("home", "title").to_string()),
            )
            .child(hero_capsule)
            .child(feedback_slot);

        if let Some(drawer) = options_drawer {
            center_hero = center_hero.child(drawer);
        }

        if keyring_unavailable {
            center_hero = center_hero.child(
                div()
                    .max_w(px(520.0))
                    .px(px(SPACE_MD))
                    .py(px(SPACE_SM))
                    .rounded(px(RADIUS_LG))
                    .bg(palette.surface_elevated)
                    .border(px(1.0))
                    .border_color(palette.warning.opacity(0.45))
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .child(i18n.text("app", "keyring_unavailable_notice").to_string()),
            );
        }

        return empty_canvas
            .child(top_bar)
            .child(center_hero)
            .child(
                h_flex()
                    .w_full()
                    .h(px(34.0))
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_tertiary)
                            .child(version_label),
                    ),
            )
            .into_any_element();
    }

    // Populated Home State (Fork 2026 clean cool-mist canvas + 3-col ServerCard grid + dashed ghost card).
    let mut hero_stack = v_flex()
        .w_full()
        .items_center()
        .gap(px(SPACE_SM + 2.0))
        .pt(px(SPACE_XS))
        .child(hero_capsule)
        .child(feedback_slot);

    if let Some(drawer) = options_drawer {
        hero_stack = hero_stack.child(drawer);
    }

    if !recent_commands.is_empty() {
        let mut chips = h_flex()
            .w_full()
            .max_w(px(556.0))
            .gap(px(SPACE_XS))
            .flex_wrap()
            .items_center()
            .justify_center();
        for (idx, cmd) in recent_commands.iter().enumerate() {
            let cmd_owned = cmd.clone();
            let cb = on_run_recent_command.clone();
            chips = chips.child(
                h_flex()
                    .id(ElementId::Name(format!("qc-recent-chip-{idx}").into()))
                    .h(px(22.0))
                    .px(px(SPACE_SM))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.pill)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.surface_elevated))
                    .on_click(move |_ev, window, cx| cb(cmd_owned.clone(), window, cx))
                    .child(render_redactable_text(
                        cmd,
                        redaction.hides_addresses(),
                        FONT_HELP_PX,
                        palette.ink_secondary,
                        false,
                        palette,
                    )),
            );
        }
        hero_stack = hero_stack.child(chips);
    }

    let identity_map: HashMap<_, _> = identities.iter().map(|i| (i.id, i.name.as_str())).collect();
    let missing_id_servers: Vec<&ServerProfile> = servers
        .iter()
        .filter(|s| {
            s.identity_id
                .is_some_and(|id| !identity_map.contains_key(&id))
        })
        .collect();

    let mut scroll_body = v_flex()
        .w_full()
        .px(px(PAGE_PADDING_X_PX))
        .pt(px(SPACE_SM))
        .pb(px(SPACE_XXL))
        .gap(px(SPACE_XL))
        .child(hero_stack);

    if keyring_unavailable || !missing_id_servers.is_empty() {
        let mut attention = v_flex()
            .w_full()
            .p(px(SPACE_MD))
            .gap(px(SPACE_XS))
            .rounded(px(RADIUS_CARD))
            .bg(palette.surface)
            .border(px(1.0))
            .border_color(palette.warning.opacity(0.45))
            .shadow(palette.card_shadow())
            .child(
                div()
                    .text_size(px(FONT_LABEL_PX))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(palette.warning)
                    .child(i18n.text("home", "attention_title").to_uppercase()),
            );
        if keyring_unavailable {
            attention = attention.child(
                div()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .child(i18n.text("app", "keyring_unavailable_notice").to_string()),
            );
        }
        for srv in &missing_id_servers {
            attention = attention.child(
                div()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_primary)
                    .child(format!(
                        "{} · {}",
                        srv.name,
                        i18n.text("home", "missing_identity_warning")
                    )),
            );
        }
        scroll_body = scroll_body.child(attention);
    }

    // Section header: `Servers  N` left + `Show All` right.
    let folder_map: HashMap<_, _> = folders.iter().map(|f| (f.id, f.name.as_str())).collect();
    let cols = compute_grid_columns(
        (container_width_px - 2.0 * PAGE_PADDING_X_PX).max(SERVER_CARD_MIN_WIDTH_PX),
        SERVER_CARD_MIN_WIDTH_PX,
        SERVER_CARD_GAP_PX,
    );

    let mut grid_section = v_flex().w_full().gap(px(SPACE_MD)).child(
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .child(
                h_flex()
                    .gap(px(SPACE_SM))
                    .items_baseline()
                    .child(
                        div()
                            .text_size(px(18.0))
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(palette.ink_primary)
                            .child(i18n.text("nav", "servers").to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(FONT_BODY_PX))
                            .text_color(palette.ink_tertiary)
                            .child(servers.len().to_string()),
                    ),
            )
            .child(
                div()
                    .id("home-show-all-servers")
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(RADIUS_SM))
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| on_show_all_servers(window, cx))
                    .text_size(px(FONT_BODY_PX))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(palette.accent)
                    .child(i18n.text("home", "show_all").to_string()),
            ),
    );

    let mut cards: Vec<AnyElement> = servers
        .iter()
        .take(11)
        .map(|server| {
            let folder_name = server.folder_id.and_then(|id| folder_map.get(&id).copied());
            let missing_id = server
                .identity_id
                .is_some_and(|id| !identity_map.contains_key(&id));
            let identity_label = server
                .identity_id
                .and_then(|id| identity_map.get(&id).copied())
                .unwrap_or_else(|| i18n.text("servers", "identity_automatic"));
            render_server_card(
                "home",
                server,
                folder_name,
                identity_label,
                missing_id,
                connected_servers.contains(&server.id),
                latest_samples.get(&server.id),
                redaction,
                i18n,
                on_connect_server_tool.clone(),
                on_edit_server.clone(),
                cx,
            )
        })
        .collect();
    cards.push(render_new_server_ghost_card(i18n, palette, on_new_server));

    while !cards.is_empty() {
        let take = cols.min(cards.len());
        let mut row = h_flex().w_full().gap(px(SERVER_CARD_GAP_PX));
        for card in cards.drain(..take) {
            row = row.child(card);
        }
        for _ in take..cols {
            row = row.child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0)),
            );
        }
        grid_section = grid_section.child(row);
    }

    scroll_body = scroll_body.child(grid_section);

    v_flex()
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
        .into_any_element()
}

fn token_pill(
    tag: &str,
    value: &str,
    color: gpui_kit::Hsla,
    palette: UiPalette,
) -> impl IntoElement {
    h_flex()
        .h(px(22.0))
        .px(px(SPACE_SM))
        .gap(px(SPACE_XS))
        .items_center()
        .rounded(px(RADIUS_MD))
        .bg(palette.surface_elevated)
        .border(px(1.0))
        .border_color(color.opacity(0.45))
        .child(
            div()
                .text_size(px(FONT_AXIS_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(color)
                .child(tag.to_string()),
        )
        .child(
            div()
                .font_family("JetBrains Mono")
                .text_size(px(FONT_HELP_PX))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(palette.ink_primary)
                .child(value.to_string()),
        )
}

/// GPU-painted pastel aurora washes + drifting starlight sparks for the empty Home canvas:
/// three wide Gaussian radial washes (Indigo, Telemetry Sky, soft Rose) behind 18 delicate
/// saturated accent sparks (`2.4–6.5px`) drifting outward with subtle glow halos over a
/// seamless 720s loop. Freezes under `App::reduce_motion()` and unmounts when leaving empty Home.
fn render_home_drifting_backdrop(palette: UiPalette) -> AnyElement {
    let stars = home_backdrop_stars();
    let dot_color = palette.ambient_dot;
    let wash_strength = if palette.is_dark { 0.24 } else { 0.16 };
    let washes = [
        (0.28_f32, 0.26_f32, 0.24_f32, palette.accent, wash_strength),
        (
            0.76_f32,
            0.60_f32,
            0.22_f32,
            palette.series_secondary,
            wash_strength * 0.85,
        ),
        (
            0.38_f32,
            0.84_f32,
            0.20_f32,
            palette.ambient_rose,
            wash_strength * 0.80,
        ),
    ];

    div()
        .absolute()
        .inset(px(0.0))
        .size_full()
        .overflow_hidden()
        .with_animation(
            "home-empty-backdrop-dots",
            home_backdrop_animation(),
            move |el, delta| {
                let time_secs = delta * HOME_BACKDROP_LOOP_SECS;
                el.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _cx| {
                            let width = f32::from(bounds.size.width);
                            let height = f32::from(bounds.size.height);
                            if width <= 1.0 || height <= 1.0 {
                                return;
                            }
                            let origin_x = f32::from(bounds.origin.x);
                            let origin_y = f32::from(bounds.origin.y);
                            let side = width.max(height);

                            // 1. Three wide, soft analytical Gaussian pastel washes.
                            for (cx_pct, cy_pct, radius_ratio, color, alpha) in washes {
                                let orb_radius = side * radius_ratio;
                                let orb_diameter = orb_radius * 2.0;
                                let orb_bounds = Bounds {
                                    origin: point(
                                        px(origin_x + width * cx_pct - orb_radius),
                                        px(origin_y + height * cy_pct - orb_radius),
                                    ),
                                    size: size(px(orb_diameter), px(orb_diameter)),
                                };
                                let glow = [BoxShadow {
                                    color: color.opacity(alpha),
                                    offset: point(px(0.0), px(0.0)),
                                    blur_radius: px(orb_radius * 0.85),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }];
                                window.paint_drop_shadows(
                                    orb_bounds,
                                    Corners::all(px(orb_radius)),
                                    &glow,
                                );
                            }

                            // 2. Eighteen crisp, luminous drifting accent sparks.
                            for star in stars {
                                let frame = evaluate_star_frame(star, width, height, time_secs);
                                if frame.opacity <= 0.01 {
                                    continue;
                                }
                                let radius = frame.diameter_px * 0.5;
                                let dot_bounds = Bounds {
                                    origin: point(
                                        px(origin_x + frame.center_x - radius),
                                        px(origin_y + frame.center_y - radius),
                                    ),
                                    size: size(px(frame.diameter_px), px(frame.diameter_px)),
                                };
                                let halo = [BoxShadow {
                                    color: dot_color.opacity(frame.opacity * 0.45),
                                    offset: point(px(0.0), px(0.0)),
                                    blur_radius: px(frame.diameter_px * 1.1),
                                    spread_radius: px(0.5),
                                    inset: false,
                                }];
                                window.paint_drop_shadows(
                                    dot_bounds,
                                    Corners::all(px(radius)),
                                    &halo,
                                );
                                let mut quad = fill(dot_bounds, dot_color.opacity(frame.opacity));
                                quad.corner_radii = Corners::all(px(radius));
                                window.paint_quad(quad);
                            }
                        },
                    )
                    .size_full(),
                )
            },
        )
        .into_any_element()
}
