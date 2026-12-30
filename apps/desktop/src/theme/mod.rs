//! Desktop UI design tokens, semantic color palettes, box shadows, WCAG contrast helpers,
//! and `gpui-kit` Light/Dark theme synchronization aligned with `DESIGN.md`.

#![allow(dead_code)]

pub mod motion;

use std::borrow::Cow;

use domain::model::UiThemeMode;
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, BoxShadow, Hsla, Rgba, Window, WindowAppearance, hsla, point, px, rgb};

/// Bundled built-in monospace typeface family registered into GPUI's text system at startup.
pub const MONO_FONT_FAMILY: &str = "JetBrains Mono";

const BUNDLED_MONO_FONTS: [&[u8]; 6] = [
    include_bytes!("../../../../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../../../../assets/fonts/JetBrainsMono-Medium.ttf"),
    include_bytes!("../../../../assets/fonts/JetBrainsMono-SemiBold.ttf"),
    include_bytes!("../../../../assets/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../../../../assets/fonts/JetBrainsMono-Italic.ttf"),
    include_bytes!("../../../../assets/fonts/JetBrainsMono-BoldItalic.ttf"),
];

/// Register Torii's bundled JetBrains Mono font weights (Regular, Medium, SemiBold, Bold,
/// Italic, BoldItalic) into GPUI's platform text system so Windows and Linux render crisp
/// built-in monospace text identically without requiring manual OS font installation.
pub fn register_bundled_fonts(cx: &App) {
    let fonts: Vec<Cow<'static, [u8]>> =
        BUNDLED_MONO_FONTS.into_iter().map(Cow::Borrowed).collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        tracing::warn!(
            error = %err,
            family = MONO_FONT_FAMILY,
            "failed to register bundled JetBrains Mono fonts; falling back to system fonts"
        );
    }
}

/// Minimum and default desktop window dimensions preventing toolbar clipping while fitting
/// comfortably on 1080p high-DPI (125%/150%) screens when unmaximized.
pub const WINDOW_MIN_WIDTH_PX: f32 = 940.0;
pub const WINDOW_MIN_HEIGHT_PX: f32 = 600.0;
pub const WINDOW_DEFAULT_WIDTH_PX: f32 = 1040.0;
pub const WINDOW_DEFAULT_HEIGHT_PX: f32 = 660.0;

/// Sidebar width bounds (`196px` default, resizable `176..320px`, collapsible to `56px`).
pub const SIDEBAR_MIN_PX: f32 = 176.0;
pub const SIDEBAR_DEFAULT_PX: f32 = 196.0;
pub const SIDEBAR_MAX_PX: f32 = 320.0;
pub const SIDEBAR_COLLAPSED_PX: f32 = 56.0;
pub const SIDEBAR_ROW_HEIGHT_PX: f32 = 34.0;

/// Uniform control, toolbar, table, and card dimensions (`DESIGN.md`).
pub const TOP_BAR_HEIGHT_PX: f32 = 52.0;
pub const PAGE_PADDING_X_PX: f32 = 20.0;
pub const CONTROL_HEIGHT_PX: f32 = 28.0;
pub const FLOATING_PILL_HEIGHT_PX: f32 = 32.0;
pub const TOOLBAR_CAPSULE_HEIGHT_PX: f32 = 30.0;
pub const TABLE_ROW_HEIGHT_PX: f32 = 48.0;
pub const SERVER_CARD_MIN_WIDTH_PX: f32 = 260.0;
pub const SERVER_CARD_HEIGHT_PX: f32 = 144.0;
pub const SERVER_CARD_GAP_PX: f32 = 16.0;
pub const MONITOR_WIDE_BREAKPOINT_PX: f32 = 760.0;
pub const SETTINGS_SIDEBAR_WIDTH_PX: f32 = 188.0;

/// Strict `4px` spatial rhythm constants.
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 20.0;
pub const SPACE_XXL: f32 = 28.0;

/// Progressive corner radii (`DESIGN.md`).
pub const RADIUS_MICRO: f32 = 2.0;
pub const RADIUS_XS: f32 = 4.0;
pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_MD: f32 = 9.0;
pub const RADIUS_LG: f32 = 12.0;
pub const RADIUS_PANEL: f32 = 14.0;
pub const RADIUS_CARD: f32 = 16.0;
pub const RADIUS_PILL: f32 = 9999.0;

