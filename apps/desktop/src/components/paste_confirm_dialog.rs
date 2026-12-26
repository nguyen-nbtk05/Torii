//! Multi-line paste protection confirmation modal.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{App, IntoElement, ParentElement, Styled, div, hsla, px, rems, rgb};

use crate::app::i18n::I18n;
use crate::app::state::PendingPasteDialog;
use crate::components::ActionCallback;

/// Render the multi-line paste confirmation modal before sending bytes to the shell.
pub fn render_paste_confirm_dialog(
    dialog: &PendingPasteDialog,
    i18n: &I18n,
    on_confirm: ActionCallback,
    on_cancel: ActionCallback,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let lines_text = dialog.line_count.to_string();
    let message = i18n.format("terminal", "paste_message", &[("lines", &lines_text)]);

    div()
        .absolute()
        .inset(px(0.0))
        .bg(hsla(0.0, 0.0, 0.0, 0.52))
        .flex()
        .items_center()
        .justify_center()
        .child(
            v_flex()
                .w(px(500.0))
                .p(rems(1.25))
                .gap(rems(1.0))
                .rounded(px(10.0))
                .bg(theme.background)
                .border(px(1.0))
                .border_color(theme.border)
                .child(
                    div()
                        .text_lg()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(rgb(0xFF7645))
                        .child(i18n.text("terminal", "paste_title").to_string()),
                )
                .child(div().text_sm().text_color(theme.foreground).child(message))
                .when(dialog.contains_control_chars, |el| {
                    el.child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(rgb(0xD42F1A))
                            .child(i18n.text("terminal", "paste_control_warning").to_string()),
                    )
                })
                .child(
                    div()
                        .p(rems(0.75))
                        .rounded(px(6.0))
                        .bg(theme.muted)
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(dialog.preview.clone()),
                )
                .child(
                    h_flex()
                        .gap(rems(0.5))
                        .justify_end()
                        .child(
                            Button::new("paste-cancel")
                                .label(i18n.text("common", "cancel"))
                                .on_click(move |_event, window, cx| on_cancel(window, cx)),
                        )
                        .child(
                            Button::new("paste-confirm")
                                .primary()
                                .label(i18n.text("terminal", "paste_send"))
                                .on_click(move |_event, window, cx| on_confirm(window, cx)),
                        ),
                ),
        )
}
