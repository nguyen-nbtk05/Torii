//! Servers and folder hierarchy management view with keyring fallback support.

use domain::model::{
    AuthMethod, Folder, FolderId, Identity, IdentityId, LocalShellProfile, ServerId, ServerProfile,
    TransportKind,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{App, Entity, IntoElement, ParentElement, Styled, div, px, relative, rems};

use crate::app::i18n::I18n;
use crate::app::state::FolderFilter;
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::UiPalette;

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
    pub on_delete_server: ValueCallback<ServerId>,
    pub on_open_local_shell: ValueCallback<usize>,
}

/// Render the Folders tree, Server list, and Add/Edit Server form.
#[allow(clippy::too_many_arguments)]
pub fn render_servers_view(
    folders: &[Folder],
    servers: &[ServerProfile],
    identities: &[Identity],
    folder_filter: FolderFilter,
    editing_server_id: Option<ServerId>,
    renaming_folder_id: Option<FolderId>,
    form: &ServerEditorForm,
    keyring_unavailable: bool,
    local_shells: &[LocalShellProfile],
    has_local_tab: bool,
    i18n: &I18n,
    callbacks: &ServersViewCallbacks,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();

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

    let filtered_servers: Vec<&ServerProfile> = servers
        .iter()
        .filter(|server| match folder_filter {
            FolderFilter::All => true,
            FolderFilter::Ungrouped => server.folder_id.is_none(),
            FolderFilter::Folder(fid) => server.folder_id == Some(fid),
        })
        .collect();

    let mut server_list = v_flex()
        .gap(rems(0.5))
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0));

    // Local Machine row pinned above saved servers.
    {
        let mut local_row = h_flex()
            .w_full()
            .flex_wrap()
            .p(rems(0.75))
            .gap(rems(0.5))
            .items_center()
            .rounded(px(8.0))
            .bg(theme.background)
            .border(px(1.0))
            .border_color(theme.border)
            .child(
                div()
                    .w(px(8.0))
                    .h(px(8.0))
                    .rounded(px(4.0))
                    .bg(if has_local_tab {
                        UiPalette::of(cx).success
                    } else {
                        theme.muted_foreground
                    }),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(i18n.text("local", "title").to_string()),
            );
        for (index, profile) in local_shells.iter().enumerate() {
            let cb = callbacks.on_open_local_shell.clone();
            local_row = local_row.child(
                Button::new(gpui_kit::ElementId::Name(
                    format!("srv-local-shell-{index}").into(),
                ))
                .ghost()
                .label(profile.display_name.clone())
                .on_click(move |_event, window, cx| cb(index, window, cx)),
            );
        }
        server_list = server_list.child(local_row);
    }
    if filtered_servers.is_empty() {
        server_list = server_list.child(
            div()
                .p(rems(1.0))
                .rounded(px(8.0))
                .border(px(1.0))
                .border_color(theme.border)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(i18n.text("servers", "empty_state").to_string()),
        );
    } else {
        for server in filtered_servers {
            let sid = server.id;
            let connect_cb = callbacks.on_connect_server.clone();
            let edit_cb = callbacks.on_edit_server.clone();
            let delete_cb = callbacks.on_delete_server.clone();
            let transport_label = match &server.transport {
                TransportKind::DirectTcp => i18n.text("home", "transport_direct"),
                TransportKind::ProxyJump { .. } => i18n.text("home", "transport_proxy_jump"),
                TransportKind::CloudflareAccessWs { .. } => {
                    i18n.text("home", "transport_cloudflare")
                }
            };
            server_list = server_list.child(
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
                                div()
                                    .text_sm()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(server.name.clone()),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!("{}:{} · {}", server.host, server.port, transport_label),
                            )),
                    )
                    .child(
                        h_flex()
                            .gap(rems(0.5))
                            .child(
                                Button::new(gpui_kit::ElementId::Name(
                                    format!("srv-connect-{sid}").into(),
                                ))
                                .primary()
                                .label(i18n.text("common", "connect"))
                                .on_click(move |_event, window, cx| connect_cb(sid, window, cx)),
                            )
                            .child(
                                Button::new(gpui_kit::ElementId::Name(
                                    format!("srv-edit-{sid}").into(),
                                ))
                                .ghost()
                                .label(i18n.text("common", "edit"))
                                .on_click(move |_event, window, cx| edit_cb(sid, window, cx)),
                            )
                            .child(
                                Button::new(gpui_kit::ElementId::Name(
                                    format!("srv-delete-{sid}").into(),
                                ))
                                .danger()
                                .label(i18n.text("common", "delete"))
                                .on_click(move |_event, window, cx| delete_cb(sid, window, cx)),
                            ),
                    ),
            );
        }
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

    v_flex()
        .size_full()
        .p(rems(1.5))
        .gap(rems(1.0))
        .child(
            div()
                .text_xl()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(theme.foreground)
                .child(i18n.text("servers", "title").to_string()),
        )
        .child(editor_card)
        .child(
            h_flex()
                .gap(rems(1.0))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .items_start()
                .child(folder_list)
                .child(server_list),
        )
        .overflow_y_scrollbar()
}
