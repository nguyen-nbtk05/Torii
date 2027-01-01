//! Fork-faithful Servers & Folders view aligned with `DESIGN.md`:
//!
//! - Top floating pill bar (`Privacy | Open Terminals...`, Indigo `+ New Server`, borderless
//!   pill search) with an anchored `Open Terminals...` dropdown listing Local Shells and Open
//!   Sessions.
//! - Single elevated `#F3F3F5` `r=16px` paper table card with inline sentence-case folder group
//!   headers + right-aligned counts, `54px` two-line server rows with inset hairlines, live tabular
//!   CPU percentages, flat `Files`/`Monitor` links, and soft `Connect` pill buttons turning Indigo
//!   on hover.
//! - Floating `ServerEditor` and `Folder` modal overlays reusable from both Home and Servers.

use std::collections::{HashMap, HashSet};

use domain::model::{
    AuthMethod, Folder, FolderId, Identity, IdentityId, LocalShellProfile, MonitorSample,
    RemoteDesktopId, RemoteDesktopProfile, ServerId, ServerProfile, TransportKind,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, px, relative,
};

use crate::app::i18n::I18n;
use crate::app::state::{FolderFilter, WorkspaceTabEntry};
use crate::app::workspace::PaneTool;
use crate::components::privacy::{
    PrivacyRedactionLevel, render_redactable_text, should_mask_remote_title,
};
use crate::components::ui::{inset_hairline, primary_pill_button, render_modal_overlay, ui_icon};
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::{
    FLOATING_PILL_HEIGHT_PX, FONT_AXIS_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX,
    FONT_HELP_PX, FONT_TITLE_PX, PAGE_PADDING_X_PX, RADIUS_CARD, RADIUS_MD, RADIUS_PANEL,
    RADIUS_PILL, RADIUS_SM, SERVER_CARD_GAP_PX, SERVER_CARD_MIN_WIDTH_PX, SPACE_LG, SPACE_MD,
    SPACE_SM, SPACE_XS, SPACE_XXL, TOP_BAR_HEIGHT_PX, UiPalette,
};
use crate::views::home::quick_connect::compute_grid_columns;
use crate::views::home::render_server_card;

/// Protocol filter in the Servers view header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ServersProtocolFilter {
    #[default]
    All,
    Ssh,
    RemoteDesktop,
}

/// Presentation layout mode in the Servers view header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ServersViewMode {
    #[default]
    List,
    Cards,
}

/// Responsive column visibility and action-column budget for the Servers list table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ServersTableColumns {
    pub show_identity: bool,
    pub show_cpu: bool,
    pub show_protocol: bool,
    pub compact_actions: bool,
    pub actions_width_px: f32,
}

/// Compute which secondary columns remain visible so `NAME` and `ADDRESS` retain generous
/// readable width even at the minimum `940 × 600px` window with a maxed `320px` sidebar.
pub fn compute_servers_table_columns(container_width_px: f32) -> ServersTableColumns {
    let show_cpu = container_width_px >= 900.0;
    let show_identity = container_width_px >= 820.0;
    let show_protocol = container_width_px >= 720.0;
    let compact_actions = container_width_px < 660.0;
    let actions_width_px = if compact_actions { 172.0 } else { 236.0 };
    ServersTableColumns {
        show_identity,
        show_cpu,
        show_protocol,
        compact_actions,
        actions_width_px,
    }
}

/// Pure filter combining folder scope, protocol scope, and Unicode case-insensitive search query.
pub fn filter_servers_and_remote_desktops<'a>(
    servers: &'a [ServerProfile],
    remote_desktops: &'a [RemoteDesktopProfile],
    folder_filter: FolderFilter,
    protocol_filter: ServersProtocolFilter,
    search_query: &str,
) -> (Vec<&'a ServerProfile>, Vec<&'a RemoteDesktopProfile>) {
    let needle = search_query.trim().to_lowercase();
    let matches_query = |name: &str, host: &str, user: Option<&str>| -> bool {
        if needle.is_empty() {
            return true;
        }
        name.to_lowercase().contains(&needle)
            || host.to_lowercase().contains(&needle)
            || user.is_some_and(|u| u.to_lowercase().contains(&needle))
    };

    let filtered_servers = if protocol_filter == ServersProtocolFilter::RemoteDesktop {
        Vec::new()
    } else {
        servers
            .iter()
            .filter(|server| match folder_filter {
                FolderFilter::All => true,
                FolderFilter::Ungrouped => server.folder_id.is_none(),
                FolderFilter::Folder(fid) => server.folder_id == Some(fid),
            })
            .filter(|server| matches_query(&server.name, &server.host, server.username.as_deref()))
            .collect()
    };

    let filtered_rd =
        if protocol_filter == ServersProtocolFilter::Ssh || folder_filter != FolderFilter::All {
            Vec::new()
        } else {
            remote_desktops
                .iter()
                .filter(|rd| matches_query(&rd.name, &rd.host, rd.username.as_deref()))
                .collect()
        };

    (filtered_servers, filtered_rd)
}

/// Transport selector inside the Add/Edit Server modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerTransportChoice {
    DirectTcp,
    ProxyJump,
    CloudflareServiceToken,
    CloudflareInteractiveSso,
}

/// Form input entities owned by the Servers modal editor.
pub struct ServerEditorForm {
    pub folder_name: Entity<InputState>,
    pub name: Entity<InputState>,
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub username: Entity<InputState>,
    pub secret: Entity<InputState>,
    pub private_key: Entity<TextareaState>,
    pub passphrase: Entity<InputState>,
    pub cf_hostname: Entity<InputState>,
    pub cf_client_id: Entity<InputState>,
    pub cf_client_secret: Entity<InputState>,
    pub selected_folder_id: Option<FolderId>,
    pub selected_identity_id: Option<IdentityId>,
    pub auth_method: AuthMethod,
    pub transport_choice: ServerTransportChoice,
    pub jump_server_id: Option<ServerId>,
    pub session_only_secret: bool,
}

/// Callbacks injected by `ToriiApp` into the Servers view.
pub struct ServersViewCallbacks {
    pub on_select_protocol: ValueCallback<ServersProtocolFilter>,
    pub on_select_view_mode: ValueCallback<ServersViewMode>,
    pub on_clear_filters: ActionCallback,
    pub on_cycle_privacy: ActionCallback,
    pub on_toggle_open_terminals_menu: ActionCallback,
    pub on_close_open_terminals_menu: ActionCallback,
    pub on_focus_workspace: ValueCallback<u64>,
    pub on_open_new_server: ActionCallback,
    pub on_open_new_folder: ActionCallback,
    pub on_rename_folder: ValueCallback<FolderId>,
    pub on_delete_folder: ValueCallback<FolderId>,
    pub on_edit_server: ValueCallback<ServerId>,
    pub on_hover_server: ValueCallback<(ServerId, bool)>,
    pub on_connect_server: ValueCallback<ServerId>,
    pub on_connect_server_tool: ValueCallback<(ServerId, PaneTool)>,
    pub on_connect_remote_desktop: ValueCallback<RemoteDesktopId>,
    pub on_delete_server: ValueCallback<ServerId>,
    pub on_open_local_shell: ValueCallback<usize>,
}

