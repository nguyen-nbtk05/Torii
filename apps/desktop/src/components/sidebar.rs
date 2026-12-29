//! Three-zone collapsible desktop sidebar aligned with `DESIGN.md`:
//!
//! 1. Top brand + quick action bar (`Ctrl+K` Command Palette + `+` New Session + `Ctrl+B` collapse).
//! 2. Scrollable **Open Sessions** grouped by Host (`Local Machine` pinned first, `1.5px`
//!    `SplitBracket` for split panes, quiet-by-default status indicators, width-stable `×` close,
//!    and `Ctrl+1..9` shortcut badges when holding `Ctrl`).
//! 3. Floating **Closed Tab Undo** notice + collapsible bottom **Library** (full rows with counts
//!    toggling to compact icon strip) + Sync/Vault/Settings **Footer**.

use std::collections::HashMap;

use domain::model::{RemoteDesktopProfile, ServerProfile};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, ElementId, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, relative,
};

use crate::app::i18n::I18n;
use crate::app::state::{
    ClosedWorkspaceEntry, NavSection, SyncUiState, TabStatus, WorkspaceTabEntry, WorkspaceTabTarget,
};
use crate::app::vault_store::VaultUiStatus;
use crate::app::workspace::{PaneId, PaneTool, WorkspaceLayout};
use crate::components::privacy::{PrivacyRedactionLevel, render_redactable_text};
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::{
    CONTROL_HEIGHT_PX, FONT_BODY_PX, FONT_HELP_PX, FONT_LABEL_PX, FONT_TITLE_PX, RADIUS_LG,
    RADIUS_MD, RADIUS_PILL, RADIUS_XS, SIDEBAR_COLLAPSED_PX, SIDEBAR_DEFAULT_PX, SPACE_SM,
    SPACE_XS, UiPalette,
};

/// Live item counts shown beside Library rows when expanded.
#[derive(Debug, Clone, Copy, Default)]
pub struct LibraryCounts {
    pub servers: usize,
    pub identities: usize,
    pub snippets: usize,
    pub port_forwards: usize,
    pub remote_desktops: usize,
}

/// Host group containing one or more open workspace tabs (`Local Machine` always pinned first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSessionGroup {
    pub key: String,
    pub title: String,
    pub is_local: bool,
    pub redact_title: bool,
    pub workspaces: Vec<SidebarWorkspaceItem>,
}

/// One open workspace entry inside a [`HostSessionGroup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarWorkspaceItem {
    pub workspace_id: u64,
    pub title: String,
    pub status: TabStatus,
    pub is_local: bool,
    pub shortcut_slot: Option<usize>,
    pub split_panes: Vec<(PaneId, PaneTool)>,
}

/// Return whether a tab status warrants a visible row-end indicator (quiet when healthy connected).
pub fn is_notable_tab_status(status: &TabStatus) -> bool {
    !matches!(status, TabStatus::Connected)
}

