//! Application and terminal settings stored as strictly typed JSON values.

use serde::{Deserialize, Serialize};

use crate::error::DomainError;

/// User-selectable desktop interface language.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiLocale {
    #[default]
    En,
    Vi,
}

impl UiLocale {
    /// Return the ISO language tag matching `assets/locales/<tag>.toml`.
    pub const fn as_code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Vi => "vi",
        }
    }
}

/// User-selectable desktop UI appearance mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

/// Policy controlling remote OSC 52 clipboard access requests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Osc52Policy {
    #[default]
    Disabled,
    WriteOnly,
    ReadWrite,
}

/// Terminal rendering, scrollback, paste protection, and clipboard settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalSettings {
    pub font_family: String,
    pub font_size: f32,
    pub theme_name: String,
    pub scrollback_lines: usize,
    pub paste_protection: bool,
    pub osc52_policy: Osc52Policy,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            font_family: "JetBrains Mono".into(),
            font_size: 13.5,
            theme_name: "torii-dark".into(),
            scrollback_lines: 10_000,
            paste_protection: true,
            osc52_policy: Osc52Policy::Disabled,
        }
    }
}

impl TerminalSettings {
    /// Validate terminal configuration bounds.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.font_family.trim().is_empty() {
            return Err(DomainError::Validation(
                "terminal font family must not be empty".into(),
            ));
        }
        if !self.font_size.is_finite() || !(6.0..=72.0).contains(&self.font_size) {
            return Err(DomainError::Validation(
                "terminal font size must be between 6 and 72 points".into(),
            ));
        }
        if self.theme_name.trim().is_empty() {
            return Err(DomainError::Validation(
                "terminal theme name must not be empty".into(),
            ));
        }
        if self.scrollback_lines > 1_000_000 {
            return Err(DomainError::Validation(
                "terminal scrollback limit must not exceed 1,000,000 lines".into(),
            ));
        }
        Ok(())
    }
}

/// Top-level persisted application settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppSettings {
    pub ui_locale: UiLocale,
    pub ui_theme: UiThemeMode,
    pub terminal: TerminalSettings,
}

impl AppSettings {
    /// Validate top-level settings and nested terminal settings.
    pub fn validate(&self) -> Result<(), DomainError> {
        self.terminal.validate()
    }
}