/// Callbacks for the floating Add/Edit Server modal dialog.
pub struct ServerEditorModalCallbacks {
    pub on_set_folder: ValueCallback<Option<FolderId>>,
    pub on_set_identity: ValueCallback<Option<IdentityId>>,
    pub on_set_auth: ValueCallback<AuthMethod>,
    pub on_set_transport: ValueCallback<ServerTransportChoice>,
    pub on_set_jump_server: ValueCallback<Option<ServerId>>,
    pub on_toggle_session_only: ActionCallback,
    pub on_save_server: ActionCallback,
    pub on_save_and_connect: ActionCallback,
    pub on_cancel_edit: ActionCallback,
}

/// Render the clean Fork-faithful Servers view with floating pill bar, single elevated paper
/// table card (inline folder groups), optional `Cards` layout, and `Open Terminals...` popover.
#[allow(clippy::too_many_arguments)]
pub fn render_servers_view(
    folders: &[Folder],
    servers: &[ServerProfile],
    remote_desktops: &[RemoteDesktopProfile],
    identities: &[Identity],
    connected_servers: &HashSet<ServerId>,
    latest_samples: &HashMap<ServerId, MonitorSample>,
    workspace_tabs: &[WorkspaceTabEntry],
    folder_filter: FolderFilter,
    protocol_filter: ServersProtocolFilter,
    view_mode: ServersViewMode,
    hovered_server_id: Option<ServerId>,
    redaction: PrivacyRedactionLevel,
    search_input: &Entity<InputState>,
    open_terminals_menu_open: bool,
    local_shells: &[LocalShellProfile],
    container_width_px: f32,
    i18n: &I18n,
    callbacks: &ServersViewCallbacks,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let palette = UiPalette::of(cx);
    let search_query = search_input.read(cx).value().to_string();
    let (filtered_servers, filtered_rd) = filter_servers_and_remote_desktops(
        servers,
        remote_desktops,
        folder_filter,
        protocol_filter,
        &search_query,
    );

    let folder_map: HashMap<_, _> = folders.iter().map(|f| (f.id, f.name.as_str())).collect();
    let identity_map: HashMap<_, _> = identities.iter().map(|i| (i.id, i.name.as_str())).collect();

    // 1. Top floating pill bar: [Privacy | Open Terminals...]  [+ New Server]  [Search servers]
    let cycle_privacy_cb = callbacks.on_cycle_privacy.clone();
    let toggle_terms_cb = callbacks.on_toggle_open_terminals_menu.clone();
    let new_server_cb = callbacks.on_open_new_server.clone();

    let grouped_pill = h_flex()
        .h(px(FLOATING_PILL_HEIGHT_PX))
        .rounded(px(RADIUS_PILL))
        .bg(palette.pill)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.pill_shadow())
        .overflow_hidden()
        .child(
            h_flex()
                .id("srv-privacy-toggle")
                .h_full()
                .px(px(12.0))
                .gap(px(6.0))
                .items_center()
                .rounded_l(px(RADIUS_PILL))
                .cursor_pointer()
                .when(redaction.is_active(), |el| el.bg(palette.accent_fill))
                .hover(move |s| s.bg(palette.row_hover))
                .on_click(move |_ev, window, cx| cycle_privacy_cb(window, cx))
                .child(ui_icon(
                    if redaction.is_active() {
                        IconName::EyeOff
                    } else {
                        IconName::Eye
                    },
                    14.0,
                    if redaction.is_active() {
                        palette.accent
                    } else {
                        palette.ink_primary
                    },
                ))
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX - 0.5))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(if redaction.is_active() {
                            palette.accent
                        } else {
                            palette.ink_primary
                        })
                        .whitespace_nowrap()
                        .child(i18n.text("privacy", "toggle_label").to_string()),
                ),
        )
        .child(div().w(px(1.0)).h(px(16.0)).bg(palette.hairline))
        .child(
            h_flex()
                .id("srv-open-terminals-btn")
                .h_full()
                .px(px(12.0))
                .gap(px(6.0))
                .items_center()
                .rounded_r(px(RADIUS_PILL))
                .cursor_pointer()
                .when(open_terminals_menu_open, |el| el.bg(palette.row_selected))
                .hover(move |s| s.bg(palette.row_hover))
                .on_click(move |_ev, window, cx| toggle_terms_cb(window, cx))
                .child(ui_icon(IconName::SquareTerminal, 14.0, palette.ink_primary))
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX - 0.5))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_primary)
                        .whitespace_nowrap()
                        .child(i18n.text("servers", "open_terminals").to_string()),
                ),
        );

    let search_pill = h_flex()
        .w(px(220.0))
        .h(px(FLOATING_PILL_HEIGHT_PX))
        .px(px(12.0))
        .gap(px(6.0))
        .items_center()
        .rounded(px(RADIUS_PILL))
        .bg(palette.control_fill)
        .border(px(1.0))
        .border_color(palette.hairline)
        .child(ui_icon(IconName::Search, 14.0, palette.ink_tertiary))
        .child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .child(Input::new(search_input).appearance(false)),
        );

    let top_bar = h_flex()
        .w_full()
        .h(px(TOP_BAR_HEIGHT_PX))
        .px(px(PAGE_PADDING_X_PX))
        .gap(px(10.0))
        .items_center()
        .justify_end()
        .flex_none()
        .child(grouped_pill)
        .child(primary_pill_button(
            "srv-toggle-add",
            IconName::Plus,
            i18n.text("home", "new_server").to_string(),
            palette,
            new_server_cb.clone(),
        ))
        .child(search_pill);

    // 2. Page title row (`Servers`) + compact subtle controls (`+ Folder`, optional protocol filter, `List/Cards`).
    let new_folder_cb = callbacks.on_open_new_folder.clone();
    let list_cb = callbacks.on_select_view_mode.clone();
    let cards_cb = callbacks.on_select_view_mode.clone();

    let mut header_right = h_flex().gap(px(SPACE_SM)).items_center();

    if !remote_desktops.is_empty() || protocol_filter != ServersProtocolFilter::All {
        let mut proto_bar = h_flex()
            .h(px(28.0))
            .p(px(2.0))
            .gap(px(2.0))
            .items_center()
            .rounded(px(RADIUS_PILL))
            .bg(palette.control_fill);
        for (filter, id, label) in [
            (
                ServersProtocolFilter::All,
                "srv-proto-all",
                i18n.text("servers", "filter_all"),
            ),
            (
                ServersProtocolFilter::Ssh,
                "srv-proto-ssh",
                i18n.text("servers", "filter_ssh"),
            ),
            (
                ServersProtocolFilter::RemoteDesktop,
                "srv-proto-rd",
                i18n.text("servers", "filter_remote_desktop"),
            ),
        ] {
            let cb = callbacks.on_select_protocol.clone();
            let active = protocol_filter == filter;
            proto_bar = proto_bar.child(
                h_flex()
                    .id(id)
                    .h(px(24.0))
                    .px(px(10.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .cursor_pointer()
                    .when(active, |el| el.bg(palette.surface_elevated))
                    .on_click(move |_ev, window, cx| cb(filter, window, cx))
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .font_weight(if active {
                                gpui_kit::FontWeight::SEMIBOLD
                            } else {
                                gpui_kit::FontWeight::NORMAL
                            })
                            .text_color(if active {
                                palette.ink_primary
                            } else {
                                palette.ink_secondary
                            })
                            .child(label.to_string()),
                    ),
            );
        }
        header_right = header_right.child(proto_bar);
    }

    header_right = header_right
        .child(
            h_flex()
                .id("srv-new-folder-btn")
                .h(px(28.0))
                .px(px(10.0))
                .gap(px(5.0))
                .items_center()
                .rounded(px(RADIUS_PILL))
                .bg(palette.pill)
                .border(px(1.0))
                .border_color(palette.hairline)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.surface_elevated))
                .on_click(move |_ev, window, cx| new_folder_cb(window, cx))
                .child(ui_icon(IconName::Folder, 13.0, palette.ink_secondary))
                .child(
                    div()
                        .text_size(px(FONT_HELP_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_primary)
                        .child(i18n.text("servers", "new_folder").to_string()),
                ),
        )
        .child(
            h_flex()
                .h(px(28.0))
                .p(px(2.0))
                .gap(px(2.0))
                .items_center()
                .rounded(px(RADIUS_PILL))
                .bg(palette.control_fill)
                .child(
                    div()
                        .id("srv-view-list")
                        .w(px(26.0))
                        .h(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_PILL))
                        .cursor_pointer()
                        .when(view_mode == ServersViewMode::List, |el| {
                            el.bg(palette.surface_elevated)
                        })
                        .on_click(move |_ev, window, cx| list_cb(ServersViewMode::List, window, cx))
                        .child(ui_icon(
                            IconName::LayoutList,
                            13.0,
                            if view_mode == ServersViewMode::List {
                                palette.accent
                            } else {
                                palette.ink_secondary
                            },
                        )),
                )
                .child(
                    div()
                        .id("srv-view-cards")
                        .w(px(26.0))
                        .h(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(RADIUS_PILL))
                        .cursor_pointer()
                        .when(view_mode == ServersViewMode::Cards, |el| {
                            el.bg(palette.surface_elevated)
                        })
                        .on_click(move |_ev, window, cx| {
                            cards_cb(ServersViewMode::Cards, window, cx)
                        })
                        .child(ui_icon(
                            IconName::LayoutGrid,
                            13.0,
                            if view_mode == ServersViewMode::Cards {
                                palette.accent
                            } else {
                                palette.ink_secondary
                            },
                        )),
                ),
        );

    let title_row = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_size(px(FONT_DISPLAY_PX))
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(palette.ink_primary)
                .child(i18n.text("nav", "servers").to_string()),
        )
        .child(header_right);

    // 3. Body: Single elevated paper table card (grouped inline by folder) OR `Cards` grid.
    let has_active_filter =
        !search_query.trim().is_empty() || protocol_filter != ServersProtocolFilter::All;
    let is_folder_scoped = folder_filter != FolderFilter::All;
    let is_truly_empty = servers.is_empty() && remote_desktops.is_empty();
    let clear_filters_cb = callbacks.on_clear_filters.clone();

    let body_el: AnyElement = if filtered_servers.is_empty() && filtered_rd.is_empty() {
        let (empty_msg, action_row): (String, AnyElement) = if is_truly_empty {
            (
                i18n.text("servers", "empty_state").to_string(),
                primary_pill_button(
                    "srv-empty-new-server",
                    IconName::Plus,
                    i18n.text("home", "new_server").to_string(),
                    palette,
                    new_server_cb,
                ),
            )
        } else if has_active_filter {
            (
                i18n.text("servers", "empty_filter").to_string(),
                Button::new("srv-empty-clear-filters")
                    .primary()
                    .label(i18n.text("servers", "clear_filters"))
                    .on_click(move |_ev, window, cx| clear_filters_cb(window, cx))
                    .into_any_element(),
            )
        } else if is_folder_scoped {
            (
                i18n.text("servers", "empty_folder").to_string(),
                h_flex()
                    .gap(px(SPACE_SM))
                    .items_center()
                    .child(
                        Button::new("srv-empty-show-all")
                            .ghost()
                            .label(i18n.text("home", "show_all"))
                            .on_click(move |_ev, window, cx| clear_filters_cb(window, cx)),
                    )
                    .child(primary_pill_button(
                        "srv-empty-folder-new-server",
                        IconName::Plus,
                        i18n.text("home", "new_server").to_string(),
                        palette,
                        new_server_cb,
                    ))
                    .into_any_element(),
            )
        } else {
            (
                i18n.text("servers", "empty_state").to_string(),
                primary_pill_button(
                    "srv-empty-new-server-fallback",
                    IconName::Plus,
                    i18n.text("home", "new_server").to_string(),
                    palette,
                    new_server_cb,
                ),
            )
        };
        v_flex()
            .w_full()
            .p(px(SPACE_XXL))
            .gap(px(SPACE_MD))
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_CARD))
            .bg(palette.surface)
            .border(px(1.0))
            .border_color(palette.hairline)
            .shadow(palette.card_shadow())
            .child(ui_icon(IconName::Server, 28.0, palette.ink_tertiary))
            .child(
                div()
                    .text_size(px(FONT_BODY_PX))
                    .text_color(palette.ink_secondary)
                    .child(empty_msg),
            )
            .child(action_row)
            .into_any_element()
    } else if view_mode == ServersViewMode::Cards {
        let cols = compute_grid_columns(
            (container_width_px - 2.0 * PAGE_PADDING_X_PX).max(SERVER_CARD_MIN_WIDTH_PX),
            SERVER_CARD_MIN_WIDTH_PX,
            SERVER_CARD_GAP_PX,
        );
        let mut grid = v_flex().w_full().gap(px(SERVER_CARD_GAP_PX));
        for chunk in filtered_servers.chunks(cols) {
            let mut row = h_flex().w_full().gap(px(SERVER_CARD_GAP_PX));
            for server in chunk {
                let folder_name = server.folder_id.and_then(|id| folder_map.get(&id).copied());
                let missing_id = server
                    .identity_id
                    .is_some_and(|id| !identity_map.contains_key(&id));
                let identity_label = server
                    .identity_id
                    .and_then(|id| identity_map.get(&id).copied())
                    .unwrap_or_else(|| i18n.text("servers", "identity_automatic"));
                row = row.child(render_server_card(
                    "srv",
                    server,
                    folder_name,
                    identity_label,
                    missing_id,
                    connected_servers.contains(&server.id),
                    hovered_server_id == Some(server.id),
                    latest_samples.get(&server.id),
                    redaction,
                    i18n,
                    callbacks.on_connect_server_tool.clone(),
                    callbacks.on_edit_server.clone(),
                    callbacks.on_hover_server.clone(),
                    window,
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
            grid = grid.child(row);
        }
        for rd in filtered_rd {
            let rdid = rd.id;
            let connect_rd = callbacks.on_connect_remote_desktop.clone();
            let proto = rd.protocol.as_str().to_ascii_uppercase();
            grid = grid.child(
                h_flex()
                    .w_full()
                    .px(px(SPACE_LG))
                    .py(px(SPACE_MD))
                    .items_center()
                    .justify_between()
                    .rounded(px(RADIUS_CARD))
                    .bg(palette.surface)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .shadow(palette.card_shadow())
                    .child(
                        v_flex()
                            .gap(px(2.0))
                            .child(render_redactable_text(
                                &rd.name,
                                redaction.hides_names(),
                                FONT_TITLE_PX,
                                palette.ink_primary,
                                true,
                                palette,
                            ))
                            .child(render_redactable_text(
                                &format!("{proto} · {}:{}", rd.host, rd.port),
                                redaction.hides_addresses(),
                                FONT_CODE_PX,
                                palette.ink_secondary,
                                false,
                                palette,
                            )),
                    )
                    .child(
                        Button::new(ElementId::Name(format!("srv-rd-card-{rdid}").into()))
                            .primary()
                            .label(i18n.text("common", "connect"))
                            .on_click(move |_ev, window, cx| connect_rd(rdid, window, cx)),
                    ),
            );
        }
        grid.into_any_element()
    } else {
        let table_cols = compute_servers_table_columns(container_width_px);
        // Single elevated `#F3F3F5` `r=16px` paper table card matching the Fork screenshot.
        let mut header_row = h_flex()
            .w_full()
            .h(px(38.0))
            .px(px(18.0))
            .gap(px(SPACE_SM))
            .items_center()
            .border_b(px(1.0))
            .border_color(palette.hairline)
            .child(table_col_header(
                i18n.text("servers", "col_name"),
                None,
                1.2,
                palette,
            ))
            .child(table_col_header(
                i18n.text("servers", "col_address"),
                None,
                1.0,
                palette,
            ));
        if table_cols.show_identity {
            header_row = header_row.child(table_col_header(
                i18n.text("servers", "col_identity"),
                Some(104.0),
                0.0,
                palette,
            ));
        }
        if table_cols.show_cpu {
            header_row = header_row.child(table_col_header(
                i18n.text("servers", "col_cpu"),
                Some(54.0),
                0.0,
                palette,
            ));
        }
        if table_cols.show_protocol {
            header_row = header_row.child(table_col_header(
                i18n.text("servers", "col_transport"),
                Some(98.0),
                0.0,
                palette,
            ));
        }
        header_row = header_row.child(div().w(px(table_cols.actions_width_px)).flex_none());

        let mut table = v_flex()
            .w_full()
            .rounded(px(RADIUS_CARD))
            .bg(palette.surface)
            .border(px(1.0))
            .border_color(palette.hairline)
            .shadow(palette.card_shadow())
            .overflow_hidden()
            .child(header_row);

        // Organize filtered servers by folder (sorted alphabetically) + Ungrouped.
        let mut sorted_folders: Vec<&Folder> = folders.iter().collect();
        sorted_folders.sort_by_key(|a| a.name.to_lowercase());

        let show_group_headers = !sorted_folders.is_empty();
        let mut has_emitted_any_row = false;

        for folder in sorted_folders {
            let group_servers: Vec<&ServerProfile> = filtered_servers
                .iter()
                .copied()
                .filter(|s| s.folder_id == Some(folder.id))
                .collect();
            if group_servers.is_empty() && !search_query.trim().is_empty() {
                continue;
            }
            if has_emitted_any_row {
                table = table.child(inset_hairline(palette));
            }
            table = table.child(render_folder_group_header(
                Some(folder.id),
                &folder.name,
                group_servers.len(),
                palette,
                callbacks,
            ));
            has_emitted_any_row = true;
            for (idx, server) in group_servers.iter().enumerate() {
                if idx > 0 {
                    table = table.child(inset_hairline(palette));
                }
                table = table.child(render_server_table_row(
                    server,
                    &identity_map,
                    connected_servers,
                    latest_samples,
                    redaction,
                    table_cols,
                    i18n,
                    palette,
                    callbacks,
                ));
            }
        }

        let ungrouped_servers: Vec<&ServerProfile> = filtered_servers
            .iter()
            .copied()
            .filter(|s| s.folder_id.is_none())
            .collect();
        if !ungrouped_servers.is_empty() {
            if show_group_headers {
                if has_emitted_any_row {
                    table = table.child(inset_hairline(palette));
                }
                table = table.child(render_folder_group_header(
                    None,
                    i18n.text("servers", "ungrouped"),
                    ungrouped_servers.len(),
                    palette,
                    callbacks,
                ));
                has_emitted_any_row = true;
            }
            for (idx, server) in ungrouped_servers.iter().enumerate() {
                if idx > 0 {
                    table = table.child(inset_hairline(palette));
                }
                table = table.child(render_server_table_row(
                    server,
                    &identity_map,
                    connected_servers,
                    latest_samples,
                    redaction,
                    table_cols,
                    i18n,
                    palette,
                    callbacks,
                ));
                has_emitted_any_row = true;
            }
        }

        if !filtered_rd.is_empty() {
            if has_emitted_any_row {
                table = table.child(inset_hairline(palette));
            }
            table = table.child(render_folder_group_header(
                None,
                i18n.text("nav", "remote_desktop"),
                filtered_rd.len(),
                palette,
                callbacks,
            ));
            for (idx, rd) in filtered_rd.iter().enumerate() {
                if idx > 0 {
                    table = table.child(inset_hairline(palette));
                }
                let rdid = rd.id;
                let connect_rd = callbacks.on_connect_remote_desktop.clone();
                let proto = rd.protocol.as_str().to_ascii_uppercase();
                let mut rd_row = h_flex()
                    .id(ElementId::Name(format!("srv-rd-row-{rdid}").into()))
                    .w_full()
                    .min_h(px(52.0))
                    .px(px(18.0))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .hover(move |s| s.bg(palette.row_hover))
                    .child(
                        div()
                            .flex_grow(1.2)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .child(render_redactable_text(
                                &rd.name,
                                redaction.hides_names(),
                                FONT_TITLE_PX,
                                palette.ink_primary,
                                true,
                                palette,
                            )),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .min_w(px(0.0))
                            .font_family("JetBrains Mono")
                            .overflow_hidden()
                            .child(render_redactable_text(
                                &format!("{}:{}", rd.host, rd.port),
                                redaction.hides_addresses(),
                                FONT_CODE_PX,
                                palette.ink_secondary,
                                false,
                                palette,
                            )),
                    );
                if table_cols.show_identity {
                    rd_row = rd_row.child(
                        div()
                            .w(px(104.0))
                            .flex_none()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_tertiary)
                            .child("—"),
                    );
                }
                if table_cols.show_cpu {
                    rd_row = rd_row.child(
                        div()
                            .w(px(54.0))
                            .flex_none()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_tertiary)
                            .child("—"),
                    );
                }
                if table_cols.show_protocol {
                    rd_row = rd_row.child(
                        div()
                            .w(px(98.0))
                            .flex_none()
                            .text_size(px(FONT_HELP_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.series_secondary)
                            .child(proto),
                    );
                }
                rd_row = rd_row.child(
                    h_flex()
                        .w(px(table_cols.actions_width_px))
                        .flex_none()
                        .justify_end()
                        .child(soft_connect_pill(
                            format!("srv-rd-conn-{rdid}"),
                            i18n.text("common", "connect"),
                            palette,
                            move |window, cx| connect_rd(rdid, window, cx),
                        )),
                );
                table = table.child(rd_row);
            }
        }

        if !has_emitted_any_row && filtered_rd.is_empty() {
            table = table.child(
                div()
                    .p(px(SPACE_LG))
                    .text_size(px(FONT_BODY_PX))
                    .text_color(palette.ink_secondary)
                    .child(i18n.text("servers", "empty_state").to_string()),
            );
        }

        table.into_any_element()
    };

    let scroll_body = v_flex()
        .w_full()
        .px(px(PAGE_PADDING_X_PX))
        .pt(px(SPACE_XS))
        .pb(px(SPACE_XXL))
        .gap(px(SPACE_MD))
        .child(title_row)
        .child(body_el);

    let mut page = v_flex()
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
        );

    // 4. Floating `Open Terminals...` Popover anchored below the top pill bar.
    if open_terminals_menu_open {
        let close_bg = callbacks.on_close_open_terminals_menu.clone();
        let mut popover = v_flex()
            .id("open-terminals-popover")
            .w(px(280.0))
            .p(px(SPACE_SM))
            .gap(px(4.0))
            .rounded(px(RADIUS_PANEL))
            .bg(palette.surface_elevated)
            .border(px(1.0))
            .border_color(palette.hairline)
            .shadow(palette.modal_shadow())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(px(SPACE_SM))
                    .pt(px(4.0))
                    .pb(px(2.0))
                    .text_size(px(FONT_AXIS_PX))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(palette.ink_tertiary)
                    .child(i18n.text("servers", "local_shells_group").to_uppercase()),
            );

        for (idx, profile) in local_shells.iter().enumerate() {
            let open_cb = callbacks.on_open_local_shell.clone();
            let close_cb = callbacks.on_close_open_terminals_menu.clone();
            popover = popover.child(
                h_flex()
                    .id(ElementId::Name(format!("srv-pop-local-{idx}").into()))
                    .w_full()
                    .h(px(32.0))
                    .px(px(SPACE_SM))
                    .gap(px(8.0))
                    .items_center()
                    .rounded(px(RADIUS_MD))
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| {
                        close_cb(window, cx);
                        open_cb(idx, window, cx);
                    })
                    .child(ui_icon(IconName::Terminal, 14.0, palette.accent))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .text_size(px(FONT_BODY_PX))
                            .text_color(palette.ink_primary)
                            .child(profile.display_name.clone()),
                    ),
            );
        }

        popover = popover.child(div().w_full().h(px(1.0)).my(px(4.0)).bg(palette.hairline));
        popover = popover.child(
            div()
                .px(px(SPACE_SM))
                .pt(px(2.0))
                .pb(px(2.0))
                .text_size(px(FONT_AXIS_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_tertiary)
                .child(i18n.text("servers", "open_workspaces_group").to_uppercase()),
        );

        if workspace_tabs.is_empty() {
            popover = popover.child(
                div()
                    .px(px(SPACE_SM))
                    .py(px(6.0))
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_tertiary)
                    .child(i18n.text("servers", "no_open_terminals").to_string()),
            );
        } else {
            for tab in workspace_tabs {
                let ws_id = tab.id;
                let focus_cb = callbacks.on_focus_workspace.clone();
                let close_cb = callbacks.on_close_open_terminals_menu.clone();
                popover = popover.child(
                    h_flex()
                        .id(ElementId::Name(format!("srv-pop-ws-{ws_id}").into()))
                        .w_full()
                        .h(px(30.0))
                        .px(px(SPACE_SM))
                        .gap(px(8.0))
                        .items_center()
                        .rounded(px(RADIUS_MD))
                        .cursor_pointer()
                        .hover(move |s| s.bg(palette.row_hover))
                        .on_click(move |_ev, window, cx| {
                            close_cb(window, cx);
                            focus_cb(ws_id, window, cx);
                        })
                        .child(ui_icon(IconName::SquareTerminal, 13.0, palette.accent))
                        .child(render_redactable_text(
                            &tab.title,
                            should_mask_remote_title(redaction, tab.target.is_local(), &tab.title),
                            FONT_BODY_PX,
                            palette.ink_primary,
                            false,
                            palette,
                        )),
                );
            }
        }

        page = page.child(
            div()
                .id("open-terminals-backdrop")
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .size_full()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    close_bg(window, cx);
                })
                .child(
                    div()
                        .absolute()
                        .top(px(46.0))
                        .right(px(PAGE_PADDING_X_PX + 230.0))
                        .child(popover),
                ),
        );
    }

    page
}

