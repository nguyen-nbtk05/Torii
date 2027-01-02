//! Host-key verification and MITM mismatch warning dialog.

use domain::model::{HostKeyCheckResult, HostKeyDecision, HostKeyPrompt};
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{AnimationExt, App, IntoElement, ParentElement, Styled, div, px, rems};

use crate::app::i18n::I18n;
use crate::components::ValueCallback;
use crate::components::ui::ui_button;
use crate::theme::motion::modal_reveal_animation;
use crate::theme::{RADIUS_LG, RADIUS_MD, UiPalette};

/// Render a blocking modal overlay asking the user to approve or reject a server host key.
pub fn render_host_key_dialog(
    prompt: &HostKeyPrompt,
    i18n: &I18n,
    on_decision: ValueCallback<HostKeyDecision>,
    cx: &App,
) -> impl IntoElement {
    let palette = UiPalette::of(cx);
    let is_mismatch = matches!(prompt.check_result, HostKeyCheckResult::Mismatch { .. });
    let is_revoked = matches!(prompt.check_result, HostKeyCheckResult::Revoked { .. });

    let (title, message, header_color) = if is_revoked {
        (
            i18n.text("host_key", "revoked_title"),
            i18n.text("host_key", "revoked_message"),
            palette.danger,
        )
    } else if is_mismatch {
        (
            i18n.text("host_key", "mismatch_title"),
            i18n.text("host_key", "mismatch_message"),
            palette.danger,
        )
    } else {
        (
            i18n.text("host_key", "unknown_title"),
            i18n.text("host_key", "unknown_message"),
            palette.warning,
        )
    };

    let target = format!("{}:{}", prompt.host, prompt.port);
    let mut details = v_flex()
        .gap(rems(0.5))
        .p(rems(0.75))
        .rounded(px(RADIUS_MD))
        .bg(palette.surface_sunken)
        .border(px(1.0))
        .border_color(palette.hairline)
        .child(detail_row(
            i18n.text("host_key", "host_label"),
            target,
            palette,
        ))
        .child(detail_row(
            i18n.text("host_key", "algorithm_label"),
            prompt.algorithm.clone(),
            palette,
        ));

    if let HostKeyCheckResult::Mismatch {
        stored_fingerprint,
        presented_fingerprint,
    } = &prompt.check_result
    {
        details = details
            .child(detail_row(
                i18n.text("host_key", "stored_fingerprint_label"),
                stored_fingerprint.clone(),
                palette,
            ))
            .child(detail_row(
                i18n.text("host_key", "presented_fingerprint_label"),
                presented_fingerprint.clone(),
                palette,
            ));
    } else {
        details = details.child(detail_row(
            i18n.text("host_key", "presented_fingerprint_label"),
            prompt.fingerprint_sha256.clone(),
            palette,
        ));
    }

    let reject_cb = on_decision.clone();
    let mut actions = h_flex().gap(rems(0.5)).justify_end().child(
        ui_button("host-key-reject")
            .label(i18n.text("host_key", "reject"))
            .on_click(move |_event, window, cx| reject_cb(HostKeyDecision::Reject, window, cx)),
    );

    if is_mismatch {
        let replace_cb = on_decision;
        actions = actions.child(
            ui_button("host-key-replace")
                .danger()
                .label(i18n.text("host_key", "replace_stored"))
                .on_click(move |_event, window, cx| {
                    replace_cb(HostKeyDecision::ReplaceStored, window, cx)
                }),
        );
    } else if !is_revoked {
        let once_cb = on_decision.clone();
        let save_cb = on_decision;
        actions = actions
            .child(
                ui_button("host-key-once")
                    .label(i18n.text("host_key", "trust_once"))
                    .on_click(move |_event, window, cx| {
                        once_cb(HostKeyDecision::TrustOnce, window, cx)
                    }),
            )
            .child(
                ui_button("host-key-save")
                    .primary()
                    .label(i18n.text("host_key", "trust_and_save"))
                    .on_click(move |_event, window, cx| {
                        save_cb(HostKeyDecision::TrustAndSave, window, cx)
                    }),
            );
    }

    let panel = v_flex()
        .w(px(540.0))
        .p(rems(1.25))
        .gap(rems(1.0))
        .rounded(px(RADIUS_LG))
        .bg(palette.surface_elevated)
        .border(px(1.0))
        .border_color(header_color)
        .shadow(palette.modal_shadow())
        .child(
            div()
                .text_lg()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(header_color)
                .child(title.to_string()),
        )
        .child(
            div()
                .text_sm()
                .text_color(palette.ink_primary)
                .child(message.to_string()),
        )
        .child(details)
        .child(actions)
        .relative()
        .with_animation(
            "host-key-panel-reveal",
            modal_reveal_animation(),
            |el, delta| el.opacity(delta),
        );

    let scrim = div()
        .absolute()
        .inset(px(0.0))
        .bg(palette.modal_scrim)
        .with_animation(
            "host-key-scrim-reveal",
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

fn detail_row(label: &str, value: String, palette: UiPalette) -> impl IntoElement {
    h_flex()
        .gap(rems(0.75))
        .items_start()
        .child(
            div()
                .w(px(150.0))
                .flex_none()
                .text_xs()
                .text_color(palette.ink_secondary)
                .child(label.to_string()),
        )
        .child(div().text_xs().text_color(palette.ink_primary).child(value))
}
