//! RDP TLS certificate trust-on-first-use (TOFU) verification dialog.

use domain::model::TlsTrustDecision;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{AnimationExt, App, IntoElement, ParentElement, Styled, div, px, rems};

use crate::app::i18n::I18n;
use crate::app::state::PendingTlsVerifyDialog;
use crate::components::ValueCallback;
use crate::components::ui::ui_button;
use crate::theme::motion::modal_reveal_animation;
use crate::theme::{RADIUS_LG, RADIUS_MD, UiPalette};

/// Render a blocking modal asking whether to trust an RDP host's presented TLS fingerprint.
pub fn render_tls_verify_dialog(
    dialog: &PendingTlsVerifyDialog,
    i18n: &I18n,
    on_decision: ValueCallback<TlsTrustDecision>,
    cx: &App,
) -> impl IntoElement {
    let palette = UiPalette::of(cx);
    let header_color = palette.warning;
    let endpoint = format!("{}:{}", dialog.prompt.host, dialog.prompt.port);

    let details = v_flex()
        .gap(rems(0.5))
        .p(rems(0.75))
        .rounded(px(RADIUS_MD))
        .bg(palette.surface_sunken)
        .border(px(1.0))
        .border_color(palette.hairline)
        .child(detail_row(
            i18n.text("remote_desktop", "tls_host_label"),
            endpoint,
            palette,
        ))
        .child(detail_row(
            i18n.text("remote_desktop", "tls_presented_fingerprint"),
            dialog.prompt.fingerprint_sha256.clone(),
            palette,
        ));

    let reject_cb = on_decision.clone();
    let once_cb = on_decision.clone();
    let save_cb = on_decision;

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
                .child(i18n.text("remote_desktop", "tls_unknown_title").to_string()),
        )
        .child(
            div().text_sm().text_color(palette.ink_primary).child(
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
                    ui_button("rdp-tls-reject")
                        .label(i18n.text("remote_desktop", "tls_reject"))
                        .on_click(move |_event, window, cx| {
                            reject_cb(TlsTrustDecision::Reject, window, cx)
                        }),
                )
                .child(
                    ui_button("rdp-tls-once")
                        .label(i18n.text("remote_desktop", "tls_trust_once"))
                        .on_click(move |_event, window, cx| {
                            once_cb(TlsTrustDecision::TrustOnce, window, cx)
                        }),
                )
                .child(
                    ui_button("rdp-tls-save")
                        .primary()
                        .label(i18n.text("remote_desktop", "tls_trust_save"))
                        .on_click(move |_event, window, cx| {
                            save_cb(TlsTrustDecision::TrustAndSave, window, cx)
                        }),
                ),
        )
        .relative()
        .with_animation(
            "rdp-tls-panel-reveal",
            modal_reveal_animation(),
            |el, delta| el.opacity(delta),
        );

    let scrim = div()
        .absolute()
        .inset(px(0.0))
        .bg(palette.modal_scrim)
        .with_animation(
            "rdp-tls-scrim-reveal",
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