fn table_col_header(
    label: &str,
    fixed_w: Option<f32>,
    flex_grow: f32,
    palette: UiPalette,
) -> AnyElement {
    let mut el = div()
        .text_size(px(FONT_AXIS_PX))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(palette.ink_tertiary)
        .child(label.to_uppercase());
    if let Some(w) = fixed_w {
        el = el.w(px(w)).flex_none();
    } else {
        el = el
            .flex_grow(flex_grow)
            .flex_shrink(1.0)
            .flex_basis(relative(0.0));
    }
    el.into_any_element()
}

fn render_folder_group_header(
    folder_id: Option<FolderId>,
    name: &str,
    count: usize,
    palette: UiPalette,
    callbacks: &ServersViewCallbacks,
) -> AnyElement {
    let mut left = h_flex().gap(px(8.0)).items_center().child(
        div()
            .text_size(px(FONT_HELP_PX + 1.0))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(palette.ink_secondary)
            .child(name.to_string()),
    );

    if let Some(fid) = folder_id {
        let ren_cb = callbacks.on_rename_folder.clone();
        let del_cb = callbacks.on_delete_folder.clone();
        left = left
            .child(
                div()
                    .id(ElementId::Name(format!("folder-ren-{fid}").into()))
                    .w(px(22.0))
                    .h(px(22.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_SM))
                    .opacity(0.65)
                    .cursor_pointer()
                    .hover(move |s| s.opacity(1.0).bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| ren_cb(fid, window, cx))
                    .child(ui_icon(IconName::Pencil, 11.0, palette.ink_secondary)),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("folder-del-{fid}").into()))
                    .w(px(22.0))
                    .h(px(22.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_SM))
                    .opacity(0.65)
                    .cursor_pointer()
                    .hover(move |s| s.opacity(1.0).bg(palette.row_hover))
                    .on_click(move |_ev, window, cx| del_cb(fid, window, cx))
                    .child(ui_icon(IconName::Trash, 11.0, palette.danger)),
            );
    }

    h_flex()
        .w_full()
        .h(px(34.0))
        .px(px(18.0))
        .pt(px(6.0))
        .items_center()
        .justify_between()
        .child(left)
        .child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_tertiary)
                .child(count.to_string()),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_server_table_row(
    server: &ServerProfile,
    identity_map: &HashMap<IdentityId, &str>,
    connected_servers: &HashSet<ServerId>,
    latest_samples: &HashMap<ServerId, MonitorSample>,
    redaction: PrivacyRedactionLevel,
    table_cols: ServersTableColumns,
    i18n: &I18n,
    palette: UiPalette,
    callbacks: &ServersViewCallbacks,
) -> AnyElement {
    let sid = server.id;
    let is_connected = connected_servers.contains(&sid);
    let connect_cb = callbacks.on_connect_server.clone();
    let files_cb = callbacks.on_connect_server_tool.clone();
    let monitor_cb = callbacks.on_connect_server_tool.clone();
    let edit_cb = callbacks.on_edit_server.clone();
    let delete_cb = callbacks.on_delete_server.clone();

    let address = if server.port == 22 {
        server.host.clone()
    } else {
        format!("{}:{}", server.host, server.port)
    };
    let subtitle = server
        .username
        .as_deref()
        .filter(|u| !u.is_empty())
        .map(|u| format!("{u}@{}", server.host))
        .unwrap_or_else(|| {
            match &server.transport {
                TransportKind::DirectTcp => i18n.text("home", "transport_direct"),
                TransportKind::ProxyJump { .. } => i18n.text("home", "transport_proxy_jump"),
                TransportKind::CloudflareAccessWs { .. } => {
                    i18n.text("home", "transport_cloudflare")
                }
            }
            .to_string()
        });

    let missing_id = server
        .identity_id
        .is_some_and(|id| !identity_map.contains_key(&id));
    let identity_label = if missing_id {
        i18n.text("home", "missing_identity_warning")
    } else {
        server
            .identity_id
            .and_then(|id| identity_map.get(&id).copied())
            .unwrap_or_else(|| i18n.text("servers", "identity_automatic"))
    };

    let transport_label = match &server.transport {
        TransportKind::DirectTcp => i18n.text("home", "transport_direct"),
        TransportKind::ProxyJump { .. } => i18n.text("home", "transport_proxy_jump"),
        TransportKind::CloudflareAccessWs { .. } => i18n.text("home", "transport_cloudflare"),
    };

    let cpu_el: AnyElement = if let Some(sample) = latest_samples.get(&sid) {
        let pct = f64::from(sample.cpu.total_percent).clamp(0.0, 100.0);
        div()
            .w(px(54.0))
            .flex_none()
            .font_family("JetBrains Mono")
            .text_size(px(FONT_HELP_PX))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(palette.threshold_color(pct))
            .child(format!("{pct:.0}%"))
            .into_any_element()
    } else {
        div()
            .w(px(54.0))
            .flex_none()
            .text_size(px(FONT_HELP_PX))
            .text_color(palette.ink_tertiary)
            .child("—")
            .into_any_element()
    };

    let mut row = h_flex()
        .id(ElementId::Name(format!("srv-row-{sid}").into()))
        .w_full()
        .min_h(px(54.0))
        .px(px(18.0))
        .py(px(8.0))
        .gap(px(SPACE_SM))
        .items_center()
        .hover(move |s| s.bg(palette.row_hover))
        .child(
            // NAME (two-line)
            v_flex()
                .flex_grow(1.2)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .min_w(px(0.0))
                .gap(px(1.0))
                .overflow_hidden()
                .child(
                    h_flex()
                        .gap(px(6.0))
                        .items_center()
                        .when(is_connected, |row| {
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
                            FONT_TITLE_PX + 0.5,
                            palette.ink_primary,
                            true,
                            palette,
                        )),
                )
                .child(render_redactable_text(
                    &subtitle,
                    redaction.hides_addresses(),
                    FONT_HELP_PX,
                    palette.ink_tertiary,
                    false,
                    palette,
                )),
        )
        .child(
            // ADDRESS (monospace)
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .min_w(px(0.0))
                .font_family("JetBrains Mono")
                .overflow_hidden()
                .child(render_redactable_text(
                    &address,
                    redaction.hides_addresses(),
                    FONT_CODE_PX,
                    palette.ink_secondary,
                    false,
                    palette,
                )),
        );

    if table_cols.show_identity {
        row = row.child(
            div()
                .w(px(104.0))
                .flex_none()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(FONT_HELP_PX + 0.5))
                .text_color(if missing_id {
                    palette.warning
                } else {
                    palette.ink_secondary
                })
                .child(identity_label.to_string()),
        );
    }
    if table_cols.show_cpu {
        row = row.child(cpu_el);
    }
    if table_cols.show_protocol {
        row = row.child(
            div()
                .w(px(98.0))
                .flex_none()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(FONT_HELP_PX + 0.5))
                .text_color(palette.ink_secondary)
                .child(transport_label.to_string()),
        );
    }

    let files_btn: AnyElement = if table_cols.compact_actions {
        div()
            .id(ElementId::Name(format!("srv-files-{sid}").into()))
            .w(px(24.0))
            .h(px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_SM))
            .cursor_pointer()
            .hover(move |s| s.bg(palette.control_fill))
            .on_click(move |_ev, window, cx| {
                files_cb((sid, PaneTool::Sftp), window, cx);
            })
            .child(ui_icon(IconName::Folder, 13.0, palette.ink_secondary))
            .into_any_element()
    } else {
        div()
            .id(ElementId::Name(format!("srv-files-{sid}").into()))
            .px(px(4.0))
            .py(px(2.0))
            .rounded(px(RADIUS_SM))
            .cursor_pointer()
            .text_size(px(FONT_HELP_PX + 1.0))
            .text_color(palette.ink_secondary)
            .hover(move |s| s.text_color(palette.ink_primary).bg(palette.row_hover))
            .on_click(move |_ev, window, cx| {
                files_cb((sid, PaneTool::Sftp), window, cx);
            })
            .child(i18n.text("servers", "files").to_string())
            .into_any_element()
    };

    let monitor_btn: AnyElement = if table_cols.compact_actions {
        div()
            .id(ElementId::Name(format!("srv-monitor-{sid}").into()))
            .w(px(24.0))
            .h(px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_SM))
            .cursor_pointer()
            .hover(move |s| s.bg(palette.control_fill))
            .on_click(move |_ev, window, cx| {
                monitor_cb((sid, PaneTool::Monitor), window, cx);
            })
            .child(ui_icon(IconName::Gauge, 13.0, palette.ink_secondary))
            .into_any_element()
    } else {
        div()
            .id(ElementId::Name(format!("srv-monitor-{sid}").into()))
            .px(px(4.0))
            .py(px(2.0))
            .rounded(px(RADIUS_SM))
            .cursor_pointer()
            .text_size(px(FONT_HELP_PX + 1.0))
            .text_color(palette.ink_secondary)
            .hover(move |s| s.text_color(palette.ink_primary).bg(palette.row_hover))
            .on_click(move |_ev, window, cx| {
                monitor_cb((sid, PaneTool::Monitor), window, cx);
            })
            .child(i18n.text("servers", "monitor").to_string())
            .into_any_element()
    };

    row.child(
        // Actions: flat `Files`, flat `Monitor`, soft pill `Connect`, Edit/Delete
        h_flex()
            .w(px(table_cols.actions_width_px))
            .flex_none()
            .gap(px(if table_cols.compact_actions { 4.0 } else { 8.0 }))
            .items_center()
            .justify_end()
            .child(files_btn)
            .child(monitor_btn)
            .child(soft_connect_pill(
                format!("srv-connect-{sid}"),
                i18n.text("common", "connect"),
                palette,
                move |window, cx| connect_cb(sid, window, cx),
            ))
            .child(
                div()
                    .id(ElementId::Name(format!("srv-edit-{sid}").into()))
                    .w(px(24.0))
                    .h(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_SM))
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.control_fill))
                    .on_click(move |_ev, window, cx| edit_cb(sid, window, cx))
                    .child(ui_icon(IconName::Pencil, 13.0, palette.ink_secondary)),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("srv-delete-{sid}").into()))
                    .w(px(24.0))
                    .h(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_SM))
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.control_fill))
                    .on_click(move |_ev, window, cx| delete_cb(sid, window, cx))
                    .child(ui_icon(IconName::Trash, 13.0, palette.danger)),
            ),
    )
    .into_any_element()
}

