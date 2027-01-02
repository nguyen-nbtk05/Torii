//! Fork-faithful top-to-bottom collapsible left navigation rail aligned with `DESIGN.md`:
//!
//! 1. Top brand mark + floating circular `PanelLeft` collapse pill (`Ctrl+B`).
//! 2. Primary `Home` row + `Manage` group (`Servers`, `Identities`, `Snippets`, `Port Forwards`,
//!    `Remote Desktop`) with solid Indigo active pills, Lucide icons, and right-aligned counts.
//! 3. Scrollable `Sessions` group (hidden when empty) grouped by Host (`Local Machine` first,
//!    `1.5px` `SplitBracket`, quiet status indicators, width-stable `×`, `Ctrl+1..9` badges).
//! 4. Bottom anchor: floating **Closed Tab Undo** notice, conditional Vault/Sync status chip,
//!    and full-width `Settings` row.

use std::collections::HashMap;

use domain::model::{RemoteDesktopProfile, ServerProfile};
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, App, ElementId, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SpringAnimation, SpringPlayback, StatefulInteractiveElement, Styled, div, px,
    relative,
};

use crate::app::i18n::I18n;
use crate::app::state::{
    ClosedWorkspaceEntry, NavSection, SyncUiState, TabStatus, WorkspaceTabEntry, WorkspaceTabTarget,
};
use crate::app::vault_store::VaultUiStatus;
use crate::app::workspace::{PaneId, PaneTool, WorkspaceLayout};
use crate::components::privacy::{
    PrivacyRedactionLevel, render_redactable_text, should_mask_remote_title,
};
use crate::components::ui::{torii_svg_mark, ui_icon};
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::motion::{spring_move, toast_rise_animation};
use crate::theme::{
    FLOATING_PILL_HEIGHT_PX, FONT_BODY_PX, FONT_HELP_PX, FONT_NAV_PX, RADIUS_LG, RADIUS_MD,
    RADIUS_PILL, RADIUS_XS, SIDEBAR_COLLAPSED_PX, SIDEBAR_ROW_HEIGHT_PX, SPACE_LG, SPACE_MD,
    SPACE_SM, SPACE_TIGHT, SPACE_XS, TOP_BAR_HEIGHT_PX, UiPalette,
};

/// Live item counts shown right-aligned beside `Manage` rows when non-zero.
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

/// Choose sidebar width spring playback mode: track the pointer directly (`Completed`) while
/// manually dragging the resize handle, and glide smoothly with `spring_move()` on toggle across
/// all sections (Terminal PTY resize is debounced separately inside `TerminalView`).
pub fn sidebar_spring_playback(_active: NavSection, resizing: bool) -> SpringPlayback {
    if resizing {
        SpringPlayback::Completed
    } else {
        SpringPlayback::Running
    }
}

/// Return whether a tab status warrants a visible row-end indicator (quiet when healthy connected).
pub fn is_notable_tab_status(status: &TabStatus) -> bool {
    !matches!(status, TabStatus::Connected)
}

/// Shorten raw OS executable paths emitted as ConPTY/PTY OSC titles (for example
/// `C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe` → `PowerShell`) while leaving
/// custom session titles intact.
pub fn compact_session_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let looks_like_windows_exe = trimmed.len() > 3
        && trimmed.as_bytes()[1] == b':'
        && (trimmed.contains('\\') || trimmed.contains('/'));
    let looks_like_unix_bin = trimmed.starts_with('/') && !trimmed.contains(' ');
    if !looks_like_windows_exe && !looks_like_unix_bin {
        return trimmed.to_string();
    }
    let leaf = trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|segment| !segment.is_empty())
        .unwrap_or(trimmed);
    match leaf.to_ascii_lowercase().as_str() {
        "powershell.exe" => "PowerShell".to_string(),
        "pwsh.exe" | "pwsh" => "PowerShell 7".to_string(),
        "cmd.exe" => "Command Prompt".to_string(),
        "wsl.exe" => "WSL".to_string(),
        "bash.exe" => "Git Bash".to_string(),
        _ => leaf
            .strip_suffix(".exe")
            .or_else(|| leaf.strip_suffix(".EXE"))
            .unwrap_or(leaf)
            .to_string(),
    }
}

