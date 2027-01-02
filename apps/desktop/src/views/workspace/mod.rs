//! Multi-tab SSH/local workspace hosting split panes, conditional `SessionTabStrip`,
//! `30px` grouped toolbar capsules, zero-jitter inline `ServerLoad`, interactive split
//! snap overlay, and always-dark scrollback Find bar.

use std::collections::HashMap;
use std::time::Duration;

use domain::model::{MonitorSample, RemoteDesktopProfile, ServerProfile};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, App, Entity, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, px, relative, rems,
};

use crate::app::i18n::I18n;
use crate::app::state::{TabStatus, TerminalTab, WorkspaceTabEntry};
use crate::app::workspace::{
    PaneId, PaneNode, PaneTool, SplitAxis, SplitPlacement, WorkspaceLayout, WorkspacePane,
};
use crate::components::privacy::{
    PrivacyRedactionLevel, render_redactable_text, should_mask_remote_title,
};
use crate::components::sidebar::compact_session_title;
use crate::components::ui::ui_icon;
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::motion::{DURATION_MOVE_MS, ease_arrival, page_arrival_animation};
use crate::theme::{
    CONTROL_HEIGHT_PX, FONT_AXIS_PX, FONT_BODY_PX, FONT_HELP_PX, FONT_LABEL_PX, RADIUS_LG,
    RADIUS_MD, RADIUS_PILL, RADIUS_SM, SPACE_SM, SPACE_XS, TOOLBAR_CAPSULE_HEIGHT_PX, UiPalette,
};
use crate::views::snippets::QUICK_SNIPPETS_DRAWER_WIDTH_PX;

/// Callbacks injected into the Workspace view.
pub struct WorkspaceCallbacks {
    pub on_select_tab: ValueCallback<u64>,
    pub on_select_pane: ValueCallback<(u64, PaneId)>,
    pub on_toggle_split_axis: ValueCallback<u64>,
    pub on_close_tab: ValueCallback<u64>,
    pub on_run_search: ActionCallback,
    pub on_prev_match: ActionCallback,
    pub on_next_match: ActionCallback,
    pub on_close_search: ActionCallback,
}

#[derive(Clone, Copy)]
pub enum PaneAction {
    Select(PaneId),
    Switch(PaneId, PaneTool),
    Split(PaneId, SplitAxis),
    SplitPlaced(PaneId, SplitPlacement),
    ToggleSplitOverlay(PaneId),
    OpenSnippets,
    ToggleFind,
    Reconnect,
    ShowTabError,
    Close(PaneId),
}

/// Pure presentation model for one horizontal `SessionTabStrip` item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTabItem {
    pub workspace_id: u64,
    pub title: String,
    pub status: TabStatus,
    pub is_active: bool,
    pub is_local: bool,
    pub is_split: bool,
    pub root_axis: Option<SplitAxis>,
    pub panes: Vec<WorkspacePane>,
    pub active_pane_id: Option<PaneId>,
}

/// Build the ordered presentation items for the horizontal `SessionTabStrip`.
pub fn build_session_tab_items(
    workspace_tabs: &[WorkspaceTabEntry],
    workspace_layouts: &HashMap<u64, WorkspaceLayout>,
    active_tab_id: Option<u64>,
) -> Vec<SessionTabItem> {
    workspace_tabs
        .iter()
        .map(|tab| {
            let layout = workspace_layouts.get(&tab.id);
            let is_split = layout.is_some_and(WorkspaceLayout::is_split);
            let root_axis = layout.and_then(WorkspaceLayout::root_axis);
            let panes = layout.map(WorkspaceLayout::leaf_panes).unwrap_or_default();
            let active_pane_id = layout.map(|l| l.active);
            SessionTabItem {
                workspace_id: tab.id,
                title: tab.title.clone(),
                status: tab.status.clone(),
                is_active: active_tab_id == Some(tab.id),
                is_local: tab.target.is_local(),
                is_split,
                root_axis,
                panes,
                active_pane_id,
            }
        })
        .collect()
}

/// Fixed-width zero-jitter telemetry snapshot displayed on the Terminal pane toolbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineServerLoadDisplay {
    pub cpu_pct: u8,
    pub mem_pct: u8,
    pub cpu_text: String,
    pub mem_text: String,
    pub rx_text: String,
    pub formatted: String,
}

/// Format a bytes-per-second rate into an exact fixed 11-character string so live updates
/// never shift neighboring toolbar controls.
fn format_fixed_rate(bytes_per_sec: f64) -> String {
    let units = ["B/s  ", "KiB/s", "MiB/s", "GiB/s"];
    let mut value = bytes_per_sec.max(0.0);
    let mut unit_index = 0usize;
    while value >= 1024.0 && unit_index < units.len() - 1 {
        value /= 1024.0;
        unit_index += 1;
    }
    let clamped = value.min(999.9);
    let number = if unit_index == 0 {
        format!("{:>5.0}", clamped)
    } else {
        format!("{:>5.1}", clamped)
    };
    format!("{number} {}", units[unit_index])
}

