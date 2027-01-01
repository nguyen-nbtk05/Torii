//! TOML terminal color scheme parser and bundled theme catalog.

use domain::{DomainError, DomainResult};
use serde::Deserialize;

/// 24-bit sRGB color value emitted inside render snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl RgbColor {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parse a `#RRGGBB` hexadecimal color string.
    pub fn parse_hex(value: &str) -> DomainResult<Self> {
        let hex = value.trim().strip_prefix('#').ok_or_else(|| {
            DomainError::Validation(format!("color '{value}' must start with '#'"))
        })?;
        if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(DomainError::Validation(format!(
                "color '{value}' must use '#RRGGBB' format"
            )));
        }
        let red = u8::from_str_radix(&hex[0..2], 16)
            .map_err(|_| DomainError::Validation("invalid red channel".into()))?;
        let green = u8::from_str_radix(&hex[2..4], 16)
            .map_err(|_| DomainError::Validation("invalid green channel".into()))?;
        let blue = u8::from_str_radix(&hex[4..6], 16)
            .map_err(|_| DomainError::Validation("invalid blue channel".into()))?;
        Ok(Self::new(red, green, blue))
    }

    /// Convert to packed `0x00RRGGBB` integer for GPU rendering bridges.
    pub const fn to_u32_rgb(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAnsiGroup {
    black: String,
    red: String,
    green: String,
    yellow: String,
    blue: String,
    magenta: String,
    cyan: String,
    white: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawThemeFile {
    name: String,
    appearance: String,
    foreground: String,
    background: String,
    cursor: String,
    cursor_text: String,
    selection_foreground: String,
    selection_background: String,
    normal: RawAnsiGroup,
    bright: RawAnsiGroup,
}

/// Parsed 16-color ANSI plus default UI palette for terminal rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalColorScheme {
    pub slug: String,
    pub name: String,
    pub is_dark: bool,
    pub foreground: RgbColor,
    pub background: RgbColor,
    pub cursor: RgbColor,
    pub cursor_text: RgbColor,
    pub selection_foreground: RgbColor,
    pub selection_background: RgbColor,
    pub ansi_colors: [RgbColor; 16],
}

impl TerminalColorScheme {
    /// Parse a terminal color scheme from TOML text.
    pub fn parse_toml(slug: &str, source: &str) -> DomainResult<Self> {
        let raw: RawThemeFile = toml::from_str(source).map_err(|err| {
            DomainError::Validation(format!("invalid terminal theme '{slug}': {err}"))
        })?;
        let is_dark = match raw.appearance.as_str() {
            "dark" => true,
            "light" => false,
            other => {
                return Err(DomainError::Validation(format!(
                    "theme '{slug}' has invalid appearance '{other}'"
                )));
            }
        };
        let ansi_colors = [
            RgbColor::parse_hex(&raw.normal.black)?,
            RgbColor::parse_hex(&raw.normal.red)?,
            RgbColor::parse_hex(&raw.normal.green)?,
            RgbColor::parse_hex(&raw.normal.yellow)?,
            RgbColor::parse_hex(&raw.normal.blue)?,
            RgbColor::parse_hex(&raw.normal.magenta)?,
            RgbColor::parse_hex(&raw.normal.cyan)?,
            RgbColor::parse_hex(&raw.normal.white)?,
            RgbColor::parse_hex(&raw.bright.black)?,
            RgbColor::parse_hex(&raw.bright.red)?,
            RgbColor::parse_hex(&raw.bright.green)?,
            RgbColor::parse_hex(&raw.bright.yellow)?,
            RgbColor::parse_hex(&raw.bright.blue)?,
            RgbColor::parse_hex(&raw.bright.magenta)?,
            RgbColor::parse_hex(&raw.bright.cyan)?,
            RgbColor::parse_hex(&raw.bright.white)?,
        ];
        Ok(Self {
            slug: slug.to_string(),
            name: raw.name,
            is_dark,
            foreground: RgbColor::parse_hex(&raw.foreground)?,
            background: RgbColor::parse_hex(&raw.background)?,
            cursor: RgbColor::parse_hex(&raw.cursor)?,
            cursor_text: RgbColor::parse_hex(&raw.cursor_text)?,
            selection_foreground: RgbColor::parse_hex(&raw.selection_foreground)?,
            selection_background: RgbColor::parse_hex(&raw.selection_background)?,
            ansi_colors,
        })
    }

    /// Resolve an xterm 256-color palette index into a 24-bit RGB value.
    pub fn indexed_color(&self, index: u8) -> RgbColor {
        match index {
            0..=15 => self.ansi_colors[index as usize],
            16..=231 => {
                let offset = index - 16;
                let red = offset / 36;
                let green = (offset % 36) / 6;
                let blue = offset % 6;
                const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
                RgbColor::new(
                    STEPS[red as usize],
                    STEPS[green as usize],
                    STEPS[blue as usize],
                )
            }
            232..=255 => {
                let shade = 8 + (index - 232) * 10;
                RgbColor::new(shade, shade, shade)
            }
        }
    }
}

/// Embedded bundled terminal themes shipped from `assets/themes/`.
pub const BUNDLED_THEMES: &[(&str, &str)] = &[
    // Dark schemes
    (
        "torii-dark",
        include_str!("../../../../assets/themes/torii-dark.toml"),
    ),
    (
        "tokyo-night",
        include_str!("../../../../assets/themes/tokyo-night.toml"),
    ),
    (
        "catppuccin-mocha",
        include_str!("../../../../assets/themes/catppuccin-mocha.toml"),
    ),
    (
        "catppuccin-macchiato",
        include_str!("../../../../assets/themes/catppuccin-macchiato.toml"),
    ),
    (
        "dracula",
        include_str!("../../../../assets/themes/dracula.toml"),
    ),
    ("nord", include_str!("../../../../assets/themes/nord.toml")),
    (
        "gruvbox-dark",
        include_str!("../../../../assets/themes/gruvbox-dark.toml"),
    ),
    (
        "one-dark",
        include_str!("../../../../assets/themes/one-dark.toml"),
    ),
    (
        "rose-pine",
        include_str!("../../../../assets/themes/rose-pine.toml"),
    ),
    (
        "kanagawa",
        include_str!("../../../../assets/themes/kanagawa.toml"),
    ),
    (
        "solarized-dark",
        include_str!("../../../../assets/themes/solarized-dark.toml"),
    ),
    (
        "github-dark",
        include_str!("../../../../assets/themes/github-dark.toml"),
    ),
    // Light schemes
    (
        "torii-light",
        include_str!("../../../../assets/themes/torii-light.toml"),
    ),
    (
        "catppuccin-latte",
        include_str!("../../../../assets/themes/catppuccin-latte.toml"),
    ),
    (
        "rose-pine-dawn",
        include_str!("../../../../assets/themes/rose-pine-dawn.toml"),
    ),
    (
        "solarized-light",
        include_str!("../../../../assets/themes/solarized-light.toml"),
    ),
];

/// Load and parse every bundled terminal color scheme.
pub fn load_bundled_themes() -> DomainResult<Vec<TerminalColorScheme>> {
    BUNDLED_THEMES
        .iter()
        .map(|(slug, source)| TerminalColorScheme::parse_toml(slug, source))
        .collect()
}

/// Look up a bundled theme by slug, falling back to `torii-dark` if unknown.
pub fn resolve_bundled_theme(slug: &str) -> TerminalColorScheme {
    if let Some((found_slug, source)) = BUNDLED_THEMES.iter().find(|(item, _)| *item == slug)
        && let Ok(parsed) = TerminalColorScheme::parse_toml(found_slug, source)
    {
        return parsed;
    }
    TerminalColorScheme::parse_toml("torii-dark", BUNDLED_THEMES[0].1).unwrap_or(
        TerminalColorScheme {
            slug: "torii-dark".into(),
            name: "Torii Dark".into(),
            is_dark: true,
            foreground: RgbColor::new(0xE6, 0xE4, 0xE1),
            background: RgbColor::new(0x14, 0x13, 0x12),
            cursor: RgbColor::new(0xFF, 0x76, 0x45),
            cursor_text: RgbColor::new(0x14, 0x13, 0x12),
            selection_foreground: RgbColor::new(0xF5, 0xF2, 0xEE),
            selection_background: RgbColor::new(0x4A, 0x2A, 0x22),
            ansi_colors: [RgbColor::new(0xE6, 0xE4, 0xE1); 16],
        },
    )
}
