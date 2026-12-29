//! Application and terminal settings view with live `en`/`vi` and theme switching.

pub mod security_sync_cards;

use domain::model::{AppSettings, Osc52Policy, UiLocale, UiThemeMode};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{App, Entity, IntoElement, ParentElement, Styled, div, px, relative, rems};
use terminal::BUNDLED_THEMES;

use crate::app::i18n::I18n;
use crate::app::state::{BackupUiState, SyncUiState};
use crate::app::vault_store::VaultUiStatus;
use crate::components::{ActionCallback, ValueCallback};

pub use security_sync_cards::{
    BackupForm, SecuritySyncCallbacks, SyncForm, VaultForm, render_security_sync_cards,
};

/// Editable terminal input controls in the Settings view.
pub struct SettingsForm {
    pub font_family: Entity<InputState>,
    pub font_size: Entity<InputState>,
    pub scrollback_lines: Entity<InputState>,
    pub local_shell_program: Entity<InputState>,
    pub backup: BackupForm,
    pub vault: VaultForm,
    pub sync: SyncForm,
}

/// Callbacks injected by `ToriiApp` into the Settings view.
pub struct SettingsCallbacks {
    pub on_set_locale: ValueCallback<UiLocale>,
    pub on_set_theme_mode: ValueCallback<UiThemeMode>,
    pub on_set_terminal_theme: ValueCallback<String>,
    pub on_toggle_paste_guard: ActionCallback,
    pub on_set_osc52_policy: ValueCallback<Osc52Policy>,
    pub on_set_monitor_interval: ValueCallback<u16>,
    pub on_save_terminal: ActionCallback,
}