/// Return open workspace tab IDs ordered identically to the Sidebar (`Local Machine` first,
/// followed by remote host groups in first-seen order) so `Ctrl+1..9` jumps match the visible
/// sidebar shortcut badges.
pub fn ordered_sidebar_workspace_ids(tabs: &[WorkspaceTabEntry]) -> Vec<u64> {
    let mut local_ids: Vec<u64> = Vec::new();
    let mut host_order: Vec<String> = Vec::new();
    let mut host_buckets: HashMap<String, Vec<u64>> = HashMap::new();

    for tab in tabs {
        match &tab.target {
            WorkspaceTabTarget::Local { .. } => local_ids.push(tab.id),
            WorkspaceTabTarget::Remote { server_id, .. } => {
                let key = format!("server-{server_id}");
                if !host_buckets.contains_key(&key) {
                    host_order.push(key.clone());
                }
                host_buckets.entry(key).or_default().push(tab.id);
            }
            WorkspaceTabTarget::RemoteDesktop { profile_id } => {
                let key = format!("rd-{profile_id}");
                if !host_buckets.contains_key(&key) {
                    host_order.push(key.clone());
                }
                host_buckets.entry(key).or_default().push(tab.id);
            }
        }
    }

    let mut ordered = Vec::with_capacity(tabs.len());
    ordered.extend(local_ids);
    for key in host_order {
        if let Some(ids) = host_buckets.remove(&key) {
            ordered.extend(ids);
        }
    }
    ordered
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

    for tab in tabs {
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
            shortcut_slot: None,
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
    let mut visual_index = 0usize;
    for group in &mut groups {
        for ws in &mut group.workspaces {
            ws.shortcut_slot = (visual_index < 9).then_some(visual_index + 1);
            visual_index += 1;
        }
    }
    groups
}

/// Inputs required to render the collapsible, resizable left sidebar.
pub struct SidebarProps<'a> {
    pub active: NavSection,
    pub collapsed: bool,
    pub width_px: f32,
    pub resizing: bool,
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
    pub has_local_shells: bool,
    pub on_select: ValueCallback<NavSection>,
    pub on_open_local: ActionCallback,
    pub on_cycle_privacy: ActionCallback,
    pub on_disable_privacy: ActionCallback,
    pub on_select_workspace: ValueCallback<u64>,
    pub on_select_pane: ValueCallback<(u64, PaneId)>,
    pub on_close_workspace: ValueCallback<u64>,
    pub on_reopen_closed_tab: ActionCallback,
    pub on_dismiss_closed_tab: ActionCallback,
    pub on_toggle_collapse: ActionCallback,
    pub on_start_resize: ValueCallback<f32>,
    pub on_reset_width: ActionCallback,
    pub on_vault_action: ActionCallback,
    pub on_sync_action: ActionCallback,
}

/// Render the floating Closed Tab Undo notice (above Settings or bottom-left when collapsed).
pub fn render_closed_tab_undo(
    entry: &ClosedWorkspaceEntry,
    redaction: PrivacyRedactionLevel,
    i18n: &I18n,
    on_reopen: ActionCallback,
    on_dismiss: ActionCallback,
    cx: &App,
) -> AnyElement {
    let palette = UiPalette::of(cx);
    let display_title = compact_session_title(&entry.title);
    let hidden = should_mask_remote_title(redaction, entry.target.is_local(), &display_title);
    v_flex()
        .id("closed-tab-undo-notice")
        .w_full()
        .p(px(SPACE_SM))
        .gap(px(SPACE_TIGHT))
        .rounded(px(RADIUS_LG))
        .bg(palette.surface_elevated)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.pill_shadow())
        .child(
            h_flex()
                .w_full()
                .min_w(px(0.0))
                .pl(px(2.0))
                .gap(px(SPACE_XS))
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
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
                            &display_title,
                            hidden,
                            FONT_HELP_PX,
                            palette.ink_primary,
                            true,
                            palette,
                        )),
                )
                .child(
                    div()
                        .id("undo-dismiss-tab")
                        .w(px(20.0))
                        .h(px(20.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_PILL))
                        .cursor_pointer()
                        .hover(move |s| s.bg(palette.row_hover))
                        .on_click(move |_ev, window, cx| on_dismiss(window, cx))
                        .child(ui_icon(IconName::X, 11.0, palette.ink_secondary)),
                ),
        )
        .child(
            h_flex()
                .id("undo-reopen-tab")
                .w_full()
                .h(px(26.0))
                .px(px(SPACE_SM))
                .gap(px(SPACE_TIGHT))
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_MD))
                .bg(palette.accent_fill)
                .border(px(1.0))
                .border_color(palette.accent.opacity(0.18))
                .cursor_pointer()
                .hover(move |s| s.bg(palette.accent.opacity(0.18)))
                .on_click(move |_ev, window, cx| on_reopen(window, cx))
                .child(ui_icon(IconName::RotateCcw, 12.0, palette.accent))
                .child(
                    div()
                        .text_size(px(FONT_HELP_PX))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(palette.accent)
                        .child(i18n.text("sidebar", "reopen").to_string()),
                ),
        )
        .with_animation(
            ElementId::Name(format!("closed-tab-undo-reveal-{}", entry.id).into()),
            toast_rise_animation(),
            |el, delta| el.opacity(delta),
        )
        .into_any_element()
}