fn soft_connect_pill(
    id: String,
    label: &str,
    palette: UiPalette,
    on_click: impl Fn(&mut gpui_kit::Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .id(ElementId::Name(id.into()))
        .h(px(26.0))
        .px(px(12.0))
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_PILL))
        .bg(palette.control_fill)
        .cursor_pointer()
        .text_size(px(FONT_HELP_PX + 1.0))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(palette.ink_primary)
        .hover(move |s| s.bg(palette.accent).text_color(palette.on_accent))
        .on_click(move |_ev, window, cx| on_click(window, cx))
        .child(label.to_string())
}

/// Floating modal dialog for creating or editing a saved [`ServerProfile`].
#[allow(clippy::too_many_arguments)]
pub fn render_server_editor_modal(
    folders: &[Folder],
    servers: &[ServerProfile],
    identities: &[Identity],
    editing_server_id: Option<ServerId>,
    form: &ServerEditorForm,
    keyring_unavailable: bool,
    i18n: &I18n,
    callbacks: &ServerEditorModalCallbacks,
    cx: &App,
) -> AnyElement {
    let palette = UiPalette::of(cx);
    let title = if editing_server_id.is_some() {
        i18n.text("servers", "edit_server").to_string()
    } else {
        i18n.text("servers", "add_server").to_string()
    };

    // Folder selector row (`Ungrouped` + each saved folder).
    let mut folder_row = h_flex()
        .gap(px(SPACE_XS))
        .items_center()
        .flex_wrap()
        .child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_secondary)
                .child(i18n.text("snippets", "folder").to_string()),
        )
        .child({
            let cb = callbacks.on_set_folder.clone();
            Button::new("srv-modal-folder-none")
                .label(i18n.text("servers", "ungrouped"))
                .when(form.selected_folder_id.is_none(), ButtonVariants::primary)
                .when(form.selected_folder_id.is_some(), ButtonVariants::ghost)
                .on_click(move |_ev, window, cx| cb(None, window, cx))
        });
    for folder in folders {
        let fid = folder.id;
        let cb = callbacks.on_set_folder.clone();
        let active = form.selected_folder_id == Some(fid);
        folder_row = folder_row.child(
            Button::new(ElementId::Name(format!("srv-modal-folder-{fid}").into()))
                .label(folder.name.clone())
                .when(active, ButtonVariants::primary)
                .when(!active, ButtonVariants::ghost)
                .on_click(move |_ev, window, cx| cb(Some(fid), window, cx)),
        );
    }

    // Identity selector row.
    let none_identity_cb = callbacks.on_set_identity.clone();
    let mut identity_row = h_flex()
        .gap(px(SPACE_XS))
        .items_center()
        .flex_wrap()
        .child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_secondary)
                .child(i18n.text("servers", "identity").to_string()),
        )
        .child(
            Button::new("srv-id-none")
                .label(i18n.text("servers", "no_identity"))
                .when(form.selected_identity_id.is_none(), ButtonVariants::primary)
                .when(form.selected_identity_id.is_some(), ButtonVariants::ghost)
                .on_click(move |_ev, window, cx| none_identity_cb(None, window, cx)),
        );
    for identity in identities {
        let id = identity.id;
        let cb = callbacks.on_set_identity.clone();
        let active = form.selected_identity_id == Some(id);
        identity_row = identity_row.child(
            Button::new(ElementId::Name(format!("srv-id-{id}").into()))
                .label(identity.name.clone())
                .when(active, ButtonVariants::primary)
                .when(!active, ButtonVariants::ghost)
                .on_click(move |_ev, window, cx| cb(Some(id), window, cx)),
        );
    }

    // Auth method row.
    let mut auth_row = h_flex().gap(px(SPACE_XS)).flex_wrap();
    for (method, id, label) in [
        (
            AuthMethod::Password,
            "srv-auth-password",
            i18n.text("servers", "auth_password"),
        ),
        (
            AuthMethod::PrivateKey,
            "srv-auth-key",
            i18n.text("servers", "auth_private_key"),
        ),
        (
            AuthMethod::SshAgent,
            "srv-auth-agent",
            i18n.text("servers", "auth_ssh_agent"),
        ),
    ] {
        let cb = callbacks.on_set_auth.clone();
        let active = form.auth_method == method;
        auth_row = auth_row.child(
            Button::new(id)
                .label(label)
                .when(active, ButtonVariants::primary)
                .when(!active, ButtonVariants::ghost)
                .on_click(move |_ev, window, cx| cb(method, window, cx)),
        );
    }

    // Transport selector row.
    let mut transport_row = h_flex().gap(px(SPACE_XS)).flex_wrap();
    for (choice, id, label) in [
        (
            ServerTransportChoice::DirectTcp,
            "srv-tr-direct",
            i18n.text("home", "transport_direct"),
        ),
        (
            ServerTransportChoice::ProxyJump,
            "srv-tr-jump",
            i18n.text("home", "transport_proxy_jump"),
        ),
        (
            ServerTransportChoice::CloudflareServiceToken,
            "srv-tr-cf-token",
            i18n.text("servers", "cf_mode_service_token"),
        ),
        (
            ServerTransportChoice::CloudflareInteractiveSso,
            "srv-tr-cf-sso",
            i18n.text("servers", "cf_mode_interactive_sso"),
        ),
    ] {
        let cb = callbacks.on_set_transport.clone();
        let active = form.transport_choice == choice;
        transport_row = transport_row.child(
            Button::new(id)
                .label(label)
                .when(active, ButtonVariants::primary)
                .when(!active, ButtonVariants::ghost)
                .on_click(move |_ev, window, cx| cb(choice, window, cx)),
        );
    }

    let mut body = v_flex()
        .w_full()
        .gap(px(SPACE_MD))
        .child(
            h_flex()
                .gap(px(SPACE_SM))
                .child(field_box(
                    i18n.text("servers", "server_name"),
                    Input::new(&form.name).into_any_element(),
                    palette,
                ))
                .child(field_box(
                    i18n.text("servers", "host"),
                    Input::new(&form.host).into_any_element(),
                    palette,
                ))
                .child(
                    v_flex()
                        .w(px(82.0))
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(FONT_HELP_PX))
                                .text_color(palette.ink_secondary)
                                .child(i18n.text("servers", "port").to_string()),
                        )
                        .child(Input::new(&form.port)),
                )
                .child(
                    v_flex()
                        .w(px(136.0))
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(FONT_HELP_PX))
                                .text_color(palette.ink_secondary)
                                .child(i18n.text("servers", "username").to_string()),
                        )
                        .child(Input::new(&form.username)),
                ),
        )
        .child(folder_row)
        .child(identity_row)
        .child(auth_row);

    if form.auth_method == AuthMethod::Password {
        body = body.child(
            v_flex()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("servers", "password_label").to_string()),
                )
                .child(Input::new(&form.secret).mask_toggle()),
        );
    } else if form.auth_method == AuthMethod::PrivateKey {
        body = body
            .child(
                v_flex()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(i18n.text("servers", "private_key_label").to_string()),
                    )
                    .child(Textarea::new(&form.private_key)),
            )
            .child(
                v_flex()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(i18n.text("servers", "passphrase_label").to_string()),
                    )
                    .child(Input::new(&form.passphrase).mask_toggle()),
            );
    }

    body = body.child(transport_row);
    if form.transport_choice == ServerTransportChoice::ProxyJump {
        let mut bastion_row = h_flex().gap(px(SPACE_XS)).items_center().flex_wrap().child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_secondary)
                .child(i18n.text("servers", "jump_server").to_string()),
        );
        for server in servers {
            if editing_server_id == Some(server.id) {
                continue;
            }
            let sid = server.id;
            let cb = callbacks.on_set_jump_server.clone();
            let active = form.jump_server_id == Some(sid);
            bastion_row = bastion_row.child(
                Button::new(ElementId::Name(format!("srv-jump-{sid}").into()))
                    .label(server.name.clone())
                    .when(active, ButtonVariants::primary)
                    .when(!active, ButtonVariants::ghost)
                    .on_click(move |_ev, window, cx| cb(Some(sid), window, cx)),
            );
        }
        body = body.child(bastion_row);
    }
    if matches!(
        form.transport_choice,
        ServerTransportChoice::CloudflareServiceToken
            | ServerTransportChoice::CloudflareInteractiveSso
    ) {
        body = body.child(Input::new(&form.cf_hostname));
    }
    if form.transport_choice == ServerTransportChoice::CloudflareServiceToken {
        body = body.child(
            h_flex()
                .gap(px(SPACE_SM))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.cf_client_id)),
                )
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.cf_client_secret).mask_toggle()),
                ),
        );
    }

    if keyring_unavailable || form.session_only_secret {
        let toggle_session_cb = callbacks.on_toggle_session_only.clone();
        body = body.child(
            h_flex()
                .gap(px(SPACE_SM))
                .items_center()
                .child(
                    div()
                        .flex_grow(1.0)
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.warning)
                        .child(i18n.text("app", "keyring_unavailable_notice").to_string()),
                )
                .child(
                    Button::new("srv-session-only")
                        .label(i18n.text("common", "session_only"))
                        .when(form.session_only_secret, ButtonVariants::primary)
                        .when(!form.session_only_secret, ButtonVariants::ghost)
                        .on_click(move |_ev, window, cx| toggle_session_cb(window, cx)),
                ),
        );
    }

    let cancel_cb = callbacks.on_cancel_edit.clone();
    let save_cb = callbacks.on_save_server.clone();
    let save_connect_cb = callbacks.on_save_and_connect.clone();
    let footer = h_flex()
        .gap(px(SPACE_SM))
        .items_center()
        .justify_end()
        .child(
            Button::new("srv-cancel-edit-btn")
                .ghost()
                .label(i18n.text("common", "cancel"))
                .on_click(move |_ev, window, cx| cancel_cb(window, cx)),
        )
        .child(
            Button::new("srv-save-btn")
                .label(i18n.text("common", "save"))
                .on_click(move |_ev, window, cx| save_cb(window, cx)),
        )
        .child(
            Button::new("srv-save-connect-btn")
                .primary()
                .label(i18n.text("common", "save_and_connect"))
                .on_click(move |_ev, window, cx| save_connect_cb(window, cx)),
        )
        .into_any_element();

    render_modal_overlay(
        "server-editor-modal",
        title,
        640.0,
        body.into_any_element(),
        Some(footer),
        palette,
        callbacks.on_cancel_edit.clone(),
    )
}

