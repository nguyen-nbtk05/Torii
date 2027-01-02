//! Reusable confirmation modal overlay for destructive or high-privilege operations
//! (RDPDR root-path sharing, Replace backup restore, and stale-device E2EE sync rebootstrap).

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{AnimationExt, App, ElementId, IntoElement, ParentElement, Styled, div, px, rems};

use crate::components::ActionCallback;
use crate::components::ui::ui_button;
use crate::theme::motion::modal_reveal_animation;
use crate::theme::{RADIUS_LG, UiPalette};

/// Props describing a confirmation modal overlay.
pub struct ConfirmDialogProps {
    pub id_prefix: &'static str,
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
    pub danger: bool,
}

/// Render a reusable modal confirmation overlay.
pub fn render_confirm_dialog(
    props: ConfirmDialogProps,
    on_confirm: ActionCallback,
    on_cancel: ActionCallback,
    cx: &App,
) -> impl IntoElement {
    let palette = UiPalette::of(cx);
    let accent = if props.danger {
        palette.danger
    } else {
        palette.warning
    };
    let cancel_id = ElementId::Name(format!("{}-cancel", props.id_prefix).into());
    let confirm_id = ElementId::Name(format!("{}-confirm", props.id_prefix).into());
    let confirm_btn = ui_button(confirm_id).label(props.confirm_label);
    let confirm_btn = if props.danger {
        confirm_btn.danger()
    } else {
        confirm_btn.primary()
    };

    let panel_anim_id = ElementId::Name(format!("{}-panel-reveal", props.id_prefix).into());
    let scrim_anim_id = ElementId::Name(format!("{}-scrim-reveal", props.id_prefix).into());
    let panel = v_flex()
        .w(px(520.0))
        .p(rems(1.25))
        .gap(rems(1.0))
        .rounded(px(RADIUS_LG))
        .bg(palette.surface_elevated)
        .border(px(1.0))
        .border_color(accent)
        .shadow(palette.modal_shadow())
        .child(
            div()
                .text_lg()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(accent)
                .child(props.title),
        )
        .child(
            div()
                .text_sm()
                .text_color(palette.ink_primary)
                .child(props.message),
        )
        .child(
            h_flex()
                .gap(rems(0.5))
                .justify_end()
                .child(
                    ui_button(cancel_id)
                        .label(props.cancel_label)
                        .on_click(move |_event, window, cx| on_cancel(window, cx)),
                )
                .child(confirm_btn.on_click(move |_event, window, cx| on_confirm(window, cx))),
        )
        .relative()
        .with_animation(panel_anim_id, modal_reveal_animation(), |el, delta| {
            el.opacity(delta)
        });

    let scrim = div()
        .absolute()
        .inset(px(0.0))
        .bg(palette.modal_scrim)
        .with_animation(scrim_anim_id, modal_reveal_animation(), |el, delta| {
            el.opacity(delta)
        });

    div()
        .absolute()
        .inset(px(0.0))
        .flex()
        .items_center()
        .justify_center()
        .child(scrim)
        .child(panel)
}
