//! Home screen with capsule Quick Connect hero, live OpenSSH command token pills,
//! recent command chips, attention notices, and deterministic `ServerCard` grid (`DESIGN.md`).

pub mod quick_connect;

use std::collections::{HashMap, HashSet, VecDeque};

use domain::model::{
    Folder, Identity, LocalShellProfile, MonitorSample, ServerId, ServerProfile, TransportKind,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, relative,
};

use self::quick_connect::{compute_grid_columns, parse_quick_connect_input};
use crate::app::i18n::I18n;
use crate::app::workspace::PaneTool;
use crate::components::privacy::{PrivacyRedactionLevel, render_redactable_text};
use crate::components::sidebar::render_torii_mark;
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::{
    CONTROL_HEIGHT_PX, FONT_AXIS_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_HELP_PX, FONT_LABEL_PX,
    FONT_TITLE_PX, RADIUS_LG, RADIUS_MD, RADIUS_PILL, RADIUS_SM, SERVER_CARD_GAP_PX,
    SERVER_CARD_HEIGHT_PX, SERVER_CARD_MIN_WIDTH_PX, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS,
    SPACE_XXL, UiPalette,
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
    pub on_run_recent_command: ValueCallback<String>,
    pub on_connect_server_tool: ValueCallback<(ServerId, PaneTool)>,
    pub on_open_local: ValueCallback<usize>,
}