/// Build a fixed-width inline server load readout (`CPU XX%  Mem XX%  ↓ X.X MiB/s`).
pub fn format_inline_server_load(sample: &MonitorSample) -> InlineServerLoadDisplay {
    let cpu_pct = sample.cpu.total_percent.round().clamp(0.0, 100.0) as u8;
    let mem_pct = if sample.memory.total_kib > 0 {
        ((sample.memory.used_kib as f64 / sample.memory.total_kib as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8
    } else {
        0
    };
    let rx_bps: f64 = sample
        .network
        .iter()
        .map(|iface| iface.rx_bytes_per_sec.max(0.0))
        .sum();
    let cpu_text = format!("CPU {:>3}%", cpu_pct);
    let mem_text = format!("Mem {:>3}%", mem_pct);
    let rx_text = format!("↓ {}", format_fixed_rate(rx_bps));
    let formatted = format!("{cpu_text}  {mem_text}  {rx_text}");
    InlineServerLoadDisplay {
        cpu_pct,
        mem_pct,
        cpu_text,
        mem_text,
        rx_text,
        formatted,
    }
}

fn pane_tool_locale_key(tool: PaneTool) -> &'static str {
    match tool {
        PaneTool::Terminal => "terminal",
        PaneTool::Sftp => "sftp",
        PaneTool::Editor => "editor",
        PaneTool::Monitor => "monitor",
        PaneTool::RemoteDesktop => "remote_desktop",
    }
}

/// Layout a per-workspace pane tree using native resizable groups.
#[allow(clippy::too_many_arguments)]
pub fn render_pane_tree(
    workspace_id: u64,
    node: &PaneNode,
    active: PaneId,
    tab_status: Option<&TabStatus>,
    can_reconnect: bool,
    inline_load: Option<&InlineServerLoadDisplay>,
    split_overlay_pane: Option<PaneId>,
    snippets_drawer_open: bool,
    content: &mut dyn FnMut(&WorkspacePane) -> AnyElement,
    on_action: &ValueCallback<PaneAction>,
    i18n: &I18n,
    cx: &App,
) -> AnyElement {
    let can_close = matches!(node, PaneNode::Split { .. });
    render_pane_node(
        workspace_id,
        node,
        active,
        can_close,
        tab_status,
        can_reconnect,
        inline_load,
        split_overlay_pane,
        snippets_drawer_open,
        content,
        on_action,
        i18n,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_pane_node(
    workspace_id: u64,
    node: &PaneNode,
    active: PaneId,
    can_close: bool,
    tab_status: Option<&TabStatus>,
    can_reconnect: bool,
    inline_load: Option<&InlineServerLoadDisplay>,
    split_overlay_pane: Option<PaneId>,
    snippets_drawer_open: bool,
    content: &mut dyn FnMut(&WorkspacePane) -> AnyElement,
    on_action: &ValueCallback<PaneAction>,
    i18n: &I18n,
    cx: &App,
) -> AnyElement {
    match node {
        PaneNode::Split {
            id,
            axis,
            first,
            second,
        } => {
            let group_id =
                gpui_kit::ElementId::Name(format!("workspace-{workspace_id}-split-{id}").into());
            let group = match axis {
                SplitAxis::Horizontal => h_resizable(group_id),
                SplitAxis::Vertical => v_resizable(group_id),
            };
            group
                .child(resizable_panel().child(render_pane_node(
                    workspace_id,
                    first,
                    active,
                    true,
                    tab_status,
                    can_reconnect,
                    inline_load,
                    split_overlay_pane,
                    snippets_drawer_open,
                    content,
                    on_action,
                    i18n,
                    cx,
                )))
                .child(resizable_panel().child(render_pane_node(
                    workspace_id,
                    second,
                    active,
                    true,
                    tab_status,
                    can_reconnect,
                    inline_load,
                    split_overlay_pane,
                    snippets_drawer_open,
                    content,
                    on_action,
                    i18n,
                    cx,
                )))
                .into_any_element()
        }
        PaneNode::Leaf(pane) => {
            let palette = UiPalette::of(cx);
            let id = pane.id;
            let is_split = can_close;
            let is_active = id == active;
            let show_overlay = split_overlay_pane == Some(id);

            // Capsule 1: Tool Switcher (`30px` pill) — hides SSH-only tools on Local Machine panes.
            let mut tool_capsule = h_flex()
                .h(px(TOOLBAR_CAPSULE_HEIGHT_PX))
                .px(px(3.0))
                .gap(px(2.0))
                .items_center()
                .rounded(px(RADIUS_PILL))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline);

            let tool_entries: Vec<(PaneTool, &str)> = [
                (PaneTool::Terminal, "terminal"),
                (PaneTool::Sftp, "sftp"),
                (PaneTool::Editor, "editor"),
                (PaneTool::Monitor, "monitor"),
                (PaneTool::RemoteDesktop, "remote_desktop"),
            ]
            .into_iter()
            .filter(|(tool, _)| pane.supports_tool(*tool))
            .collect();

            for (tool, key) in tool_entries {
                let cb = on_action.clone();
                let selected = pane.tool == tool;
                tool_capsule = tool_capsule.child(
                    div()
                        .id(gpui_kit::ElementId::Name(
                            format!("pane-{workspace_id}-{id}-{key}").into(),
                        ))
                        .h(px(24.0))
                        .px(px(9.0))
                        .flex()
                        .items_center()
                        .rounded(px(RADIUS_PILL))
                        .cursor_pointer()
                        .text_size(px(FONT_HELP_PX))
                        .font_weight(if selected {
                            gpui_kit::FontWeight::SEMIBOLD
                        } else {
                            gpui_kit::FontWeight::NORMAL
                        })
                        .bg(if selected {
                            palette.accent
                        } else {
                            gpui_kit::hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .text_color(if selected {
                            palette.on_accent
                        } else {
                            palette.ink_secondary
                        })
                        .hover(move |s| {
                            if selected {
                                s
                            } else {
                                s.bg(palette.row_hover).text_color(palette.ink_primary)
                            }
                        })
                        .on_click(move |_, window, cx| cb(PaneAction::Switch(id, tool), window, cx))
                        .child(i18n.text("workspace", key).to_string()),
                );
            }

            // Capsule 2: Split controls (`Split Right | Split Down | Snap Overlay`).
            let mut split_capsule = h_flex()
                .h(px(TOOLBAR_CAPSULE_HEIGHT_PX))
                .px(px(3.0))
                .gap(px(2.0))
                .items_center()
                .rounded(px(RADIUS_PILL))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline);

            for (axis, icon, key) in [
                (SplitAxis::Horizontal, "◫", "split_horizontal"),
                (SplitAxis::Vertical, "⬓", "split_vertical"),
            ] {
                let cb = on_action.clone();
                split_capsule = split_capsule.child(
                    div()
                        .id(gpui_kit::ElementId::Name(
                            format!("pane-{workspace_id}-{id}-{key}").into(),
                        ))
                        .h(px(24.0))
                        .px(px(7.0))
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .rounded(px(RADIUS_PILL))
                        .cursor_pointer()
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .hover(move |s| s.bg(palette.row_hover).text_color(palette.ink_primary))
                        .on_click(move |_, window, cx| cb(PaneAction::Split(id, axis), window, cx))
                        .child(icon)
                        .child(i18n.text("workspace", key).to_string()),
                );
            }

            let snap_cb = on_action.clone();
            split_capsule = split_capsule.child(
                div()
                    .id(gpui_kit::ElementId::Name(
                        format!("pane-{workspace_id}-{id}-snap").into(),
                    ))
                    .h(px(24.0))
                    .px(px(7.0))
                    .flex()
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .cursor_pointer()
                    .text_size(px(FONT_HELP_PX))
                    .bg(if show_overlay {
                        palette.accent_fill
                    } else {
                        gpui_kit::hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .text_color(if show_overlay {
                        palette.accent
                    } else {
                        palette.ink_secondary
                    })
                    .hover(move |s| s.bg(palette.row_hover).text_color(palette.ink_primary))
                    .on_click(move |_, window, cx| {
                        snap_cb(PaneAction::ToggleSplitOverlay(id), window, cx)
                    })
                    .child(format!("⊞ {}", i18n.text("workspace", "split_snap"))),
            );

            let mut toolbar = h_flex()
                .w_full()
                .min_h(px(38.0))
                .flex_wrap()
                .gap(px(SPACE_XS + 2.0))
                .items_center()
                .px(px(SPACE_SM))
                .py(px(SPACE_XS))
                .bg(if is_split && !is_active {
                    palette.surface_sunken.opacity(0.55)
                } else {
                    palette.window
                })
                .border_b(px(1.0))
                .border_color(if is_split && is_active {
                    palette.accent.opacity(0.45)
                } else {
                    palette.hairline
                })
                .when(is_split && !is_active, |bar| bar.opacity(0.74))
                .when(is_split && is_active, |bar| {
                    bar.child(
                        h_flex()
                            .h(px(22.0))
                            .px(px(8.0))
                            .gap(px(5.0))
                            .items_center()
                            .rounded(px(RADIUS_PILL))
                            .bg(palette.accent_fill)
                            .border(px(1.0))
                            .border_color(palette.accent.opacity(0.35))
                            .child(
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(palette.accent),
                            )
                            .child(
                                div()
                                    .text_size(px(FONT_HELP_PX - 0.5))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(palette.accent)
                                    .line_height(relative(1.0))
                                    .child(i18n.text("workspace", "active_pane").to_string()),
                            ),
                    )
                })
                .child(tool_capsule);

            // Inline zero-jitter ServerLoad strip on remote Terminal panes when Monitor has data.
            if pane.tool == PaneTool::Terminal
                && !pane.is_local
                && let Some(load) = inline_load
            {
                let cpu_color = if load.cpu_pct >= 75 {
                    palette.threshold_color(f64::from(load.cpu_pct))
                } else {
                    palette.ink_primary
                };
                let mem_color = if load.mem_pct >= 75 {
                    palette.threshold_color(f64::from(load.mem_pct))
                } else {
                    palette.ink_primary
                };
                toolbar = toolbar.child(
                    h_flex()
                        .h(px(TOOLBAR_CAPSULE_HEIGHT_PX))
                        .min_w(px(236.0))
                        .px(px(10.0))
                        .gap(px(8.0))
                        .items_center()
                        .rounded(px(RADIUS_PILL))
                        .bg(palette.pill)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .font_family("JetBrains Mono")
                        .text_size(px(FONT_HELP_PX))
                        .child(div().text_color(cpu_color).child(load.cpu_text.clone()))
                        .child(div().text_color(mem_color).child(load.mem_text.clone()))
                        .child(
                            div()
                                .text_color(palette.series_secondary)
                                .child(load.rx_text.clone()),
                        ),
                );
            }

            toolbar = toolbar.child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0)),
            );

            // Zero-height-cost connection status & Reconnect pill on the active pane toolbar
            // when a tab is Errored or Disconnected (details open cleanly in the floating toast).
            if id == active
                && let Some(status) = tab_status
            {
                match status {
                    TabStatus::Error(_) => {
                        let show_err_cb = on_action.clone();
                        let reconnect_cb = on_action.clone();
                        let mut pill = h_flex()
                            .h(px(TOOLBAR_CAPSULE_HEIGHT_PX))
                            .px(px(4.0))
                            .gap(px(4.0))
                            .items_center()
                            .rounded(px(RADIUS_PILL))
                            .bg(palette.surface)
                            .border(px(1.0))
                            .border_color(palette.danger.opacity(0.45))
                            .child(
                                h_flex()
                                    .id(gpui_kit::ElementId::Name(
                                        format!("pane-{workspace_id}-{id}-status-err").into(),
                                    ))
                                    .h(px(22.0))
                                    .px(px(7.0))
                                    .gap(px(5.0))
                                    .items_center()
                                    .rounded(px(RADIUS_PILL))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(palette.danger.opacity(0.12)))
                                    .on_click(move |_, window, cx| {
                                        show_err_cb(PaneAction::ShowTabError, window, cx)
                                    })
                                    .child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded(px(RADIUS_PILL))
                                            .bg(palette.danger),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(FONT_HELP_PX))
                                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                                            .text_color(palette.danger)
                                            .line_height(relative(1.0))
                                            .child(i18n.text("common", "status_error").to_string()),
                                    ),
                            );
                        if can_reconnect {
                            pill = pill.child(
                                h_flex()
                                    .id(gpui_kit::ElementId::Name(
                                        format!("pane-{workspace_id}-{id}-reconnect-err").into(),
                                    ))
                                    .h(px(22.0))
                                    .px(px(8.0))
                                    .gap(px(4.0))
                                    .items_center()
                                    .rounded(px(RADIUS_PILL))
                                    .bg(palette.accent)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(palette.accent_hover))
                                    .on_click(move |_, window, cx| {
                                        reconnect_cb(PaneAction::Reconnect, window, cx)
                                    })
                                    .child(ui_icon(IconName::RefreshCw, 11.0, palette.on_accent))
                                    .child(
                                        div()
                                            .text_size(px(FONT_HELP_PX))
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(palette.on_accent)
                                            .line_height(relative(1.0))
                                            .child(i18n.text("common", "reconnect").to_string()),
                                    ),
                            );
                        }
                        toolbar = toolbar.child(pill);
                    }
                    TabStatus::Disconnected => {
                        let reconnect_cb = on_action.clone();
                        let mut pill = h_flex()
                            .h(px(TOOLBAR_CAPSULE_HEIGHT_PX))
                            .px(px(4.0))
                            .gap(px(4.0))
                            .items_center()
                            .rounded(px(RADIUS_PILL))
                            .bg(palette.surface)
                            .border(px(1.0))
                            .border_color(palette.hairline)
                            .child(
                                h_flex()
                                    .h(px(22.0))
                                    .px(px(7.0))
                                    .gap(px(5.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded(px(RADIUS_PILL))
                                            .bg(palette.ink_tertiary),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(FONT_HELP_PX))
                                            .text_color(palette.ink_secondary)
                                            .line_height(relative(1.0))
                                            .child(
                                                i18n.text("common", "status_disconnected")
                                                    .to_string(),
                                            ),
                                    ),
                            );
                        if can_reconnect {
                            pill = pill.child(
                                h_flex()
                                    .id(gpui_kit::ElementId::Name(
                                        format!("pane-{workspace_id}-{id}-reconnect-disc").into(),
                                    ))
                                    .h(px(22.0))
                                    .px(px(8.0))
                                    .gap(px(4.0))
                                    .items_center()
                                    .rounded(px(RADIUS_PILL))
                                    .bg(palette.accent)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(palette.accent_hover))
                                    .on_click(move |_, window, cx| {
                                        reconnect_cb(PaneAction::Reconnect, window, cx)
                                    })
                                    .child(ui_icon(IconName::RefreshCw, 11.0, palette.on_accent))
                                    .child(
                                        div()
                                            .text_size(px(FONT_HELP_PX))
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(palette.on_accent)
                                            .line_height(relative(1.0))
                                            .child(i18n.text("common", "reconnect").to_string()),
                                    ),
                            );
                        }
                        toolbar = toolbar.child(pill);
                    }
                    TabStatus::Connected | TabStatus::Connecting => {}
                }
            }

            // Capsule 3: `[Snippets | Find]` quick actions on Terminal panes.
            if pane.tool == PaneTool::Terminal {
                let snippets_cb = on_action.clone();
                let find_cb = on_action.clone();
                toolbar = toolbar.child(
                    h_flex()
                        .h(px(TOOLBAR_CAPSULE_HEIGHT_PX))
                        .px(px(3.0))
                        .gap(px(2.0))
                        .items_center()
                        .rounded(px(RADIUS_PILL))
                        .bg(palette.surface)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .child(
                            div()
                                .id(gpui_kit::ElementId::Name(
                                    format!("pane-{workspace_id}-{id}-snippets").into(),
                                ))
                                .h(px(24.0))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .rounded(px(RADIUS_PILL))
                                .cursor_pointer()
                                .text_size(px(FONT_HELP_PX))
                                .font_weight(if snippets_drawer_open {
                                    gpui_kit::FontWeight::SEMIBOLD
                                } else {
                                    gpui_kit::FontWeight::NORMAL
                                })
                                .bg(if snippets_drawer_open {
                                    palette.accent_fill
                                } else {
                                    gpui_kit::hsla(0.0, 0.0, 0.0, 0.0)
                                })
                                .text_color(if snippets_drawer_open {
                                    palette.accent
                                } else {
                                    palette.ink_secondary
                                })
                                .hover(move |s| {
                                    if snippets_drawer_open {
                                        s
                                    } else {
                                        s.bg(palette.row_hover).text_color(palette.ink_primary)
                                    }
                                })
                                .on_click(move |_, window, cx| {
                                    snippets_cb(PaneAction::OpenSnippets, window, cx)
                                })
                                .child(i18n.text("workspace", "snippets").to_string()),
                        )
                        .child(
                            div()
                                .id(gpui_kit::ElementId::Name(
                                    format!("pane-{workspace_id}-{id}-find").into(),
                                ))
                                .h(px(24.0))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .rounded(px(RADIUS_PILL))
                                .cursor_pointer()
                                .text_size(px(FONT_HELP_PX))
                                .text_color(palette.ink_secondary)
                                .hover(move |s| {
                                    s.bg(palette.row_hover).text_color(palette.ink_primary)
                                })
                                .on_click(move |_, window, cx| {
                                    find_cb(PaneAction::ToggleFind, window, cx)
                                })
                                .child(i18n.text("workspace", "find").to_string()),
                        ),
                );
            }

            toolbar = toolbar.child(split_capsule);

            let focus = on_action.clone();
            if can_close {
                let close = on_action.clone();
                toolbar = toolbar.child(
                    div()
                        .id(gpui_kit::ElementId::Name(
                            format!("pane-{workspace_id}-{id}-close").into(),
                        ))
                        .h(px(CONTROL_HEIGHT_PX))
                        .w(px(CONTROL_HEIGHT_PX))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_PILL))
                        .cursor_pointer()
                        .bg(palette.surface)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .text_size(px(FONT_BODY_PX))
                        .text_color(palette.ink_secondary)
                        .hover(move |s| s.bg(palette.row_hover).text_color(palette.danger))
                        .on_click(move |_, window, cx| close(PaneAction::Close(id), window, cx))
                        .child("×"),
                );
            }

            let inactive_veil_color = if pane.tool == PaneTool::Terminal {
                palette.terminal_bg.opacity(0.24)
            } else {
                palette.window.opacity(0.18)
            };
            let pane_body = div()
                .relative()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .size_full()
                .overflow_hidden()
                .child(content(pane))
                .when(is_split && !is_active, |container| {
                    // Non-interactive surface-matched veil preserves solid terminal backgrounds
                    // across both Light and Dark themes while calming inactive split panes.
                    container.child(div().absolute().inset(px(0.0)).bg(inactive_veil_color))
                })
                .when(show_overlay, |container| {
                    container.child(render_split_snap_overlay(
                        workspace_id,
                        id,
                        on_action,
                        i18n,
                        palette,
                    ))
                });

            v_flex()
                .id(gpui_kit::ElementId::Name(
                    format!("workspace-{workspace_id}-pane-{id}").into(),
                ))
                .size_full()
                .overflow_hidden()
                .border(px(if is_split && is_active { 1.5 } else { 1.0 }))
                .border_color(if is_split && is_active {
                    palette.accent
                } else {
                    palette.hairline
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    focus(PaneAction::Select(id), window, cx)
                })
                .child(toolbar)
                .child(pane_body)
                .into_any_element()
        }
    }
}