/// Render the Settings view.
#[allow(clippy::too_many_arguments)]
pub fn render_settings_view(
    settings: &AppSettings,
    form: &SettingsForm,
    backup_ui: &BackupUiState,
    vault_status: VaultUiStatus,
    local_vault_initialized: bool,
    local_vault_unlocked: bool,
    sync_ui: &SyncUiState,
    i18n: &I18n,
    callbacks: &SettingsCallbacks,
    security_callbacks: &SecuritySyncCallbacks,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();

    let en_cb = callbacks.on_set_locale.clone();
    let vi_cb = callbacks.on_set_locale.clone();
    let locale_row = h_flex()
        .gap(rems(0.5))
        .child(
            Button::new("lang-en")
                .label(i18n.text("settings", "language_en"))
                .when(settings.ui_locale == UiLocale::En, ButtonVariants::primary)
                .when(settings.ui_locale != UiLocale::En, ButtonVariants::ghost)
                .on_click(move |_event, window, cx| en_cb(UiLocale::En, window, cx)),
        )
        .child(
            Button::new("lang-vi")
                .label(i18n.text("settings", "language_vi"))
                .when(settings.ui_locale == UiLocale::Vi, ButtonVariants::primary)
                .when(settings.ui_locale != UiLocale::Vi, ButtonVariants::ghost)
                .on_click(move |_event, window, cx| vi_cb(UiLocale::Vi, window, cx)),
        );

    let mut theme_row = h_flex().gap(rems(0.5));
    for (mode, id, label) in [
        (
            UiThemeMode::System,
            "ui-theme-system",
            i18n.text("settings", "theme_system"),
        ),
        (
            UiThemeMode::Light,
            "ui-theme-light",
            i18n.text("settings", "theme_light"),
        ),
        (
            UiThemeMode::Dark,
            "ui-theme-dark",
            i18n.text("settings", "theme_dark"),
        ),
    ] {
        let cb = callbacks.on_set_theme_mode.clone();
        let active = settings.ui_theme == mode;
        let btn = Button::new(id).label(label);
        let btn = if active { btn.primary() } else { btn.ghost() };
        theme_row = theme_row.child(btn.on_click(move |_event, window, cx| cb(mode, window, cx)));
    }

    let mut scheme_row = h_flex().gap(rems(0.5)).flex_wrap();
    for (slug, _) in BUNDLED_THEMES {
        let slug_owned = (*slug).to_string();
        let display_label = match *slug {
            "torii-dark" => i18n.text("settings", "scheme_torii_dark"),
            "torii-light" => i18n.text("settings", "scheme_torii_light"),
            "tokyo-night" => i18n.text("settings", "scheme_tokyo_night"),
            "catppuccin-mocha" => i18n.text("settings", "scheme_catppuccin_mocha"),
            other => other,
        };
        let cb = callbacks.on_set_terminal_theme.clone();
        let active = settings.terminal.theme_name == *slug;
        let btn = Button::new(gpui_kit::ElementId::Name(
            format!("term-scheme-{slug}").into(),
        ))
        .label(display_label);
        let btn = if active { btn.primary() } else { btn.ghost() };
        scheme_row = scheme_row
            .child(btn.on_click(move |_event, window, cx| cb(slug_owned.clone(), window, cx)));
    }

    let mut osc_row = h_flex().gap(rems(0.5));
    for (policy, id, label) in [
        (
            Osc52Policy::Disabled,
            "osc-disabled",
            i18n.text("settings", "osc52_disabled"),
        ),
        (
            Osc52Policy::WriteOnly,
            "osc-write",
            i18n.text("settings", "osc52_write_only"),
        ),
        (
            Osc52Policy::ReadWrite,
            "osc-rw",
            i18n.text("settings", "osc52_read_write"),
        ),
    ] {
        let cb = callbacks.on_set_osc52_policy.clone();
        let active = settings.terminal.osc52_policy == policy;
        let btn = Button::new(id).label(label);
        let btn = if active { btn.primary() } else { btn.ghost() };
        osc_row = osc_row.child(btn.on_click(move |_event, window, cx| cb(policy, window, cx)));
    }

    let paste_cb = callbacks.on_toggle_paste_guard.clone();
    let save_cb = callbacks.on_save_terminal.clone();

    v_flex()
        .size_full()
        .p(rems(1.5))
        .gap(rems(1.25))
        .child(
            div()
                .text_xl()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(theme.foreground)
                .child(i18n.text("settings", "title").to_string()),
        )
        .child(
            v_flex()
                .p(rems(1.0))
                .gap(rems(0.75))
                .rounded(px(8.0))
                .bg(theme.muted)
                .border(px(1.0))
                .border_color(theme.border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(i18n.text("settings", "language").to_string()),
                )
                .child(locale_row)
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(i18n.text("settings", "ui_theme").to_string()),
                )
                .child(theme_row),
        )
        .child(
            v_flex()
                .p(rems(1.0))
                .gap(rems(0.75))
                .rounded(px(8.0))
                .bg(theme.muted)
                .border(px(1.0))
                .border_color(theme.border)
                .child(
                    div()
                        .text_base()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(i18n.text("settings", "terminal_section").to_string()),
                )
                .child(
                    h_flex()
                        .gap(rems(0.75))
                        .child(
                            v_flex()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .gap(rems(0.25))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(i18n.text("settings", "font_family").to_string()),
                                )
                                .child(Input::new(&form.font_family)),
                        )
                        .child(
                            v_flex()
                                .w(px(120.0))
                                .gap(rems(0.25))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(i18n.text("settings", "font_size").to_string()),
                                )
                                .child(Input::new(&form.font_size)),
                        )
                        .child(
                            v_flex()
                                .w(px(150.0))
                                .gap(rems(0.25))
                                .child(
                                    div().text_xs().text_color(theme.muted_foreground).child(
                                        i18n.text("settings", "scrollback_lines").to_string(),
                                    ),
                                )
                                .child(Input::new(&form.scrollback_lines)),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(i18n.text("settings", "color_scheme").to_string()),
                )
                .child(scheme_row)
                .child(
                    h_flex().items_center().gap(rems(0.5)).child(
                        Button::new("toggle-paste-guard")
                            .label(i18n.text("settings", "paste_protection"))
                            .when(settings.terminal.paste_protection, ButtonVariants::primary)
                            .when(!settings.terminal.paste_protection, ButtonVariants::ghost)
                            .on_click(move |_event, window, cx| paste_cb(window, cx)),
                    ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(i18n.text("settings", "osc52_policy").to_string()),
                )
                .child(osc_row)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(i18n.text("settings", "local_shell_program").to_string()),
                )
                .child(
                    v_flex()
                        .w(px(320.0))
                        .gap(rems(0.25))
                        .child(Input::new(&form.local_shell_program))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(i18n.text("settings", "local_shell_auto").to_string()),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(i18n.text("settings", "monitor_interval").to_string()),
                )
                .child(monitor_interval_row(settings, callbacks))
                .child(
                    h_flex().justify_end().child(
                        Button::new("save-terminal-settings")
                            .primary()
                            .label(i18n.text("common", "save"))
                            .on_click(move |_event, window, cx| save_cb(window, cx)),
                    ),
                ),
        )
        .children(render_security_sync_cards(
            settings,
            backup_ui,
            vault_status,
            local_vault_initialized,
            local_vault_unlocked,
            sync_ui,
            &form.backup,
            &form.vault,
            &form.sync,
            i18n,
            security_callbacks,
            cx,
        ))
        .overflow_y_scrollbar()
}

fn monitor_interval_row(settings: &AppSettings, callbacks: &SettingsCallbacks) -> impl IntoElement {
    let mut row = h_flex().gap(rems(0.5)).flex_wrap();
    for interval_secs in
        crate::views::monitor::monitor_interval_presets(settings.monitor.interval_secs)
    {
        let cb = callbacks.on_set_monitor_interval.clone();
        let active = settings.monitor.interval_secs == interval_secs;
        let btn = Button::new(gpui_kit::ElementId::Name(
            format!("monitor-interval-{interval_secs}").into(),
        ))
        .label(format!("{interval_secs}s"));
        let btn = if active { btn.primary() } else { btn.ghost() };
        row = row.child(btn.on_click(move |_event, window, cx| cb(interval_secs, window, cx)));
    }
    row
}
