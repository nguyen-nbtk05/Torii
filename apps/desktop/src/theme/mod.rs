//! Desktop UI design tokens, semantic color palettes, WCAG contrast helpers,
//! and `gpui-kit` Light/Dark theme synchronization aligned with `DESIGN.md`.

#![allow(dead_code)]

use domain::model::UiThemeMode;
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, Rgba, Window, WindowAppearance, hsla, rgb};

/// Minimum desktop window dimensions preventing toolbar clipping and split cramping.
pub const WINDOW_MIN_WIDTH_PX: f32 = 940.0;
pub const WINDOW_MIN_HEIGHT_PX: f32 = 600.0;

/// Sidebar width bounds.
pub const SIDEBAR_MIN_PX: f32 = 216.0;
pub const SIDEBAR_DEFAULT_PX: f32 = 224.0;
pub const SIDEBAR_MAX_PX: f32 = 280.0;
pub const SIDEBAR_COLLAPSED_PX: f32 = 56.0;

/// Uniform control, toolbar, table, and card dimensions (`DESIGN.md`).
pub const CONTROL_HEIGHT_PX: f32 = 28.0;
pub const TOOLBAR_CAPSULE_HEIGHT_PX: f32 = 30.0;
pub const TABLE_ROW_HEIGHT_PX: f32 = 40.0;
pub const SERVER_CARD_MIN_WIDTH_PX: f32 = 290.0;
pub const SERVER_CARD_HEIGHT_PX: f32 = 96.0;
pub const SERVER_CARD_GAP_PX: f32 = 12.0;
pub const MONITOR_WIDE_BREAKPOINT_PX: f32 = 760.0;
pub const SETTINGS_SIDEBAR_WIDTH_PX: f32 = 220.0;

/// Strict `4px` spatial rhythm constants.
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 20.0;
pub const SPACE_XXL: f32 = 24.0;

/// Progressive corner radii (`DESIGN.md`).
pub const RADIUS_MICRO: f32 = 2.0;
pub const RADIUS_XS: f32 = 4.0;
pub const RADIUS_SM: f32 = 5.0;
pub const RADIUS_MD: f32 = 7.0;
pub const RADIUS_LG: f32 = 10.0;
pub const RADIUS_PANEL: f32 = 14.0;
pub const RADIUS_CARD: f32 = 16.0;
pub const RADIUS_PILL: f32 = 9999.0;

/// Typography pixel scale (`DESIGN.md`).
pub const FONT_DISPLAY_PX: f32 = 26.0;
pub const FONT_METRIC_XL_PX: f32 = 26.0;
pub const FONT_METRIC_MD_PX: f32 = 15.0;
pub const FONT_TITLE_PX: f32 = 13.0;
pub const FONT_BODY_PX: f32 = 13.0;
pub const FONT_CODE_PX: f32 = 12.0;
pub const FONT_HELP_PX: f32 = 11.0;
pub const FONT_LABEL_PX: f32 = 11.0;
pub const FONT_AXIS_PX: f32 = 10.0;

/// Monitor resource utilization threshold boundaries (`DESIGN.md`).
pub const THRESHOLD_WARNING_PCT: f64 = 75.0;
pub const THRESHOLD_DANGER_PCT: f64 = 90.0;

/// Brand-agnostic semantic color palette isolating raw hex values from UI views.
///
/// Layout stabilization uses the cool-slate + Indigo/Sky baseline defined in `DESIGN.md`.
/// Swapping to a custom brand palette requires updating only [`UiPalette::light`] and
/// [`UiPalette::dark`].
#[derive(Debug, Clone, Copy)]
pub struct UiPalette {
    pub is_dark: bool,
    pub window: Hsla,
    pub surface: Hsla,
    pub surface_elevated: Hsla,
    pub surface_sunken: Hsla,
    pub pill: Hsla,
    pub hairline: Hsla,
    pub control_border: Hsla,
    pub ink_primary: Hsla,
    pub ink_secondary: Hsla,
    pub ink_tertiary: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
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
    pub terminal_fg: Hsla,
    pub modal_scrim: Hsla,
    pub search_highlight: Hsla,
}

fn hex(code: u32) -> Hsla {
    rgb(code).into()
}