fn render_split_snap_overlay(
    workspace_id: u64,
    pane_id: PaneId,
    on_action: &ValueCallback<PaneAction>,
    i18n: &I18n,
    palette: UiPalette,
) -> AnyElement {
    let make_zone = |placement: SplitPlacement, label_key: &str, id_suffix: &str| {
        let cb = on_action.clone();
        div()
            .id(gpui_kit::ElementId::Name(
                format!("snap-{workspace_id}-{pane_id}-{id_suffix}").into(),
            ))
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .flex_basis(relative(0.0))
            .min_h(px(48.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_LG))
            .bg(palette.accent_fill)
            .border(px(1.5))
            .border_color(palette.accent)
            .cursor_pointer()
            .text_size(px(FONT_BODY_PX))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(palette.accent)
            .hover(move |s| s.bg(palette.accent).text_color(palette.on_accent))
            .on_click(move |_, window, cx| {
                cb(PaneAction::SplitPlaced(pane_id, placement), window, cx)
            })
            .child(i18n.text("workspace", label_key).to_string())
    };

    let cancel_cb = on_action.clone();
    v_flex()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .p(px(12.0))
        .gap(px(8.0))
        .bg(palette.surface_sunken.opacity(0.72))
        .child(make_zone(SplitPlacement::Top, "split_top", "top"))
        .child(
            h_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .gap(px(8.0))
                .items_center()
                .child(make_zone(SplitPlacement::Left, "split_left", "left"))
                .child(
                    div()
                        .id(gpui_kit::ElementId::Name(
                            format!("snap-{workspace_id}-{pane_id}-cancel").into(),
                        ))
                        .h(px(CONTROL_HEIGHT_PX))
                        .px(px(14.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_PILL))
                        .bg(palette.surface_elevated)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .cursor_pointer()
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .hover(move |s| s.bg(palette.row_hover).text_color(palette.ink_primary))
                        .on_click(move |_, window, cx| {
                            cancel_cb(PaneAction::ToggleSplitOverlay(pane_id), window, cx)
                        })
                        .child(i18n.text("common", "cancel").to_string()),
                )
                .child(make_zone(SplitPlacement::Right, "split_right", "right")),
        )
        .child(make_zone(SplitPlacement::Bottom, "split_bottom", "bottom"))
        .with_animation(
            gpui_kit::ElementId::Name(
                format!("snap-overlay-reveal-{workspace_id}-{pane_id}").into(),
            ),
            page_arrival_animation(),
            |el, delta| el.opacity(delta),
        )
        .into_any_element()
}

