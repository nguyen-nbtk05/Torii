//! Application and terminal settings stored as strictly typed JSON values.

use serde::{Deserialize, Serialize};

use crate::error::DomainError;
use crate::model::SyncSettings;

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
    #[serde(default)]
    pub local_shell_program: Option<String>,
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
            local_shell_program: None,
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
        if let Some(program) = &self.local_shell_program {
            if program.trim().is_empty() {
                return Err(DomainError::Validation(
                    "local shell program must not be blank".into(),
                ));
            }
            if program.as_bytes().contains(&0) {
                return Err(DomainError::Validation(
                    "local shell program must not contain NUL bytes".into(),
                ));
            }
        }
        Ok(())
    }
}

/// Agentless monitor sampling cadence and retained history bounds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorSettings {
    pub interval_secs: u16,
    pub history_capacity: usize,
}

impl Default for MonitorSettings {
    fn default() -> Self {
        Self {
            interval_secs: 2,
            history_capacity: 120,
        }
    }
}

impl MonitorSettings {
    /// Validate interval `1..=60` seconds and history capacity `10..=600` samples.
    pub fn validate(&self) -> Result<(), DomainError> {
        if !(1..=60).contains(&self.interval_secs) {
            return Err(DomainError::Validation(
                "monitor interval must be between 1 and 60 seconds".into(),
            ));
        }
        if !(10..=600).contains(&self.history_capacity) {
            return Err(DomainError::Validation(
                "monitor history capacity must be between 10 and 600 samples".into(),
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
    #[serde(default)]
    pub monitor: MonitorSettings,
    #[serde(default)]
    pub sync: SyncSettings,
    #[serde(default)]
    pub use_local_vault: bool,
    /// Idle locking interval in minutes. Zero disables automatic locking.
    #[serde(default)]
    pub local_vault_auto_lock_mins: u16,
}

impl AppSettings {
    /// Validate top-level settings and nested terminal settings.
    pub fn validate(&self) -> Result<(), DomainError> {
        self.terminal.validate()?;
        self.monitor.validate()?;
        self.sync.validate()
    }

    /// Project user preferences into a payload without local paths or vault configuration.
    pub fn portable(&self) -> PortableAppSettings {
        PortableAppSettings {
            ui_locale: self.ui_locale,
            ui_theme: self.ui_theme,
            terminal: PortableTerminalSettings {
                font_family: self.terminal.font_family.clone(),
                font_size: self.terminal.font_size,
                theme_name: self.terminal.theme_name.clone(),
                scrollback_lines: self.terminal.scrollback_lines,
                paste_protection: self.terminal.paste_protection,
                osc52_policy: self.terminal.osc52_policy,
            },
            monitor: self.monitor.clone(),
        }
    }

    /// Apply portable preferences without changing this device's shell, vault, or sync setup.
    pub fn with_portable(&self, portable: &PortableAppSettings) -> Result<Self, DomainError> {
        let settings = Self {
            ui_locale: portable.ui_locale,
            ui_theme: portable.ui_theme,
            terminal: TerminalSettings {
                font_family: portable.terminal.font_family.clone(),
                font_size: portable.terminal.font_size,
                theme_name: portable.terminal.theme_name.clone(),
                scrollback_lines: portable.terminal.scrollback_lines,
                paste_protection: portable.terminal.paste_protection,
                osc52_policy: portable.terminal.osc52_policy,
                local_shell_program: self.terminal.local_shell_program.clone(),
            },
            monitor: portable.monitor.clone(),
            ..self.clone()
        };
        settings.validate()?;
        Ok(settings)
    }
}

/// The settings that may be moved safely between devices by E2EE sync.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableAppSettings {
    pub ui_locale: UiLocale,
    pub ui_theme: UiThemeMode,
    pub terminal: PortableTerminalSettings,
    pub monitor: MonitorSettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableTerminalSettings {
    pub font_family: String,
    pub font_size: f32,
    pub theme_name: String,
    pub scrollback_lines: usize,
    pub paste_protection: bool,
    pub osc52_policy: Osc52Policy,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_settings_without_m3_fields_deserialize_with_defaults() {
        let legacy = r#"{"ui_locale":"en","ui_theme":"system","terminal":{"font_family":"JetBrains Mono","font_size":13.5,"theme_name":"torii-dark","scrollback_lines":10000,"paste_protection":true,"osc52_policy":"disabled"}}"#;
        let parsed: AppSettings = serde_json::from_str(legacy).expect("legacy settings");
        assert_eq!(parsed.monitor.interval_secs, 2);
        assert_eq!(parsed.monitor.history_capacity, 120);
        assert_eq!(parsed.terminal.local_shell_program, None);
        assert_eq!(parsed.sync, SyncSettings::default());
        assert!(!parsed.use_local_vault);
        assert_eq!(parsed.local_vault_auto_lock_mins, 0);
    }

    #[test]
    fn legacy_monitor_settings_without_sync_or_vault_deserialize_with_defaults() {
        let legacy = r#"{"ui_locale":"vi","ui_theme":"dark","terminal":{"font_family":"Fixture","font_size":12.0,"theme_name":"t","scrollback_lines":200,"paste_protection":true,"osc52_policy":"disabled","local_shell_program":"/bin/bash"},"monitor":{"interval_secs":5,"history_capacity":60}}"#;
        let parsed: AppSettings = serde_json::from_str(legacy).unwrap();
        assert!(parsed.validate().is_ok());
        assert_eq!(parsed.sync, SyncSettings::default());
        assert!(!parsed.use_local_vault);
        assert_eq!(parsed.local_vault_auto_lock_mins, 0);
        assert_eq!(
            parsed.terminal.local_shell_program.as_deref(),
            Some("/bin/bash")
        );
        assert_eq!(parsed.monitor.interval_secs, 5);
    }

    #[test]
    fn portable_settings_omit_and_preserve_device_local_configuration() {
        use crate::model::SyncConfig;

        let local = AppSettings {
            sync: SyncSettings {
                device_id: Some("device-local".into()),
                backend: Some(SyncConfig::Git {
                    remote_url: "https://example.test/repo.git".into(),
                    branch: "main".into(),
                    local_directory: Some("C:/local/sync".into()),
                    secret_ref: None,
                }),
                ..SyncSettings::default()
            },
            use_local_vault: true,
            local_vault_auto_lock_mins: 15,
            terminal: TerminalSettings {
                local_shell_program: Some("C:/local/shell.exe".into()),
                ..TerminalSettings::default()
            },
            ..AppSettings::default()
        };
        let portable = local.portable();
        let json = serde_json::to_string(&portable).unwrap();
        for excluded in [
            "device_id",
            "local_shell_program",
            "use_local_vault",
            "local_vault_auto_lock_mins",
            "local_directory",
            "C:/local",
        ] {
            assert!(!json.contains(excluded));
        }
        let remote = PortableAppSettings {
            ui_locale: UiLocale::Vi,
            ..portable
        };
        let updated = local.with_portable(&remote).unwrap();
        assert_eq!(updated.ui_locale, UiLocale::Vi);
        assert_eq!(updated.sync, local.sync);
        assert_eq!(
            updated.terminal.local_shell_program,
            local.terminal.local_shell_program
        );
        assert!(updated.use_local_vault);
        assert_eq!(updated.local_vault_auto_lock_mins, 15);
    }

    #[test]
    fn unknown_m3_settings_fields_are_rejected() {
        let bad_top = r#"{"ui_locale":"en","ui_theme":"system","terminal":{"font_family":"F","font_size":13.0,"theme_name":"t","scrollback_lines":10,"paste_protection":true,"osc52_policy":"disabled"},"monitor":{"interval_secs":2,"history_capacity":120},"bogus":1}"#;
        assert!(serde_json::from_str::<AppSettings>(bad_top).is_err());
        let bad_monitor = r#"{"ui_locale":"en","ui_theme":"system","terminal":{"font_family":"F","font_size":13.0,"theme_name":"t","scrollback_lines":10,"paste_protection":true,"osc52_policy":"disabled"},"monitor":{"interval_secs":2,"history_capacity":120,"bogus":1}}"#;
        assert!(serde_json::from_str::<AppSettings>(bad_monitor).is_err());
        let bad_terminal = r#"{"ui_locale":"en","ui_theme":"system","terminal":{"font_family":"F","font_size":13.0,"theme_name":"t","scrollback_lines":10,"paste_protection":true,"osc52_policy":"disabled","bogus":1},"monitor":{"interval_secs":2,"history_capacity":120}}"#;
        assert!(serde_json::from_str::<AppSettings>(bad_terminal).is_err());
    }

    #[test]
    fn monitor_and_local_shell_settings_validate_bounds() {
        for (interval_secs, history_capacity) in [(0, 120), (61, 120), (2, 9), (2, 601)] {
            let settings = AppSettings {
                monitor: MonitorSettings {
                    interval_secs,
                    history_capacity,
                },
                ..AppSettings::default()
            };
            assert!(settings.validate().is_err());
        }
        for program in ["", "   ", "sh\0x"] {
            let settings = AppSettings {
                terminal: TerminalSettings {
                    local_shell_program: Some(program.into()),
                    ..TerminalSettings::default()
                },
                ..AppSettings::default()
            };
            assert!(settings.validate().is_err());
        }
        let valid = AppSettings {
            terminal: TerminalSettings {
                local_shell_program: Some("/bin/sh".into()),
                ..TerminalSettings::default()
            },
            ..AppSettings::default()
        };
        assert!(valid.validate().is_ok());
    }
}