/// Shared `ServerCard` (`minWidth 290px`, `h=96px`, `r=10px`) reused by Home and Servers `Cards` mode.
#[allow(clippy::too_many_arguments)]
pub fn render_server_card(
    id_prefix: &str,
    server: &ServerProfile,
    folder_name: Option<&str>,
    missing_identity: bool,
    connected: bool,
    sample: Option<&MonitorSample>,
    redaction: PrivacyRedactionLevel,
    i18n: &I18n,
    on_connect_tool: ValueCallback<(ServerId, PaneTool)>,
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
    let open_mon = on_connect_tool.clone();
    let open_rd = on_connect_tool.clone();

    let status_meta: AnyElement = if let Some(sample) = sample {
        let cpu_pct = f64::from(sample.cpu.total_percent).clamp(0.0, 100.0);
        let mem_pct = if sample.memory.total_kib > 0 {
            ((sample.memory.used_kib as f64 / sample.memory.total_kib as f64) * 100.0)
                .clamp(0.0, 100.0)
        } else {
            0.0
        };
        h_flex()
            .max_w(px(160.0))
            .gap(px(SPACE_SM))
            .items_center()
            .child(mini_usage_bar("CPU", cpu_pct, palette))
            .child(mini_usage_bar("MEM", mem_pct, palette))
            .into_any_element()
    } else if missing_identity {
        div()
            .px(px(6.0))
            .py(px(2.0))
            .rounded(px(RADIUS_SM))
            .bg(palette.surface_sunken)
            .text_size(px(FONT_AXIS_PX))
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .text_color(palette.warning)
            .child(i18n.text("home", "missing_identity_warning").to_string())
            .into_any_element()
    } else if let Some(folder) = folder_name {
        div()
            .px(px(6.0))
            .py(px(2.0))
            .rounded(px(RADIUS_SM))
            .bg(palette.surface_sunken)
            .text_size(px(FONT_AXIS_PX))
            .text_color(palette.ink_secondary)
            .child(folder.to_string())
            .into_any_element()
    } else {
        let transport_badge = match &server.transport {
            TransportKind::DirectTcp => i18n.text("home", "transport_direct"),
            TransportKind::ProxyJump { .. } => i18n.text("home", "transport_proxy_jump"),
            TransportKind::CloudflareAccessWs { .. } => i18n.text("home", "transport_cloudflare"),
        };
        div()
            .text_size(px(FONT_AXIS_PX))
            .text_color(palette.ink_tertiary)
            .child(transport_badge.to_string())
            .into_any_element()
    };

    v_flex()
        .id(ElementId::Name(format!("{id_prefix}-card-{sid}").into()))
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0))
        .min_w(px(SERVER_CARD_MIN_WIDTH_PX))
        .h(px(SERVER_CARD_HEIGHT_PX))
        .pt(px(SPACE_MD))
        .px(px(14.0))
        .pb(px(SPACE_SM))
        .justify_between()
        .rounded(px(RADIUS_LG))
        .bg(palette.surface)
        .border(px(1.0))
        .border_color(palette.hairline)
        .hover(move |s| s.border_color(palette.accent.opacity(0.42)))
        .child(
            v_flex()
                .gap(px(3.0))
                .child(
                    h_flex()
                        .gap(px(6.0))
                        .items_center()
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
                            FONT_TITLE_PX,
                            palette.ink_primary,
                            true,
                            palette,
                        )),
                )
                .child(render_redactable_text(
                    &endpoint,
                    redaction.hides_addresses(),
                    FONT_CODE_PX,
                    palette.ink_secondary,
                    false,
                    palette,
                )),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_SM))
                .child(
                    h_flex()
                        .gap(px(SPACE_XS))
                        .items_center()
                        .child(
                            h_flex()
                                .id(ElementId::Name(format!("{id_prefix}-term-{sid}").into()))
                                .h(px(24.0))
                                .px(px(8.0))
                                .items_center()
                                .justify_center()
                                .rounded(px(RADIUS_SM))
                                .bg(palette.accent)
                                .cursor_pointer()
                                .on_click(move |_ev, window, cx| {
                                    open_term((sid, PaneTool::Terminal), window, cx);
                                })
                                .child(
                                    div()
                                        .text_size(px(FONT_HELP_PX))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(palette.on_accent)
                                        .child(i18n.text("workspace", "tool_terminal").to_string()),
                                ),
                        )
                        .child(tool_chip_button(
                            format!("{id_prefix}-sftp-{sid}"),
                            i18n.text("workspace", "tool_sftp"),
                            palette,
                            move |window, cx| open_sftp((sid, PaneTool::Sftp), window, cx),
                        ))
                        .child(tool_chip_button(
                            format!("{id_prefix}-mon-{sid}"),
                            i18n.text("workspace", "tool_monitor"),
                            palette,
                            move |window, cx| open_mon((sid, PaneTool::Monitor), window, cx),
                        ))
                        .child(tool_chip_button(
                            format!("{id_prefix}-rd-{sid}"),
                            "RD",
                            palette,
                            move |window, cx| open_rd((sid, PaneTool::RemoteDesktop), window, cx),
                        )),
                )
                .child(status_meta),
        )
        .into_any_element()
}

fn tool_chip_button(
    id: String,
    label: &str,
    palette: UiPalette,
    on_click: impl Fn(&mut gpui_kit::Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .id(ElementId::Name(id.into()))
        .h(px(24.0))
        .px(px(6.0))
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_SM))
        .bg(palette.surface_sunken)
        .cursor_pointer()
        .hover(move |s| s.bg(palette.row_hover))
        .on_click(move |_ev, window, cx| on_click(window, cx))
        .child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_secondary)
                .child(label.to_string()),
        )
}

fn mini_usage_bar(label: &str, pct: f64, palette: UiPalette) -> impl IntoElement {
    let fill_color = palette.threshold_color(pct);
    let fill_ratio = (pct / 100.0).clamp(0.0, 1.0) as f32;
    v_flex()
        .w(px(64.0))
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
                .bg(palette.surface_sunken)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(fill_ratio))
                        .rounded(px(RADIUS_PILL))
                        .bg(fill_color),
                ),
        )
}