fn hex_alpha(code: u32, alpha: f32) -> Hsla {
    Hsla::from(rgb(code)).opacity(alpha)
}

impl UiPalette {
    /// Light mode cool-slate + Baseline Indigo / Telemetry Sky palette.
    pub fn light() -> Self {
        Self {
            is_dark: false,
            window: hex(0xECEFF6),
            surface: hex(0xFBFCFE),
            surface_elevated: hex(0xFFFFFF),
            surface_sunken: hex(0xE0E4EE),
            pill: hex(0xF8F9FC),
            hairline: hex_alpha(0x121626, 0.11),
            control_border: hex_alpha(0x121626, 0.24),
            ink_primary: hex(0x16171D),
            ink_secondary: hex(0x50535E),
            ink_tertiary: hex(0x686C7A),
            accent: hex(0x4B49C8),
            on_accent: hex(0xFFFFFF),
            accent_fill: hex_alpha(0x4B49C8, 0.14),
            series_secondary: hex(0x3B94D6),
            series_secondary_fill: hex_alpha(0x3B94D6, 0.18),
            success: hex(0x24A148),
            success_halo: hex_alpha(0x24A148, 0.15),
            warning: hex(0xA86400),
            danger: hex(0xD93025),
            row_selected: hex_alpha(0x4B49C8, 0.14),
            row_hover: hex_alpha(0x121626, 0.055),
            terminal_bg: hex(0x16171A),
            terminal_fg: hex(0xE6E7EA),
            modal_scrim: hsla(0.0, 0.0, 0.0, 0.56),
            search_highlight: hex_alpha(0xFFB340, 0.45),
        }
    }

    /// Dark mode cool-slate + Baseline Indigo / Telemetry Sky palette.
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            window: hex(0x16171C),
            surface: hex(0x23252C),
            surface_elevated: hex(0x2C2E37),
            surface_sunken: hex(0x101116),
            pill: hex(0x2A2C35),
            hairline: hex_alpha(0xFFFFFF, 0.12),
            control_border: hex_alpha(0xFFFFFF, 0.22),
            ink_primary: hex(0xF5F6FA),
            ink_secondary: hex(0xACAFBA),
            ink_tertiary: hex(0x8C909E),
            accent: hex(0x8583FF),
            on_accent: hex(0x121318),
            accent_fill: hex_alpha(0x8583FF, 0.18),
            series_secondary: hex(0x6CBCF2),
            series_secondary_fill: hex_alpha(0x6CBCF2, 0.16),
            success: hex(0x34D158),
            success_halo: hex_alpha(0x34D158, 0.20),
            warning: hex(0xFFB340),
            danger: hex(0xFF6961),
            row_selected: hex_alpha(0x8583FF, 0.20),
            row_hover: hex_alpha(0xFFFFFF, 0.07),
            terminal_bg: hex(0x121316),
            terminal_fg: hex(0xE6E7EA),
            modal_scrim: hsla(0.0, 0.0, 0.0, 0.64),
            search_highlight: hex_alpha(0xFFB340, 0.45),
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
    ///
    /// Prefers `#FFFFFF` on darker fills and `#121318` on brighter fills, falling back to `#000000`
    /// only for intermediate luminances where `#121318` falls just short of `4.5:1`.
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

/// Apply the configured UI theme mode to `gpui-kit`'s global theme state.
pub fn apply_ui_theme(mode: UiThemeMode, window: &mut Window, cx: &mut App) {
    let resolved = resolve_theme_mode(mode, window.appearance());
    Theme::change(resolved, Some(window), cx);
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

            // Intermediate neutral fill falls back cleanly to pure black (>= 4.5:1).
            let mid_gray = hex(0x777777);
            let mid_ink = palette.ink_on_fill(mid_gray);
            assert!(
                contrast_ratio(mid_ink, mid_gray) >= 4.5,
                "intermediate gray fill must achieve >= 4.5:1 contrast"
            );

            // Terminal viewport stays dark with high-contrast text in both modes.
            assert!(relative_luminance(palette.terminal_bg) < 0.03);
            assert!(contrast_ratio(palette.terminal_fg, palette.terminal_bg) >= 12.0);
        }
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