/// Floating compact modal dialog for creating or renaming a server folder.
pub fn render_folder_modal(
    folder_name_input: &Entity<InputState>,
    is_renaming: bool,
    i18n: &I18n,
    on_save: ActionCallback,
    on_close: ActionCallback,
    cx: &App,
) -> AnyElement {
    let palette = UiPalette::of(cx);
    let title = i18n
        .text(
            "servers",
            if is_renaming {
                "rename_folder"
            } else {
                "add_folder"
            },
        )
        .to_string();
    let cancel_cb = on_close.clone();
    let body = v_flex()
        .w_full()
        .gap(px(SPACE_MD))
        .child(
            v_flex()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("servers", "folder_name").to_string()),
                )
                .child(Input::new(folder_name_input)),
        )
        .into_any_element();
    let footer = h_flex()
        .gap(px(SPACE_SM))
        .justify_end()
        .child(
            Button::new("folder-modal-cancel")
                .ghost()
                .label(i18n.text("common", "cancel"))
                .on_click(move |_ev, window, cx| cancel_cb(window, cx)),
        )
        .child(
            Button::new("folder-modal-save")
                .primary()
                .label(i18n.text("common", "save"))
                .on_click(move |_ev, window, cx| on_save(window, cx)),
        )
        .into_any_element();

    render_modal_overlay(
        "folder-modal",
        title,
        400.0,
        body,
        Some(footer),
        palette,
        on_close,
    )
}