/// Render the redesigned Home view with capsule Quick Connect hero and deterministic `ServerCard` grid.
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
        on_run_recent_command,
        on_connect_server_tool,
        on_open_local,
    } = props;

    let palette = UiPalette::of(cx);
    let cmd_value = form.command.read(cx).value().to_string();
    let parsed = parse_quick_connect_input(&cmd_value);
    let has_text = !cmd_value.trim().is_empty();

    // Capsule Quick Connect Hero (maxWidth 560px, h=48px, pill radius).
    let connect_cb = on_quick_connect.clone();
    let hero_capsule = h_flex()
        .w_full()
        .max_w(px(560.0))
        .h(px(48.0))
        .pl(px(SPACE_LG))
        .pr(px(SPACE_SM))
        .gap(px(SPACE_SM))
        .items_center()
        .rounded(px(RADIUS_PILL))
        .bg(palette.surface)
        .border(px(if has_text { 1.5 } else { 1.0 }))
        .border_color(if has_text {
            palette.accent
        } else {
            palette.control_border
        })
        .child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .child(Input::new(&form.command)),
        )
        .child(
            h_flex()
                .id("qc-hero-connect-btn")
                .w(px(32.0))
                .h(px(32.0))
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_PILL))
                .bg(palette.accent)
                .cursor_pointer()
                .on_click(move |_ev, window, cx| connect_cb(window, cx))
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(palette.on_accent)
                        .child("→"),
                ),
        );

    // Fixed 28px feedback row: live parsed User / Host / Port pills OR Local Shell buttons.
    let feedback_row: AnyElement = if let Some(parsed) = &parsed {
        let mut pills = h_flex()
            .h(px(CONTROL_HEIGHT_PX))
            .gap(px(SPACE_SM))
            .items_center()
            .justify_center();
        if let Some(user) = &parsed.username {
            pills = pills.child(token_pill(
                i18n.text("home", "pill_user"),
                user,
                palette.accent,
                palette,
            ));
        }
        pills = pills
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
        pills.into_any_element()
    } else if has_text {
        h_flex()
            .h(px(CONTROL_HEIGHT_PX))
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.warning)
                    .child(i18n.text("home", "invalid_command").to_string()),
            )
            .into_any_element()
    } else {
        let mut local_row = h_flex()
            .h(px(CONTROL_HEIGHT_PX))
            .gap(px(SPACE_SM))
            .items_center()
            .justify_center()
            .flex_wrap();
        for (index, profile) in local_shells.iter().take(4).enumerate() {
            let cb = on_open_local.clone();
            local_row = local_row.child(
                h_flex()
                    .id(ElementId::Name(format!("home-local-shell-{index}").into()))
                    .h(px(CONTROL_HEIGHT_PX))
                    .px(px(10.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.surface)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| cb(index, window, cx))
                    .when(has_local_tab && index == 0, |row| {
                        row.child(
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded(px(RADIUS_PILL))
                                .bg(palette.success),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_primary)
                            .child(profile.display_name.clone()),
                    ),
            );
        }
        local_row
            .child(
                Button::new("qc-toggle-options")
                    .ghost()
                    .label(i18n.text("home", "options_toggle"))
                    .on_click(move |_ev, window, cx| on_toggle_options(window, cx)),
            )
            .into_any_element()
    };

    // Expandable transport / password options drawer.
    let mut hero_stack = v_flex()
        .w_full()
        .items_center()
        .gap(px(SPACE_MD))
        .pt(px(SPACE_SM))
        .child(render_torii_mark(palette.accent, 72.0))
        .child(hero_capsule)
        .child(feedback_row);

    if form.options_expanded || form.mode != QuickTransportMode::DirectTcp {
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
            let btn = Button::new(id).label(label);
            let btn = if active { btn.primary() } else { btn.ghost() };
            mode_row = mode_row.child(btn.on_click(move |_ev, window, cx| cb(mode, window, cx)));
        }

        let mut drawer = v_flex()
            .w_full()
            .max_w(px(640.0))
            .p(px(SPACE_MD))
            .gap(px(SPACE_SM))
            .rounded(px(RADIUS_LG))
            .bg(palette.surface)
            .border(px(1.0))
            .border_color(palette.hairline)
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
                    .child(div().w(px(80.0)).child(Input::new(&form.port)))
                    .child(div().w(px(130.0)).child(Input::new(&form.username)))
                    .child(
                        div()
                            .w(px(150.0))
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
                    .label(server.name.clone());
                let btn = if active { btn.primary() } else { btn.ghost() };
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
        hero_stack = hero_stack.child(drawer);
    }

    // Recent Quick Connect command chips (maxWidth 640px).
    if !recent_commands.is_empty() {
        let mut chips = h_flex()
            .w_full()
            .max_w(px(640.0))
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
                    .rounded(px(RADIUS_SM))
                    .bg(palette.surface)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.row_hover))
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

    // Attention section (keyring notice or servers referencing missing identities).
    let identity_ids: HashSet<_> = identities.iter().map(|i| i.id).collect();
    let missing_id_servers: Vec<&ServerProfile> = servers
        .iter()
        .filter(|s| s.identity_id.is_some_and(|id| !identity_ids.contains(&id)))
        .collect();

    let mut page = v_flex()
        .size_full()
        .px(px(SPACE_XXL))
        .pt(px(SPACE_MD))
        .pb(px(SPACE_XXL))
        .gap(px(SPACE_XXL))
        .child(hero_stack);

    if keyring_unavailable || !missing_id_servers.is_empty() {
        let mut attention = v_flex()
            .w_full()
            .p(px(SPACE_MD))
            .gap(px(SPACE_XS))
            .rounded(px(RADIUS_LG))
            .bg(palette.surface)
            .border(px(1.0))
            .border_color(palette.warning.opacity(0.45))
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
        page = page.child(attention);
    }

    // Deterministic ServerCard grid.
    let folder_map: HashMap<_, _> = folders.iter().map(|f| (f.id, f.name.as_str())).collect();
    let cols = compute_grid_columns(
        (container_width_px - 2.0 * SPACE_XXL).max(SERVER_CARD_MIN_WIDTH_PX),
        SERVER_CARD_MIN_WIDTH_PX,
        SERVER_CARD_GAP_PX,
    );

    let mut grid_section = v_flex().w_full().gap(px(SPACE_MD)).child(
        div()
            .text_size(px(FONT_LABEL_PX))
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .text_color(palette.ink_secondary)
            .child(i18n.text("home", "recent_servers").to_uppercase()),
    );

    if servers.is_empty() {
        grid_section = grid_section.child(
            div()
                .w_full()
                .p(px(SPACE_LG))
                .rounded(px(RADIUS_LG))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .text_size(px(FONT_BODY_PX))
                .text_color(palette.ink_secondary)
                .child(i18n.text("home", "no_servers").to_string()),
        );
    } else {
        let visible: Vec<&ServerProfile> = servers.iter().take(12).collect();
        for chunk in visible.chunks(cols) {
            let mut row = h_flex().w_full().gap(px(SERVER_CARD_GAP_PX));
            for server in chunk {
                let folder_name = server.folder_id.and_then(|id| folder_map.get(&id).copied());
                let missing_id = server
                    .identity_id
                    .is_some_and(|id| !identity_ids.contains(&id));
                row = row.child(render_server_card(
                    "home",
                    server,
                    folder_name,
                    missing_id,
                    connected_servers.contains(&server.id),
                    latest_samples.get(&server.id),
                    redaction,
                    i18n,
                    on_connect_server_tool.clone(),
                    cx,
                ));
            }
            for _ in chunk.len()..cols {
                row = row.child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0)),
                );
            }
            grid_section = grid_section.child(row);
        }
    }

    page.child(grid_section).overflow_y_scrollbar()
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
        .bg(palette.surface)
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
                .text_size(px(FONT_HELP_PX))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(palette.ink_primary)
                .child(value.to_string()),
        )
}
