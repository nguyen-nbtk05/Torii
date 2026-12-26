//! Host-key verification and MITM mismatch warning dialog.

use domain::model::{HostKeyCheckResult, HostKeyDecision, HostKeyPrompt};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{App, IntoElement, ParentElement, Styled, div, hsla, px, rems, rgb};

use crate::app::i18n::I18n;
use crate::components::ValueCallback;

/// Render a blocking modal overlay asking the user to approve or reject a server host key.
pub fn render_host_key_dialog(
    prompt: &HostKeyPrompt,
    i18n: &I18n,
    on_decision: ValueCallback<HostKeyDecision>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let is_mismatch = matches!(prompt.check_result, HostKeyCheckResult::Mismatch { .. });
    let is_revoked = matches!(prompt.check_result, HostKeyCheckResult::Revoked { .. });

    let (title, message, header_color) = if is_revoked {
        (
            i18n.text("host_key", "revoked_title"),
            i18n.text("host_key", "revoked_message"),
            rgb(0xC23320),
        )
    } else if is_mismatch {
        (
            i18n.text("host_key", "mismatch_title"),
            i18n.text("host_key", "mismatch_message"),
            rgb(0xD42F1A),
        )
    } else {
        (
            i18n.text("host_key", "unknown_title"),
            i18n.text("host_key", "unknown_message"),
            rgb(0xE58A3C),
        )
    };

    let target = format!("{}:{}", prompt.host, prompt.port);
    let mut details = v_flex()
        .gap(rems(0.5))
        .p(rems(0.75))
        .rounded(px(6.0))
        .bg(theme.muted)
        .child(detail_row(i18n.text("host_key", "host_label"), target, cx))
        .child(detail_row(
            i18n.text("host_key", "algorithm_label"),
            prompt.algorithm.clone(),
            cx,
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
                cx,
            ))
            .child(detail_row(
                i18n.text("host_key", "presented_fingerprint_label"),
                presented_fingerprint.clone(),
                cx,
            ));
    } else {
        details = details.child(detail_row(
            i18n.text("host_key", "presented_fingerprint_label"),
            prompt.fingerprint_sha256.clone(),
            cx,
        ));
    }

    let reject_cb = on_decision.clone();
    let mut actions = h_flex().gap(rems(0.5)).justify_end().child(
        Button::new("host-key-reject")
            .label(i18n.text("host_key", "reject"))
            .on_click(move |_event, window, cx| reject_cb(HostKeyDecision::Reject, window, cx)),
    );

    if is_mismatch {
        let replace_cb = on_decision;
        actions = actions.child(
            Button::new("host-key-replace")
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
                Button::new("host-key-once")
                    .label(i18n.text("host_key", "trust_once"))
                    .on_click(move |_event, window, cx| {
                        once_cb(HostKeyDecision::TrustOnce, window, cx)
                    }),
            )
            .child(
                Button::new("host-key-save")
                    .primary()
                    .label(i18n.text("host_key", "trust_and_save"))
                    .on_click(move |_event, window, cx| {
                        save_cb(HostKeyDecision::TrustAndSave, window, cx)
                    }),
            );
    }

    div()
        .absolute()
        .inset(px(0.0))
        .bg(hsla(0.0, 0.0, 0.0, 0.58))
        .flex()
        .items_center()
        .justify_center()
        .child(
            v_flex()
                .w(px(540.0))
                .p(rems(1.25))
                .gap(rems(1.0))
                .rounded(px(10.0))
                .bg(theme.background)
                .border(px(1.0))
                .border_color(header_color)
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
                        .text_color(theme.foreground)
                        .child(message.to_string()),
                )
                .child(details)
                .child(actions),
        )
}

fn detail_row(label: &str, value: String, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .gap(rems(0.75))
        .items_start()
        .child(
            div()
                .w(px(150.0))
                .flex_none()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label.to_string()),
        )
        .child(div().text_xs().text_color(theme.foreground).child(value))
}