/// Group open workspace tabs by host with `Local Machine` always pinned first.
pub fn group_open_sessions(
    tabs: &[WorkspaceTabEntry],
    layouts: &HashMap<u64, WorkspaceLayout>,
    servers: &[ServerProfile],
    remote_desktops: &[RemoteDesktopProfile],
    local_title: &str,
) -> Vec<HostSessionGroup> {
    let mut local_group: Option<HostSessionGroup> = None;
    let mut host_order: Vec<String> = Vec::new();
    let mut host_map: HashMap<String, HostSessionGroup> = HashMap::new();

    for (idx, tab) in tabs.iter().enumerate() {
        let shortcut_slot = (idx < 9).then_some(idx + 1);
        let split_panes = layouts
            .get(&tab.id)
            .filter(|layout| layout.is_split())
            .map(|layout| {
                layout
                    .leaf_panes()
                    .into_iter()
                    .map(|pane| (pane.id, pane.tool))
                    .collect()
            })
            .unwrap_or_default();

        let item = SidebarWorkspaceItem {
            workspace_id: tab.id,
            title: tab.title.clone(),
            status: tab.status.clone(),
            is_local: tab.target.is_local(),
            shortcut_slot,
            split_panes,
        };

        match &tab.target {
            WorkspaceTabTarget::Local { .. } => {
                let group = local_group.get_or_insert_with(|| HostSessionGroup {
                    key: "local".into(),
                    title: local_title.to_string(),
                    is_local: true,
                    redact_title: false,
                    workspaces: Vec::new(),
                });
                group.workspaces.push(item);
            }
            WorkspaceTabTarget::Remote { server_id, .. } => {
                let key = format!("server-{server_id}");
                let group_title = servers
                    .iter()
                    .find(|s| s.id == *server_id)
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| tab.title.clone());
                if !host_map.contains_key(&key) {
                    host_order.push(key.clone());
                    host_map.insert(
                        key.clone(),
                        HostSessionGroup {
                            key: key.clone(),
                            title: group_title,
                            is_local: false,
                            redact_title: true,
                            workspaces: Vec::new(),
                        },
                    );
                }
                if let Some(group) = host_map.get_mut(&key) {
                    group.workspaces.push(item);
                }
            }
            WorkspaceTabTarget::RemoteDesktop { profile_id } => {
                let key = format!("rd-{profile_id}");
                let group_title = remote_desktops
                    .iter()
                    .find(|p| p.id == *profile_id)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| tab.title.clone());
                if !host_map.contains_key(&key) {
                    host_order.push(key.clone());
                    host_map.insert(
                        key.clone(),
                        HostSessionGroup {
                            key: key.clone(),
                            title: group_title,
                            is_local: false,
                            redact_title: true,
                            workspaces: Vec::new(),
                        },
                    );
                }
                if let Some(group) = host_map.get_mut(&key) {
                    group.workspaces.push(item);
                }
            }
        }
    }

    let mut groups = Vec::with_capacity(host_order.len() + usize::from(local_group.is_some()));
    if let Some(local) = local_group {
        groups.push(local);
    }
    for key in host_order {
        if let Some(group) = host_map.remove(&key) {
            groups.push(group);
        }
    }
    groups
}

/// Inputs required to render the three-zone collapsible left sidebar.
pub struct SidebarProps<'a> {
    pub active: NavSection,
    pub collapsed: bool,
    pub library_compact: bool,
    pub ctrl_held: bool,
    pub redaction: PrivacyRedactionLevel,
    pub workspace_tabs: &'a [WorkspaceTabEntry],
    pub workspace_layouts: &'a HashMap<u64, WorkspaceLayout>,
    pub active_tab_id: Option<u64>,
    pub servers: &'a [ServerProfile],
    pub remote_desktops: &'a [RemoteDesktopProfile],
    pub library_counts: LibraryCounts,
    pub closed_tab_undo: Option<&'a ClosedWorkspaceEntry>,
    pub sync_enabled: bool,
    pub sync_ui: &'a SyncUiState,
    pub i18n: &'a I18n,
    pub vault_status: VaultUiStatus,
    pub on_select: ValueCallback<NavSection>,
    pub on_select_workspace: ValueCallback<u64>,
    pub on_select_pane: ValueCallback<(u64, PaneId)>,
    pub on_close_workspace: ValueCallback<u64>,
    pub on_reopen_closed_tab: ActionCallback,
    pub on_dismiss_closed_tab: ActionCallback,
    pub on_toggle_collapse: ActionCallback,
    pub on_toggle_library_compact: ActionCallback,
    pub on_open_command_palette: ActionCallback,
    pub on_open_new_session: ActionCallback,
    pub on_vault_action: ActionCallback,
    pub on_sync_action: ActionCallback,
}

