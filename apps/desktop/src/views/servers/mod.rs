//! Servers and folder hierarchy management view with keyring fallback support.

use domain::model::{AuthMethod, Folder, FolderId, ServerId, ServerProfile, TransportKind};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{App, Entity, IntoElement, ParentElement, Styled, div, px, relative, rems, rgb};

use crate::app::i18n::I18n;
use crate::components::{ActionCallback, ValueCallback};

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
    pub cf_hostname: Entity<InputState>,
    pub cf_client_id: Entity<InputState>,
    pub cf_client_secret: Entity<InputState>,
    pub auth_method: AuthMethod,
    pub transport_choice: ServerTransportChoice,
    pub jump_server_id: Option<ServerId>,
    pub session_only_secret: bool,
}

/// Callbacks injected by `ToriiApp` into the Servers view.
pub struct ServersViewCallbacks {
    pub on_select_folder: ValueCallback<Option<FolderId>>,
    pub on_add_folder: ActionCallback,
    pub on_set_auth: ValueCallback<AuthMethod>,
    pub on_set_transport: ValueCallback<ServerTransportChoice>,
    pub on_toggle_session_only: ActionCallback,
    pub on_save_server: ActionCallback,
    pub on_connect_server: ValueCallback<ServerId>,
    pub on_delete_server: ValueCallback<ServerId>,
}

/// Render the Folders tree, Server list, and Add Server form.
#[allow(clippy::too_many_arguments)]
pub fn render_servers_view(
    folders: &[Folder],
    servers: &[ServerProfile],
    selected_folder: Option<FolderId>,
    form: &ServerEditorForm,
    keyring_unavailable: bool,
    i18n: &I18n,
    callbacks: &ServersViewCallbacks,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();

    let all_cb = callbacks.on_select_folder.clone();
    let mut folder_list = v_flex()
        .w(px(220.0))
        .flex_none()
        .gap(rems(0.5))
        .p(rems(0.75))
        .rounded(px(8.0))
        .bg(theme.muted)
        .border(px(1.0))
        .border_color(theme.border)
        .child(
            Button::new("folder-all")
                .label(i18n.text("servers", "ungrouped"))
                .when(selected_folder.is_none(), ButtonVariants::primary)
                .when(selected_folder.is_some(), ButtonVariants::ghost)
                .on_click(move |_event, window, cx| all_cb(None, window, cx)),
        );

    for folder in folders {
        let folder_id = folder.id;
        let cb = callbacks.on_select_folder.clone();
        let active = selected_folder == Some(folder_id);
        let btn = Button::new(gpui_kit::ElementId::Name(
            format!("folder-{folder_id}").into(),
        ))
        .label(folder.name.clone());
        let btn = if active { btn.primary() } else { btn.ghost() };
        folder_list = folder_list
            .child(btn.on_click(move |_event, window, cx| cb(Some(folder_id), window, cx)));
    }

    let add_folder_cb = callbacks.on_add_folder.clone();
    folder_list = folder_list.child(Input::new(&form.folder_name)).child(
        Button::new("add-folder-btn")
            .label(i18n.text("servers", "add_folder"))
            .on_click(move |_event, window, cx| add_folder_cb(window, cx)),
    );

    let filtered_servers: Vec<&ServerProfile> = servers
        .iter()
        .filter(|server| match selected_folder {
            Some(fid) => server.folder_id == Some(fid),
            None => true,
        })
        .collect();

    let mut server_list = v_flex()
        .gap(rems(0.5))
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0));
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
                .child(i18n.text("servers", "add_server").to_string()),
        )
        .child(
            h_flex()
                .gap(rems(0.5))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.name)),
                )
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .child(Input::new(&form.host)),
                )
                .child(div().w(px(90.0)).child(Input::new(&form.port)))
                .child(div().w(px(150.0)).child(Input::new(&form.username))),
        )
        .child(auth_row);

    if form.auth_method != AuthMethod::SshAgent {
        editor_card = editor_card.child(Input::new(&form.secret).mask_toggle());
    }

    editor_card = editor_card.child(transport_row);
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
                        .text_color(rgb(0xFF7645))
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
        h_flex().justify_end().child(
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
}
