//! Presentation-only three-level Privacy Redaction helpers (`DESIGN.md`).
//!
//! Redaction masks sensitive hostnames, IP addresses, and server/profile names in place
//! using width-stable neutral pills without mutating underlying domain models or connection
//! targets.

use gpui_kit::component::h_flex;
use gpui_kit::{
    AnyElement, App, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, relative,
};

use crate::app::i18n::I18n;
use crate::components::ActionCallback;
use crate::theme::{
    CONTROL_HEIGHT_PX, FONT_HELP_PX, RADIUS_PILL, RADIUS_XS, SPACE_SM, SPACE_XS, UiPalette,
};

/// Three-level presentation-layer redaction mode for screen sharing and demos.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PrivacyRedactionLevel {
    #[default]
    Off,
    HideAddresses,
    HideNamesAndAddresses,
}

impl PrivacyRedactionLevel {
    /// Cycle to the next redaction level.
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::HideAddresses,
            Self::HideAddresses => Self::HideNamesAndAddresses,
            Self::HideNamesAndAddresses => Self::Off,
        }
    }

    /// Return whether addresses (`host`, IP, `user@host:port`) should be masked.
    pub fn hides_addresses(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// Return whether display names should also be masked.
    pub fn hides_names(self) -> bool {
        matches!(self, Self::HideNamesAndAddresses)
    }

    /// Return whether any redaction level is active.
    pub fn is_active(self) -> bool {
        self != Self::Off
    }

    /// Return the `[privacy]` locale key describing this redaction level.
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Off => "level_off",
            Self::HideAddresses => "level_addresses",
            Self::HideNamesAndAddresses => "level_names_and_addresses",
        }
    }
}

/// Pure presentation check returning `Some(text)` when visible or `None` when masked.
#[cfg(test)]
pub fn visible_address(level: PrivacyRedactionLevel, address: &str) -> Option<&str> {
    if level.hides_addresses() {
        None
    } else {
        Some(address)
    }
}

/// Pure presentation check returning `Some(name)` when visible or `None` when masked.
#[cfg(test)]
pub fn visible_name(level: PrivacyRedactionLevel, name: &str) -> Option<&str> {
    if level.hides_names() {
        None
    } else {
        Some(name)
    }
}

/// Return `true` when `text` appears to contain a network endpoint (`user@host`, `host:port`,
/// IPv4/IPv6 address, or dotted hostname) that must be masked under `HideAddresses`.
pub fn title_contains_endpoint(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains('@') || trimmed.contains(':') {
        return true;
    }
    trimmed.split_whitespace().any(|tok| {
        let clean = tok.trim_matches(|ch: char| matches!(ch, '(' | ')' | '[' | ']' | ',' | ';'));
        clean.contains('.')
            && clean.chars().any(|ch| ch.is_ascii_alphanumeric())
            && !clean.starts_with('.')
            && !clean.ends_with('.')
    })
}

/// Unified masking rule for remote session titles across Sidebar, Workspace tabs, Command
/// Palette, Open Terminals menus, Closed Tab Undo notices, and Paste Confirmation dialogs.
///
/// Local shell titles are never masked. Under `HideNamesAndAddresses`, every remote session title
/// is masked; under `HideAddresses`, remote titles carrying an endpoint (`user@host`, `host:port`,
/// IP, or dotted domain) are masked as well.
pub fn should_mask_remote_title(level: PrivacyRedactionLevel, is_local: bool, title: &str) -> bool {
    if is_local {
        return false;
    }
    level.hides_names() || (level.hides_addresses() && title_contains_endpoint(title))
}

/// Deterministic pill width preserving row stability when redacting sensitive text.
pub fn redacted_pill_width_px(text: &str) -> f32 {
    let chars = text.chars().count().clamp(6, 22) as f32;
    chars * 6.0
}

/// Render either real text or a neutral `11px`-tall `r=4px` privacy redaction pill without reflow.
pub fn render_redactable_text(
    text: &str,
    hidden: bool,
    font_size_px: f32,
    text_color: Hsla,
    bold: bool,
    palette: UiPalette,
) -> AnyElement {
    if !hidden {
        let mut el = div()
            .min_w(px(0.0))
            .text_size(px(font_size_px))
            .line_height(relative(1.35))
            .text_color(text_color)
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis();
        if bold {
            el = el.font_weight(gpui_kit::FontWeight::SEMIBOLD);
        }
        return el.child(text.to_string()).into_any_element();
    }

    div()
        .h(px(11.0))
        .w(px(redacted_pill_width_px(text)))
        .flex_none()
        .rounded(px(RADIUS_XS))
        .bg(palette.surface_sunken)
        .border(px(1.0))
        .border_color(palette.hairline)
        .into_any_element()
}

