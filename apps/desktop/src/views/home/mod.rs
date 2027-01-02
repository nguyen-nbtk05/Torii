//! Home screen matching `DESIGN.md`:
//!
//! - **Empty state** (no saved servers): calm centered white rounded Torii logo card on the
//!   warm mineral window canvas, borderless Quick Connect pill, `"Did you mean ...?"`
//!   autocomplete suggestion chip, and subtle version footer.
//! - **Populated state**: floating `+ New Server` top pill, compact centered Torii logo card +
//!   Quick Connect pill, `Servers N` + `Show All` header, shadow-lifted `r=16px` `ServerCard`
//!   grid (`h=144px`), and final dashed `+ New Server` ghost card.

pub mod quick_connect;

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use domain::model::{Folder, Identity, MonitorSample, ServerId, ServerProfile, TransportKind};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, App, ElementId, Entity, InteractiveElement, IntoElement,
    ParentElement, SpringAnimation, StatefulInteractiveElement, Styled, Window, div, px, relative,
};

use self::quick_connect::{
    compute_grid_columns, format_redacted_suggestion, parse_quick_connect_input,
    suggest_quick_connect,
};
use crate::app::i18n::I18n;
use crate::app::workspace::PaneTool;
use crate::components::privacy::{PrivacyRedactionLevel, render_redactable_text};
use crate::components::ui::{primary_pill_button, torii_svg_mark, ui_icon};
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::motion::{
    DURATION_MOVE_MS, ease_arrival, hover_mix, mix_hsla, page_arrival_animation, spring_meter,
};
use crate::theme::{
    CONTROL_HEIGHT_PX, FLOATING_PILL_HEIGHT_PX, FONT_AXIS_PX, FONT_BODY_PX, FONT_CODE_PX,
    FONT_HELP_PX, FONT_TITLE_PX, PAGE_PADDING_X_PX, RADIUS_CARD, RADIUS_MD, RADIUS_PILL, RADIUS_SM,
    SERVER_CARD_GAP_PX, SERVER_CARD_HEIGHT_PX, SERVER_CARD_MIN_WIDTH_PX, SPACE_MD, SPACE_SM,
    SPACE_XL, SPACE_XS, SPACE_XXL, TOP_BAR_HEIGHT_PX, UiPalette,
};

/// Form input entity owned by the Home Quick Connect view.
pub struct QuickConnectForm {
    pub command: Entity<InputState>,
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
    pub hovered_server_id: Option<ServerId>,
    pub redaction: PrivacyRedactionLevel,
    pub container_width_px: f32,
    pub servers_collapsed: bool,
    pub has_local_shells: bool,
    pub i18n: &'a I18n,
    pub on_quick_connect: ActionCallback,
    pub on_apply_suggestion: ValueCallback<String>,
    pub on_run_recent_command: ValueCallback<String>,
    pub on_connect_server_tool: ValueCallback<(ServerId, PaneTool)>,
    pub on_edit_server: ValueCallback<ServerId>,
    pub on_hover_server: ValueCallback<(ServerId, bool)>,
    pub on_new_server: ActionCallback,
    pub on_open_local: ActionCallback,
    pub on_show_all_servers: ActionCallback,
    pub on_toggle_servers_collapsed: ActionCallback,
}

/// Synchronized interpolated geometry for Home's smooth Hide/Show Servers transition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HomeHeroMetrics {
    pub logo_box_px: f32,
    pub logo_svg_px: f32,
    pub hero_top_pad_px: f32,
    pub grid_top_gap_px: f32,
    pub grid_height_px: f32,
    pub grid_opacity: f32,
    pub collapsed_pill_opacity: f32,
}