/// Render a primary navigation row (`Home`, `Manage` items, or `Settings`) with solid Indigo
/// active fill and Indigo-tinted Lucide icon when inactive.
#[allow(clippy::too_many_arguments)]
fn nav_row(
    id: impl Into<ElementId>,
    icon: IconName,
    label: &str,
    count: Option<usize>,
    is_active: bool,
    collapsed: bool,
    palette: UiPalette,
    on_click: impl Fn(&mut gpui_kit::Window, &mut App) + 'static,
) -> AnyElement {
    let icon_color = if is_active {
        palette.on_accent
    } else {
        palette.accent
    };
    let text_color = if is_active {
        palette.on_accent
    } else {
        palette.ink_primary
    };
    let count_color = if is_active {
        palette.on_accent.opacity(0.85)
    } else {
        palette.ink_tertiary
    };

    h_flex()
        .id(id)
        .w_full()
        .h(px(SIDEBAR_ROW_HEIGHT_PX))
        .px(px(if collapsed { 0.0 } else { 10.0 }))
        .gap(px(10.0))
        .items_center()
        .when(collapsed, |el| el.justify_center())
        .rounded(px(RADIUS_MD))
        .cursor_pointer()
        .when(is_active, |el| el.bg(palette.accent))
        .when(!is_active, |el| el.hover(move |s| s.bg(palette.row_hover)))
        .on_click(move |_ev, window, cx| on_click(window, cx))
        .child(ui_icon(icon, 16.0, icon_color))
        .when(!collapsed, |el| {
            el.child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(px(FONT_NAV_PX))
                    .font_weight(if is_active {
                        gpui_kit::FontWeight::SEMIBOLD
                    } else {
                        gpui_kit::FontWeight::NORMAL
                    })
                    .text_color(text_color)
                    .line_height(relative(1.35))
                    .child(label.to_string()),
            )
            .when_some(count.filter(|n| *n > 0), |row, n| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(FONT_HELP_PX))
                        .font_weight(if is_active {
                            gpui_kit::FontWeight::SEMIBOLD
                        } else {
                            gpui_kit::FontWeight::NORMAL
                        })
                        .text_color(count_color)
                        .child(n.to_string()),
                )
            })
        })
        .into_any_element()
}

