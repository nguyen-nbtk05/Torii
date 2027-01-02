//! Multi-line paste protection confirmation modal.

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, App, InteractiveElement, IntoElement, MouseButton, ParentElement, Styled, div,
    px, rems,
};

use crate::app::i18n::I18n;
use crate::app::state::PendingPasteDialog;
use crate::components::ActionCallback;
use crate::components::privacy::{
    PrivacyRedactionLevel, render_redactable_text, should_mask_remote_title,
};
use crate::components::ui::ui_button;
use crate::theme::motion::modal_reveal_animation;
use crate::theme::{
    FONT_HELP_PX, RADIUS_LG, RADIUS_MD, RADIUS_PILL, SPACE_SM, SPACE_XS, UiPalette,
};

/// Render the multi-line paste confirmation modal before sending bytes to the shell.
pub fn render_paste_confirm_dialog(
    dialog: &PendingPasteDialog,
    redaction: PrivacyRedactionLevel,
    i18n: &I18n,
    on_confirm: ActionCallback,
    on_cancel: ActionCallback,
    cx: &App,
) -> impl IntoElement {
    let palette = UiPalette::of(cx);
    let lines_text = dialog.line_count.to_string();
    let message = i18n.format("terminal", "paste_message", &[("lines", &lines_text)]);
    let hide_target =
        should_mask_remote_title(redaction, dialog.is_local_target, &dialog.target_title);

    let panel = v_flex()
        .w(px(500.0))
        .p(rems(1.25))
        .gap(rems(0.85))
        .rounded(px(RADIUS_LG))
        .bg(palette.surface_elevated)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.modal_shadow())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_SM))
                .child(
                    div()
                        .text_lg()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(palette.warning)
                        .child(i18n.text("terminal", "paste_title").to_string()),
                )
                .child(
                    h_flex()
                        .px(px(SPACE_SM))
                        .py(px(3.0))
                        .gap(px(SPACE_XS))
                        .items_center()
                        .rounded(px(RADIUS_PILL))
                        .bg(palette.pill)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .child(
                            div()
                                .text_size(px(FONT_HELP_PX))
                                .text_color(palette.ink_secondary)
                                .child(format!("{}:", i18n.text("terminal", "paste_target"))),
                        )
                        .child(render_redactable_text(
                            &dialog.target_title,
                            hide_target,
                            FONT_HELP_PX,
                            palette.ink_primary,
                            true,
                            palette,
                        )),
                ),
        )
        .child(
            div()
                .text_sm()
                .text_color(palette.ink_primary)
                .child(message),
        )
        .when(dialog.has_trailing_newline, |el| {
            el.child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(palette.warning)
                    .child(
                        i18n.text("terminal", "paste_trailing_newline_warning")
                            .to_string(),
                    ),
            )
        })
        .when(dialog.contains_control_chars, |el| {
            el.child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.danger)
                    .child(i18n.text("terminal", "paste_control_warning").to_string()),
            )
        })
        .child(
            div()
                .p(rems(0.75))
                .rounded(px(RADIUS_MD))
                .bg(palette.terminal_bg)
                .text_xs()
                .text_color(palette.terminal_fg)
                .child(dialog.preview.clone()),
        )
        .child(
            h_flex()
                .gap(rems(0.5))
                .justify_end()
                .child(
                    ui_button("paste-cancel")
                        .label(i18n.text("common", "cancel"))
                        .on_click(move |_event, window, cx| on_cancel(window, cx)),
                )
                .child(
                    ui_button("paste-confirm")
                        .primary()
                        .label(i18n.text("terminal", "paste_send"))
                        .on_click(move |_event, window, cx| on_confirm(window, cx)),
                ),
        )
        .relative()
        .with_animation(
            "paste-confirm-panel-reveal",
            modal_reveal_animation(),
            |el, delta| el.opacity(delta),
        );

    let scrim = div()
        .absolute()
        .inset(px(0.0))
        .bg(palette.modal_scrim)
        .with_animation(
            "paste-confirm-scrim-reveal",
            modal_reveal_animation(),
            |el, delta| el.opacity(delta),
        );

    div()
        .absolute()
        .inset(px(0.0))
        .flex()
        .items_center()
        .justify_center()
        .child(scrim)
        .child(panel)
}
