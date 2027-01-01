//! Global Command Palette (`Ctrl+K` / `Ctrl+Shift+P`) and New Session launcher (`Ctrl+N`).

use domain::model::{
    LocalShellProfile, RemoteDesktopId, RemoteDesktopProfile, ServerId, ServerProfile, Snippet,
    SnippetId,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, App, ElementId, Entity, InteractiveElement, IntoElement, MouseButton,
    ParentElement, ScrollHandle, StatefulInteractiveElement, Styled, div, px,
};

use crate::app::i18n::I18n;
use crate::app::state::{NavSection, WorkspaceTabEntry};
use crate::app::workspace::PaneTool;
use crate::components::privacy::{
    PrivacyRedactionLevel, render_redactable_text, should_mask_remote_title,
};
use crate::components::ui::ui_icon;
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::motion::modal_reveal_animation;
use crate::theme::{
    FONT_BODY_PX, FONT_CODE_PX, FONT_HELP_PX, FONT_LABEL_PX, RADIUS_MD, RADIUS_PANEL, RADIUS_XS,
    SPACE_MD, SPACE_SM, SPACE_XS, UiPalette,
};
use crate::views::home::quick_connect::{
    ParsedQuickConnect, looks_like_quick_connect_query, parse_quick_connect_input,
};

/// Launcher presentation mode (`580px` Command Palette vs `480px` New Session).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteMode {
    CommandPalette,
    NewSession,
}

impl PaletteMode {
    pub fn width_px(self) -> f32 {
        match self {
            Self::CommandPalette => 580.0,
            Self::NewSession => 480.0,
        }
    }
}

/// Grouping order displayed inside the floating launcher panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PaletteGroup {
    OpenSessions,
    SavedServers,
    RemoteDesktops,
    LocalShells,
    QuickConnect,
    Snippets,
    Commands,
}

impl PaletteGroup {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::OpenSessions => "group_open_sessions",
            Self::SavedServers => "group_servers",
            Self::RemoteDesktops => "group_remote_desktops",
            Self::LocalShells => "group_local_shells",
            Self::QuickConnect => "group_quick_connect",
            Self::Snippets => "group_snippets",
            Self::Commands => "group_commands",
        }
    }
}

/// Action dispatched when activating a Command Palette or New Session row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    FocusWorkspace(u64),
    SwitchWorkspaceTool { workspace_id: u64, tool: PaneTool },
    ConnectServer { server_id: ServerId, tool: PaneTool },
    ConnectRemoteDesktop(RemoteDesktopId),
    OpenLocalShell(usize),
    QuickConnect(ParsedQuickConnect),
    Navigate(NavSection),
    OpenSnippet(SnippetId),
    ToggleTheme,
    CyclePrivacyRedaction,
    ToggleSidebar,
    TriggerSyncNow,
    ToggleVaultLock,
}

/// Renderable result entry produced by the pure Command Palette matcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteEntry {
    pub group: PaletteGroup,
    pub title: String,
    pub subtitle: String,
    pub redact_title: bool,
    pub redact_subtitle: bool,
    pub workspace_id: Option<u64>,
    pub server_id: Option<ServerId>,
    pub action: PaletteAction,
}

impl PaletteEntry {
    /// Return whether `Ctrl+Enter` (open SFTP) is valid for this row.
    pub fn supports_sftp(&self) -> bool {
        self.server_id.is_some()
    }

    /// Return whether `Alt+Enter` (open Monitor) is valid for this row.
    pub fn supports_monitor(&self) -> bool {
        self.server_id.is_some()
    }

    /// Build a tool-switch action bound to this row's open workspace when available,
    /// falling back to connecting the row's saved server otherwise.
    pub fn tool_action(&self, tool: PaneTool) -> Option<PaletteAction> {
        let server_id = self.server_id?;
        Some(match self.workspace_id {
            Some(workspace_id) => PaletteAction::SwitchWorkspaceTool { workspace_id, tool },
            None => PaletteAction::ConnectServer { server_id, tool },
        })
    }
}

