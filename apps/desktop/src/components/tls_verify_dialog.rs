//! RDP TLS certificate trust-on-first-use (TOFU) verification dialog.

use domain::model::TlsTrustDecision;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{App, IntoElement, ParentElement, Styled, div, hsla, px, rems, rgb};

use crate::app::i18n::I18n;
use crate::app::state::PendingTlsVerifyDialog;
use crate::components::ValueCallback;

/// Render a blocking modal asking whether to trust an RDP host's presented TLS fingerprint.
pub fn render_tls_verify_dialog(
    dialog: &PendingTlsVerifyDialog,
    i18n: &I18n,
    on_decision: ValueCallback<TlsTrustDecision>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let header_color = rgb(0xE58A3C);
    let endpoint = format!("{}:{}", dialog.prompt.host, dialog.prompt.port);

    let details = v_flex()
        .gap(rems(0.5))
        .p(rems(0.75))
        .rounded(px(6.0))
        .bg(theme.muted)
        .child(detail_row(
            i18n.text("remote_desktop", "tls_host_label"),
            endpoint,
            cx,
        ))
        .child(detail_row(
            i18n.text("remote_desktop", "tls_presented_fingerprint"),
            dialog.prompt.fingerprint_sha256.clone(),
            cx,
        ));

    let reject_cb = on_decision.clone();
    let once_cb = on_decision.clone();
    let save_cb = on_decision;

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
                        .child(i18n.text("remote_desktop", "tls_unknown_title").to_string()),
                )
                .child(
                    div().text_sm().text_color(theme.foreground).child(
                        i18n.text("remote_desktop", "tls_unknown_message")
                            .to_string(),
                    ),
                )
                .child(details)
                .child(
                    h_flex()
                        .gap(rems(0.5))
                        .justify_end()
                        .child(
                            Button::new("rdp-tls-reject")
                                .label(i18n.text("remote_desktop", "tls_reject"))
                                .on_click(move |_event, window, cx| {
                                    reject_cb(TlsTrustDecision::Reject, window, cx)
                                }),
                        )
                        .child(
                            Button::new("rdp-tls-once")
                                .label(i18n.text("remote_desktop", "tls_trust_once"))
                                .on_click(move |_event, window, cx| {
                                    once_cb(TlsTrustDecision::TrustOnce, window, cx)
                                }),
                        )
                        .child(
                            Button::new("rdp-tls-save")
                                .primary()
                                .label(i18n.text("remote_desktop", "tls_trust_save"))
                                .on_click(move |_event, window, cx| {
                                    save_cb(TlsTrustDecision::TrustAndSave, window, cx)
                                }),
                        ),
                ),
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