/// Render the multi-tab SSH/local workspace and active terminal viewport.
#[allow(clippy::too_many_arguments)]
pub fn render_workspace_view(
    workspace_tabs: &[WorkspaceTabEntry],
    workspace_layouts: &HashMap<u64, WorkspaceLayout>,
    terminal_tabs: &[TerminalTab],
    active_tab_id: Option<u64>,
    active_terminal_id: Option<u64>,
    show_session_tabs: bool,
    redaction: PrivacyRedactionLevel,
    servers: &[ServerProfile],
    remote_desktops: &[RemoteDesktopProfile],
    pane_content: Option<AnyElement>,
    snippets_drawer: Option<AnyElement>,
    snippets_drawer_visible: bool,
    transfer_drawer: Option<AnyElement>,
    search_input: &Entity<InputState>,
    i18n: &I18n,
    callbacks: &WorkspaceCallbacks,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let palette = UiPalette::of(cx);

    if workspace_tabs.is_empty() {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .p(rems(1.5))
            .bg(palette.window)
            .child(
                div()
                    .text_size(px(FONT_BODY_PX))
                    .text_color(palette.ink_secondary)
                    .child(i18n.text("terminal", "no_tabs").to_string()),
            )
            .into_any_element();
    }

    let mut body = v_flex().size_full().bg(palette.window);

    // Conditional horizontal SessionTabStrip (`h=28px` capsule tabs) shown when the sidebar
    // is collapsed or when the user enables always-show session tabs.
    if show_session_tabs {
        let items = build_session_tab_items(workspace_tabs, workspace_layouts, active_tab_id);
        let mut tab_bar = h_flex()
            .w_full()
            .min_h(px(36.0))
            .px(px(SPACE_SM))
            .py(px(SPACE_XS))
            .gap(px(6.0))
            .items_center()
            .flex_wrap()
            .bg(palette.window)
            .border_b(px(1.0))
            .border_color(palette.hairline);

        for item in items {
            let tab_id = item.workspace_id;
            let active = item.is_active;
            let select_cb = callbacks.on_select_tab.clone();
            let close_cb = callbacks.on_close_tab.clone();
            let group_name: gpui_kit::SharedString = format!("session-tab-grp-{tab_id}").into();

            // Resolve display title and privacy masking without mutating stored data.
            let display_title = resolve_workspace_tab_title(&item, servers, remote_desktops);
            let hide_title = should_mask_remote_title(redaction, item.is_local, &display_title);

            let attention_dot = match &item.status {
                TabStatus::Connecting => Some(palette.warning),
                TabStatus::Disconnected => Some(palette.ink_tertiary),
                TabStatus::Error(_) => Some(palette.danger),
                TabStatus::Connected => None,
            };

            let tab_icon = if item.is_local {
                IconName::Terminal
            } else if item
                .panes
                .first()
                .is_some_and(|pane| pane.tool == PaneTool::RemoteDesktop)
            {
                IconName::Monitor
            } else {
                IconName::Server
            };

            if item.is_split {
                let axis_cb = callbacks.on_toggle_split_axis.clone();
                let axis_glyph = match item.root_axis {
                    Some(SplitAxis::Vertical) => "↕",
                    _ => "↔",
                };
                let mut split_capsule = h_flex()
                    .id(gpui_kit::ElementId::Name(
                        format!("workspace-tab-{tab_id}").into(),
                    ))
                    .group(group_name.clone())
                    .h(px(CONTROL_HEIGHT_PX))
                    .pl(px(8.0))
                    .pr(px(4.0))
                    .gap(px(4.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(if active {
                        palette.surface_elevated
                    } else {
                        palette.surface
                    })
                    .border(px(1.0))
                    .border_color(if active {
                        palette.hairline
                    } else {
                        palette.hairline.opacity(0.65)
                    })
                    .when(active, |el| el.shadow(palette.pill_shadow()))
                    .child(ui_icon(
                        tab_icon,
                        12.0,
                        if active {
                            palette.accent
                        } else {
                            palette.ink_tertiary
                        },
                    ));

                if let Some(color) = attention_dot {
                    split_capsule = split_capsule.child(
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(RADIUS_PILL))
                            .bg(color),
                    );
                }

                split_capsule = split_capsule.child(
                    div()
                        .px(px(5.0))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            select_cb(tab_id, window, cx)
                        })
                        .child(render_redactable_text(
                            &display_title,
                            hide_title,
                            FONT_HELP_PX,
                            if active {
                                palette.ink_primary
                            } else {
                                palette.ink_secondary
                            },
                            active,
                            palette,
                        )),
                );

                for pane in &item.panes {
                    let pane_id = pane.id;
                    let pane_active = active && item.active_pane_id == Some(pane_id);
                    let select_pane_cb = callbacks.on_select_pane.clone();
                    let tool_label = i18n
                        .text("workspace", pane_tool_locale_key(pane.tool))
                        .to_string();
                    split_capsule = split_capsule.child(
                        div()
                            .id(gpui_kit::ElementId::Name(
                                format!("tab-{tab_id}-pane-{pane_id}").into(),
                            ))
                            .h(px(20.0))
                            .px(px(6.0))
                            .flex()
                            .items_center()
                            .rounded(px(RADIUS_PILL))
                            .cursor_pointer()
                            .text_size(px(FONT_AXIS_PX))
                            .font_weight(if pane_active {
                                gpui_kit::FontWeight::SEMIBOLD
                            } else {
                                gpui_kit::FontWeight::NORMAL
                            })
                            .bg(if pane_active {
                                palette.row_selected
                            } else {
                                palette.surface_sunken
                            })
                            .text_color(if pane_active {
                                palette.accent
                            } else {
                                palette.ink_secondary
                            })
                            .on_click(move |_, window, cx| {
                                select_pane_cb((tab_id, pane_id), window, cx)
                            })
                            .child(tool_label),
                    );
                }

                // Compact split-orientation toggle pill.
                split_capsule = split_capsule
                    .child(
                        div()
                            .id(gpui_kit::ElementId::Name(
                                format!("tab-{tab_id}-toggle-axis").into(),
                            ))
                            .h(px(20.0))
                            .px(px(5.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(RADIUS_SM))
                            .cursor_pointer()
                            .bg(palette.pill)
                            .border(px(1.0))
                            .border_color(palette.hairline)
                            .text_size(px(FONT_AXIS_PX))
                            .text_color(palette.ink_secondary)
                            .hover(move |s| s.bg(palette.row_hover).text_color(palette.ink_primary))
                            .on_click(move |_, window, cx| axis_cb(tab_id, window, cx))
                            .child(axis_glyph),
                    )
                    // Width-stable opacity-toggled close button.
                    .child(
                        div()
                            .id(gpui_kit::ElementId::Name(
                                format!("close-tab-{tab_id}").into(),
                            ))
                            .w(px(18.0))
                            .h(px(18.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(RADIUS_PILL))
                            .cursor_pointer()
                            .text_size(px(FONT_BODY_PX))
                            .text_color(palette.ink_secondary)
                            .opacity(if active { 0.85 } else { 0.0 })
                            .group_hover(group_name.clone(), |s| s.opacity(1.0))
                            .hover(move |s| s.bg(palette.row_hover).text_color(palette.danger))
                            .on_click(move |_, window, cx| close_cb(tab_id, window, cx))
                            .child("×"),
                    );

                tab_bar = tab_bar.child(split_capsule);
            } else {
                tab_bar = tab_bar.child(
                    h_flex()
                        .id(gpui_kit::ElementId::Name(
                            format!("workspace-tab-{tab_id}").into(),
                        ))
                        .group(group_name.clone())
                        .h(px(CONTROL_HEIGHT_PX))
                        .pl(px(9.0))
                        .pr(px(4.0))
                        .gap(px(6.0))
                        .items_center()
                        .rounded(px(RADIUS_PILL))
                        .cursor_pointer()
                        .bg(if active {
                            palette.surface_elevated
                        } else {
                            palette.surface
                        })
                        .border(px(1.0))
                        .border_color(if active {
                            palette.hairline
                        } else {
                            palette.hairline.opacity(0.65)
                        })
                        .when(active, |el| el.shadow(palette.pill_shadow()))
                        .when(!active, |el| {
                            el.hover(move |s| s.bg(palette.surface_elevated))
                        })
                        .on_click(move |_event, window, cx| select_cb(tab_id, window, cx))
                        .child(ui_icon(
                            tab_icon,
                            12.0,
                            if active {
                                palette.accent
                            } else {
                                palette.ink_tertiary
                            },
                        ))
                        .when_some(attention_dot, |row, color| {
                            row.child(
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(color),
                            )
                        })
                        .child(render_redactable_text(
                            &display_title,
                            hide_title,
                            FONT_HELP_PX,
                            if active {
                                palette.ink_primary
                            } else {
                                palette.ink_secondary
                            },
                            active,
                            palette,
                        ))
                        // Width-stable close button: always mounted at 18px, opacity toggles on hover.
                        .child(
                            div()
                                .id(gpui_kit::ElementId::Name(
                                    format!("close-tab-{tab_id}").into(),
                                ))
                                .w(px(18.0))
                                .h(px(18.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(RADIUS_PILL))
                                .cursor_pointer()
                                .text_size(px(FONT_BODY_PX))
                                .text_color(palette.ink_secondary)
                                .opacity(if active { 0.85 } else { 0.0 })
                                .group_hover(group_name, |s| s.opacity(1.0))
                                .hover(move |s| s.bg(palette.row_hover).text_color(palette.danger))
                                .on_click(move |_, window, cx| close_cb(tab_id, window, cx))
                                .child("×"),
                        ),
                );
            }
        }
        body = body.child(tab_bar);
    }

    // Always-Dark Terminal Scrollback Find bar (`terminal_bg` + `terminal_fg` + `accent` match badge).
    if let Some(tab) =
        active_terminal_id.and_then(|id| terminal_tabs.iter().find(|tab| tab.id == id))
        && tab.search_open
    {
        let has_matches = !tab.search_matches.is_empty();
        let match_label = if !has_matches {
            i18n.text("terminal", "no_matches").to_string()
        } else {
            let current = (tab.search_index + 1).to_string();
            let total = tab.search_matches.len().to_string();
            i18n.format(
                "terminal",
                "matches_count",
                &[("current", &current), ("total", &total)],
            )
        };
        let search_cb = callbacks.on_run_search.clone();
        let prev_cb = callbacks.on_prev_match.clone();
        let next_cb = callbacks.on_next_match.clone();
        let close_search_cb = callbacks.on_close_search.clone();
        body = body.child(
            h_flex()
                .w_full()
                .px(px(10.0))
                .py(px(6.0))
                .gap(px(6.0))
                .items_center()
                .bg(palette.terminal_bg)
                .text_color(palette.terminal_fg)
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .rounded(px(RADIUS_MD))
                        .border(px(1.0))
                        .border_color(palette.accent)
                        .child(Input::new(search_input)),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(RADIUS_SM))
                        .bg(if has_matches {
                            palette.accent_fill
                        } else {
                            palette.surface_sunken.opacity(0.25)
                        })
                        .font_family("JetBrains Mono")
                        .text_size(px(FONT_LABEL_PX))
                        .text_color(if has_matches {
                            palette.accent
                        } else {
                            palette.terminal_fg.opacity(0.7)
                        })
                        .child(match_label),
                )
                .child(
                    div()
                        .id("term-search-prev")
                        .h(px(CONTROL_HEIGHT_PX))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .rounded(px(RADIUS_MD))
                        .cursor_pointer()
                        .border(px(1.0))
                        .border_color(palette.terminal_fg.opacity(0.22))
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.terminal_fg)
                        .hover(move |s| s.bg(palette.accent_fill))
                        .on_click(move |_event, window, cx| prev_cb(window, cx))
                        .child(i18n.text("terminal", "prev_match").to_string()),
                )
                .child(
                    div()
                        .id("term-search-next")
                        .h(px(CONTROL_HEIGHT_PX))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .rounded(px(RADIUS_MD))
                        .cursor_pointer()
                        .border(px(1.0))
                        .border_color(palette.terminal_fg.opacity(0.22))
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.terminal_fg)
                        .hover(move |s| s.bg(palette.accent_fill))
                        .on_click(move |_event, window, cx| next_cb(window, cx))
                        .child(i18n.text("terminal", "next_match").to_string()),
                )
                .child(
                    div()
                        .id("term-search-run")
                        .h(px(CONTROL_HEIGHT_PX))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .rounded(px(RADIUS_MD))
                        .cursor_pointer()
                        .bg(palette.accent)
                        .text_size(px(FONT_HELP_PX))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(palette.on_accent)
                        .on_click(move |_event, window, cx| search_cb(window, cx))
                        .child(i18n.text("common", "search").to_string()),
                )
                .child(
                    div()
                        .id("term-search-close")
                        .h(px(CONTROL_HEIGHT_PX))
                        .w(px(CONTROL_HEIGHT_PX))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_MD))
                        .cursor_pointer()
                        .text_size(px(FONT_BODY_PX))
                        .text_color(palette.terminal_fg)
                        .hover(move |s| s.bg(palette.accent_fill))
                        .on_click(move |_event, window, cx| close_search_cb(window, cx))
                        .child("×"),
                )
                .with_animation(
                    "terminal-find-bar-reveal",
                    page_arrival_animation(),
                    |el, delta| el.opacity(delta),
                ),
        );
    }

    let drawer_progress = gpui_kit::base::motion::transition(
        "workspace-quick-snippets-drawer",
        if snippets_drawer_visible && snippets_drawer.is_some() {
            1.0_f32
        } else {
            0.0_f32
        },
        gpui_kit::base::motion::Transition::new(Duration::from_millis(DURATION_MOVE_MS))
            .ease(ease_arrival),
        window,
        cx,
    )
    .clamp(0.0, 1.0);

    if let Some(view) = pane_content {
        let mut center_row = h_flex()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .flex_basis(relative(0.0))
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .size_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(view),
            );
        if drawer_progress > 0.005
            && let Some(drawer) = snippets_drawer
        {
            center_row = center_row.child(
                div()
                    .h_full()
                    .w(px(QUICK_SNIPPETS_DRAWER_WIDTH_PX * drawer_progress))
                    .flex_none()
                    .overflow_hidden()
                    .opacity(drawer_progress)
                    .child(
                        div()
                            .w(px(QUICK_SNIPPETS_DRAWER_WIDTH_PX))
                            .h_full()
                            .child(drawer),
                    ),
            );
        }
        body = body.child(center_row);
    }

    if let Some(drawer) = transfer_drawer {
        body = body.child(drawer);
    }

    body.into_any_element()
}