/// Render a dismissible pill-shaped status banner when Privacy Redaction is active.
pub fn render_redaction_banner(
    level: PrivacyRedactionLevel,
    i18n: &I18n,
    on_cycle: ActionCallback,
    on_disable: ActionCallback,
    cx: &App,
) -> Option<AnyElement> {
    if !level.is_active() {
        return None;
    }
    let palette = UiPalette::of(cx);
    let level_label = i18n.text("privacy", level.label_key());
    let summary = i18n.format("privacy", "banner_active", &[("level", level_label)]);

    Some(
        h_flex()
            .h(px(CONTROL_HEIGHT_PX + 2.0))
            .pl(px(12.0))
            .pr(px(4.0))
            .gap(px(SPACE_SM))
            .items_center()
            .justify_between()
            .rounded(px(RADIUS_PILL))
            .bg(palette.pill)
            .border(px(1.0))
            .border_color(palette.hairline)
            .shadow(palette.pill_shadow())
            .child(
                h_flex()
                    .gap(px(6.0))
                    .items_center()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .w(px(7.0))
                            .h(px(7.0))
                            .flex_none()
                            .rounded(px(RADIUS_PILL))
                            .bg(palette.warning),
                    )
                    .child(
                        div()
                            .min_w(px(0.0))
                            .text_size(px(FONT_HELP_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_primary)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(summary),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(SPACE_XS))
                    .items_center()
                    .flex_none()
                    .child(
                        h_flex()
                            .id("privacy-banner-cycle")
                            .h(px(22.0))
                            .px(px(10.0))
                            .items_center()
                            .rounded(px(RADIUS_PILL))
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.row_hover))
                            .on_click(move |_ev, window, cx| on_cycle(window, cx))
                            .child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(palette.ink_primary)
                                    .child(i18n.text("privacy", "cycle_short").to_string()),
                            ),
                    )
                    .child(
                        h_flex()
                            .id("privacy-banner-off")
                            .h(px(22.0))
                            .px(px(10.0))
                            .items_center()
                            .rounded(px(RADIUS_PILL))
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.row_hover))
                            .on_click(move |_ev, window, cx| on_disable(window, cx))
                            .child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(palette.ink_secondary)
                                    .child(i18n.text("privacy", "disable_short").to_string()),
                            ),
                    ),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use domain::model::{
        KeepalivePolicy, RemoteDesktopOptions, RemoteDesktopProfile, RemoteDesktopProtocol,
        RemoteDesktopTransport, ServerId, ServerProfile, TransportKind,
    };

    use super::*;

    #[test]
    fn redaction_levels_cycle_and_mask_presentation_only() {
        let mut level = PrivacyRedactionLevel::default();
        assert_eq!(level, PrivacyRedactionLevel::Off);
        assert!(!level.is_active());
        assert_eq!(visible_address(level, "10.0.0.1"), Some("10.0.0.1"));
        assert_eq!(visible_name(level, "Prod DB"), Some("Prod DB"));

        level = level.next();
        assert_eq!(level, PrivacyRedactionLevel::HideAddresses);
        assert!(level.is_active());
        assert_eq!(visible_address(level, "10.0.0.1"), None);
        assert_eq!(visible_name(level, "Prod DB"), Some("Prod DB"));

        level = level.next();
        assert_eq!(level, PrivacyRedactionLevel::HideNamesAndAddresses);
        assert!(level.is_active());
        assert_eq!(visible_address(level, "10.0.0.1"), None);
        assert_eq!(visible_name(level, "Prod DB"), None);

        assert_eq!(level.next(), PrivacyRedactionLevel::Off);
    }

    #[test]
    fn redaction_never_mutates_domain_profiles_and_bounds_pill_width() {
        let server = ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "Production API".into(),
            host: "203.0.113.42".into(),
            port: 2222,
            username: Some("ops".into()),
            identity_id: None,
            auth_method: None,
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let rd = RemoteDesktopProfile {
            id: domain::model::RemoteDesktopId::generate(),
            name: "Win Jumpbox".into(),
            protocol: RemoteDesktopProtocol::Rdp,
            server_id: Some(server.id),
            host: "10.1.2.3".into(),
            port: 3389,
            username: Some("admin".into()),
            domain: None,
            secret_ref: None,
            transport: RemoteDesktopTransport::DirectTcp,
            tls_fingerprint_sha256: None,
            options: RemoteDesktopOptions::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };

        let level = PrivacyRedactionLevel::HideNamesAndAddresses;
        assert!(visible_name(level, &server.name).is_none());
        assert!(visible_address(level, &server.host).is_none());
        assert!(visible_name(level, &rd.name).is_none());
        assert!(visible_address(level, &rd.host).is_none());
        // Domain entities remain intact.
        assert_eq!(server.host, "203.0.113.42");
        assert_eq!(rd.name, "Win Jumpbox");

        assert_eq!(redacted_pill_width_px("a"), 36.0);
        assert_eq!(
            redacted_pill_width_px("very-long-hostname.production.internal.example.com"),
            132.0
        );
    }

    #[test]
    fn remote_title_redaction_masks_endpoints_in_hide_addresses_mode() {
        assert!(!should_mask_remote_title(
            PrivacyRedactionLevel::Off,
            false,
            "ops@10.0.0.5"
        ));
        assert!(should_mask_remote_title(
            PrivacyRedactionLevel::HideAddresses,
            false,
            "ops@10.0.0.5"
        ));
        assert!(should_mask_remote_title(
            PrivacyRedactionLevel::HideAddresses,
            false,
            "prod.example.com"
        ));
        assert!(should_mask_remote_title(
            PrivacyRedactionLevel::HideAddresses,
            false,
            "bastion:2222"
        ));
        assert!(!should_mask_remote_title(
            PrivacyRedactionLevel::HideAddresses,
            false,
            "Prod API"
        ));
        assert!(should_mask_remote_title(
            PrivacyRedactionLevel::HideNamesAndAddresses,
            false,
            "Prod API"
        ));
        // Local shell titles stay visible even under full redaction.
        assert!(!should_mask_remote_title(
            PrivacyRedactionLevel::HideNamesAndAddresses,
            true,
            "PowerShell"
        ));
    }
}