/// Resolve an Enter / Ctrl+Enter / Alt+Enter keypress strictly from the active row's capabilities.
///
/// Modifier shortcuts on rows that do not support SFTP or Monitor return `None` so they never
/// silently fall through to executing the default row action.
pub fn resolve_palette_enter_action(
    entry: &PaletteEntry,
    primary: bool,
    alt: bool,
) -> Option<PaletteAction> {
    if primary {
        return entry.tool_action(PaneTool::Sftp);
    }
    if alt {
        return entry.tool_action(PaneTool::Monitor);
    }
    Some(entry.action.clone())
}

/// Score a Unicode case-insensitive query against a candidate text (`Some(score)` higher is better).
pub fn fuzzy_match_score(query: &str, haystack: &str) -> Option<i32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(1);
    }
    let h = haystack.to_lowercase();
    if h == q {
        return Some(1000);
    }
    if h.starts_with(&q) {
        return Some(800 - (h.chars().count() as i32 - q.chars().count() as i32).min(200));
    }
    if let Some(pos) = h.find(&q) {
        let word_bonus = if pos == 0
            || h[..pos]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_alphanumeric())
        {
            120
        } else {
            0
        };
        return Some(500 + word_bonus - (h[..pos].chars().count() as i32).min(200));
    }

    // Subsequence match preserving order.
    let mut h_chars = h.chars();
    let mut gaps = 0i32;
    for qc in q.chars() {
        let mut matched = false;
        for hc in h_chars.by_ref() {
            if hc == qc {
                matched = true;
                break;
            }
            gaps += 1;
        }
        if !matched {
            return None;
        }
    }
    Some((200 - gaps.min(180)).max(1))
}

/// Wrap keyboard selection index cleanly around `[0, len)`.
pub fn wrap_selection(current: usize, delta: isize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let len_isize = len as isize;
    (((current as isize + delta) % len_isize) + len_isize) as usize % len
}

/// Compute the rendered child index inside the scrollable palette list for `selected_index`,
/// accounting for group header dividers emitted before each group transition.
pub fn palette_scroll_child_index(entries: &[PaletteEntry], selected_index: usize) -> usize {
    if entries.is_empty() {
        return 0;
    }
    let target = selected_index.min(entries.len() - 1);
    let mut child_idx = 0usize;
    let mut last_group: Option<PaletteGroup> = None;
    for (idx, entry) in entries.iter().enumerate() {
        if last_group != Some(entry.group) {
            last_group = Some(entry.group);
            child_idx += 1;
        }
        if idx == target {
            return child_idx;
        }
        child_idx += 1;
    }
    child_idx
}