fn resolve_workspace_tab_title(
    item: &SessionTabItem,
    _servers: &[ServerProfile],
    _remote_desktops: &[RemoteDesktopProfile],
) -> String {
    if item.is_local {
        compact_session_title(&item.title)
    } else {
        item.title.clone()
    }
}

#[cfg(test)]
mod tests {
    use domain::model::{CpuUsage, MemoryUsage, NetworkInterfaceRate, ServerId};

    use super::*;
    use crate::app::state::WorkspaceTabTarget;

    fn sample_with(cpu: f32, used_kib: u64, total_kib: u64, rx_bps: f64) -> MonitorSample {
        MonitorSample {
            cpu: CpuUsage {
                total_percent: cpu,
                ..CpuUsage::default()
            },
            memory: MemoryUsage {
                used_kib,
                total_kib,
                ..MemoryUsage::default()
            },
            network: vec![NetworkInterfaceRate {
                interface: "eth0".into(),
                rx_bytes_per_sec: rx_bps,
                tx_bytes_per_sec: 0.0,
            }],
            ..MonitorSample::default()
        }
    }

    #[test]
    fn inline_server_load_keeps_fixed_character_width_across_ranges() {
        let cases = [
            sample_with(0.0, 0, 1000, 0.0),
            sample_with(7.2, 120, 1000, 512.0),
            sample_with(45.4, 512, 1000, 15.0 * 1024.0),
            sample_with(89.6, 850, 1000, 1.2 * 1024.0 * 1024.0),
            sample_with(100.0, 1000, 1000, 2.5 * 1024.0 * 1024.0 * 1024.0),
        ];
        let rendered: Vec<InlineServerLoadDisplay> =
            cases.iter().map(format_inline_server_load).collect();
        let expected_chars = rendered[0].formatted.chars().count();
        for item in &rendered {
            assert_eq!(
                item.formatted.chars().count(),
                expected_chars,
                "fixed width violated for {:?}",
                item.formatted
            );
        }
        assert_eq!(rendered[0].cpu_pct, 0);
        assert_eq!(rendered[4].cpu_pct, 100);
        assert_eq!(rendered[4].mem_pct, 100);
        assert!(rendered[3].rx_text.contains("MiB/s"));
        assert!(rendered[4].rx_text.contains("GiB/s"));
    }