/// Render the floating Closed Tab Undo notice (used above Library or bottom-left when collapsed).
pub fn render_closed_tab_undo(
    entry: &ClosedWorkspaceEntry,
    redaction: PrivacyRedactionLevel,
    i18n: &I18n,
    on_reopen: ActionCallback,
    on_dismiss: ActionCallback,
    cx: &App,
) -> AnyElement {
    let palette = UiPalette::of(cx);
    let hidden = !entry.target.is_local() && redaction.hides_names();
    h_flex()
        .id("closed-tab-undo-notice")
        .w_full()
        .px(px(SPACE_SM))
        .py(px(6.0))
        .gap(px(SPACE_XS))
        .items_center()
        .justify_between()
        .rounded(px(RADIUS_LG))
        .bg(palette.surface_elevated)
        .border(px(1.0))
        .border_color(palette.hairline)
        .child(
            h_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .gap(px(SPACE_XS))
                .items_center()
                .overflow_hidden()
                .child(
                    div()
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .flex_none()
                        .child(i18n.text("sidebar", "closed_prefix").to_string()),
                )
                .child(render_redactable_text(
                    &entry.title,
                    hidden,
                    FONT_HELP_PX,
                    palette.ink_primary,
                    true,
                    palette,
                )),
        )
        .child(
            h_flex()
                .gap(px(2.0))
                .items_center()
                .flex_none()
                .child(
                    Button::new("undo-reopen-tab")
                        .ghost()
                        .label(i18n.text("sidebar", "reopen"))
                        .on_click(move |_ev, window, cx| on_reopen(window, cx)),
                )
                .child(
                    Button::new("undo-dismiss-tab")
                        .ghost()
                        .label("×")
                        .on_click(move |_ev, window, cx| on_dismiss(window, cx)),
                ),
        )
        .into_any_element()
}

