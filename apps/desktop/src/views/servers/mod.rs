//! Servers and folder hierarchy management view aligned with `DESIGN.md`:
//! compact `28px` toolbar (`All / SSH / Remote Desktop` filter, search, Privacy Redaction toggle,
//! `List / Cards` layout switch), pinned Local Machine row, stripe-free table, and `ServerCard` grid.

use std::collections::{HashMap, HashSet};

use domain::model::{
    AuthMethod, Folder, FolderId, Identity, IdentityId, LocalShellProfile, MonitorSample,
    RemoteDesktopId, RemoteDesktopProfile, ServerId, ServerProfile, TransportKind,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, ElementId, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, relative, rems,
};

use crate::app::i18n::I18n;
use crate::app::state::FolderFilter;
use crate::app::workspace::PaneTool;
use crate::components::privacy::{PrivacyRedactionLevel, render_redactable_text};
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::{
    CONTROL_HEIGHT_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX, FONT_HELP_PX, FONT_LABEL_PX,
    FONT_TITLE_PX, RADIUS_LG, RADIUS_MD, RADIUS_PILL, RADIUS_SM, SERVER_CARD_GAP_PX,
    SERVER_CARD_MIN_WIDTH_PX, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, SPACE_XXL,
    TABLE_ROW_HEIGHT_PX, UiPalette,
};
use crate::views::home::quick_connect::compute_grid_columns;
use crate::views::home::render_server_card;

/// Protocol filter in the Servers view toolbar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ServersProtocolFilter {
    #[default]
    All,
    Ssh,
    RemoteDesktop,
}

/// Presentation layout mode in the Servers view toolbar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ServersViewMode {
    #[default]
    List,
    Cards,
}

/// Pure filter combining folder scope, protocol scope, and case-insensitive search query.
pub fn filter_servers_and_remote_desktops<'a>(
    servers: &'a [ServerProfile],
    remote_desktops: &'a [RemoteDesktopProfile],
    folder_filter: FolderFilter,
    protocol_filter: ServersProtocolFilter,
    search_query: &str,
) -> (Vec<&'a ServerProfile>, Vec<&'a RemoteDesktopProfile>) {
    let needle = search_query.trim().to_ascii_lowercase();
    let matches_query = |name: &str, host: &str, user: Option<&str>| -> bool {
        if needle.is_empty() {
            return true;
        }
        name.to_ascii_lowercase().contains(&needle)
            || host.to_ascii_lowercase().contains(&needle)
            || user.is_some_and(|u| u.to_ascii_lowercase().contains(&needle))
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

/// Transport selector inside the Add Server form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerTransportChoice {
    DirectTcp,
    ProxyJump,
    CloudflareServiceToken,
    CloudflareInteractiveSso,
}

/// Form input entities owned by the Servers view.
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
    pub selected_identity_id: Option<IdentityId>,
    pub auth_method: AuthMethod,
    pub transport_choice: ServerTransportChoice,
    pub jump_server_id: Option<ServerId>,
    pub session_only_secret: bool,
}

/// Callbacks injected by `ToriiApp` into the Servers view.
pub struct ServersViewCallbacks {
    pub on_select_filter: ValueCallback<FolderFilter>,
    pub on_select_protocol: ValueCallback<ServersProtocolFilter>,
    pub on_select_view_mode: ValueCallback<ServersViewMode>,
    pub on_cycle_privacy: ActionCallback,
    pub on_toggle_editor: ActionCallback,
    pub on_add_folder: ActionCallback,
    pub on_rename_folder: ValueCallback<FolderId>,
    pub on_cancel_rename_folder: ActionCallback,
    pub on_delete_folder: ValueCallback<FolderId>,
    pub on_set_identity: ValueCallback<Option<IdentityId>>,
    pub on_set_auth: ValueCallback<AuthMethod>,
    pub on_set_transport: ValueCallback<ServerTransportChoice>,
    pub on_set_jump_server: ValueCallback<Option<ServerId>>,
    pub on_toggle_session_only: ActionCallback,
    pub on_save_server: ActionCallback,
    pub on_cancel_edit: ActionCallback,
    pub on_edit_server: ValueCallback<ServerId>,
    pub on_connect_server: ValueCallback<ServerId>,
    pub on_connect_server_tool: ValueCallback<(ServerId, PaneTool)>,
    pub on_connect_remote_desktop: ValueCallback<RemoteDesktopId>,
    pub on_delete_server: ValueCallback<ServerId>,
    pub on_open_local_shell: ValueCallback<usize>,
}

