//! Reusable SSH identities CRUD and one-way `~/.ssh/known_hosts` import view.

use domain::model::{AuthMethod, Identity, IdentityId, KnownHostsImportSummary};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    App, Entity, InteractiveElement, IntoElement, ParentElement, Styled, div, px, relative, rems,
};

use crate::app::i18n::I18n;
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::{
    FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX, FONT_HELP_PX, FONT_LABEL_PX, FONT_TITLE_PX,
    RADIUS_CARD, RADIUS_LG, RADIUS_MD, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XXL,
    TABLE_ROW_HEIGHT_PX, UiPalette,
};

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
    let palette = UiPalette::of(cx);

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

    let mut list_view = v_flex()
        .w_full()
        .rounded(px(RADIUS_LG))
        .bg(palette.surface)
        .border(px(1.0))
        .border_color(palette.hairline)
        .overflow_hidden();
    if identities.is_empty() {
        list_view = list_view.child(
            div()
                .p(px(SPACE_LG))
                .text_size(px(FONT_BODY_PX))
                .text_color(palette.ink_secondary)
                .child(i18n.text("identities", "empty_state").to_string()),
        );
    } else {
        for identity in identities {
            let id = identity.id;
            let delete_cb = on_delete_identity.clone();
            list_view = list_view.child(
                h_flex()
                    .w_full()
                    .min_h(px(TABLE_ROW_HEIGHT_PX + 10.0))
                    .px(px(SPACE_LG))
                    .py(px(SPACE_SM))
                    .items_center()
                    .justify_between()
                    .border_b(px(1.0))
                    .border_color(palette.hairline)
                    .hover(move |s| s.bg(palette.row_hover))
                    .child(
                        v_flex()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(FONT_TITLE_PX))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(palette.ink_primary)
                                    .child(identity.name.clone()),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(FONT_CODE_PX))
                                    .text_color(palette.ink_secondary)
                                    .child(format!(
                                        "{} · {}",
                                        identity.username, identity.auth_method
                                    )),
                            ),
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

    let mut root = v_flex()
        .size_full()
        .px(px(SPACE_XXL))
        .pt(px(SPACE_MD))
        .pb(px(SPACE_XXL))
        .gap(px(SPACE_LG))
        .bg(palette.window)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(FONT_DISPLAY_PX))
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(palette.ink_primary)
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
                .px(px(SPACE_MD))
                .py(px(SPACE_SM))
                .rounded(px(RADIUS_MD))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_primary)
                .child(message),
        );
    }

    let mut form_card = v_flex()
        .w_full()
        .p(px(SPACE_LG))
        .gap(px(SPACE_MD))
        .rounded(px(RADIUS_CARD))
        .bg(palette.surface)
        .border(px(1.0))
        .border_color(palette.hairline)
        .child(
            div()
                .text_size(px(FONT_LABEL_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(i18n.text("identities", "add_identity").to_uppercase()),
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
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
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
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(i18n.text("servers", "private_key_label").to_string()),
                    )
                    .child(Textarea::new(&form.private_key)),
            )
            .child(
                v_flex()
                    .gap(rems(0.25))
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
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