/// Render the three-zone collapsible left sidebar.
pub fn render_sidebar(props: SidebarProps<'_>, cx: &App) -> impl IntoElement + use<> {
    let SidebarProps {
        active,
        collapsed,
        library_compact,
        ctrl_held,
        redaction,
        workspace_tabs,
        workspace_layouts,
        active_tab_id,
        servers,
        remote_desktops,
        library_counts,
        closed_tab_undo,
        sync_enabled,
        sync_ui,
        i18n,
        vault_status,
        on_select,
        on_select_workspace,
        on_select_pane,
        on_close_workspace,
        on_reopen_closed_tab,
        on_dismiss_closed_tab,
        on_toggle_collapse,
        on_toggle_library_compact,
        on_open_command_palette,
        on_open_new_session,
        on_vault_action,
        on_sync_action,
    } = props;

    let palette = UiPalette::of(cx);
    let width = if collapsed {
        px(SIDEBAR_COLLAPSED_PX)
    } else {
        px(SIDEBAR_DEFAULT_PX)
    };

    // Zone 1: Brand header + top quick bar (Ctrl+K Command Palette & + New Session).
    let brand_row = h_flex()
        .w_full()
        .h(px(CONTROL_HEIGHT_PX))
        .items_center()
        .justify_between()
        .child(
            h_flex()
                .gap(px(SPACE_SM))
                .items_center()
                .child(render_torii_mark(palette.accent, 18.0))
                .when(!collapsed, |el| {
                    el.child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(palette.ink_primary)
                            .child(i18n.text("app", "name").to_string()),
                    )
                }),
        )
        .child(
            Button::new("toggle-sidebar")
                .ghost()
                .label(if collapsed { "»" } else { "«" })
                .on_click(move |_ev, window, cx| on_toggle_collapse(window, cx)),
        );

    let quick_bar = if collapsed {
        v_flex()
            .w_full()
            .gap(px(SPACE_XS))
            .items_center()
            .child(
                h_flex()
                    .id("sidebar-quick-cmd-collapsed")
                    .w(px(32.0))
                    .h(px(CONTROL_HEIGHT_PX))
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_MD))
                    .bg(palette.surface)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .cursor_pointer()
                    .on_click(move |_ev, window, cx| on_open_command_palette(window, cx))
                    .child(
                        Icon::empty()
                            .path("icons/search.svg")
                            .size(px(14.0))
                            .text_color(palette.ink_secondary),
                    ),
            )
            .child(
                h_flex()
                    .id("sidebar-quick-new-collapsed")
                    .w(px(32.0))
                    .h(px(CONTROL_HEIGHT_PX))
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_MD))
                    .bg(palette.accent)
                    .cursor_pointer()
                    .on_click(move |_ev, window, cx| on_open_new_session(window, cx))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(palette.on_accent)
                            .child("+"),
                    ),
            )
            .into_any_element()
    } else {
        h_flex()
            .w_full()
            .h(px(CONTROL_HEIGHT_PX))
            .gap(px(SPACE_XS))
            .items_center()
            .child(
                h_flex()
                    .id("sidebar-quick-cmd")
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .h(px(CONTROL_HEIGHT_PX))
                    .px(px(SPACE_SM))
                    .gap(px(SPACE_XS))
                    .items_center()
                    .justify_between()
                    .rounded(px(RADIUS_MD))
                    .bg(palette.surface)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| on_open_command_palette(window, cx))
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(i18n.text("sidebar", "quick_jump").to_string()),
                    )
                    .child(
                        div()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_XS))
                            .bg(palette.surface_sunken)
                            .text_size(px(10.0))
                            .text_color(palette.ink_tertiary)
                            .child("Ctrl+K"),
                    ),
            )
            .child(
                h_flex()
                    .id("sidebar-quick-new")
                    .w(px(CONTROL_HEIGHT_PX))
                    .h(px(CONTROL_HEIGHT_PX))
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_MD))
                    .bg(palette.surface)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| on_open_new_session(window, cx))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(palette.ink_primary)
                            .child("+"),
                    ),
            )
            .into_any_element()
    };

    // Zone 2: Scrollable Open Sessions grouped by Host.
    let session_groups = group_open_sessions(
        workspace_tabs,
        workspace_layouts,
        servers,
        remote_desktops,
        i18n.text("local", "title"),
    );

    let mut sessions_section = v_flex()
        .w_full()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0))
        .gap(px(SPACE_XS))
        .overflow_hidden();

    if !collapsed {
        sessions_section = sessions_section.child(
            div()
                .px(px(SPACE_SM))
                .pt(px(2.0))
                .text_size(px(FONT_LABEL_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(i18n.text("sidebar", "open_sessions").to_uppercase()),
        );
    }

    let mut sessions_list = v_flex().w_full().gap(px(SPACE_XS));
    if session_groups.is_empty() && !collapsed {
        sessions_list = sessions_list.child(
            div()
                .px(px(SPACE_SM))
                .py(px(6.0))
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_tertiary)
                .child(i18n.text("sidebar", "no_open_sessions").to_string()),
        );
    } else {
        for group in &session_groups {
            if !collapsed {
                sessions_list = sessions_list.child(
                    h_flex()
                        .w_full()
                        .px(px(SPACE_SM))
                        .pt(px(4.0))
                        .gap(px(SPACE_XS))
                        .items_center()
                        .child(
                            Icon::empty()
                                .path(if group.is_local {
                                    "icons/square-terminal.svg"
                                } else {
                                    "icons/server.svg"
                                })
                                .size(px(12.0))
                                .text_color(palette.ink_tertiary),
                        )
                        .child(render_redactable_text(
                            &group.title,
                            group.redact_title && redaction.hides_names(),
                            FONT_HELP_PX,
                            palette.ink_secondary,
                            true,
                            palette,
                        )),
                );
            }

            for ws in &group.workspaces {
                let ws_id = ws.workspace_id;
                let is_selected = active == NavSection::Workspace && active_tab_id == Some(ws_id);
                let select_ws = on_select_workspace.clone();
                let close_ws = on_close_workspace.clone();

                let status_badge: Option<AnyElement> = if is_notable_tab_status(&ws.status) {
                    let (dot_color, glyph) = match &ws.status {
                        TabStatus::Connecting => (palette.warning, "…"),
                        TabStatus::Disconnected => (palette.ink_tertiary, "○"),
                        TabStatus::Error(_) => (palette.danger, "!"),
                        TabStatus::Connected => (palette.success, ""),
                    };
                    Some(
                        div()
                            .w(px(14.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.0))
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(dot_color)
                            .child(glyph)
                            .into_any_element(),
                    )
                } else {
                    None
                };

                let row = h_flex()
                    .id(ElementId::Name(format!("sidebar-ws-{ws_id}").into()))
                    .w_full()
                    .h(px(CONTROL_HEIGHT_PX))
                    .px(px(SPACE_SM))
                    .gap(px(SPACE_XS))
                    .items_center()
                    .when(collapsed, |el| el.justify_center())
                    .rounded(px(RADIUS_MD))
                    .cursor_pointer()
                    .when(is_selected, |el| el.bg(palette.row_selected))
                    .hover(move |s| s.bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| select_ws(ws_id, window, cx))
                    .child(if ctrl_held && let Some(slot) = ws.shortcut_slot {
                        div()
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(RADIUS_XS))
                            .bg(palette.accent)
                            .text_size(px(10.0))
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(palette.on_accent)
                            .child(slot.to_string())
                            .into_any_element()
                    } else {
                        Icon::empty()
                            .path(if ws.is_local {
                                "icons/square-terminal.svg"
                            } else {
                                "icons/terminal.svg"
                            })
                            .size(px(14.0))
                            .text_color(if is_selected {
                                palette.accent
                            } else {
                                palette.ink_secondary
                            })
                            .into_any_element()
                    })
                    .when(!collapsed, |el| {
                        el.child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .overflow_hidden()
                                .child(render_redactable_text(
                                    &ws.title,
                                    !ws.is_local && redaction.hides_names(),
                                    FONT_BODY_PX,
                                    palette.ink_primary,
                                    is_selected,
                                    palette,
                                )),
                        )
                        .children(status_badge)
                        .child(
                            div()
                                .id(ElementId::Name(format!("sidebar-ws-close-{ws_id}").into()))
                                .w(px(18.0))
                                .h(px(18.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(RADIUS_XS))
                                .opacity(if is_selected { 0.85 } else { 0.35 })
                                .hover(move |s| s.opacity(1.0).bg(palette.surface_sunken))
                                .text_size(px(12.0))
                                .text_color(palette.ink_secondary)
                                .on_click(move |_ev, window, cx| {
                                    cx.stop_propagation();
                                    close_ws(ws_id, window, cx);
                                })
                                .child("×"),
                        )
                    });

                sessions_list = sessions_list.child(row);

                // SplitBracket joining split-pane siblings under the workspace row.
                if !collapsed && !ws.split_panes.is_empty() {
                    let active_pane = workspace_layouts.get(&ws_id).map(|l| l.active);
                    let mut bracket = v_flex()
                        .ml(px(14.0))
                        .pl(px(SPACE_SM))
                        .gap(px(2.0))
                        .border_l(px(1.5))
                        .border_color(if is_selected {
                            palette.accent.opacity(0.6)
                        } else {
                            palette.hairline
                        });
                    for &(pane_id, tool) in &ws.split_panes {
                        let pane_selected = is_selected && active_pane == Some(pane_id);
                        let select_p = on_select_pane.clone();
                        bracket = bracket.child(
                            h_flex()
                                .id(ElementId::Name(
                                    format!("sidebar-pane-{ws_id}-{pane_id}").into(),
                                ))
                                .h(px(24.0))
                                .px(px(6.0))
                                .rounded(px(RADIUS_XS))
                                .items_center()
                                .cursor_pointer()
                                .when(pane_selected, |el| el.bg(palette.row_selected))
                                .hover(move |s| s.bg(palette.row_hover))
                                .on_click(move |_ev, window, cx| {
                                    select_p((ws_id, pane_id), window, cx);
                                })
                                .child(
                                    div()
                                        .text_size(px(FONT_HELP_PX))
                                        .text_color(if pane_selected {
                                            palette.ink_primary
                                        } else {
                                            palette.ink_secondary
                                        })
                                        .child(pane_tool_label(tool, i18n).to_string()),
                                ),
                        );
                    }
                    sessions_list = sessions_list.child(bracket);
                }
            }
        }
    }

    sessions_section = sessions_section.child(sessions_list.overflow_y_scrollbar());

    // Zone 3: Collapsible bottom Library + Footer.
    let library_items = [
        (
            NavSection::Home,
            "icons/house.svg",
            "home",
            i18n.text("nav", "home"),
            None,
        ),
        (
            NavSection::Servers,
            "icons/server.svg",
            "servers",
            i18n.text("nav", "servers"),
            Some(library_counts.servers),
        ),
        (
            NavSection::Identities,
            "icons/key-round.svg",
            "identities",
            i18n.text("nav", "identities"),
            Some(library_counts.identities),
        ),
        (
            NavSection::Snippets,
            "icons/scroll-text.svg",
            "snippets",
            i18n.text("nav", "snippets"),
            Some(library_counts.snippets),
        ),
        (
            NavSection::PortForwards,
            "icons/arrow-left-right.svg",
            "port-forwards",
            i18n.text("nav", "port_forwards"),
            Some(library_counts.port_forwards),
        ),
        (
            NavSection::RemoteDesktop,
            "icons/monitor.svg",
            "remote-desktop",
            i18n.text("nav", "remote_desktop"),
            Some(library_counts.remote_desktops),
        ),
    ];

    let mut library_section = v_flex()
        .w_full()
        .flex_none()
        .pt(px(SPACE_SM))
        .gap(px(2.0))
        .border_t(px(1.0))
        .border_color(palette.hairline);

    if !collapsed {
        let toggle_lib = on_toggle_library_compact;
        library_section = library_section.child(
            h_flex()
                .id("sidebar-library-header")
                .w_full()
                .h(px(22.0))
                .px(px(SPACE_SM))
                .items_center()
                .justify_between()
                .rounded(px(RADIUS_XS))
                .cursor_pointer()
                .hover(move |s| s.bg(palette.row_hover))
                .on_click(move |_ev, window, cx| toggle_lib(window, cx))
                .child(
                    div()
                        .text_size(px(FONT_LABEL_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("sidebar", "library").to_uppercase()),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(palette.ink_tertiary)
                        .child(if library_compact { "▸" } else { "▾" }),
                ),
        );
    }

    if !collapsed && library_compact {
        let mut strip = h_flex()
            .w_full()
            .px(px(2.0))
            .gap(px(2.0))
            .items_center()
            .justify_between();
        for (section, icon_path, id_slug, _, _) in library_items {
            let is_active = section == active;
            let select_cb = on_select.clone();
            strip =
                strip.child(
                    h_flex()
                        .id(ElementId::Name(format!("nav-compact-{id_slug}").into()))
                        .w(px(CONTROL_HEIGHT_PX))
                        .h(px(CONTROL_HEIGHT_PX))
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_MD))
                        .cursor_pointer()
                        .when(is_active, |el| el.bg(palette.row_selected))
                        .hover(move |s| s.bg(palette.row_hover))
                        .on_click(move |_ev, window, cx| select_cb(section, window, cx))
                        .child(Icon::empty().path(icon_path).size(px(15.0)).text_color(
                            if is_active {
                                palette.accent
                            } else {
                                palette.ink_secondary
                            },
                        )),
                );
        }
        library_section = library_section.child(strip);
    } else {
        for (section, icon_path, id_slug, label, count) in library_items {
            let is_active = section == active;
            let select_cb = on_select.clone();
            library_section = library_section.child(
                h_flex()
                    .id(ElementId::Name(format!("nav-item-{id_slug}").into()))
                    .w_full()
                    .h(px(CONTROL_HEIGHT_PX))
                    .px(px(SPACE_SM))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .when(collapsed, |el| el.justify_center())
                    .rounded(px(RADIUS_MD))
                    .cursor_pointer()
                    .when(is_active, |el| el.bg(palette.row_selected))
                    .hover(move |s| s.bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| select_cb(section, window, cx))
                    .child(
                        Icon::empty()
                            .path(icon_path)
                            .size(px(15.0))
                            .text_color(if is_active {
                                palette.accent
                            } else {
                                palette.ink_secondary
                            }),
                    )
                    .when(!collapsed, |el| {
                        el.child(
                            div()
                                .flex_grow(1.0)
                                .text_size(px(FONT_TITLE_PX))
                                .font_weight(if is_active {
                                    gpui_kit::FontWeight::SEMIBOLD
                                } else {
                                    gpui_kit::FontWeight::NORMAL
                                })
                                .text_color(if is_active {
                                    palette.ink_primary
                                } else {
                                    palette.ink_secondary
                                })
                                .child(label.to_string()),
                        )
                        .when_some(count.filter(|n| *n > 0), |row, n| {
                            row.child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_tertiary)
                                    .child(n.to_string()),
                            )
                        })
                    }),
            );
        }
    }

    // Footer: Sync status + Vault quick lock/unlock + Settings gear.
    let settings_active = active == NavSection::Settings;
    let select_settings = on_select.clone();
    let sync_dot = if sync_ui.last_error.is_some() {
        palette.danger
    } else if sync_ui.in_progress {
        palette.warning
    } else if sync_enabled {
        palette.success
    } else {
        palette.ink_tertiary
    };
    let sync_label = if sync_ui.in_progress {
        i18n.text("sync", "status_syncing")
    } else if sync_ui.last_error.is_some() {
        i18n.text("common", "status_error")
    } else if sync_enabled {
        i18n.text("sidebar", "sync_ready")
    } else {
        i18n.text("sidebar", "sync_off")
    };

    let vault_visible = matches!(
        vault_status,
        VaultUiStatus::Locked | VaultUiStatus::Unlocked
    );
    let vault_unlocked = vault_status == VaultUiStatus::Unlocked;
    let vault_color = if vault_unlocked {
        palette.success
    } else {
        palette.warning
    };

    let footer = h_flex()
        .w_full()
        .pt(px(SPACE_SM))
        .gap(px(SPACE_XS))
        .items_center()
        .justify_between()
        .border_t(px(1.0))
        .border_color(palette.hairline)
        .when(!collapsed, |row| {
            row.child(
                h_flex()
                    .id("sidebar-footer-sync")
                    .flex_grow(1.0)
                    .h(px(CONTROL_HEIGHT_PX))
                    .px(px(6.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_MD))
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| on_sync_action(window, cx))
                    .child(
                        div()
                            .w(px(7.0))
                            .h(px(7.0))
                            .flex_none()
                            .rounded(px(RADIUS_PILL))
                            .bg(sync_dot),
                    )
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .overflow_hidden()
                            .child(sync_label.to_string()),
                    ),
            )
        })
        .when(vault_visible, |row| {
            row.child(
                h_flex()
                    .id("sidebar-vault-status")
                    .w(px(CONTROL_HEIGHT_PX))
                    .h(px(CONTROL_HEIGHT_PX))
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_MD))
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| on_vault_action(window, cx))
                    .child(
                        Icon::empty()
                            .path(if vault_unlocked {
                                "icons/lock-open.svg"
                            } else {
                                "icons/lock.svg"
                            })
                            .size(px(14.0))
                            .text_color(vault_color),
                    ),
            )
        })
        .child(
            h_flex()
                .id("nav-item-settings")
                .w(px(CONTROL_HEIGHT_PX))
                .h(px(CONTROL_HEIGHT_PX))
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_MD))
                .cursor_pointer()
                .when(settings_active, |el| el.bg(palette.row_selected))
                .hover(move |s| s.bg(palette.row_hover))
                .on_click(move |_ev, window, cx| select_settings(NavSection::Settings, window, cx))
                .child(
                    Icon::empty()
                        .path("icons/settings.svg")
                        .size(px(15.0))
                        .text_color(if settings_active {
                            palette.accent
                        } else {
                            palette.ink_secondary
                        }),
                ),
        );

    v_flex()
        .w(width)
        .h_full()
        .flex_none()
        .p(px(SPACE_SM))
        .gap(px(SPACE_SM))
        .bg(palette.window)
        .border_r(px(1.0))
        .border_color(palette.hairline)
        .child(brand_row)
        .child(quick_bar)
        .child(sessions_section)
        .when(!collapsed, |col| {
            if let Some(closed) = closed_tab_undo {
                col.child(render_closed_tab_undo(
                    closed,
                    redaction,
                    i18n,
                    on_reopen_closed_tab,
                    on_dismiss_closed_tab,
                    cx,
                ))
            } else {
                col
            }
        })
        .child(library_section)
        .child(footer)
}

