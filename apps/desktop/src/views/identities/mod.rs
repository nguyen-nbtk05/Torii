//! Reusable SSH identities CRUD and one-way `~/.ssh/known_hosts` import view.

use domain::model::{AuthMethod, Identity, IdentityId, KnownHostsImportSummary};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{App, Entity, IntoElement, ParentElement, Styled, div, px, relative, rems};

use crate::app::i18n::I18n;
use crate::components::{ActionCallback, ValueCallback};

/// Form inputs owned by the Identities view.
pub struct IdentityEditorForm {
    pub name: Entity<InputState>,
    pub username: Entity<InputState>,
    pub secret: Entity<InputState>,
    pub private_key: Entity<TextareaState>,
    pub passphrase: Entity<InputState>,
    pub auth_method: AuthMethod,
}

/// Render reusable identities, Add Identity form, and `known_hosts` importer action.
#[allow(clippy::too_many_arguments)]
pub fn render_identities_view(
    identities: &[Identity],
    form: &IdentityEditorForm,
    import_summary: Option<&KnownHostsImportSummary>,
    i18n: &I18n,
    on_set_auth: ValueCallback<AuthMethod>,
    on_save_identity: ActionCallback,
    on_delete_identity: ValueCallback<IdentityId>,
    on_import_known_hosts: ActionCallback,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();

    let mut auth_row = h_flex().gap(rems(0.5));
    for (method, id, label) in [
        (
            AuthMethod::Password,
            "id-auth-password",
            i18n.text("servers", "auth_password"),
        ),
        (
            AuthMethod::PrivateKey,
            "id-auth-key",
            i18n.text("servers", "auth_private_key"),
        ),
        (
            AuthMethod::SshAgent,
            "id-auth-agent",
            i18n.text("servers", "auth_ssh_agent"),
        ),
    ] {
        let cb = on_set_auth.clone();
        let active = form.auth_method == method;
        let btn = Button::new(id).label(label);
        let btn = if active { btn.primary() } else { btn.ghost() };
        auth_row = auth_row.child(btn.on_click(move |_event, window, cx| cb(method, window, cx)));
    }

    let save_cb = on_save_identity;
    let import_cb = on_import_known_hosts;

    let mut list_view = v_flex().gap(rems(0.5)).w_full();
    if identities.is_empty() {
        list_view = list_view.child(
            div()
                .p(rems(1.0))
                .rounded(px(8.0))
                .border(px(1.0))
                .border_color(theme.border)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(i18n.text("identities", "empty_state").to_string()),
        );
    } else {
        for identity in identities {
            let id = identity.id;
            let delete_cb = on_delete_identity.clone();
            list_view = list_view.child(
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
                                    .child(identity.name.clone()),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!("{} · {}", identity.username, identity.auth_method),
                            )),
                    )
                    .child(
                        Button::new(gpui_kit::ElementId::Name(format!("id-del-{id}").into()))
                            .danger()
                            .label(i18n.text("common", "delete"))
                            .on_click(move |_event, window, cx| delete_cb(id, window, cx)),
                    ),
            );
        }
    }

    let mut root = v_flex().size_full().p(rems(1.5)).gap(rems(1.0)).child(
        h_flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xl()
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .text_color(theme.foreground)
                    .child(i18n.text("identities", "title").to_string()),
            )
            .child(
                Button::new("import-known-hosts-btn")
                    .label(i18n.text("identities", "import_known_hosts"))
                    .on_click(move |_event, window, cx| import_cb(window, cx)),
            ),
    );

    if let Some(summary) = import_summary {
        let imported = summary.imported.to_string();
        let revoked = summary.revoked.to_string();
        let existing = summary.skipped_existing.to_string();
        let comments = summary.skipped_comments.to_string();
        let unsupported = summary.skipped_unsupported.to_string();
        let message = i18n.format(
            "identities",
            "import_summary",
            &[
                ("imported", &imported),
                ("revoked", &revoked),
                ("existing", &existing),
                ("comments", &comments),
                ("unsupported", &unsupported),
            ],
        );
        root = root.child(
            div()
                .p(rems(0.75))
                .rounded(px(6.0))
                .bg(theme.muted)
                .border(px(1.0))
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.foreground)
                .child(message),
        );
    }

    let mut form_card = v_flex()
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
                .child(i18n.text("identities", "add_identity").to_string()),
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
                        .child(Input::new(&form.username)),
                ),
        )
        .child(auth_row);

    if form.auth_method == AuthMethod::Password {
        form_card = form_card.child(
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
        form_card = form_card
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

    form_card = form_card.child(
        h_flex().justify_end().child(
            Button::new("id-save-btn")
                .primary()
                .label(i18n.text("common", "save"))
                .on_click(move |_event, window, cx| save_cb(window, cx)),
        ),
    );

    root.child(form_card)
        .child(list_view)
        .overflow_y_scrollbar()
}
