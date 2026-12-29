//! Reusable SSH identities manager with floating `+ Add Identity` modal and `known_hosts` import.

use domain::model::{AuthMethod, Identity, IdentityId, KnownHostsImportSummary};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, ElementId, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, relative,
};

use crate::app::i18n::I18n;
use crate::components::ui::{
    inset_hairline, primary_pill_button, render_modal_overlay, soft_badge, ui_icon,
};
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::{
    FLOATING_PILL_HEIGHT_PX, FONT_AXIS_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX,
    FONT_HELP_PX, FONT_TITLE_PX, RADIUS_CARD, RADIUS_MD, RADIUS_PILL, RADIUS_SM, SPACE_MD,
    SPACE_SM, SPACE_XS, SPACE_XXL, UiPalette,
};

/// Form inputs owned by the Identities modal editor.
pub struct IdentityEditorForm {
    pub name: Entity<InputState>,
    pub username: Entity<InputState>,
    pub secret: Entity<InputState>,
    pub private_key: Entity<TextareaState>,
    pub passphrase: Entity<InputState>,
    pub auth_method: AuthMethod,
}

/// Render reusable identities paper table, top floating pill bar, and floating Add Identity modal.
#[allow(clippy::too_many_arguments)]
pub fn render_identities_view(
    identities: &[Identity],
    form: &IdentityEditorForm,
    editor_open: bool,
    import_summary: Option<&KnownHostsImportSummary>,
    i18n: &I18n,
    on_open_editor: ActionCallback,
    on_close_editor: ActionCallback,
    on_set_auth: ValueCallback<AuthMethod>,
    on_save_identity: ActionCallback,
    on_delete_identity: ValueCallback<IdentityId>,
    on_import_known_hosts: ActionCallback,
    cx: &App,
) -> impl IntoElement {
    let palette = UiPalette::of(cx);
    let import_cb = on_import_known_hosts;

    // 1. Top floating pill bar (`Import ~/.ssh/known_hosts` + Indigo `+ Add Identity`).
    let top_bar = h_flex()
        .w_full()
        .h(px(48.0))
        .px(px(SPACE_XXL))
        .gap(px(10.0))
        .items_center()
        .justify_end()
        .flex_none()
        .child(
            h_flex()
                .id("import-known-hosts-btn")
                .h(px(FLOATING_PILL_HEIGHT_PX))
                .px(px(14.0))
                .gap(px(6.0))
                .items_center()
                .rounded(px(RADIUS_PILL))
                .bg(palette.pill)
                .border(px(1.0))
                .border_color(palette.hairline)
                .shadow(palette.pill_shadow())
                .cursor_pointer()
                .hover(move |s| s.bg(palette.surface_elevated))
                .on_click(move |_ev, window, cx| import_cb(window, cx))
                .child(ui_icon(IconName::KeyRound, 14.0, palette.ink_secondary))
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX - 0.5))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_primary)
                        .whitespace_nowrap()
                        .child(i18n.text("identities", "import_known_hosts").to_string()),
                ),
        )
        .child(primary_pill_button(
            "id-open-add-modal",
            IconName::Plus,
            i18n.text("identities", "add_identity").to_string(),
            palette,
            on_open_editor.clone(),
        ));

    // 2. Single elevated paper table card (`r=16px`, `shadow(card_shadow)`).
    let mut table_card = v_flex()
        .w_full()
        .rounded(px(RADIUS_CARD))
        .bg(palette.surface)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.card_shadow())
        .overflow_hidden();

    if identities.is_empty() {
        table_card = table_card.child(
            v_flex()
                .w_full()
                .p(px(SPACE_XXL))
                .gap(px(SPACE_MD))
                .items_center()
                .justify_center()
                .child(ui_icon(IconName::UserRoundKey, 28.0, palette.ink_tertiary))
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX))
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("identities", "empty_state").to_string()),
                )
                .child(primary_pill_button(
                    "id-empty-add",
                    IconName::Plus,
                    i18n.text("identities", "add_identity").to_string(),
                    palette,
                    on_open_editor,
                )),
        );
    } else {
        table_card = table_card.child(
            h_flex()
                .w_full()
                .h(px(38.0))
                .px(px(18.0))
                .gap(px(SPACE_SM))
                .items_center()
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(
                    div()
                        .flex_grow(1.2)
                        .flex_basis(relative(0.0))
                        .text_size(px(FONT_AXIS_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_tertiary)
                        .child(i18n.text("servers", "col_name").to_uppercase()),
                )
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_basis(relative(0.0))
                        .text_size(px(FONT_AXIS_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_tertiary)
                        .child(i18n.text("identities", "username").to_uppercase()),
                )
                .child(
                    div()
                        .w(px(140.0))
                        .flex_none()
                        .text_size(px(FONT_AXIS_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_tertiary)
                        .child(i18n.text("servers", "auth_method").to_uppercase()),
                )
                .child(div().w(px(44.0)).flex_none()),
        );

        for (idx, identity) in identities.iter().enumerate() {
            if idx > 0 {
                table_card = table_card.child(inset_hairline(palette));
            }
            let id = identity.id;
            let delete_cb = on_delete_identity.clone();
            let auth_label = match identity.auth_method {
                AuthMethod::Password => i18n.text("servers", "auth_password"),
                AuthMethod::PrivateKey => i18n.text("servers", "auth_private_key"),
                AuthMethod::SshAgent => i18n.text("servers", "auth_ssh_agent"),
            };
            table_card = table_card.child(
                h_flex()
                    .id(ElementId::Name(format!("id-row-{id}").into()))
                    .w_full()
                    .min_h(px(54.0))
                    .px(px(18.0))
                    .py(px(8.0))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .hover(move |s| s.bg(palette.row_hover))
                    .child(
                        h_flex()
                            .flex_grow(1.2)
                            .flex_basis(relative(0.0))
                            .gap(px(10.0))
                            .items_center()
                            .child(ui_icon(IconName::UserRoundKey, 15.0, palette.accent))
                            .child(
                                div()
                                    .text_size(px(FONT_TITLE_PX + 0.5))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(palette.ink_primary)
                                    .child(identity.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_basis(relative(0.0))
                            .font_family("JetBrains Mono")
                            .text_size(px(FONT_CODE_PX))
                            .text_color(palette.ink_secondary)
                            .child(identity.username.clone()),
                    )
                    .child(h_flex().w(px(140.0)).flex_none().child(soft_badge(
                        auth_label.to_string(),
                        palette.accent,
                        palette.accent_fill,
                    )))
                    .child(
                        h_flex().w(px(44.0)).flex_none().justify_end().child(
                            div()
                                .id(ElementId::Name(format!("id-del-{id}").into()))
                                .w(px(28.0))
                                .h(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(RADIUS_SM))
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.control_fill))
                                .on_click(move |_ev, window, cx| delete_cb(id, window, cx))
                                .child(ui_icon(IconName::Trash, 14.0, palette.danger)),
                        ),
                    ),
            );
        }
    }

    let mut scroll_body = v_flex()
        .w_full()
        .px(px(SPACE_XXL))
        .pt(px(SPACE_XS))
        .pb(px(SPACE_XXL))
        .gap(px(SPACE_MD))
        .child(
            div()
                .text_size(px(FONT_DISPLAY_PX))
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(palette.ink_primary)
                .child(i18n.text("identities", "title").to_string()),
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
        scroll_body = scroll_body.child(
            div()
                .px(px(SPACE_MD))
                .py(px(SPACE_SM))
                .rounded(px(RADIUS_MD))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .shadow(palette.pill_shadow())
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_primary)
                .child(message),
        );
    }

    scroll_body = scroll_body.child(table_card);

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

    // 3. Floating Add Identity modal overlay.
    if editor_open {
        let mut auth_row = h_flex().gap(px(SPACE_XS)).flex_wrap();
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
            auth_row = auth_row.child(
                Button::new(id)
                    .label(label)
                    .when(active, ButtonVariants::primary)
                    .when(!active, ButtonVariants::ghost)
                    .on_click(move |_ev, window, cx| cb(method, window, cx)),
            );
        }

        let mut body = v_flex()
            .w_full()
            .gap(px(SPACE_MD))
            .child(
                h_flex()
                    .gap(px(SPACE_SM))
                    .child(
                        v_flex()
                            .flex_grow(1.0)
                            .flex_basis(relative(0.0))
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_secondary)
                                    .child(i18n.text("identities", "identity_name").to_string()),
                            )
                            .child(Input::new(&form.name)),
                    )
                    .child(
                        v_flex()
                            .flex_grow(1.0)
                            .flex_basis(relative(0.0))
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_secondary)
                                    .child(i18n.text("identities", "username").to_string()),
                            )
                            .child(Input::new(&form.username)),
                    ),
            )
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

        let cancel_cb = on_close_editor.clone();
        body = body.child(
            h_flex()
                .pt(px(SPACE_XS))
                .gap(px(SPACE_SM))
                .justify_end()
                .child(
                    Button::new("id-modal-cancel")
                        .ghost()
                        .label(i18n.text("common", "cancel"))
                        .on_click(move |_ev, window, cx| cancel_cb(window, cx)),
                )
                .child(
                    Button::new("id-save-btn")
                        .primary()
                        .label(i18n.text("common", "save"))
                        .on_click(move |_ev, window, cx| on_save_identity(window, cx)),
                ),
        );

        page = page.child(render_modal_overlay(
            "identity-editor-modal",
            i18n.text("identities", "add_identity").to_string(),
            540.0,
            body.overflow_y_scrollbar().into_any_element(),
            palette,
            on_close_editor,
        ));
    }

    page
}