fn field_box(label: &str, input: AnyElement, palette: UiPalette) -> AnyElement {
    v_flex()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0))
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_secondary)
                .child(label.to_string()),
        )
        .child(input)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use domain::model::{
        KeepalivePolicy, RemoteDesktopOptions, RemoteDesktopProtocol, RemoteDesktopTransport,
    };

    use super::*;

    fn sample_server(name: &str, host: &str, folder_id: Option<FolderId>) -> ServerProfile {
        ServerProfile {
            id: ServerId::generate(),
            folder_id,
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

    fn sample_rd(name: &str, host: &str) -> RemoteDesktopProfile {
        RemoteDesktopProfile {
            id: RemoteDesktopId::generate(),
            name: name.into(),
            protocol: RemoteDesktopProtocol::Rdp,
            server_id: None,
            host: host.into(),
            port: 3389,
            username: Some("admin".into()),
            domain: None,
            secret_ref: None,
            transport: RemoteDesktopTransport::DirectTcp,
            tls_fingerprint_sha256: None,
            options: RemoteDesktopOptions::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn filters_servers_and_remote_desktops_by_folder_protocol_and_search() {
        let folder_a = FolderId::generate();
        let servers = vec![
            sample_server("Prod API", "10.0.0.10", Some(folder_a)),
            sample_server("Staging DB", "10.0.0.20", None),
        ];
        let rds = vec![sample_rd("Win Bastion", "10.0.1.50")];

        let (s, r) = filter_servers_and_remote_desktops(
            &servers,
            &rds,
            FolderFilter::All,
            ServersProtocolFilter::All,
            "",
        );
        assert_eq!(s.len(), 2);
        assert_eq!(r.len(), 1);

        let (s_ssh, r_ssh) = filter_servers_and_remote_desktops(
            &servers,
            &rds,
            FolderFilter::All,
            ServersProtocolFilter::Ssh,
            "",
        );
        assert_eq!(s_ssh.len(), 2);
        assert!(r_ssh.is_empty());

        let (s_rd, r_rd) = filter_servers_and_remote_desktops(
            &servers,
            &rds,
            FolderFilter::All,
            ServersProtocolFilter::RemoteDesktop,
            "bastion",
        );
        assert!(s_rd.is_empty());
        assert_eq!(r_rd.len(), 1);

        let (s_folder, r_folder) = filter_servers_and_remote_desktops(
            &servers,
            &rds,
            FolderFilter::Folder(folder_a),
            ServersProtocolFilter::All,
            "10.0.0.10",
        );
        assert_eq!(s_folder.len(), 1);
        assert_eq!(s_folder[0].name, "Prod API");
        assert!(r_folder.is_empty());

        let vi_servers = vec![sample_server("Máy chủ Đà Nẵng", "10.0.0.30", None)];
        let (s_vi, _) = filter_servers_and_remote_desktops(
            &vi_servers,
            &[],
            FolderFilter::All,
            ServersProtocolFilter::All,
            "đà",
        );
        assert_eq!(s_vi.len(), 1);
        assert_eq!(s_vi[0].name, "Máy chủ Đà Nẵng");
    }

    #[test]
    fn servers_table_columns_shed_secondary_columns_so_name_and_address_stay_readable() {
        let wide = compute_servers_table_columns(960.0);
        assert!(wide.show_identity && wide.show_cpu && wide.show_protocol && !wide.compact_actions);

        let medium = compute_servers_table_columns(760.0);
        assert!(!medium.show_cpu);
        assert!(!medium.show_identity);
        assert!(medium.show_protocol);

        // Minimum 940px window minus maxed 320px sidebar = 620px container width.
        let narrow = compute_servers_table_columns(620.0);
        assert!(!narrow.show_cpu && !narrow.show_identity && !narrow.show_protocol);
        assert!(narrow.compact_actions);
        let inner_width = 620.0 - 2.0 * PAGE_PADDING_X_PX - 36.0;
        let remaining_for_name_and_address = inner_width - narrow.actions_width_px - 2.0 * SPACE_SM;
        assert!(
            remaining_for_name_and_address >= 300.0,
            "expected >= 300px for NAME + ADDRESS at 620px detail width, got {remaining_for_name_and_address}"
        );
    }
}
