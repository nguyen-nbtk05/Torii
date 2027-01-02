//! Interactive SSH password prompt modal shown when Quick Connect falls back from SSH agent.

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnimationExt, App, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, Styled,
    div, px, rems,
};

use crate::app::i18n::I18n;
use crate::app::state::PendingSshPasswordDialog;
use crate::components::ActionCallback;
use crate::components::privacy::{PrivacyRedactionLevel, render_redactable_text};
use crate::components::ui::ui_button;
use crate::theme::motion::modal_reveal_animation;
use crate::theme::{
    FONT_BODY_PX, FONT_CODE_PX, FONT_HELP_PX, FONT_LABEL_PX, RADIUS_LG, RADIUS_MD, SPACE_SM,
    SPACE_XS, UiPalette,
};

/// Render a blocking modal asking for SSH username and password after SSH agent rejection.
#[allow(clippy::too_many_arguments)]
pub fn render_ssh_password_dialog(
    dialog: &PendingSshPasswordDialog,
    username_input: &Entity<InputState>,
    password_input: &Entity<InputState>,
    redaction: PrivacyRedactionLevel,
    i18n: &I18n,
    on_submit: ActionCallback,
    on_cancel: ActionCallback,
    cx: &App,
) -> impl IntoElement {
    let palette = UiPalette::of(cx);
    let target = format!("{}:{}", dialog.profile.host, dialog.profile.port);

    let panel =
        v_flex()
            .w(px(440.0))
            .p(rems(1.25))
            .gap(rems(0.85))
            .rounded(px(RADIUS_LG))
            .bg(palette.surface_elevated)
            .border(px(1.0))
            .border_color(palette.hairline)
            .shadow(palette.modal_shadow())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                v_flex()
                    .gap(px(SPACE_XS))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(palette.ink_primary)
                            .child(i18n.text("ssh_auth", "title").to_string()),
                    )
                    .child(
                        h_flex()
                            .gap(px(6.0))
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_secondary)
                                    .child(i18n.text("ssh_auth", "target_label").to_string()),
                            )
                            .child(div().font_family("JetBrains Mono").child(
                                render_redactable_text(
                                    &target,
                                    redaction.hides_addresses(),
                                    FONT_CODE_PX,
                                    palette.ink_primary,
                                    true,
                                    palette,
                                ),
                            )),
                    ),
            )
            .child(
                div()
                    .text_size(px(FONT_BODY_PX - 0.5))
                    .text_color(if dialog.error_message.is_some() {
                        palette.danger
                    } else {
                        palette.ink_secondary
                    })
                    .child(dialog.error_message.clone().unwrap_or_else(|| {
                        i18n.text("ssh_auth", "agent_fallback_hint").to_string()
                    })),
            )
            .child(
                v_flex()
                    .gap(px(SPACE_SM))
                    .child(
                        v_flex()
                            .gap(px(SPACE_XS))
                            .child(
                                div()
                                    .text_size(px(FONT_LABEL_PX))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(palette.ink_secondary)
                                    .child(i18n.text("servers", "username").to_uppercase()),
                            )
                            .child(Input::new(username_input)),
                    )
                    .child(
                        v_flex()
                            .gap(px(SPACE_XS))
                            .child(
                                div()
                                    .text_size(px(FONT_LABEL_PX))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(palette.ink_secondary)
                                    .child(i18n.text("servers", "password_label").to_uppercase()),
                            )
                            .child(Input::new(password_input).mask_toggle()),
                    ),
            )
            .child(
                div()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(RADIUS_MD))
                    .bg(palette.surface_sunken)
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_tertiary)
                    .child(i18n.text("ssh_auth", "session_only_note").to_string()),
            )
            .child(
                h_flex()
                    .gap(rems(0.5))
                    .justify_end()
                    .child(
                        ui_button("ssh-password-cancel")
                            .ghost()
                            .label(i18n.text("common", "cancel"))
                            .on_click(move |_event, window, cx| on_cancel(window, cx)),
                    )
                    .child(
                        ui_button("ssh-password-submit")
                            .primary()
                            .label(i18n.text("common", "connect"))
                            .on_click(move |_event, window, cx| on_submit(window, cx)),
                    ),
            )
            .relative()
            .with_animation(
                "ssh-password-panel-reveal",
                modal_reveal_animation(),
                |el, delta| el.opacity(delta),
            );

    let scrim = div()
        .absolute()
        .inset(px(0.0))
        .bg(palette.modal_scrim)
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .with_animation(
            "ssh-password-scrim-reveal",
            modal_reveal_animation(),
            |el, delta| el.opacity(delta),
        );

    div()
        .absolute()
        .inset(px(0.0))
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .child(scrim)
        .child(panel)
}