/// Build grouped, ranked launcher entries for the current query and application state.
#[allow(clippy::too_many_arguments)]
pub fn build_palette_entries(
    mode: PaletteMode,
    query: &str,
    servers: &[ServerProfile],
    remote_desktops: &[RemoteDesktopProfile],
    local_shells: &[LocalShellProfile],
    workspaces: &[WorkspaceTabEntry],
    snippets: &[Snippet],
    vault_enabled: bool,
    vault_unlocked: bool,
    i18n: &I18n,
) -> Vec<PaletteEntry> {
    let trimmed = query.trim();
    let mut scored: Vec<(PaletteGroup, i32, usize, PaletteEntry)> = Vec::new();
    let mut seq = 0usize;

    let mut push_if_match = |group: PaletteGroup, search_text: &str, entry: PaletteEntry| {
        if let Some(score) = fuzzy_match_score(trimmed, search_text) {
            seq += 1;
            scored.push((group, score, seq, entry));
        }
    };

    if mode == PaletteMode::CommandPalette {
        for ws in workspaces {
            let subtitle = match &ws.target {
                crate::app::state::WorkspaceTabTarget::Local { profile } => {
                    profile.display_name.clone()
                }
                crate::app::state::WorkspaceTabTarget::Remote { server_id, .. } => servers
                    .iter()
                    .find(|s| s.id == *server_id)
                    .map(format_server_endpoint)
                    .unwrap_or_else(|| i18n.text("nav", "workspace").to_string()),
                crate::app::state::WorkspaceTabTarget::RemoteDesktop { profile_id } => {
                    remote_desktops
                        .iter()
                        .find(|p| p.id == *profile_id)
                        .map(|p| format!("{}:{}", p.host, p.port))
                        .unwrap_or_else(|| i18n.text("nav", "remote_desktop").to_string())
                }
            };
            let is_local = ws.target.is_local();
            let search = format!("{} {}", ws.title, subtitle);
            push_if_match(
                PaletteGroup::OpenSessions,
                &search,
                PaletteEntry {
                    group: PaletteGroup::OpenSessions,
                    title: ws.title.clone(),
                    subtitle,
                    redact_title: !is_local,
                    redact_subtitle: !is_local,
                    workspace_id: Some(ws.id),
                    server_id: ws.target.remote_server_id(),
                    action: PaletteAction::FocusWorkspace(ws.id),
                },
            );
        }
    }

    for server in servers {
        let endpoint = format_server_endpoint(server);
        let search = format!("{} {} {}", server.name, endpoint, server.host);
        push_if_match(
            PaletteGroup::SavedServers,
            &search,
            PaletteEntry {
                group: PaletteGroup::SavedServers,
                title: server.name.clone(),
                subtitle: endpoint,
                redact_title: true,
                redact_subtitle: true,
                workspace_id: None,
                server_id: Some(server.id),
                action: PaletteAction::ConnectServer {
                    server_id: server.id,
                    tool: PaneTool::Terminal,
                },
            },
        );
    }

    for rd in remote_desktops {
        let proto = rd.protocol.as_str().to_ascii_uppercase();
        let subtitle = format!("{proto} · {}:{}", rd.host, rd.port);
        let search = format!("{} {} {}", rd.name, proto, rd.host);
        push_if_match(
            PaletteGroup::RemoteDesktops,
            &search,
            PaletteEntry {
                group: PaletteGroup::RemoteDesktops,
                title: rd.name.clone(),
                subtitle,
                redact_title: true,
                redact_subtitle: true,
                workspace_id: None,
                server_id: None,
                action: PaletteAction::ConnectRemoteDesktop(rd.id),
            },
        );
    }

    for (index, shell) in local_shells.iter().enumerate() {
        let title = format!("{} · {}", i18n.text("local", "title"), shell.display_name);
        let search = format!("{title} {} local shell terminal", shell.program);
        push_if_match(
            PaletteGroup::LocalShells,
            &search,
            PaletteEntry {
                group: PaletteGroup::LocalShells,
                title,
                subtitle: shell.program.clone(),
                redact_title: false,
                redact_subtitle: false,
                workspace_id: None,
                server_id: None,
                action: PaletteAction::OpenLocalShell(index),
            },
        );
    }

    if looks_like_quick_connect_query(trimmed)
        && let Some(parsed) = parse_quick_connect_input(trimmed)
    {
        let endpoint = match &parsed.username {
            Some(user) => format!("{user}@{}:{}", parsed.host, parsed.port),
            None => format!("{}:{}", parsed.host, parsed.port),
        };
        let title = i18n.format("palette", "quick_connect_target", &[("target", &endpoint)]);
        push_if_match(
            PaletteGroup::QuickConnect,
            trimmed,
            PaletteEntry {
                group: PaletteGroup::QuickConnect,
                title,
                subtitle: parsed.raw.clone(),
                redact_title: false,
                redact_subtitle: true,
                workspace_id: None,
                server_id: None,
                action: PaletteAction::QuickConnect(parsed),
            },
        );
    }

    if mode == PaletteMode::CommandPalette {
        for snippet in snippets {
            let search = format!(
                "{} {} {}",
                snippet.name, snippet.description, snippet.command
            );
            push_if_match(
                PaletteGroup::Snippets,
                &search,
                PaletteEntry {
                    group: PaletteGroup::Snippets,
                    title: snippet.name.clone(),
                    subtitle: snippet.command.clone(),
                    redact_title: false,
                    redact_subtitle: false,
                    workspace_id: None,
                    server_id: None,
                    action: PaletteAction::OpenSnippet(snippet.id),
                },
            );
        }

        let nav_commands = [
            (
                NavSection::Home,
                i18n.text("nav", "home"),
                "home quick connect",
            ),
            (
                NavSection::Servers,
                i18n.text("nav", "servers"),
                "servers folders",
            ),
            (
                NavSection::Identities,
                i18n.text("nav", "identities"),
                "identities keys host keys",
            ),
            (
                NavSection::PortForwards,
                i18n.text("nav", "port_forwards"),
                "port forward tunnel socks5",
            ),
            (
                NavSection::Snippets,
                i18n.text("nav", "snippets"),
                "snippets batch commands",
            ),
            (
                NavSection::RemoteDesktop,
                i18n.text("nav", "remote_desktop"),
                "remote desktop vnc rdp",
            ),
            (
                NavSection::Settings,
                i18n.text("nav", "settings"),
                "settings preferences theme sync backup",
            ),
        ];
        for (section, label, keywords) in nav_commands {
            let title = i18n.format("palette", "cmd_go_to", &[("section", label)]);
            let search = format!("{title} {label} {keywords}");
            push_if_match(
                PaletteGroup::Commands,
                &search,
                PaletteEntry {
                    group: PaletteGroup::Commands,
                    title,
                    subtitle: i18n.text("palette", "category_navigation").to_string(),
                    redact_title: false,
                    redact_subtitle: false,
                    workspace_id: None,
                    server_id: None,
                    action: PaletteAction::Navigate(section),
                },
            );
        }

        let app_commands = [
            (
                i18n.text("palette", "cmd_toggle_theme"),
                "theme light dark appearance",
                PaletteAction::ToggleTheme,
            ),
            (
                i18n.text("palette", "cmd_cycle_privacy"),
                "privacy redaction hide mask screen share",
                PaletteAction::CyclePrivacyRedaction,
            ),
            (
                i18n.text("palette", "cmd_toggle_sidebar"),
                "sidebar collapse expand panel",
                PaletteAction::ToggleSidebar,
            ),
            (
                i18n.text("palette", "cmd_sync_now"),
                "sync now e2ee webdav s3 git",
                PaletteAction::TriggerSyncNow,
            ),
        ];
        for (label, keywords, action) in app_commands {
            let search = format!("{label} {keywords}");
            push_if_match(
                PaletteGroup::Commands,
                &search,
                PaletteEntry {
                    group: PaletteGroup::Commands,
                    title: label.to_string(),
                    subtitle: i18n.text("palette", "category_action").to_string(),
                    redact_title: false,
                    redact_subtitle: false,
                    workspace_id: None,
                    server_id: None,
                    action,
                },
            );
        }

        if vault_enabled {
            let label = if vault_unlocked {
                i18n.text("vault", "lock_button")
            } else {
                i18n.text("vault", "unlock_button")
            };
            let search = format!("{label} vault lock unlock master password");
            push_if_match(
                PaletteGroup::Commands,
                &search,
                PaletteEntry {
                    group: PaletteGroup::Commands,
                    title: label.to_string(),
                    subtitle: i18n.text("vault", "title").to_string(),
                    redact_title: false,
                    redact_subtitle: false,
                    workspace_id: None,
                    server_id: None,
                    action: PaletteAction::ToggleVaultLock,
                },
            );
        }
    }

    let empty_new_session = mode == PaletteMode::NewSession && trimmed.is_empty();
    let group_rank = |group: PaletteGroup| -> u8 {
        if empty_new_session {
            match group {
                PaletteGroup::LocalShells => 0,
                PaletteGroup::SavedServers => 1,
                PaletteGroup::RemoteDesktops => 2,
                PaletteGroup::OpenSessions => 3,
                PaletteGroup::QuickConnect => 4,
                PaletteGroup::Snippets => 5,
                PaletteGroup::Commands => 6,
            }
        } else {
            group as u8
        }
    };

    scored.sort_by(|a, b| {
        group_rank(a.0)
            .cmp(&group_rank(b.0))
            .then_with(|| b.1.cmp(&a.1))
            .then(a.2.cmp(&b.2))
    });
    scored.into_iter().map(|(_, _, _, entry)| entry).collect()
}