/// Compute synchronized hero centering, logo scale, and grid reveal geometry for `reveal ∈ [0, 1]`.
pub fn compute_home_hero_metrics(
    viewport_h_px: f32,
    reveal: f32,
    row_count: usize,
) -> HomeHeroMetrics {
    let t = reveal.clamp(0.0, 1.0);
    let logo_box_px = 68.0 - 12.0 * t;
    let logo_svg_px = 38.0 - 6.0 * t;
    let avail_h = (viewport_h_px - TOP_BAR_HEIGHT_PX - 40.0).max(280.0);
    let centered_top = ((avail_h - 210.0) * 0.44).max(20.0);
    let hero_top_pad_px = centered_top * (1.0 - t) + SPACE_XS * t;
    let full_grid_h = if row_count == 0 {
        0.0
    } else {
        SPACE_XL
            + 28.0
            + SPACE_MD
            + (row_count as f32) * SERVER_CARD_HEIGHT_PX
            + (row_count.saturating_sub(1) as f32) * SERVER_CARD_GAP_PX
            + 28.0
    };
    let grid_height_px = full_grid_h * t;
    let grid_opacity = ((t - 0.12) / 0.88).clamp(0.0, 1.0);
    let grid_top_gap_px = SPACE_XL * t;
    let collapsed_pill_opacity = ((0.88 - t) / 0.88).clamp(0.0, 1.0);
    HomeHeroMetrics {
        logo_box_px,
        logo_svg_px,
        hero_top_pad_px,
        grid_top_gap_px,
        grid_height_px,
        grid_opacity,
        collapsed_pill_opacity,
    }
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
    hovered: bool,
    sample: Option<&MonitorSample>,
    redaction: PrivacyRedactionLevel,
    i18n: &I18n,
    on_connect_tool: ValueCallback<(ServerId, PaneTool)>,
    on_edit_server: ValueCallback<ServerId>,
    on_hover_server: ValueCallback<(ServerId, bool)>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = UiPalette::of(cx);
    let sid = server.id;
    let hover_t = hover_mix(format!("{id_prefix}-card-hover-{sid}"), hovered, window, cx);
    let card_bg = mix_hsla(palette.surface, palette.surface_elevated, hover_t);
    let card_border = mix_hsla(palette.hairline, palette.accent.opacity(0.42), hover_t);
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
        .px(px(12.0))
        .py(px(14.0))
        .justify_between()
        .rounded(px(RADIUS_CARD))
        .bg(card_bg)
        .border(px(1.0))
        .border_color(card_border)
        .shadow(if hovered {
            palette.card_hover_shadow()
        } else {
            palette.card_shadow()
        })
        .on_hover(move |is_hovered, window, cx| {
            on_hover_server((sid, *is_hovered), window, cx);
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
                .gap(px(5.0))
                .items_center()
                .child(
                    h_flex()
                        .id(ElementId::Name(format!("{id_prefix}-term-{sid}").into()))
                        .h(px(28.0))
                        .px(px(10.0))
                        .gap(px(4.0))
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
                                .text_size(px(FONT_HELP_PX - 0.5))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(palette.on_accent)
                                .whitespace_nowrap()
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
        .px(px(8.0))
        .gap(px(4.0))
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
                .text_size(px(FONT_HELP_PX - 0.5))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_primary)
                .whitespace_nowrap()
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
pub fn render_home_view(
    props: HomeViewProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let HomeViewProps {
        form,
        servers,
        folders,
        identities,
        connected_servers,
        latest_samples,
        recent_commands,
        hovered_server_id,
        redaction,
        container_width_px,
        servers_collapsed,
        has_local_shells,
        i18n,
        on_quick_connect,
        on_apply_suggestion,
        on_run_recent_command,
        on_connect_server_tool,
        on_edit_server,
        on_hover_server,
        on_new_server,
        on_open_local,
        on_show_all_servers,
        on_toggle_servers_collapsed,
    } = props;

    let palette = UiPalette::of(cx);
    let cmd_value = form.command.read(cx).value().to_string();
    let parsed = parse_quick_connect_input(&cmd_value);
    let has_text = !cmd_value.trim().is_empty();
    let suggestion = suggest_quick_connect(&cmd_value, recent_commands, servers);
    let is_empty = servers.is_empty();

    // Top floating bar: optional secondary `Local Terminal` pill beside primary `+ New Server`.
    let open_local_cb = on_open_local;
    let top_bar = h_flex()
        .w_full()
        .h(px(TOP_BAR_HEIGHT_PX))
        .px(px(PAGE_PADDING_X_PX))
        .gap(px(10.0))
        .items_center()
        .justify_end()
        .flex_none()
        .when(has_local_shells, |bar| {
            bar.child(
                h_flex()
                    .id("home-top-local-terminal")
                    .h(px(FLOATING_PILL_HEIGHT_PX))
                    .px(px(14.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.pill)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .shadow(palette.pill_shadow())
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.surface_elevated))
                    .on_click(move |_ev, window, cx| open_local_cb(window, cx))
                    .child(ui_icon(IconName::SquareTerminal, 14.0, palette.accent))
                    .child(
                        div()
                            .text_size(px(FONT_BODY_PX - 0.5))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_primary)
                            .whitespace_nowrap()
                            .child(i18n.text("sidebar", "local_terminal").to_string()),
                    ),
            )
        })
        .child(primary_pill_button(
            "home-top-new-server",
            IconName::Plus,
            i18n.text("home", "new_server").to_string(),
            palette,
            on_new_server.clone(),
        ));

    // Borderless floating Quick Connect Hero Pill (`max_w=556px`, `h=54px`, `r=9999px`).
    let connect_cb = on_quick_connect;
    let hero_capsule = h_flex()
        .w_full()
        .max_w(px(556.0))
        .h(px(54.0))
        .pl(px(18.0))
        .pr(px(10.0))
        .gap(px(10.0))
        .items_center()
        .rounded(px(RADIUS_PILL))
        .bg(palette.surface_elevated)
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
        let host_display = if redaction.hides_addresses() {
            "••••••"
        } else {
            parsed.host.as_str()
        };
        feedback_slot = feedback_slot.child(token_pill(
            i18n.text("home", "pill_host"),
            host_display,
            palette.series_secondary,
            palette,
        ));
        feedback_slot = feedback_slot.child(token_pill(
            i18n.text("home", "pill_port"),
            &parsed.port.to_string(),
            palette.ink_secondary,
            palette,
        ));
    }

    if let Some(suggested) = &suggestion {
        let apply_cb = on_apply_suggestion;
        let suggested_val = suggested.clone();
        let display_suggestion = format_redacted_suggestion(&cmd_value, suggested, redaction);
        let prompt_text = i18n.format("home", "did_you_mean", &[("command", &display_suggestion)]);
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
    }

    let version_label = i18n.format(
        "home",
        "version_footer",
        &[("version", env!("CARGO_PKG_VERSION"))],
    );

    // Sample a single synchronized transition scalar (`1.0` = Servers expanded, `0.0` = centered
    // calm hero) so the logo scale, vertical position, grid collapse, and restore pill glide
    // together with zero snap or layout jitter.
    let target_reveal = if !is_empty && !servers_collapsed {
        1.0_f32
    } else {
        0.0_f32
    };
    let reveal = gpui_kit::base::motion::transition(
        "home-servers-reveal",
        target_reveal,
        gpui_kit::base::motion::Transition::new(Duration::from_millis(DURATION_MOVE_MS))
            .ease(ease_arrival),
        window,
        cx,
    )
    .clamp(0.0, 1.0);

    let cols = compute_grid_columns(
        (container_width_px - 2.0 * PAGE_PADDING_X_PX).max(SERVER_CARD_MIN_WIDTH_PX),
        SERVER_CARD_MIN_WIDTH_PX,
        SERVER_CARD_GAP_PX,
    );
    let total_tiles = if is_empty {
        0
    } else {
        servers.len().min(11) + 1
    };
    let row_count = total_tiles.div_ceil(cols.max(1));
    let viewport_h = f32::from(window.viewport_size().height).max(520.0);
    let metrics = compute_home_hero_metrics(viewport_h, reveal, row_count);

    let has_feedback = parsed.is_some() || suggestion.is_some() || has_text;
    let mut hero_stack = v_flex()
        .w_full()
        .px(px(PAGE_PADDING_X_PX))
        .items_center()
        .gap(px(10.0 + 4.0 * (1.0 - reveal)))
        .pt(px(metrics.hero_top_pad_px))
        .child(
            div()
                .w(px(metrics.logo_box_px))
                .h(px(metrics.logo_box_px))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_CARD))
                .bg(palette.surface_elevated)
                .border(px(1.0))
                .border_color(palette.hairline)
                .shadow(palette.hero_shadow())
                .child(torii_svg_mark(metrics.logo_svg_px, palette.accent)),
        )
        .child(
            div()
                .text_size(px(FONT_TITLE_PX))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(palette.ink_primary)
                .child(i18n.text("home", "title").to_string()),
        )
        .child(hero_capsule)
        .when(has_feedback || is_empty || servers_collapsed, |stack| {
            stack.child(feedback_slot)
        });

    if !is_empty && !recent_commands.is_empty() && metrics.grid_opacity > 0.02 {
        let mut chips = h_flex()
            .w_full()
            .max_w(px(556.0))
            .gap(px(SPACE_XS))
            .flex_wrap()
            .items_center()
            .justify_center()
            .opacity(metrics.grid_opacity);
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

    let mut scroll_body = v_flex()
        .w_full()
        .pt(px(SPACE_SM))
        .pb(px(SPACE_XXL))
        .child(hero_stack);

    if !is_empty && reveal > 0.004 {
        let identity_map: HashMap<_, _> =
            identities.iter().map(|i| (i.id, i.name.as_str())).collect();
        let folder_map: HashMap<_, _> = folders.iter().map(|f| (f.id, f.name.as_str())).collect();
        let hide_cb = on_toggle_servers_collapsed.clone();

        let mut grid_section = v_flex()
            .w_full()
            .px(px(PAGE_PADDING_X_PX))
            .pb(px(28.0))
            .gap(px(SPACE_MD))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(18.0))
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(palette.ink_primary)
                            .child(i18n.text("nav", "servers").to_string()),
                    )
                    .child(
                        h_flex()
                            .gap(px(SPACE_SM))
                            .items_center()
                            .child(
                                h_flex()
                                    .id("home-hide-servers")
                                    .h(px(26.0))
                                    .px(px(8.0))
                                    .gap(px(4.0))
                                    .items_center()
                                    .rounded(px(RADIUS_SM))
                                    .cursor_pointer()
                                    .text_size(px(FONT_HELP_PX + 0.5))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(palette.ink_secondary)
                                    .hover(move |s| {
                                        s.bg(palette.row_hover).text_color(palette.ink_primary)
                                    })
                                    .on_click(move |_ev, window, cx| hide_cb(window, cx))
                                    .child(ui_icon(
                                        IconName::ChevronDown,
                                        13.0,
                                        palette.ink_secondary,
                                    ))
                                    .child(i18n.text("home", "hide_servers").to_string()),
                            )
                            .child(
                                div()
                                    .id("home-show-all-servers")
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(RADIUS_SM))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(palette.row_hover))
                                    .on_click(move |_ev, window, cx| {
                                        on_show_all_servers(window, cx)
                                    })
                                    .text_size(px(FONT_BODY_PX))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(palette.accent)
                                    .child(i18n.text("home", "show_all").to_string()),
                            ),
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
                    hovered_server_id == Some(server.id),
                    latest_samples.get(&server.id),
                    redaction,
                    i18n,
                    on_connect_server_tool.clone(),
                    on_edit_server.clone(),
                    on_hover_server.clone(),
                    window,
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

        let animating_grid = reveal < 0.999;
        scroll_body = scroll_body.child(
            div()
                .w_full()
                .pt(px(metrics.grid_top_gap_px))
                .when(animating_grid, |el| {
                    el.h(px(metrics.grid_height_px)).overflow_hidden()
                })
                .opacity(metrics.grid_opacity)
                .child(grid_section),
        );
    }

    let server_count_text = servers.len().to_string();
    let show_servers_label = i18n.format(
        "home",
        "show_servers_count",
        &[("count", &server_count_text)],
    );
    let expand_cb = on_toggle_servers_collapsed;
    let footer = div()
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_none()
        .child(h_flex().size_full().items_center().justify_center().when(
            !is_empty && metrics.collapsed_pill_opacity > 0.01,
            |center| {
                center.child(
                    h_flex()
                        .id("home-expand-servers-pill")
                        .h(px(30.0))
                        .px(px(12.0))
                        .gap(px(6.0))
                        .items_center()
                        .rounded(px(RADIUS_PILL))
                        .bg(palette.pill)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .shadow(palette.pill_shadow())
                        .opacity(metrics.collapsed_pill_opacity)
                        .cursor_pointer()
                        .hover(move |s| s.bg(palette.surface_elevated))
                        .on_click(move |_ev, window, cx| expand_cb(window, cx))
                        .child(ui_icon(IconName::Server, 13.0, palette.accent))
                        .child(
                            div()
                                .text_size(px(FONT_HELP_PX + 0.5))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(palette.ink_primary)
                                .child(show_servers_label),
                        )
                        .child(ui_icon(IconName::ChevronUp, 13.0, palette.ink_secondary)),
                )
            },
        ))
        .child(
            h_flex()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .right(px(PAGE_PADDING_X_PX))
                .items_center()
                .child(
                    div()
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_tertiary)
                        .child(version_label),
                ),
        );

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
                .min_h(px(0.0))
                .child(scroll_body)
                .overflow_y_scrollbar(),
        )
        .child(footer)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_hero_metrics_interpolate_smoothly_between_centered_and_expanded_states() {
        let collapsed = compute_home_hero_metrics(720.0, 0.0, 2);
        let mid = compute_home_hero_metrics(720.0, 0.5, 2);
        let expanded = compute_home_hero_metrics(720.0, 1.0, 2);

        assert!((collapsed.logo_box_px - 68.0).abs() < 1e-4);
        assert!((expanded.logo_box_px - 56.0).abs() < 1e-4);
        assert!(collapsed.hero_top_pad_px > mid.hero_top_pad_px);
        assert!(mid.hero_top_pad_px > expanded.hero_top_pad_px);
        assert_eq!(collapsed.grid_height_px, 0.0);
        assert!(mid.grid_height_px > 0.0 && mid.grid_height_px < expanded.grid_height_px);
        assert_eq!(collapsed.grid_opacity, 0.0);
        assert_eq!(expanded.grid_opacity, 1.0);
        assert_eq!(collapsed.collapsed_pill_opacity, 1.0);
        assert_eq!(expanded.collapsed_pill_opacity, 0.0);
    }
}