/// Render the Fork-faithful top-to-bottom left sidebar.
pub fn render_sidebar(props: SidebarProps<'_>, cx: &App) -> impl IntoElement + use<> {
    let SidebarProps {
        active,
        collapsed,
        width_px,
        resizing,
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
        has_local_shells,
        on_select,
        on_open_local,
        on_cycle_privacy,
        on_disable_privacy,
        on_select_workspace,
        on_select_pane,
        on_close_workspace,
        on_reopen_closed_tab,
        on_dismiss_closed_tab,
        on_toggle_collapse,
        on_start_resize,
        on_reset_width,
        on_vault_action,
        on_sync_action,
    } = props;

    let palette = UiPalette::of(cx);
    let target_width_px = if collapsed {
        SIDEBAR_COLLAPSED_PX
    } else {
        width_px
    };

    // 1. Top bar: aligned pixel-for-pixel (`52px` band, `32px` pill) with every detail top bar,
    //    with the collapse toggle hugging the right edge of the sidebar rail.
    let top_bar = h_flex()
        .w_full()
        .h(px(TOP_BAR_HEIGHT_PX))
        .pl(px(if collapsed { 0.0 } else { 14.0 }))
        .pr(px(if collapsed { 0.0 } else { 8.0 }))
        .items_center()
        .justify_between()
        .flex_none()
        .when(collapsed, |row| row.justify_center())
        .when(!collapsed, |row| {
            row.child(
                h_flex()
                    .gap(px(SPACE_SM))
                    .items_center()
                    .child(torii_svg_mark(18.0, palette.accent))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(palette.ink_primary)
                            .line_height(relative(1.3))
                            .child(i18n.text("app", "name").to_string()),
                    ),
            )
        })
        .child(
            div()
                .id("toggle-sidebar")
                .w(px(FLOATING_PILL_HEIGHT_PX))
                .h(px(FLOATING_PILL_HEIGHT_PX))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_PILL))
                .bg(palette.pill)
                .border(px(1.0))
                .border_color(palette.hairline)
                .shadow(palette.pill_shadow())
                .cursor_pointer()
                .hover(move |s| s.bg(palette.surface_elevated))
                .on_click(move |_ev, window, cx| on_toggle_collapse(window, cx))
                .child(ui_icon(IconName::PanelLeft, 15.0, palette.ink_primary)),
        );

    // 2. Primary `Home` row + `Manage` group (keep Sidebar focused on navigation and live sessions).
    let select_home = on_select.clone();
    let home_row = nav_row(
        "nav-item-home",
        IconName::House,
        i18n.text("nav", "home"),
        None,
        active == NavSection::Home,
        collapsed,
        palette,
        move |window, cx| select_home(NavSection::Home, window, cx),
    );

    let manage_items = [
        (
            NavSection::Servers,
            IconName::Server,
            "servers",
            i18n.text("nav", "servers"),
            Some(library_counts.servers),
        ),
        (
            NavSection::Identities,
            IconName::UserRoundKey,
            "identities",
            i18n.text("nav", "identities"),
            Some(library_counts.identities),
        ),
        (
            NavSection::Snippets,
            IconName::CodeXml,
            "snippets",
            i18n.text("nav", "snippets"),
            Some(library_counts.snippets),
        ),
        (
            NavSection::PortForwards,
            IconName::ArrowLeftRight,
            "port-forwards",
            i18n.text("nav", "port_forwards"),
            Some(library_counts.port_forwards),
        ),
        (
            NavSection::RemoteDesktop,
            IconName::Monitor,
            "remote-desktop",
            i18n.text("nav", "remote_desktop"),
            Some(library_counts.remote_desktops),
        ),
    ];

    let mut manage_group = v_flex().w_full().pt(px(SPACE_MD)).gap(px(2.0));
    if !collapsed {
        manage_group = manage_group.child(
            div()
                .px(px(10.0))
                .pb(px(SPACE_XS))
                .text_size(px(FONT_HELP_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_tertiary)
                .child(i18n.text("sidebar", "manage").to_string()),
        );
    }
    for (section, icon, slug, label, count) in manage_items {
        let select_cb = on_select.clone();
        manage_group = manage_group.child(nav_row(
            ElementId::Name(format!("nav-item-{slug}").into()),
            icon,
            label,
            count,
            section == active,
            collapsed,
            palette,
            move |window, cx| select_cb(section, window, cx),
        ));
    }

    // 3. Scrollable middle area: elevate active `Sessions` above `Manage` whenever open
    // workspaces exist so live SSH/local sessions stay immediately reachable at the top.
    let session_groups = group_open_sessions(
        workspace_tabs,
        workspace_layouts,
        servers,
        remote_desktops,
        i18n.text("local", "title"),
    );

    let mut middle_scroll = v_flex()
        .w_full()
        .pl(px(10.0))
        .pr(px(if collapsed { 10.0 } else { 14.0 }))
        .gap(px(2.0))
        .child(home_row);

    if !session_groups.is_empty() {
        let mut sessions_col = v_flex().w_full().pt(px(SPACE_MD)).gap(px(2.0));
        if !collapsed {
            let open_local_header = on_open_local.clone();
            sessions_col = sessions_col.child(
                h_flex()
                    .w_full()
                    .px(px(10.0))
                    .pb(px(SPACE_XS))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_tertiary)
                            .child(i18n.text("sidebar", "sessions").to_string()),
                    )
                    .when(has_local_shells, |row| {
                        row.child(
                            div()
                                .id("sidebar-sessions-open-local")
                                .w(px(20.0))
                                .h(px(20.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(RADIUS_XS))
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.row_hover))
                                .on_click(move |_ev, window, cx| open_local_header(window, cx))
                                .child(ui_icon(
                                    IconName::SquareTerminal,
                                    13.0,
                                    palette.ink_secondary,
                                )),
                        )
                    }),
            );
        }

        for group in &session_groups {
            if !collapsed && group.workspaces.len() > 1 {
                sessions_col = sessions_col.child(
                    h_flex()
                        .w_full()
                        .px(px(10.0))
                        .pt(px(SPACE_XS))
                        .gap(px(6.0))
                        .items_center()
                        .child(ui_icon(
                            if group.is_local {
                                IconName::Laptop
                            } else {
                                IconName::Server
                            },
                            12.0,
                            palette.ink_tertiary,
                        ))
                        .child(render_redactable_text(
                            &group.title,
                            group.redact_title
                                && should_mask_remote_title(
                                    redaction,
                                    group.is_local,
                                    &group.title,
                                ),
                            FONT_HELP_PX,
                            palette.ink_secondary,
                            false,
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
                            .text_color(if is_selected {
                                palette.on_accent
                            } else {
                                dot_color
                            })
                            .child(glyph)
                            .into_any_element(),
                    )
                } else {
                    None
                };

                let has_error = matches!(&ws.status, TabStatus::Error(_));
                let row = h_flex()
                    .id(ElementId::Name(format!("sidebar-ws-{ws_id}").into()))
                    .relative()
                    .w_full()
                    .h(px(SIDEBAR_ROW_HEIGHT_PX - 2.0))
                    .px(px(if collapsed { 0.0 } else { 10.0 }))
                    .gap(px(8.0))
                    .items_center()
                    .when(collapsed, |el| el.justify_center())
                    .rounded(px(RADIUS_MD))
                    .cursor_pointer()
                    .when(is_selected, |el| el.bg(palette.accent))
                    .when(!is_selected, |el| {
                        el.hover(move |s| s.bg(palette.row_hover))
                    })
                    .on_click(move |_ev, window, cx| select_ws(ws_id, window, cx))
                    .when(collapsed && has_error, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top(px(5.0))
                                .right(px(6.0))
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded(px(RADIUS_PILL))
                                .bg(if is_selected {
                                    palette.on_accent
                                } else {
                                    palette.danger
                                }),
                        )
                    })
                    .child(if ctrl_held && let Some(slot) = ws.shortcut_slot {
                        div()
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(RADIUS_XS))
                            .bg(if is_selected {
                                palette.on_accent
                            } else {
                                palette.accent
                            })
                            .text_size(px(10.0))
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(if is_selected {
                                palette.accent
                            } else {
                                palette.on_accent
                            })
                            .child(slot.to_string())
                            .into_any_element()
                    } else {
                        ui_icon(
                            if ws.is_local {
                                IconName::SquareTerminal
                            } else {
                                IconName::Terminal
                            },
                            15.0,
                            if is_selected {
                                palette.on_accent
                            } else {
                                palette.accent
                            },
                        )
                    })
                    .when(!collapsed, |el| {
                        let display_title = compact_session_title(&ws.title);
                        el.child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .child(render_redactable_text(
                                    &display_title,
                                    should_mask_remote_title(
                                        redaction,
                                        ws.is_local,
                                        &display_title,
                                    ),
                                    FONT_BODY_PX,
                                    if is_selected {
                                        palette.on_accent
                                    } else {
                                        palette.ink_primary
                                    },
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
                                .cursor_pointer()
                                .opacity(if is_selected { 0.85 } else { 0.4 })
                                .hover(move |s| s.opacity(1.0).bg(palette.row_hover))
                                .on_click(move |_ev, window, cx| {
                                    cx.stop_propagation();
                                    close_ws(ws_id, window, cx);
                                })
                                .child(ui_icon(
                                    IconName::X,
                                    11.0,
                                    if is_selected {
                                        palette.on_accent
                                    } else {
                                        palette.ink_secondary
                                    },
                                )),
                        )
                    });

                sessions_col = sessions_col.child(row);

                // SplitBracket joining split-pane siblings under the workspace row.
                if !collapsed && !ws.split_panes.is_empty() {
                    let active_pane = workspace_layouts.get(&ws_id).map(|l| l.active);
                    let mut bracket = v_flex()
                        .ml(px(16.0))
                        .pl(px(SPACE_SM))
                        .gap(px(2.0))
                        .border_l(px(1.5))
                        .border_color(if is_selected {
                            palette.accent.opacity(0.65)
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
                    sessions_col = sessions_col.child(bracket);
                }
            }
        }
        middle_scroll = middle_scroll.child(sessions_col);
    }
    middle_scroll = middle_scroll.child(manage_group);

    // 4. Bottom anchor: conditional Vault / Sync status strip + full-width `Settings` row.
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

    let sync_visible = sync_enabled || sync_ui.in_progress || sync_ui.last_error.is_some();
    let sync_dot = if sync_ui.last_error.is_some() {
        palette.danger
    } else if sync_ui.in_progress {
        palette.warning
    } else {
        palette.success
    };
    let sync_label = if sync_ui.in_progress {
        i18n.text("sync", "status_syncing")
    } else if sync_ui.last_error.is_some() {
        i18n.text("common", "status_error")
    } else {
        i18n.text("sidebar", "sync_ready")
    };

    let select_settings = on_select;
    let settings_row = nav_row(
        "nav-item-settings",
        IconName::Settings,
        i18n.text("nav", "settings"),
        None,
        active == NavSection::Settings,
        collapsed,
        palette,
        move |window, cx| select_settings(NavSection::Settings, window, cx),
    );

    let mut bottom_anchor = v_flex().w_full().flex_none();

    if !collapsed && let Some(closed) = closed_tab_undo {
        bottom_anchor = bottom_anchor.child(div().w_full().px(px(10.0)).pb(px(6.0)).child(
            render_closed_tab_undo(
                closed,
                redaction,
                i18n,
                on_reopen_closed_tab,
                on_dismiss_closed_tab,
                cx,
            ),
        ));
    }

    if sync_visible || vault_visible {
        bottom_anchor = bottom_anchor.child(
            h_flex()
                .w_full()
                .px(px(if collapsed { 10.0 } else { SPACE_LG }))
                .pb(px(SPACE_TIGHT))
                .gap(px(SPACE_XS))
                .items_center()
                .when(collapsed, |row| row.justify_center())
                .when(!collapsed && sync_visible, |row| {
                    row.child(
                        h_flex()
                            .id("sidebar-footer-sync")
                            .flex_grow(1.0)
                            .h(px(26.0))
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
                        div()
                            .id("sidebar-vault-status")
                            .w(px(26.0))
                            .h(px(26.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(RADIUS_MD))
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.row_hover))
                            .on_click(move |_ev, window, cx| on_vault_action(window, cx))
                            .child(ui_icon(
                                if vault_unlocked {
                                    IconName::LockOpen
                                } else {
                                    IconName::Lock
                                },
                                14.0,
                                vault_color,
                            )),
                    )
                }),
        );
    }

    let privacy_active = redaction.is_active();
    let privacy_dot_color = match redaction {
        PrivacyRedactionLevel::HideNamesAndAddresses => palette.accent,
        PrivacyRedactionLevel::HideAddresses => palette.warning,
        PrivacyRedactionLevel::Off => palette.ink_tertiary,
    };
    let privacy_button = div()
        .id("sidebar-privacy-toggle")
        .relative()
        .w(px(SIDEBAR_ROW_HEIGHT_PX))
        .h(px(SIDEBAR_ROW_HEIGHT_PX))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_MD))
        .when(privacy_active, |el| el.bg(palette.accent_fill))
        .cursor_pointer()
        .hover(move |s| {
            s.bg(if privacy_active {
                palette.accent.opacity(0.18)
            } else {
                palette.row_hover
            })
        })
        .on_click(move |_ev, window, cx| on_cycle_privacy(window, cx))
        .on_mouse_down(MouseButton::Right, move |_ev, window, cx| {
            if privacy_active {
                cx.stop_propagation();
                on_disable_privacy(window, cx);
            }
        })
        .child(ui_icon(
            if privacy_active {
                IconName::EyeOff
            } else {
                IconName::Eye
            },
            15.0,
            if privacy_active {
                palette.accent
            } else {
                palette.ink_tertiary
            },
        ))
        .when(privacy_active, |el| {
            el.child(
                div()
                    .absolute()
                    .top(px(6.0))
                    .right(px(6.0))
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded(px(RADIUS_PILL))
                    .bg(privacy_dot_color),
            )
        });

    let footer_settings_strip: AnyElement = if collapsed {
        v_flex()
            .w_full()
            .px(px(10.0))
            .pt(px(SPACE_SM))
            .gap(px(SPACE_XS))
            .items_center()
            .child(privacy_button)
            .child(settings_row)
            .into_any_element()
    } else {
        h_flex()
            .w_full()
            .px(px(10.0))
            .pt(px(SPACE_SM))
            .gap(px(SPACE_XS))
            .items_center()
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .child(settings_row),
            )
            .child(privacy_button)
            .into_any_element()
    };

    bottom_anchor = bottom_anchor
        .child(div().w_full().h(px(1.0)).bg(palette.hairline))
        .child(footer_settings_strip);

    let mut rail = v_flex()
        .relative()
        .h_full()
        .flex_none()
        .overflow_hidden()
        .pb(px(10.0))
        .pt(px(0.0))
        .gap(px(SPACE_XS))
        .bg(palette.sidebar)
        .border_r(px(1.0))
        .border_color(palette.hairline)
        .child(top_bar)
        .child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .w_full()
                .min_h(px(0.0))
                .child(middle_scroll)
                .overflow_y_scrollbar(),
        )
        .child(bottom_anchor);

    if !collapsed {
        let start_cb = on_start_resize;
        let reset_cb = on_reset_width;
        rail = rail.child(
            div()
                .id("main-sidebar-resize-handle")
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .w(px(6.0))
                .h_full()
                .flex()
                .justify_end()
                .cursor_col_resize()
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    if event.click_count >= 2 {
                        reset_cb(window, cx);
                    } else {
                        start_cb(f32::from(event.position.x), window, cx);
                    }
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .w(px(2.0))
                        .h_full()
                        .when(resizing, |bar| bar.bg(palette.accent.opacity(0.75)))
                        .hover(move |s| s.bg(palette.accent.opacity(0.55))),
                ),
        );
    }

    rail.with_spring(
        "main-sidebar-width-spring",
        SpringAnimation::new(spring_move())
            .to(target_width_px)
            .with_epsilon(0.5)
            .playback(sidebar_spring_playback(active, resizing)),
        |el, width_val| el.w(px(width_val.max(SIDEBAR_COLLAPSED_PX))),
    )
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
        // Visual order pins Local Machine first -> Ctrl+1 targets Local (id 2), Ctrl+2 targets SSH (id 1).
        assert_eq!(groups[0].workspaces[0].shortcut_slot, Some(1));
        assert_eq!(groups[1].workspaces[0].shortcut_slot, Some(2));
        let visual_ids: Vec<u64> = groups
            .iter()
            .flat_map(|group| group.workspaces.iter().map(|ws| ws.workspace_id))
            .collect();
        assert_eq!(ordered_sidebar_workspace_ids(&tabs), visual_ids);
        assert_eq!(visual_ids, vec![2, 1]);
    }

    #[test]
    fn quiet_status_hides_healthy_connected_dot_and_shows_attention_states() {
        assert!(!is_notable_tab_status(&TabStatus::Connected));
        assert!(is_notable_tab_status(&TabStatus::Connecting));
        assert!(is_notable_tab_status(&TabStatus::Disconnected));
        assert!(is_notable_tab_status(&TabStatus::Error("timeout".into())));
    }

    #[test]
    fn compacts_windows_and_unix_executable_paths_without_altering_custom_titles() {
        assert_eq!(
            compact_session_title(r"C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe"),
            "PowerShell"
        );
        assert_eq!(
            compact_session_title(r"C:\Windows\System32\cmd.exe"),
            "Command Prompt"
        );
        assert_eq!(compact_session_title("/usr/bin/zsh"), "zsh");
        assert_eq!(compact_session_title("ops@prod: ~/app"), "ops@prod: ~/app");
        assert_eq!(compact_session_title("Prod API"), "Prod API");
    }

    #[test]
    fn sidebar_spring_runs_on_toggle_and_snaps_only_during_manual_drag() {
        assert_eq!(
            sidebar_spring_playback(NavSection::Workspace, false),
            SpringPlayback::Running
        );
        assert_eq!(
            sidebar_spring_playback(NavSection::Workspace, true),
            SpringPlayback::Completed
        );
        assert_eq!(
            sidebar_spring_playback(NavSection::Home, true),
            SpringPlayback::Completed
        );
        assert_eq!(
            sidebar_spring_playback(NavSection::Home, false),
            SpringPlayback::Running
        );
        assert_eq!(
            sidebar_spring_playback(NavSection::Servers, false),
            SpringPlayback::Running
        );
        assert_eq!(
            sidebar_spring_playback(NavSection::Settings, false),
            SpringPlayback::Running
        );
    }
}