/// Render the Folders tree, `28px` toolbar, stripe-free table or `ServerCard` grid, and editor.
#[allow(clippy::too_many_arguments)]
pub fn render_servers_view(
    folders: &[Folder],
    servers: &[ServerProfile],
    remote_desktops: &[RemoteDesktopProfile],
    identities: &[Identity],
    connected_servers: &HashSet<ServerId>,
    latest_samples: &HashMap<ServerId, MonitorSample>,
    folder_filter: FolderFilter,
    protocol_filter: ServersProtocolFilter,
    view_mode: ServersViewMode,
    redaction: PrivacyRedactionLevel,
    search_input: &Entity<InputState>,
    editor_open: bool,
    editing_server_id: Option<ServerId>,
    renaming_folder_id: Option<FolderId>,
    form: &ServerEditorForm,
    keyring_unavailable: bool,
    local_shells: &[LocalShellProfile],
    has_local_tab: bool,
    container_width_px: f32,
    i18n: &I18n,
    callbacks: &ServersViewCallbacks,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let palette = UiPalette::of(cx);
    let search_query = search_input.read(cx).value().to_string();

    let all_cb = callbacks.on_select_filter.clone();
    let ungrouped_cb = callbacks.on_select_filter.clone();
    let mut folder_list = v_flex()
        .w(px(236.0))
        .flex_none()
        .gap(rems(0.5))
        .p(rems(0.75))
        .rounded(px(8.0))
        .bg(theme.muted)
        .border(px(1.0))
        .border_color(theme.border)
        .child(
            Button::new("folder-all")
                .label(i18n.text("servers", "all_servers"))
                .when(folder_filter == FolderFilter::All, ButtonVariants::primary)
                .when(folder_filter != FolderFilter::All, ButtonVariants::ghost)
                .on_click(move |_event, window, cx| all_cb(FolderFilter::All, window, cx)),
        )
        .child(
            Button::new("folder-ungrouped")
                .label(i18n.text("servers", "ungrouped"))
                .when(
                    folder_filter == FolderFilter::Ungrouped,
                    ButtonVariants::primary,
                )
                .when(
                    folder_filter != FolderFilter::Ungrouped,
                    ButtonVariants::ghost,
                )
                .on_click(move |_event, window, cx| {
                    ungrouped_cb(FolderFilter::Ungrouped, window, cx)
                }),
        );

    for folder in folders {
        let folder_id = folder.id;
        let cb = callbacks.on_select_filter.clone();
        let rename_cb = callbacks.on_rename_folder.clone();
        let del_cb = callbacks.on_delete_folder.clone();
        let active = folder_filter == FolderFilter::Folder(folder_id);
        let btn = Button::new(gpui_kit::ElementId::Name(
            format!("folder-{folder_id}").into(),
        ))
        .label(folder.name.clone());
        let btn = if active { btn.primary() } else { btn.ghost() };
        folder_list = folder_list.child(
            h_flex()
                .gap(rems(0.25))
                .items_center()
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(btn.on_click(move |_event, window, cx| {
                            cb(FolderFilter::Folder(folder_id), window, cx)
                        })),
                )
                .child(
                    Button::new(gpui_kit::ElementId::Name(
                        format!("folder-ren-{folder_id}").into(),
                    ))
                    .ghost()
                    .label(i18n.text("servers", "rename_folder"))
                    .on_click(move |_event, window, cx| rename_cb(folder_id, window, cx)),
                )
                .child(
                    Button::new(gpui_kit::ElementId::Name(
                        format!("folder-del-{folder_id}").into(),
                    ))
                    .ghost()
                    .label("×")
                    .on_click(move |_event, window, cx| del_cb(folder_id, window, cx)),
                ),
        );
    }

    let add_folder_cb = callbacks.on_add_folder.clone();
    let cancel_rename_cb = callbacks.on_cancel_rename_folder.clone();
    let is_renaming = renaming_folder_id.is_some();
    let mut folder_actions = h_flex().gap(rems(0.25)).items_center().child(
        Button::new("add-folder-btn")
            .when(is_renaming, ButtonVariants::primary)
            .label(i18n.text(
                "servers",
                if is_renaming {
                    "rename_folder"
                } else {
                    "add_folder"
                },
            ))
            .on_click(move |_event, window, cx| add_folder_cb(window, cx)),
    );
    if is_renaming {
        folder_actions = folder_actions.child(
            Button::new("cancel-rename-folder-btn")
                .ghost()
                .label(i18n.text("common", "cancel"))
                .on_click(move |_event, window, cx| cancel_rename_cb(window, cx)),
        );
    }
    folder_list = folder_list
        .child(Input::new(&form.folder_name))
        .child(folder_actions);

    let (filtered_servers, filtered_rd) = filter_servers_and_remote_desktops(
        servers,
        remote_desktops,
        folder_filter,
        protocol_filter,
        &search_query,
    );

    let mut server_list = v_flex()
        .gap(px(SPACE_SM))
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0));

    // Local Machine row pinned cleanly above saved servers.
    {
        let mut local_row = h_flex()
            .w_full()
            .min_h(px(TABLE_ROW_HEIGHT_PX))
            .flex_wrap()
            .px(px(SPACE_MD))
            .py(px(6.0))
            .gap(px(SPACE_SM))
            .items_center()
            .rounded(px(RADIUS_LG))
            .bg(palette.surface)
            .border(px(1.0))
            .border_color(palette.hairline)
            .child(
                div()
                    .w(px(7.0))
                    .h(px(7.0))
                    .rounded(px(RADIUS_PILL))
                    .bg(if has_local_tab {
                        palette.success
                    } else {
                        palette.ink_tertiary
                    }),
            )
            .child(
                div()
                    .text_size(px(FONT_TITLE_PX))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.ink_primary)
                    .child(i18n.text("local", "title").to_string()),
            );
        for (index, profile) in local_shells.iter().enumerate() {
            let cb = callbacks.on_open_local_shell.clone();
            local_row = local_row.child(
                Button::new(ElementId::Name(format!("srv-local-shell-{index}").into()))
                    .ghost()
                    .label(profile.display_name.clone())
                    .on_click(move |_event, window, cx| cb(index, window, cx)),
            );
        }
        server_list = server_list.child(local_row);
    }

    let folder_map: HashMap<_, _> = folders.iter().map(|f| (f.id, f.name.as_str())).collect();
    let identity_ids: HashSet<_> = identities.iter().map(|i| i.id).collect();

    if filtered_servers.is_empty() && filtered_rd.is_empty() {
        server_list = server_list.child(
            div()
                .p(px(SPACE_LG))
                .rounded(px(RADIUS_LG))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .text_size(px(FONT_BODY_PX))
                .text_color(palette.ink_secondary)
                .child(i18n.text("servers", "empty_state").to_string()),
        );
    } else if view_mode == ServersViewMode::Cards {
        let cols = compute_grid_columns(
            (container_width_px - 280.0).max(SERVER_CARD_MIN_WIDTH_PX),
            SERVER_CARD_MIN_WIDTH_PX,
            SERVER_CARD_GAP_PX,
        );
        for chunk in filtered_servers.chunks(cols) {
            let mut row = h_flex().w_full().gap(px(SERVER_CARD_GAP_PX));
            for server in chunk {
                let folder_name = server.folder_id.and_then(|id| folder_map.get(&id).copied());
                let missing_id = server
                    .identity_id
                    .is_some_and(|id| !identity_ids.contains(&id));
                row = row.child(render_server_card(
                    "srv",
                    server,
                    folder_name,
                    missing_id,
                    connected_servers.contains(&server.id),
                    latest_samples.get(&server.id),
                    redaction,
                    i18n,
                    callbacks.on_connect_server_tool.clone(),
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
            server_list = server_list.child(row);
        }
        for rd in filtered_rd {
            let rdid = rd.id;
            let connect_rd = callbacks.on_connect_remote_desktop.clone();
            let proto = rd.protocol.as_str().to_ascii_uppercase();
            server_list = server_list.child(
                h_flex()
                    .w_full()
                    .min_h(px(TABLE_ROW_HEIGHT_PX))
                    .px(px(SPACE_MD))
                    .py(px(SPACE_SM))
                    .items_center()
                    .justify_between()
                    .rounded(px(RADIUS_LG))
                    .bg(palette.surface)
                    .border(px(1.0))
                    .border_color(palette.hairline)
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
    } else {
        // Stripe-free clean table (`r=10px`, `surface`, `1px` hairline row separators).
        let mut table = v_flex()
            .w_full()
            .rounded(px(RADIUS_LG))
            .bg(palette.surface)
            .border(px(1.0))
            .border_color(palette.hairline)
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .h(px(CONTROL_HEIGHT_PX))
                    .px(px(SPACE_MD))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .border_b(px(1.0))
                    .border_color(palette.hairline)
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_basis(relative(0.0))
                            .text_size(px(FONT_LABEL_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_secondary)
                            .child(i18n.text("servers", "col_name").to_uppercase()),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_basis(relative(0.0))
                            .text_size(px(FONT_LABEL_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_secondary)
                            .child(i18n.text("servers", "col_address").to_uppercase()),
                    )
                    .child(
                        div()
                            .w(px(120.0))
                            .flex_none()
                            .text_size(px(FONT_LABEL_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_secondary)
                            .child(i18n.text("servers", "col_transport").to_uppercase()),
                    )
                    .child(
                        div()
                            .w(px(180.0))
                            .flex_none()
                            .text_size(px(FONT_LABEL_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_secondary)
                            .child(i18n.text("servers", "col_actions").to_uppercase()),
                    ),
            );

        for server in filtered_servers {
            let sid = server.id;
            let connect_cb = callbacks.on_connect_server.clone();
            let edit_cb = callbacks.on_edit_server.clone();
            let delete_cb = callbacks.on_delete_server.clone();
            let is_connected = connected_servers.contains(&sid);
            let transport_label = match &server.transport {
                TransportKind::DirectTcp => i18n.text("home", "transport_direct"),
                TransportKind::ProxyJump { .. } => i18n.text("home", "transport_proxy_jump"),
                TransportKind::CloudflareAccessWs { .. } => {
                    i18n.text("home", "transport_cloudflare")
                }
            };
            let endpoint = match &server.username {
                Some(user) if !user.is_empty() => format!("{user}@{}:{}", server.host, server.port),
                _ => format!("{}:{}", server.host, server.port),
            };
            table = table.child(
                h_flex()
                    .id(ElementId::Name(format!("srv-row-{sid}").into()))
                    .w_full()
                    .min_h(px(TABLE_ROW_HEIGHT_PX))
                    .px(px(SPACE_MD))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .border_b(px(1.0))
                    .border_color(palette.hairline)
                    .hover(move |s| s.bg(palette.row_hover))
                    .child(
                        h_flex()
                            .flex_grow(1.0)
                            .flex_basis(relative(0.0))
                            .gap(px(6.0))
                            .items_center()
                            .overflow_hidden()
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
                                FONT_TITLE_PX,
                                palette.ink_primary,
                                true,
                                palette,
                            )),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_basis(relative(0.0))
                            .overflow_hidden()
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
                        div()
                            .w(px(120.0))
                            .flex_none()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(transport_label.to_string()),
                    )
                    .child(
                        h_flex()
                            .w(px(180.0))
                            .flex_none()
                            .gap(px(SPACE_XS))
                            .justify_end()
                            .child(
                                Button::new(ElementId::Name(format!("srv-connect-{sid}").into()))
                                    .primary()
                                    .label(i18n.text("common", "connect"))
                                    .on_click(move |_ev, window, cx| connect_cb(sid, window, cx)),
                            )
                            .child(
                                Button::new(ElementId::Name(format!("srv-edit-{sid}").into()))
                                    .ghost()
                                    .label(i18n.text("common", "edit"))
                                    .on_click(move |_ev, window, cx| edit_cb(sid, window, cx)),
                            )
                            .child(
                                Button::new(ElementId::Name(format!("srv-delete-{sid}").into()))
                                    .danger()
                                    .label(i18n.text("common", "delete"))
                                    .on_click(move |_ev, window, cx| delete_cb(sid, window, cx)),
                            ),
                    ),
            );
        }

        for rd in filtered_rd {
            let rdid = rd.id;
            let connect_rd = callbacks.on_connect_remote_desktop.clone();
            let proto = rd.protocol.as_str().to_ascii_uppercase();
            table = table.child(
                h_flex()
                    .id(ElementId::Name(format!("srv-rd-row-{rdid}").into()))
                    .w_full()
                    .min_h(px(TABLE_ROW_HEIGHT_PX))
                    .px(px(SPACE_MD))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .border_b(px(1.0))
                    .border_color(palette.hairline)
                    .hover(move |s| s.bg(palette.row_hover))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_basis(relative(0.0))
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
                            .flex_basis(relative(0.0))
                            .overflow_hidden()
                            .child(render_redactable_text(
                                &format!("{}:{}", rd.host, rd.port),
                                redaction.hides_addresses(),
                                FONT_CODE_PX,
                                palette.ink_secondary,
                                false,
                                palette,
                            )),
                    )
                    .child(
                        div()
                            .w(px(120.0))
                            .flex_none()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.series_secondary)
                            .child(proto),
                    )
                    .child(
                        h_flex().w(px(180.0)).flex_none().justify_end().child(
                            Button::new(ElementId::Name(format!("srv-rd-conn-{rdid}").into()))
                                .primary()
                                .label(i18n.text("common", "connect"))
                                .on_click(move |_ev, window, cx| connect_rd(rdid, window, cx)),
                        ),
                    ),
            );
        }

        server_list = server_list.child(table);
    }

    let mut auth_row = h_flex().gap(rems(0.5));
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
        let btn = Button::new(id).label(label);
        let btn = if active { btn.primary() } else { btn.ghost() };
        auth_row = auth_row.child(btn.on_click(move |_event, window, cx| cb(method, window, cx)));
    }

    let mut transport_row = h_flex().gap(rems(0.5));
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
        let btn = Button::new(id).label(label);
        let btn = if active { btn.primary() } else { btn.ghost() };
        transport_row =
            transport_row.child(btn.on_click(move |_event, window, cx| cb(choice, window, cx)));
    }

    let toggle_session_cb = callbacks.on_toggle_session_only.clone();
    let save_cb = callbacks.on_save_server.clone();
    let cancel_edit_cb = callbacks.on_cancel_edit.clone();

    let card_title = if editing_server_id.is_some() {
        i18n.text("servers", "edit_server").to_string()
    } else {
        i18n.text("servers", "add_server").to_string()
    };

    let none_identity_cb = callbacks.on_set_identity.clone();
    let mut identity_row = h_flex()
        .gap(rems(0.5))
        .items_center()
        .flex_wrap()
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(i18n.text("servers", "identity").to_string()),
        )
        .child(
            Button::new("srv-id-none")
                .label(i18n.text("servers", "no_identity"))
                .when(form.selected_identity_id.is_none(), ButtonVariants::primary)
                .when(form.selected_identity_id.is_some(), ButtonVariants::ghost)
                .on_click(move |_event, window, cx| none_identity_cb(None, window, cx)),
        );
    for identity in identities {
        let id = identity.id;
        let cb = callbacks.on_set_identity.clone();
        let active = form.selected_identity_id == Some(id);
        let btn = Button::new(gpui_kit::ElementId::Name(format!("srv-id-{id}").into()))
            .label(identity.name.clone());
        let btn = if active { btn.primary() } else { btn.ghost() };
        identity_row =
            identity_row.child(btn.on_click(move |_event, window, cx| cb(Some(id), window, cx)));
    }

    let mut editor_card = v_flex()
        .w_full()
        .p(rems(1.0))
        .gap(rems(0.75))
        .rounded(px(8.0))
        .bg(theme.muted)
        .border(px(1.0))
        .border_color(theme.border)
        .child(
            div()
                .text_base()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(card_title),
        )
        .child(
            h_flex()
                .gap(rems(0.5))
                .child(
                    v_flex()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .gap(rems(0.25))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(i18n.text("servers", "server_name").to_string()),
                        )
                        .child(Input::new(&form.name)),
                )
                .child(
                    v_flex()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .gap(rems(0.25))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(i18n.text("servers", "host").to_string()),
                        )
                        .child(Input::new(&form.host)),
                )
                .child(
                    v_flex()
                        .w(px(90.0))
                        .gap(rems(0.25))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(i18n.text("servers", "port").to_string()),
                        )
                        .child(Input::new(&form.port)),
                )
                .child(
                    v_flex()
                        .w(px(150.0))
                        .gap(rems(0.25))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(i18n.text("servers", "username").to_string()),
                        )
                        .child(Input::new(&form.username)),
                ),
        )
        .child(identity_row)
        .child(auth_row);

    if form.auth_method == AuthMethod::Password {
        editor_card = editor_card.child(
            v_flex()
                .gap(rems(0.25))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(i18n.text("servers", "password_label").to_string()),
                )
                .child(Input::new(&form.secret).mask_toggle()),
        );
    } else if form.auth_method == AuthMethod::PrivateKey {
        editor_card = editor_card
            .child(
                v_flex()
                    .gap(rems(0.25))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(i18n.text("servers", "private_key_label").to_string()),
                    )
                    .child(Textarea::new(&form.private_key)),
            )
            .child(
                v_flex()
                    .gap(rems(0.25))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(i18n.text("servers", "passphrase_label").to_string()),
                    )
                    .child(Input::new(&form.passphrase).mask_toggle()),
            );
    }

    editor_card = editor_card.child(transport_row);
    if form.transport_choice == ServerTransportChoice::ProxyJump {
        let mut bastion_row = h_flex().gap(rems(0.5)).items_center().flex_wrap().child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(i18n.text("servers", "jump_server").to_string()),
        );
        for server in servers {
            if editing_server_id == Some(server.id) {
                continue;
            }
            let sid = server.id;
            let cb = callbacks.on_set_jump_server.clone();
            let active = form.jump_server_id == Some(sid);
            let btn = Button::new(gpui_kit::ElementId::Name(format!("srv-jump-{sid}").into()))
                .label(server.name.clone());
            let btn = if active { btn.primary() } else { btn.ghost() };
            bastion_row = bastion_row
                .child(btn.on_click(move |_event, window, cx| cb(Some(sid), window, cx)));
        }
        editor_card = editor_card.child(bastion_row);
    }
    if matches!(
        form.transport_choice,
        ServerTransportChoice::CloudflareServiceToken
            | ServerTransportChoice::CloudflareInteractiveSso
    ) {
        editor_card = editor_card.child(Input::new(&form.cf_hostname));
    }
    if form.transport_choice == ServerTransportChoice::CloudflareServiceToken {
        editor_card = editor_card.child(
            h_flex()
                .gap(rems(0.5))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.cf_client_id)),
                )
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.cf_client_secret).mask_toggle()),
                ),
        );
    }

    if keyring_unavailable || form.session_only_secret {
        editor_card = editor_card.child(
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
                    Button::new("srv-session-only")
                        .label(i18n.text("common", "session_only"))
                        .when(form.session_only_secret, ButtonVariants::primary)
                        .when(!form.session_only_secret, ButtonVariants::ghost)
                        .on_click(move |_event, window, cx| toggle_session_cb(window, cx)),
                ),
        );
    }

    editor_card = editor_card.child(
        h_flex()
            .gap(rems(0.5))
            .justify_end()
            .when(editing_server_id.is_some(), |el| {
                el.child(
                    Button::new("srv-cancel-edit-btn")
                        .ghost()
                        .label(i18n.text("common", "cancel"))
                        .on_click(move |_event, window, cx| cancel_edit_cb(window, cx)),
                )
            })
            .child(
                Button::new("srv-save-btn")
                    .primary()
                    .label(i18n.text("common", "save"))
                    .on_click(move |_event, window, cx| save_cb(window, cx)),
            ),
    );

    let proto_bar = {
        let mut bar = h_flex()
            .h(px(CONTROL_HEIGHT_PX))
            .p(px(2.0))
            .gap(px(2.0))
            .items_center()
            .rounded(px(RADIUS_MD))
            .bg(palette.surface_sunken);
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
            bar = bar.child(
                h_flex()
                    .id(id)
                    .h(px(24.0))
                    .px(px(SPACE_SM))
                    .items_center()
                    .rounded(px(RADIUS_SM))
                    .cursor_pointer()
                    .when(active, |el| el.bg(palette.surface))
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
        bar
    };

    let view_toggle = {
        let mut bar = h_flex()
            .h(px(CONTROL_HEIGHT_PX))
            .p(px(2.0))
            .gap(px(2.0))
            .items_center()
            .rounded(px(RADIUS_MD))
            .bg(palette.surface_sunken);
        for (mode, id, label) in [
            (
                ServersViewMode::List,
                "srv-view-list",
                i18n.text("servers", "view_list"),
            ),
            (
                ServersViewMode::Cards,
                "srv-view-cards",
                i18n.text("servers", "view_cards"),
            ),
        ] {
            let cb = callbacks.on_select_view_mode.clone();
            let active = view_mode == mode;
            bar = bar.child(
                h_flex()
                    .id(id)
                    .h(px(24.0))
                    .px(px(SPACE_SM))
                    .items_center()
                    .rounded(px(RADIUS_SM))
                    .cursor_pointer()
                    .when(active, |el| el.bg(palette.surface))
                    .on_click(move |_ev, window, cx| cb(mode, window, cx))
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
        bar
    };

    let cycle_privacy_cb = callbacks.on_cycle_privacy.clone();
    let toggle_editor_cb = callbacks.on_toggle_editor.clone();
    let toolbar = h_flex()
        .w_full()
        .min_h(px(CONTROL_HEIGHT_PX))
        .gap(px(SPACE_SM))
        .items_center()
        .flex_wrap()
        .child(proto_bar)
        .child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_w(px(160.0))
                .child(Input::new(search_input)),
        )
        .child(
            Button::new("srv-privacy-toggle")
                .when(redaction.is_active(), ButtonVariants::primary)
                .when(!redaction.is_active(), ButtonVariants::ghost)
                .label(format!(
                    "{}: {}",
                    i18n.text("privacy", "toggle_label"),
                    i18n.text("privacy", redaction.label_key())
                ))
                .on_click(move |_ev, window, cx| cycle_privacy_cb(window, cx)),
        )
        .child(view_toggle)
        .child(
            Button::new("srv-toggle-add")
                .primary()
                .label(i18n.text("servers", "add_server"))
                .on_click(move |_ev, window, cx| toggle_editor_cb(window, cx)),
        );

    v_flex()
        .size_full()
        .px(px(SPACE_XXL))
        .pt(px(SPACE_MD))
        .pb(px(SPACE_XXL))
        .gap(px(SPACE_LG))
        .child(
            div()
                .text_size(px(FONT_DISPLAY_PX))
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(palette.ink_primary)
                .child(i18n.text("servers", "title").to_string()),
        )
        .child(toolbar)
        .when(editor_open || editing_server_id.is_some(), |col| {
            col.child(editor_card)
        })
        .child(
            h_flex()
                .gap(px(SPACE_LG))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .items_start()
                .child(folder_list)
                .child(server_list),
        )
        .overflow_y_scrollbar()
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
    }
}