/// Typography pixel scale (`DESIGN.md`).
pub const FONT_DISPLAY_PX: f32 = 26.0;
pub const FONT_METRIC_XL_PX: f32 = 26.0;
pub const FONT_METRIC_MD_PX: f32 = 15.0;
pub const FONT_NAV_PX: f32 = 13.5;
pub const FONT_TITLE_PX: f32 = 13.0;
pub const FONT_BODY_PX: f32 = 13.0;
pub const FONT_CODE_PX: f32 = 12.0;
pub const FONT_HELP_PX: f32 = 11.0;
pub const FONT_LABEL_PX: f32 = 10.5;
pub const FONT_AXIS_PX: f32 = 10.0;

/// Monitor resource utilization threshold boundaries (`DESIGN.md`).
pub const THRESHOLD_WARNING_PCT: f64 = 75.0;
pub const THRESHOLD_DANGER_PCT: f64 = 90.0;

/// Brand-agnostic semantic color palette isolating raw hex values from UI views.
///
/// Layout stabilization uses the cool-mist paper + Indigo/Sky baseline measured in `DESIGN.md`.
/// Swapping to a custom brand palette requires updating only [`UiPalette::light`] and
/// [`UiPalette::dark`].
#[derive(Debug, Clone, Copy)]
pub struct UiPalette {
    pub is_dark: bool,
    pub window: Hsla,
    pub sidebar: Hsla,
    pub surface: Hsla,
    pub surface_elevated: Hsla,
    pub surface_sunken: Hsla,
    pub pill: Hsla,
    pub control_fill: Hsla,
    pub sub_selected: Hsla,
    pub hairline: Hsla,
    pub control_border: Hsla,
    pub dashed_border: Hsla,
    pub ink_primary: Hsla,
    pub ink_secondary: Hsla,
    pub ink_tertiary: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub on_accent: Hsla,
    pub accent_muted: Hsla,
    pub accent_fill: Hsla,
    pub series_secondary: Hsla,
    pub series_secondary_fill: Hsla,
    pub success: Hsla,
    pub success_halo: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    pub row_selected: Hsla,
    pub row_hover: Hsla,
    pub terminal_bg: Hsla,
    pub terminal_chrome: Hsla,
    pub terminal_fg: Hsla,
    pub modal_scrim: Hsla,
    pub search_highlight: Hsla,
    pub empty_backdrop: Hsla,
    pub ambient_dot: Hsla,
    pub ambient_rose: Hsla,
}

fn hex(code: u32) -> Hsla {
    rgb(code).into()
}

fn hex_alpha(code: u32, alpha: f32) -> Hsla {
    Hsla::from(rgb(code)).opacity(alpha)
}

impl UiPalette {
    /// Light mode cool-mist paper + Indigo `#4A49C1` / Telemetry Sky palette.
    pub fn light() -> Self {
        Self {
            is_dark: false,
            window: hex(0xE3E4E6),
            sidebar: hex(0xE2E6E9),
            surface: hex(0xF3F3F5),
            surface_elevated: hex(0xFFFFFF),
            surface_sunken: hex(0xE4E5E9),
            pill: hex(0xEFF0F2),
            control_fill: hex(0xE4E5E9),
            sub_selected: hex(0xD2D3D5),
            hairline: hex_alpha(0x14161E, 0.08),
            control_border: hex_alpha(0x14161E, 0.20),
            dashed_border: hex_alpha(0x14161E, 0.22),
            ink_primary: hex(0x18191D),
            ink_secondary: hex(0x5A5D66),
            ink_tertiary: hex(0x8A8D96),
            accent: hex(0x4A49C1),
            accent_hover: hex(0x3A38B3),
            on_accent: hex(0xFFFFFF),
            accent_muted: hex(0xCFCFE8),
            accent_fill: hex_alpha(0x4A49C1, 0.13),
            series_secondary: hex(0x3B94D6),
            series_secondary_fill: hex_alpha(0x3B94D6, 0.18),
            success: hex(0x24A148),
            success_halo: hex_alpha(0x24A148, 0.15),
            warning: hex(0xA86400),
            danger: hex(0xD93025),
            row_selected: hex_alpha(0x4A49C1, 0.13),
            row_hover: hex_alpha(0x14161E, 0.05),
            terminal_bg: hex(0x292C33),
            terminal_chrome: hex(0x16171B),
            terminal_fg: hex(0xE6E7EA),
            modal_scrim: hsla(0.0, 0.0, 0.0, 0.34),
            search_highlight: hex_alpha(0xFFB340, 0.45),
            empty_backdrop: hex(0xECEEF5),
            ambient_dot: hex(0x4A49C1),
            ambient_rose: hex(0xED8CC7),
        }
    }