    #[test]
    fn session_tab_items_group_split_panes_and_expose_root_axis() {
        let server_id = ServerId::generate();
        let tabs = vec![
            WorkspaceTabEntry {
                id: 1,
                target: WorkspaceTabTarget::Remote {
                    server_id,
                    is_ephemeral: false,
                },
                title: "prod-api".into(),
                status: TabStatus::Connected,
            },
            WorkspaceTabEntry {
                id: 2,
                target: WorkspaceTabTarget::Remote {
                    server_id: ServerId::generate(),
                    is_ephemeral: false,
                },
                title: "staging".into(),
                status: TabStatus::Connecting,
            },
        ];
        let mut layouts = HashMap::new();
        let mut split_layout = WorkspaceLayout::new_with_kind(1, false);
        let monitor_pane = split_layout
            .split(1, SplitAxis::Horizontal, PaneTool::Monitor)
            .expect("split monitor");
        layouts.insert(1, split_layout);
        layouts.insert(2, WorkspaceLayout::new_with_kind(2, false));

        let items = build_session_tab_items(&tabs, &layouts, Some(1));
        assert_eq!(items.len(), 2);
        assert!(items[0].is_active);
        assert!(items[0].is_split);
        assert_eq!(items[0].root_axis, Some(SplitAxis::Horizontal));
        assert_eq!(items[0].panes.len(), 2);
        assert_eq!(items[0].active_pane_id, Some(monitor_pane));

        assert!(!items[1].is_active);
        assert!(!items[1].is_split);
        assert_eq!(items[1].root_axis, None);
        assert_eq!(items[1].panes.len(), 1);
        assert_eq!(
            resolve_workspace_tab_title(
                &SessionTabItem {
                    workspace_id: 1,
                    title: r"C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe".into(),
                    status: TabStatus::Connected,
                    is_active: true,
                    is_local: true,
                    is_split: false,
                    root_axis: None,
                    active_pane_id: None,
                    panes: Vec::new(),
                },
                &[],
                &[],
            ),
            "PowerShell"
        );
    }
}