fn pane_tool_label(tool: PaneTool, i18n: &I18n) -> &str {
    match tool {
        PaneTool::Terminal => i18n.text("workspace", "tool_terminal"),
        PaneTool::Sftp => i18n.text("workspace", "tool_sftp"),
        PaneTool::Editor => i18n.text("workspace", "tool_editor"),
        PaneTool::Monitor => i18n.text("workspace", "tool_monitor"),
        PaneTool::RemoteDesktop => i18n.text("workspace", "tool_remote_desktop"),
    }
}

/// Compact geometric Torii gate emblem rendered via pure GPUI boxes.
pub fn render_torii_mark(color: gpui_kit::Hsla, size_px: f32) -> impl IntoElement {
    let top_h = (size_px * 0.17).max(2.0);
    let mid_h = (size_px * 0.12).max(2.0);
    let leg_w = (size_px * 0.15).max(2.0);
    let leg_h = (size_px * 0.60).max(6.0);
    v_flex()
        .w(px(size_px))
        .h(px(size_px))
        .flex_none()
        .items_center()
        .justify_between()
        .child(div().w(px(size_px)).h(px(top_h)).rounded(px(1.5)).bg(color))
        .child(
            div()
                .w(px(size_px * 0.76))
                .h(px(mid_h))
                .rounded(px(1.0))
                .bg(color),
        )
        .child(
            h_flex()
                .w(px(size_px * 0.60))
                .h(px(leg_h))
                .justify_between()
                .child(div().w(px(leg_w)).h(px(leg_h)).rounded(px(1.0)).bg(color))
                .child(div().w(px(leg_w)).h(px(leg_h)).rounded(px(1.0)).bg(color)),
        )
}

