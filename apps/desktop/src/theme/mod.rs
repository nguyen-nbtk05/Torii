//! Desktop UI color tokens and `gpui-kit` Light/Dark theme synchronization.

use domain::model::UiThemeMode;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, Window, WindowAppearance, rgb};

/// Torii brand accent colors matching `assets/icons/logo-mark.svg`.
pub const TORII_VERMILION: u32 = 0xD42F1A;
pub const TORII_CORAL: u32 = 0xFF7645;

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
    if is_dark {
        rgb(TORII_CORAL).into()
    } else {
        rgb(TORII_VERMILION).into()
    }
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
}