fn format_server_endpoint(server: &ServerProfile) -> String {
    match &server.username {
        Some(user) if !user.is_empty() => format!("{user}@{}:{}", server.host, server.port),
        _ => format!("{}:{}", server.host, server.port),
    }
}

/// Props for rendering the floating Command Palette / New Session overlay.
pub struct CommandPaletteProps<'a> {
    pub mode: PaletteMode,
    pub input: &'a Entity<InputState>,
    pub scroll_handle: &'a ScrollHandle,
    pub entries: &'a [PaletteEntry],
    pub selected_index: usize,
    pub redaction: PrivacyRedactionLevel,
    pub i18n: &'a I18n,
    pub on_activate: ValueCallback<PaletteAction>,
    pub on_close: ActionCallback,
}

/// Render the floating centered Command Palette or New Session overlay.
pub fn render_command_palette(
    props: CommandPaletteProps<'_>,
    cx: &App,
) -> impl IntoElement + use<> {
    let palette = UiPalette::of(cx);
    let CommandPaletteProps {
        mode,
        input,
        scroll_handle,
        entries,
        selected_index,
        redaction,
        i18n,
        on_activate,
        on_close,
    } = props;

    let close_backdrop = on_close.clone();
    let mut list = v_flex()
        .id("command-palette-list")
        .w_full()
        .max_h(px(400.0))
        .p(px(SPACE_SM))
        .gap(px(2.0))
        .overflow_y_scroll()
        .track_scroll(scroll_handle);

    if entries.is_empty() {
        list = list.child(
            div()
                .w_full()
                .py(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(FONT_BODY_PX))
                .text_color(palette.ink_secondary)
                .child(i18n.text("palette", "no_results").to_string()),
        );
    } else {
        let mut last_group: Option<PaletteGroup> = None;
        for (idx, entry) in entries.iter().enumerate() {
            if last_group != Some(entry.group) {
                last_group = Some(entry.group);
                list = list.child(
                    div()
                        .px(px(SPACE_SM))
                        .pt(px(if idx == 0 { 2.0 } else { 8.0 }))
                        .pb(px(3.0))
                        .text_size(px(FONT_LABEL_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("palette", entry.group.label_key()).to_uppercase()),
                );
            }

            let is_selected = idx == selected_index;
            let action = entry.action.clone();
            let activate_row = on_activate.clone();

            let display_title =
                if entry.group == PaletteGroup::QuickConnect && redaction.hides_addresses() {
                    i18n.text("palette", "quick_connect_redacted").to_string()
                } else {
                    entry.title.clone()
                };
            let title_el = render_redactable_text(
                &display_title,
                entry.redact_title && should_mask_remote_title(redaction, false, &display_title),
                FONT_BODY_PX,
                palette.ink_primary,
                is_selected,
                palette,
            );

            let trailing = if is_selected
                && let Some(sftp_action) = entry.tool_action(PaneTool::Sftp)
                && let Some(mon_action) = entry.tool_action(PaneTool::Monitor)
                && let Some(rd_action) = entry.tool_action(PaneTool::RemoteDesktop)
            {
                let sftp_cb = on_activate.clone();
                let mon_cb = on_activate.clone();
                let rd_cb = on_activate.clone();
                h_flex()
                    .gap(px(SPACE_XS))
                    .items_center()
                    .flex_none()
                    .child(
                        Button::new(ElementId::Name(format!("pal-sftp-{idx}").into()))
                            .ghost()
                            .label(i18n.text("workspace", "tool_sftp"))
                            .on_click(move |_ev, window, cx| {
                                cx.stop_propagation();
                                sftp_cb(sftp_action.clone(), window, cx);
                            }),
                    )
                    .child(
                        Button::new(ElementId::Name(format!("pal-mon-{idx}").into()))
                            .ghost()
                            .label(i18n.text("workspace", "tool_monitor"))
                            .on_click(move |_ev, window, cx| {
                                cx.stop_propagation();
                                mon_cb(mon_action.clone(), window, cx);
                            }),
                    )
                    .child(
                        Button::new(ElementId::Name(format!("pal-rd-{idx}").into()))
                            .ghost()
                            .label(i18n.text("workspace", "tool_remote_desktop"))
                            .on_click(move |_ev, window, cx| {
                                cx.stop_propagation();
                                rd_cb(rd_action.clone(), window, cx);
                            }),
                    )
                    .into_any_element()
            } else {
                render_redactable_text(
                    &entry.subtitle,
                    entry.redact_subtitle && redaction.hides_addresses(),
                    FONT_CODE_PX,
                    palette.ink_tertiary,
                    false,
                    palette,
                )
            };

            list = list.child(
                h_flex()
                    .id(ElementId::Name(format!("palette-row-{idx}").into()))
                    .w_full()
                    .h(px(34.0))
                    .px(px(SPACE_SM))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .justify_between()
                    .rounded(px(RADIUS_MD))
                    .cursor_pointer()
                    .when(is_selected, |el| el.bg(palette.row_selected))
                    .hover(move |s| s.bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| activate_row(action.clone(), window, cx))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .overflow_hidden()
                            .child(title_el),
                    )
                    .child(trailing),
            );
        }
    }

    let active_entry = entries.get(selected_index);
    let mut left_hints = h_flex().gap(px(SPACE_MD)).items_center().child(key_hint(
        "Enter",
        i18n.text("palette", "hint_run"),
        palette,
    ));
    if active_entry.is_some_and(PaletteEntry::supports_sftp) {
        left_hints = left_hints.child(key_hint(
            "Ctrl+Enter",
            i18n.text("workspace", "tool_sftp"),
            palette,
        ));
    }
    if active_entry.is_some_and(PaletteEntry::supports_monitor) {
        left_hints = left_hints.child(key_hint(
            "Alt+Enter",
            i18n.text("workspace", "tool_monitor"),
            palette,
        ));
    }

    let footer = h_flex()
        .w_full()
        .h(px(32.0))
        .px(px(SPACE_MD))
        .gap(px(SPACE_MD))
        .items_center()
        .justify_between()
        .border_t(px(1.0))
        .border_color(palette.hairline)
        .child(left_hints)
        .child(key_hint("Esc", i18n.text("common", "close"), palette));

    let panel = v_flex()
        .id("command-palette-panel")
        .w(px(mode.width_px()))
        .rounded(px(RADIUS_PANEL))
        .bg(palette.surface_elevated)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.modal_shadow())
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_ev, _window, cx| {
            cx.stop_propagation();
        })
        .child(
            h_flex()
                .w_full()
                .h(px(48.0))
                .px(px(14.0))
                .gap(px(SPACE_SM))
                .items_center()
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(ui_icon(IconName::Search, 16.0, palette.ink_tertiary))
                .child(
                    div()
                        .flex_grow(1.0)
                        .child(Input::new(input).appearance(false)),
                ),
        )
        .child(
            div()
                .relative()
                .w_full()
                .child(list)
                .vertical_scrollbar(scroll_handle),
        )
        .child(footer)
        .relative()
        .with_animation(
            "command-palette-panel-reveal",
            modal_reveal_animation(),
            |el, delta| el.opacity(delta),
        );

    let scrim = div()
        .absolute()
        .inset(px(0.0))
        .bg(palette.modal_scrim)
        .with_animation(
            "command-palette-scrim-reveal",
            modal_reveal_animation(),
            |el, delta| el.opacity(delta),
        );

    div()
        .id("command-palette-backdrop")
        .absolute()
        .inset(px(0.0))
        .pt(px(8.0))
        .flex()
        .items_start()
        .justify_center()
        .on_mouse_down(MouseButton::Left, move |_ev, window, cx| {
            close_backdrop(window, cx);
        })
        .child(scrim)
        .child(panel)
}