#[cfg(test)]
mod tests {
    use domain::model::{
        KeepalivePolicy, LocalShellKind, LocalShellProfile, ServerId, TransportKind,
    };

    use super::*;
    use crate::app::workspace::SplitAxis;

    #[test]
    fn groups_open_sessions_pinning_local_machine_first_and_detecting_splits() {
        let srv_id = ServerId::generate();
        let servers = vec![ServerProfile {
            id: srv_id,
            folder_id: None,
            name: "Prod API".into(),
            host: "10.0.0.1".into(),
            port: 22,
            username: Some("ops".into()),
            identity_id: None,
            auth_method: None,
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        }];
        let tabs = vec![
            WorkspaceTabEntry {
                id: 1,
                target: WorkspaceTabTarget::Remote {
                    server_id: srv_id,
                    is_ephemeral: false,
                },
                title: "Prod API".into(),
                status: TabStatus::Connected,
            },
            WorkspaceTabEntry {
                id: 2,
                target: WorkspaceTabTarget::Local {
                    profile: LocalShellProfile {
                        kind: LocalShellKind::Bash,
                        display_name: "Bash".into(),
                        program: "/bin/bash".into(),
                        args: Vec::new(),
                    },
                },
                title: "Bash".into(),
                status: TabStatus::Connected,
            },
        ];
        let mut layouts = HashMap::new();
        let mut remote_layout = WorkspaceLayout::new_with_kind(1, false);
        remote_layout.split(1, SplitAxis::Horizontal, PaneTool::Monitor);
        layouts.insert(1, remote_layout);
        layouts.insert(2, WorkspaceLayout::new_with_kind(2, true));

        let groups = group_open_sessions(&tabs, &layouts, &servers, &[], "Local Machine");
        assert_eq!(groups.len(), 2);
        assert!(groups[0].is_local);
        assert_eq!(groups[0].title, "Local Machine");
        assert_eq!(groups[1].title, "Prod API");
        assert_eq!(groups[1].workspaces[0].split_panes.len(), 2);
        assert_eq!(groups[1].workspaces[0].shortcut_slot, Some(1));
        assert_eq!(groups[0].workspaces[0].shortcut_slot, Some(2));
    }

    #[test]
    fn quiet_status_hides_healthy_connected_dot_and_shows_attention_states() {
        assert!(!is_notable_tab_status(&TabStatus::Connected));
        assert!(is_notable_tab_status(&TabStatus::Connecting));
        assert!(is_notable_tab_status(&TabStatus::Disconnected));
        assert!(is_notable_tab_status(&TabStatus::Error("timeout".into())));
    }
}