    /// Dark mode cool-mist slate + Indigo `#7C7BFF` / Telemetry Sky palette.
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            window: hex(0x16171B),
            sidebar: hex(0x191B20),
            surface: hex(0x22242B),
            surface_elevated: hex(0x2A2D36),
            surface_sunken: hex(0x121318),
            pill: hex(0x272932),
            control_fill: hex(0x2D303A),
            sub_selected: hex_alpha(0xFFFFFF, 0.11),
            hairline: hex_alpha(0xFFFFFF, 0.09),
            control_border: hex_alpha(0xFFFFFF, 0.22),
            dashed_border: hex_alpha(0xFFFFFF, 0.22),
            ink_primary: hex(0xF4F5F8),
            ink_secondary: hex(0xA6AAB5),
            ink_tertiary: hex(0x747884),
            accent: hex(0x7C7BFF),
            accent_hover: hex(0x6C6AF5),
            on_accent: hex(0x121318),
            accent_muted: hex_alpha(0x7C7BFF, 0.28),
            accent_fill: hex_alpha(0x7C7BFF, 0.18),
            series_secondary: hex(0x6CBCF2),
            series_secondary_fill: hex_alpha(0x6CBCF2, 0.16),
            success: hex(0x34D158),
            success_halo: hex_alpha(0x34D158, 0.20),
            warning: hex(0xFFB340),
            danger: hex(0xFF6961),
            row_selected: hex_alpha(0x7C7BFF, 0.20),
            row_hover: hex_alpha(0xFFFFFF, 0.06),
            terminal_bg: hex(0x16171B),
            terminal_chrome: hex(0x111216),
            terminal_fg: hex(0xE6E7EA),
            modal_scrim: hsla(0.0, 0.0, 0.0, 0.56),
            search_highlight: hex_alpha(0xFFB340, 0.45),
            empty_backdrop: hex(0x16171E),
            ambient_dot: hex(0x8B8AFF),
            ambient_rose: hex(0xC973AD),
        }
    }

    /// Resolve palette for an explicit dark-mode flag.
    pub fn resolve(is_dark: bool) -> Self {
        if is_dark { Self::dark() } else { Self::light() }
    }

    /// Resolve palette from a `gpui-kit` [`Theme`].
    pub fn for_theme(theme: &Theme) -> Self {
        Self::resolve(theme.is_dark())
    }

    /// Resolve palette directly from the current GPUI [`App`] context.
    pub fn of(cx: &App) -> Self {
        Self::for_theme(cx.theme())
    }

    /// Soft ambient + contact drop shadow for elevated paper cards (`ServerCard`, tables, Settings cards).
    pub fn card_shadow(self) -> Vec<BoxShadow> {
        let (ambient_a, contact_a) = if self.is_dark {
            (0.28, 0.18)
        } else {
            (0.065, 0.035)
        };
        vec![
            BoxShadow {
                color: hsla(0.62, 0.18, 0.08, ambient_a),
                offset: point(px(0.0), px(5.0)),
                blur_radius: px(16.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: hsla(0.62, 0.18, 0.08, contact_a),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(3.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Subtle luminous Indigo shadow bloom when hovering interactive `ServerCard` tiles.
    pub fn card_hover_shadow(self) -> Vec<BoxShadow> {
        let (glow_a, contact_a) = if self.is_dark {
            (0.24, 0.22)
        } else {
            (0.12, 0.06)
        };
        vec![
            BoxShadow {
                color: self.accent.opacity(glow_a),
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(16.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: hsla(0.62, 0.18, 0.08, contact_a),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(4.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Light lift shadow for top floating toolbar capsules (`Privacy`, `Open Terminals`, `+ New Server`).
    pub fn pill_shadow(self) -> Vec<BoxShadow> {
        let alpha = if self.is_dark { 0.24 } else { 0.065 };
        vec![BoxShadow {
            color: hsla(0.62, 0.18, 0.08, alpha),
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(8.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// Elevated diffuse shadow for the centered Quick Connect hero pill and logo card.
    pub fn hero_shadow(self) -> Vec<BoxShadow> {
        let (ambient_a, contact_a) = if self.is_dark {
            (0.36, 0.22)
        } else {
            (0.10, 0.05)
        };
        vec![
            BoxShadow {
                color: hsla(0.62, 0.18, 0.08, ambient_a),
                offset: point(px(0.0), px(10.0)),
                blur_radius: px(26.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: hsla(0.62, 0.18, 0.08, contact_a),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Deep separation shadow for floating modals, Command Palette, and Batch Execution dialog.
    pub fn modal_shadow(self) -> Vec<BoxShadow> {
        let alpha = if self.is_dark { 0.52 } else { 0.22 };
        vec![BoxShadow {
            color: hsla(0.0, 0.0, 0.0, alpha),
            offset: point(px(0.0), px(16.0)),
            blur_radius: px(40.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// Subtle tactile shadow for elevated keyboard keycaps (`⌘C`, `Ctrl+K`).
    pub fn keycap_shadow(self) -> Vec<BoxShadow> {
        let alpha = if self.is_dark { 0.30 } else { 0.10 };
        vec![BoxShadow {
            color: hsla(0.62, 0.18, 0.08, alpha),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(2.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// Select semantic utilization color (`>= 90%` danger, `>= 75%` warning, otherwise accent).
    pub fn threshold_color(self, percent: f64) -> Hsla {
        if percent >= THRESHOLD_DANGER_PCT {
            self.danger
        } else if percent >= THRESHOLD_WARNING_PCT {
            self.warning
        } else {
            self.accent
        }
    }

    /// Select high-contrast foreground ink for an opaque solid fill color, targeting WCAG AA (`>= 4.5:1`).
    pub fn ink_on_fill(self, fill: Hsla) -> Hsla {
        let light_ink = hex(0xFFFFFF);
        let dark_ink = hex(0x121318);
        let pure_black = hex(0x000000);

        let c_light = contrast_ratio(light_ink, fill);
        let c_dark = contrast_ratio(dark_ink, fill);
        if c_light >= c_dark && c_light >= 4.5 {
            light_ink
        } else if c_dark >= 4.5 {
            dark_ink
        } else {
            let c_black = contrast_ratio(pure_black, fill);
            if c_black >= c_light {
                pure_black
            } else {
                light_ink
            }
        }
    }
}

/// Convert an ANSI/terminal 8-bit RGB triple into GPUI [`Hsla`].
pub fn rgb_u8_to_hsla(r: u8, g: u8, b: u8) -> Hsla {
    rgb(((r as u32) << 16) | ((g as u32) << 8) | (b as u32)).into()
}

/// Compute WCAG 2.1 relative luminance for an sRGB color.
pub fn relative_luminance(color: Hsla) -> f64 {
    let rgba = Rgba::from(color);
    let lin = |c: f32| -> f64 {
        let v = (c as f64).clamp(0.0, 1.0);
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgba.r) + 0.7152 * lin(rgba.g) + 0.0722 * lin(rgba.b)
}

/// Compute WCAG 2.1 contrast ratio between two opaque colors (in `1.0..=21.0`).
pub fn contrast_ratio(a: Hsla, b: Hsla) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Resolve a persisted [`UiThemeMode`] against the active OS window appearance.
pub fn resolve_theme_mode(mode: UiThemeMode, window_appearance: WindowAppearance) -> ThemeMode {
    match mode {
        UiThemeMode::Light => ThemeMode::Light,
        UiThemeMode::Dark => ThemeMode::Dark,
        UiThemeMode::System => match window_appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
        },
    }
}

/// Apply the configured UI theme mode and synchronize `gpui-kit`'s global `ThemeColor` and
/// derived `ThemeTokens` via [`Theme::update`] so native buttons, switches, inputs, carets, and
/// scrollbars match Torii seamlessly without stale black button tokens.
pub fn apply_ui_theme(mode: UiThemeMode, window: &mut Window, cx: &mut App) {
    let resolved = resolve_theme_mode(mode, window.appearance());
    Theme::change(resolved, Some(window), cx);
    let palette = UiPalette::resolve(resolved.is_dark());
    let danger_fg = palette.ink_on_fill(palette.danger);
    let success_fg = palette.ink_on_fill(palette.success);
    let warning_fg = palette.ink_on_fill(palette.warning);
    Theme::update(cx, |theme| {
        theme.mono_font_family = MONO_FONT_FAMILY.into();
        // `gpui-component` paints light-mode `Input` fills using `colors.background`, so keeping
        // it at `surface_elevated` gives inputs inside modals crisp white surfaces while views
        // explicitly paint `.bg(palette.window)` on their root canvas.
        theme.colors.background = palette.surface_elevated;
        theme.colors.foreground = palette.ink_primary;
        theme.colors.muted = palette.control_fill;
        theme.colors.muted_foreground = palette.ink_secondary;
        theme.colors.border = palette.hairline;
        theme.colors.input = palette.control_border;
        theme.colors.ring = palette.accent;
        theme.colors.caret = palette.accent;
        theme.colors.accent = palette.row_hover;
        theme.colors.accent_foreground = palette.ink_primary;
        theme.colors.primary = palette.accent;
        theme.colors.primary_hover = palette.accent_hover;
        theme.colors.primary_active = palette.accent_hover;
        theme.colors.primary_foreground = palette.on_accent;
        theme.colors.button_primary = palette.accent;
        theme.colors.button_primary_hover = palette.accent_hover;
        theme.colors.button_primary_active = palette.accent_hover;
        theme.colors.button_primary_foreground = palette.on_accent;
        theme.colors.secondary = palette.control_fill;
        theme.colors.secondary_hover = palette.sub_selected;
        theme.colors.secondary_active = palette.sub_selected;
        theme.colors.secondary_foreground = palette.ink_primary;
        theme.colors.button_secondary = palette.control_fill;
        theme.colors.button_secondary_hover = palette.sub_selected;
        theme.colors.button_secondary_active = palette.sub_selected;
        theme.colors.button_secondary_foreground = palette.ink_primary;
        theme.colors.sidebar = palette.sidebar;
        theme.colors.sidebar_border = palette.hairline;
        theme.colors.sidebar_foreground = palette.ink_primary;
        theme.colors.sidebar_primary = palette.accent;
        theme.colors.sidebar_primary_foreground = palette.on_accent;
        theme.colors.popover = palette.surface_elevated;
        theme.colors.popover_foreground = palette.ink_primary;
        theme.colors.danger = palette.danger;
        theme.colors.danger_hover = palette.danger.opacity(0.88);
        theme.colors.danger_active = palette.danger;
        theme.colors.danger_foreground = danger_fg;
        theme.colors.button_danger = palette.danger;
        theme.colors.button_danger_hover = palette.danger.opacity(0.88);
        theme.colors.button_danger_active = palette.danger;
        theme.colors.button_danger_foreground = danger_fg;
        theme.colors.success = palette.success;
        theme.colors.success_foreground = success_fg;
        theme.colors.warning = palette.warning;
        theme.colors.warning_foreground = warning_fg;
        theme.colors.selection = palette.accent_fill;
        theme.colors.scrollbar_thumb = palette.ink_tertiary.opacity(0.42);
        theme.colors.scrollbar_thumb_hover = palette.ink_secondary.opacity(0.65);
    });
}

/// Semantic accent color adapting cleanly to Light and Dark surfaces.
pub fn accent_color(is_dark: bool) -> Hsla {
    UiPalette::resolve(is_dark).accent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_system_light_and_dark_theme_modes() {
        assert_eq!(
            resolve_theme_mode(UiThemeMode::Light, WindowAppearance::Dark),
            ThemeMode::Light
        );
        assert_eq!(
            resolve_theme_mode(UiThemeMode::Dark, WindowAppearance::Light),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve_theme_mode(UiThemeMode::System, WindowAppearance::Dark),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve_theme_mode(UiThemeMode::System, WindowAppearance::Light),
            ThemeMode::Light
        );
    }

    #[test]
    fn threshold_color_respects_75_and_90_percent_boundaries() {
        for palette in [UiPalette::light(), UiPalette::dark()] {
            assert_eq!(palette.threshold_color(0.0), palette.accent);
            assert_eq!(palette.threshold_color(74.9), palette.accent);
            assert_eq!(palette.threshold_color(75.0), palette.warning);
            assert_eq!(palette.threshold_color(89.9), palette.warning);
            assert_eq!(palette.threshold_color(90.0), palette.danger);
            assert_eq!(palette.threshold_color(100.0), palette.danger);
        }
    }

    #[test]
    fn palette_fills_and_ink_on_fill_meet_wcag_aa_contrast() {
        for palette in [UiPalette::light(), UiPalette::dark()] {
            assert!(
                contrast_ratio(palette.on_accent, palette.accent) >= 4.5,
                "on_accent must achieve >= 4.5:1 contrast on accent (dark={})",
                palette.is_dark
            );
            for (name, fill) in [
                ("accent", palette.accent),
                ("series_secondary", palette.series_secondary),
                ("success", palette.success),
                ("warning", palette.warning),
                ("danger", palette.danger),
            ] {
                let ink = palette.ink_on_fill(fill);
                let ratio = contrast_ratio(ink, fill);
                assert!(
                    ratio >= 4.5,
                    "ink_on_fill({name}) achieved {ratio:.2}:1 (< 4.5) in dark={}",
                    palette.is_dark
                );
            }

            let mid_gray = hex(0x777777);
            let mid_ink = palette.ink_on_fill(mid_gray);
            assert!(
                contrast_ratio(mid_ink, mid_gray) >= 4.5,
                "intermediate gray fill must achieve >= 4.5:1 contrast"
            );

            assert!(relative_luminance(palette.terminal_bg) < 0.04);
            assert!(contrast_ratio(palette.terminal_fg, palette.terminal_bg) >= 10.0);
        }
    }

    #[test]
    fn bundled_jetbrains_mono_fonts_and_ofl_license_are_valid() {
        assert_eq!(BUNDLED_MONO_FONTS.len(), 6);
        for (idx, bytes) in BUNDLED_MONO_FONTS.iter().enumerate() {
            assert!(
                bytes.len() > 100_000,
                "bundled font #{idx} unexpectedly small ({} bytes)",
                bytes.len()
            );
            assert_eq!(
                &bytes[..4],
                &[0x00, 0x01, 0x00, 0x00],
                "bundled font #{idx} must start with valid TrueType sfnt header"
            );
        }
        let ofl_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/OFL.txt");
        assert!(
            ofl_path.is_file(),
            "SIL OFL license must ship alongside bundled JetBrains Mono fonts"
        );
    }

    #[test]
    fn no_hardcoded_rgb_literals_outside_theme_module() {
        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        for subdir in ["views", "components", "app"] {
            collect_rgb_offenders(&src_dir.join(subdir), &mut offenders);
        }
        assert!(
            offenders.is_empty(),
            "raw rgb()/rgba() literals must stay isolated inside theme/mod.rs; found: {offenders:?}"
        );
    }

    fn collect_rgb_offenders(dir: &std::path::Path, offenders: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rgb_offenders(&path, offenders);
            } else if path.extension().is_some_and(|ext| ext == "rs")
                && let Ok(content) = std::fs::read_to_string(&path)
            {
                for (idx, line) in content.lines().enumerate() {
                    let code = line.split("//").next().unwrap_or(line);
                    if has_standalone_rgb_call(code) {
                        offenders.push(format!("{}:{}: {}", path.display(), idx + 1, line.trim()));
                    }
                }
            }
        }
    }

    fn has_standalone_rgb_call(code: &str) -> bool {
        for needle in ["rgb(", "rgba("] {
            for (pos, _) in code.match_indices(needle) {
                let prev = code[..pos].chars().next_back();
                if !prev.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
                    return true;
                }
            }
        }
        false
    }
}