fn key_hint(keys: &str, label: &str, palette: UiPalette) -> impl IntoElement {
    h_flex()
        .gap(px(SPACE_XS))
        .items_center()
        .child(
            div()
                .px(px(6.0))
                .py(px(1.5))
                .rounded(px(RADIUS_XS))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .shadow(palette.keycap_shadow())
                .text_size(px(FONT_HELP_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(keys.to_string()),
        )
        .child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_tertiary)
                .child(label.to_string()),
        )
}

#[cfg(test)]
mod tests {
    use domain::model::{KeepalivePolicy, LocalShellKind, TransportKind};

    use super::*;

    fn sample_server(name: &str, host: &str) -> ServerProfile {
        ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: name.into(),
            host: host.into(),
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
        }
    }

    #[test]
    fn ranks_exact_prefix_substring_and_fuzzy_matches() {
        let exact = fuzzy_match_score("prod", "prod").unwrap();
        let prefix = fuzzy_match_score("prod", "prod-api").unwrap();
        let substr = fuzzy_match_score("prod", "eu-prod-01").unwrap();
        let fuzzy = fuzzy_match_score("prd", "prod-api").unwrap();
        assert!(exact > prefix);
        assert!(prefix > substr);
        assert!(substr > fuzzy);
        assert!(fuzzy_match_score("xyz", "prod-api").is_none());
    }

    #[test]
    fn groups_results_and_adds_quick_connect_fallback_only_for_endpoints() {
        let i18n = I18n::default();
        let servers = vec![
            sample_server("Prod API", "10.0.0.10"),
            sample_server("Staging DB", "10.0.0.20"),
        ];
        let shells = vec![LocalShellProfile {
            kind: LocalShellKind::Bash,
            display_name: "Bash".into(),
            program: "/bin/bash".into(),
            args: Vec::new(),
        }];

        let all = build_palette_entries(
            PaletteMode::CommandPalette,
            "",
            &servers,
            &[],
            &shells,
            &[],
            &[],
            false,
            false,
            &i18n,
        );
        assert!(all.iter().any(|e| e.group == PaletteGroup::SavedServers));
        assert!(all.iter().any(|e| e.group == PaletteGroup::Commands));
        assert!(!all.iter().any(|e| e.group == PaletteGroup::QuickConnect));
        // Server entries carry redaction flags so Privacy Redaction masks them.
        assert!(
            all.iter()
                .filter(|e| e.group == PaletteGroup::SavedServers)
                .all(|e| e.redact_title && e.redact_subtitle)
        );

        let qc = build_palette_entries(
            PaletteMode::NewSession,
            "ssh deploy@192.168.1.50 -p 2222",
            &servers,
            &[],
            &shells,
            &[],
            &[],
            false,
            false,
            &i18n,
        );
        assert_eq!(qc.len(), 1);
        assert_eq!(qc[0].group, PaletteGroup::QuickConnect);
        assert!(qc[0].redact_subtitle);
        assert!(matches!(
            qc[0].action,
            PaletteAction::QuickConnect(ref parsed)
                if parsed.host == "192.168.1.50" && parsed.port == 2222
        ));

        // Empty NewSession prioritizes local shells ahead of saved servers.
        let empty_new = build_palette_entries(
            PaletteMode::NewSession,
            "",
            &servers,
            &[],
            &shells,
            &[],
            &[],
            false,
            false,
            &i18n,
        );
        assert_eq!(empty_new[0].group, PaletteGroup::LocalShells);
    }

    #[test]
    fn capability_shortcuts_never_fall_through_on_unsupported_rows() {
        let i18n = I18n::default();
        let server = sample_server("Prod API", "10.0.0.10");
        let server_id = server.id;
        let shells = vec![LocalShellProfile {
            kind: LocalShellKind::Bash,
            display_name: "Bash".into(),
            program: "/bin/bash".into(),
            args: Vec::new(),
        }];

        let entries = build_palette_entries(
            PaletteMode::CommandPalette,
            "",
            &[server],
            &[],
            &shells,
            &[],
            &[],
            false,
            false,
            &i18n,
        );
        let ssh_row = entries
            .iter()
            .find(|e| e.group == PaletteGroup::SavedServers)
            .expect("ssh row");
        let local_row = entries
            .iter()
            .find(|e| e.group == PaletteGroup::LocalShells)
            .expect("local row");
        let cmd_row = entries
            .iter()
            .find(|e| e.group == PaletteGroup::Commands)
            .expect("command row");

        assert!(ssh_row.supports_sftp());
        assert!(ssh_row.supports_monitor());
        assert_eq!(
            resolve_palette_enter_action(ssh_row, true, false),
            Some(PaletteAction::ConnectServer {
                server_id,
                tool: PaneTool::Sftp
            })
        );
        assert_eq!(
            resolve_palette_enter_action(ssh_row, false, true),
            Some(PaletteAction::ConnectServer {
                server_id,
                tool: PaneTool::Monitor
            })
        );

        assert!(!local_row.supports_sftp());
        assert!(!local_row.supports_monitor());
        assert_eq!(resolve_palette_enter_action(local_row, true, false), None);
        assert_eq!(resolve_palette_enter_action(local_row, false, true), None);
        assert_eq!(
            resolve_palette_enter_action(local_row, false, false),
            Some(PaletteAction::OpenLocalShell(0))
        );

        assert_eq!(resolve_palette_enter_action(cmd_row, true, false), None);
        assert_eq!(resolve_palette_enter_action(cmd_row, false, true), None);
        assert!(resolve_palette_enter_action(cmd_row, false, false).is_some());
    }

    #[test]
    fn wrap_selection_cycles_forward_and_backward() {
        assert_eq!(wrap_selection(0, 1, 3), 1);
        assert_eq!(wrap_selection(2, 1, 3), 0);
        assert_eq!(wrap_selection(0, -1, 3), 2);
        assert_eq!(wrap_selection(0, 1, 0), 0);
    }

    #[test]
    fn fuzzy_match_handles_unicode_vietnamese_case_folding() {
        assert!(fuzzy_match_score("đoạn", "Đoạn lệnh").is_some());
        assert!(fuzzy_match_score("ĐOẠN", "đoạn lệnh").is_some());
        assert!(fuzzy_match_score("đà", "Máy chủ Đà Nẵng").is_some());
    }

    #[test]
    fn open_session_tool_actions_bind_to_workspace_id_even_for_ephemeral_and_duplicate_sessions() {
        use crate::app::state::{TabStatus, WorkspaceTabTarget};

        let i18n = I18n::default();
        let saved = sample_server("Prod API", "10.0.0.10");
        let ephemeral_id = ServerId::generate();
        let workspaces = vec![
            WorkspaceTabEntry {
                id: 11,
                title: "Prod API".into(),
                target: WorkspaceTabTarget::Remote {
                    server_id: saved.id,
                    is_ephemeral: false,
                },
                status: TabStatus::Connected,
            },
            WorkspaceTabEntry {
                id: 22,
                title: "ops@10.0.0.99".into(),
                target: WorkspaceTabTarget::Remote {
                    server_id: ephemeral_id,
                    is_ephemeral: true,
                },
                status: TabStatus::Connected,
            },
        ];

        let entries = build_palette_entries(
            PaletteMode::CommandPalette,
            "",
            &[saved],
            &[],
            &[],
            &workspaces,
            &[],
            false,
            false,
            &i18n,
        );
        let first_session = entries
            .iter()
            .find(|e| e.workspace_id == Some(11))
            .expect("saved open session");
        let ephemeral_session = entries
            .iter()
            .find(|e| e.workspace_id == Some(22))
            .expect("ephemeral open session");

        assert_eq!(
            resolve_palette_enter_action(first_session, true, false),
            Some(PaletteAction::SwitchWorkspaceTool {
                workspace_id: 11,
                tool: PaneTool::Sftp,
            })
        );
        assert_eq!(
            resolve_palette_enter_action(ephemeral_session, false, true),
            Some(PaletteAction::SwitchWorkspaceTool {
                workspace_id: 22,
                tool: PaneTool::Monitor,
            })
        );
        // Scroll child index accounts for group headers before each section.
        assert_eq!(palette_scroll_child_index(&entries, 0), 1);
        assert_eq!(palette_scroll_child_index(&entries, 1), 2);
        assert_eq!(palette_scroll_child_index(&entries, 2), 4);
    }
}
