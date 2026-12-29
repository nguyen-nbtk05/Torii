//! Application and terminal settings view with `220px` category sidebar, bilingual inline
//! search filter, and grouped `r=16px` `surface` cards (`DESIGN.md`).

pub mod security_sync_cards;

use domain::model::{AppSettings, Osc52Policy, UiLocale, UiThemeMode};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, relative, rems,
};
use terminal::BUNDLED_THEMES;

use crate::app::i18n::I18n;
use crate::app::state::{BackupUiState, SyncUiState};
use crate::app::vault_store::VaultUiStatus;
use crate::components::privacy::PrivacyRedactionLevel;
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::{
    CONTROL_HEIGHT_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX, FONT_HELP_PX, FONT_LABEL_PX,
    FONT_TITLE_PX, RADIUS_CARD, RADIUS_MD, RADIUS_XS, SETTINGS_SIDEBAR_WIDTH_PX, SPACE_LG,
    SPACE_MD, SPACE_SM, SPACE_XS, SPACE_XXL, TABLE_ROW_HEIGHT_PX, UiPalette,
};

pub use security_sync_cards::{
    BackupForm, SecuritySyncCallbacks, SyncForm, VaultForm, render_backup_card, render_sync_card,
    render_vault_card,
};

/// Category sections listed in the `220px` Settings sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SettingsCategory {
    #[default]
    General,
    Terminal,
    Monitor,
    BackupAndVault,
    Sync,
    Shortcuts,
    About,
}

impl SettingsCategory {
    pub const ALL: [Self; 7] = [
        Self::General,
        Self::Terminal,
        Self::Monitor,
        Self::BackupAndVault,
        Self::Sync,
        Self::Shortcuts,
        Self::About,
    ];

    pub fn locale_key(self) -> &'static str {
        match self {
            Self::General => "cat_general",
            Self::Terminal => "cat_terminal",
            Self::Monitor => "cat_monitor",
            Self::BackupAndVault => "cat_backup_vault",
            Self::Sync => "cat_sync",
            Self::Shortcuts => "cat_shortcuts",
            Self::About => "cat_about",
        }
    }

    /// Bilingual English + Vietnamese search keywords indexed by the inline filter.
    fn search_haystack(self) -> &'static str {
        match self {
            Self::General => {
                "general language english vietnamese tiếng việt appearance theme light dark system giao diện sáng tối privacy redaction ẩn dữ liệu session tabs thanh tab workspace chung"
            }
            Self::Terminal => {
                "terminal font family size scrollback lines color scheme theme paste protection osc52 clipboard local shell phông chữ cỡ chữ bảng màu bảo vệ dán shell cục bộ"
            }
            Self::Monitor => {
                "monitor interval sampling cpu memory disk network gpu threshold giám sát khoảng lấy mẫu chu kỳ cảnh báo ngưỡng"
            }
            Self::BackupAndVault => {
                "backup restore archive export import merge replace vault local master password auto lock keyring sao lưu khôi phục kho bí mật mật khẩu tự khóa"
            }
            Self::Sync => {
                "sync e2ee end to end encrypted webdav s3 git backend passphrase rebootstrap đồng bộ mã hóa đầu cuối máy chủ lưu trữ nạp lại"
            }
            Self::Shortcuts => {
                "shortcuts hotkeys keybindings ctrl+k ctrl+n ctrl+b ctrl+shift+f ctrl+s phím tắt bàn phím điều khiển"
            }
            Self::About => {
                "about version torii license mit rust gpui giới thiệu phiên bản giấy phép thông tin"
            }
        }
    }
}

/// Filter Settings categories live across English and Vietnamese labels and keywords.
pub fn filter_settings_categories(query: &str) -> Vec<SettingsCategory> {
    let trimmed = query.trim().to_lowercase();
    if trimmed.is_empty() {
        return SettingsCategory::ALL.to_vec();
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    SettingsCategory::ALL
        .into_iter()
        .filter(|cat| {
            let haystack = cat.search_haystack();
            tokens.iter().all(|tok| haystack.contains(tok))
        })
        .collect()
}

/// Editable input controls owned by the Settings view.
pub struct SettingsForm {
    pub search: Entity<InputState>,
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
    pub on_select_category: ValueCallback<SettingsCategory>,
    pub on_set_locale: ValueCallback<UiLocale>,
    pub on_set_theme_mode: ValueCallback<UiThemeMode>,
    pub on_set_privacy_redaction: ValueCallback<PrivacyRedactionLevel>,
    pub on_toggle_always_show_session_tabs: ActionCallback,
    pub on_set_terminal_theme: ValueCallback<String>,
    pub on_toggle_paste_guard: ActionCallback,
    pub on_set_osc52_policy: ValueCallback<Osc52Policy>,
    pub on_set_monitor_interval: ValueCallback<u16>,
    pub on_save_terminal: ActionCallback,
}

fn settings_card(title: &str, body: AnyElement, palette: UiPalette) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(SPACE_XS + 2.0))
        .child(
            div()
                .text_size(px(FONT_LABEL_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(title.to_uppercase()),
        )
        .child(
            v_flex()
                .w_full()
                .rounded(px(RADIUS_CARD))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .overflow_hidden()
                .child(body),
        )
        .into_any_element()
}

fn settings_row(label: &str, control: AnyElement, palette: UiPalette) -> AnyElement {
    h_flex()
        .w_full()
        .min_h(px(TABLE_ROW_HEIGHT_PX + 8.0))
        .px(px(SPACE_LG))
        .py(px(SPACE_SM))
        .gap(px(SPACE_MD))
        .items_center()
        .justify_between()
        .border_b(px(1.0))
        .border_color(palette.hairline)
        .child(
            div()
                .text_size(px(FONT_BODY_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_primary)
                .child(label.to_string()),
        )
        .child(control)
        .into_any_element()
}

fn keycap(label: &str, palette: UiPalette) -> AnyElement {
    div()
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(RADIUS_XS))
        .bg(palette.surface_sunken)
        .border(px(1.0))
        .border_color(palette.hairline)
        .font_family("JetBrains Mono")
        .text_size(px(FONT_HELP_PX))
        .text_color(palette.ink_primary)
        .child(label.to_string())
        .into_any_element()
}

/// Render the split Settings view (`220px` category sidebar + top inline search + grouped cards).
#[allow(clippy::too_many_arguments)]
pub fn render_settings_view(
    selected_category: SettingsCategory,
    always_show_session_tabs: bool,
    privacy_redaction: PrivacyRedactionLevel,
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
    let palette = UiPalette::of(cx);
    let query = form.search.read(cx).value().to_string();
    let filtering = !query.trim().is_empty();
    let matched_categories = filter_settings_categories(&query);

    // Left `220px` category sidebar + top `28px` inline search filter.
    let mut sidebar = v_flex()
        .w(px(SETTINGS_SIDEBAR_WIDTH_PX))
        .flex_none()
        .h_full()
        .p(px(SPACE_MD))
        .gap(px(SPACE_SM))
        .bg(palette.window)
        .border_r(px(1.0))
        .border_color(palette.hairline)
        .child(
            div()
                .text_size(px(FONT_DISPLAY_PX - 6.0))
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(palette.ink_primary)
                .px(px(4.0))
                .child(i18n.text("settings", "title").to_string()),
        )
        .child(
            div()
                .h(px(CONTROL_HEIGHT_PX))
                .child(Input::new(&form.search)),
        );

    let mut nav_list = v_flex().w_full().gap(px(2.0));
    for cat in &matched_categories {
        let cat_val = *cat;
        let active = !filtering && selected_category == cat_val;
        let cb = callbacks.on_select_category.clone();
        nav_list = nav_list.child(
            h_flex()
                .id(ElementId::Name(
                    format!("settings-cat-{}", cat_val.locale_key()).into(),
                ))
                .w_full()
                .h(px(CONTROL_HEIGHT_PX))
                .px(px(8.0))
                .items_center()
                .rounded(px(RADIUS_MD))
                .cursor_pointer()
                .bg(if active {
                    palette.row_selected
                } else {
                    gpui_kit::hsla(0.0, 0.0, 0.0, 0.0)
                })
                .hover(move |s| if active { s } else { s.bg(palette.row_hover) })
                .on_click(move |_, window, cx| cb(cat_val, window, cx))
                .child(
                    div()
                        .text_size(px(FONT_TITLE_PX))
                        .font_weight(if active {
                            gpui_kit::FontWeight::SEMIBOLD
                        } else {
                            gpui_kit::FontWeight::NORMAL
                        })
                        .text_color(if active {
                            palette.ink_primary
                        } else {
                            palette.ink_secondary
                        })
                        .child(i18n.text("settings", cat_val.locale_key()).to_string()),
                ),
        );
    }
    sidebar = sidebar.child(nav_list);

    let categories_to_render: Vec<SettingsCategory> = if filtering {
        matched_categories
    } else {
        vec![selected_category]
    };

    let mut content = v_flex()
        .w_full()
        .px(px(SPACE_XXL))
        .pt(px(SPACE_MD))
        .pb(px(SPACE_XXL))
        .gap(px(SPACE_LG));

    if categories_to_render.is_empty() {
        content = content.child(
            div()
                .p(px(SPACE_LG))
                .rounded(px(RADIUS_CARD))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .text_size(px(FONT_BODY_PX))
                .text_color(palette.ink_secondary)
                .child(i18n.text("settings", "no_search_matches").to_string()),
        );
    }

    for cat in categories_to_render {
        match cat {
            SettingsCategory::General => {
                let en_cb = callbacks.on_set_locale.clone();
                let vi_cb = callbacks.on_set_locale.clone();
                let locale_row = h_flex()
                    .gap(px(SPACE_XS))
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
                    )
                    .into_any_element();

                let mut theme_row = h_flex().gap(px(SPACE_XS));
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
                    let btn = Button::new(id)
                        .label(label)
                        .when(active, ButtonVariants::primary)
                        .when(!active, ButtonVariants::ghost);
                    theme_row =
                        theme_row.child(btn.on_click(move |_, window, cx| cb(mode, window, cx)));
                }

                let mut privacy_row = h_flex().gap(px(SPACE_XS)).flex_wrap();
                for level in [
                    PrivacyRedactionLevel::Off,
                    PrivacyRedactionLevel::HideAddresses,
                    PrivacyRedactionLevel::HideNamesAndAddresses,
                ] {
                    let cb = callbacks.on_set_privacy_redaction.clone();
                    let active = privacy_redaction == level;
                    privacy_row = privacy_row.child(
                        Button::new(ElementId::Name(
                            format!("settings-privacy-{}", level.label_key()).into(),
                        ))
                        .label(i18n.text("privacy", level.label_key()))
                        .when(active, ButtonVariants::primary)
                        .when(!active, ButtonVariants::ghost)
                        .on_click(move |_, window, cx| cb(level, window, cx)),
                    );
                }

                let tabs_cb = callbacks.on_toggle_always_show_session_tabs.clone();
                let tabs_btn = Button::new("settings-always-show-tabs")
                    .label(i18n.text("settings", "always_show_session_tabs"))
                    .when(always_show_session_tabs, ButtonVariants::primary)
                    .when(!always_show_session_tabs, ButtonVariants::ghost)
                    .on_click(move |_, window, cx| tabs_cb(window, cx))
                    .into_any_element();

                content = content.child(settings_card(
                    i18n.text("settings", "cat_general"),
                    v_flex()
                        .w_full()
                        .child(settings_row(
                            i18n.text("settings", "language"),
                            locale_row,
                            palette,
                        ))
                        .child(settings_row(
                            i18n.text("settings", "ui_theme"),
                            theme_row.into_any_element(),
                            palette,
                        ))
                        .child(settings_row(
                            i18n.text("settings", "privacy_redaction"),
                            privacy_row.into_any_element(),
                            palette,
                        ))
                        .child(settings_row(
                            i18n.text("settings", "workspace_section"),
                            tabs_btn,
                            palette,
                        ))
                        .into_any_element(),
                    palette,
                ));
            }
            SettingsCategory::Terminal => {
                let mut scheme_row = h_flex().gap(px(SPACE_XS)).flex_wrap();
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
                    scheme_row = scheme_row.child(
                        Button::new(ElementId::Name(format!("term-scheme-{slug}").into()))
                            .label(display_label)
                            .when(active, ButtonVariants::primary)
                            .when(!active, ButtonVariants::ghost)
                            .on_click(move |_, window, cx| cb(slug_owned.clone(), window, cx)),
                    );
                }

                let mut osc_row = h_flex().gap(px(SPACE_XS)).flex_wrap();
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
                    osc_row = osc_row.child(
                        Button::new(id)
                            .label(label)
                            .when(active, ButtonVariants::primary)
                            .when(!active, ButtonVariants::ghost)
                            .on_click(move |_, window, cx| cb(policy, window, cx)),
                    );
                }

                let paste_cb = callbacks.on_toggle_paste_guard.clone();
                let save_cb = callbacks.on_save_terminal.clone();

                let body = v_flex()
                    .w_full()
                    .p(px(SPACE_LG))
                    .gap(px(SPACE_MD))
                    .child(
                        h_flex()
                            .gap(px(SPACE_MD))
                            .child(
                                v_flex()
                                    .flex_grow(1.0)
                                    .flex_shrink(1.0)
                                    .flex_basis(relative(0.0))
                                    .gap(px(SPACE_XS))
                                    .child(
                                        div()
                                            .text_size(px(FONT_HELP_PX))
                                            .text_color(palette.ink_secondary)
                                            .child(
                                                i18n.text("settings", "font_family").to_string(),
                                            ),
                                    )
                                    .child(Input::new(&form.font_family)),
                            )
                            .child(
                                v_flex()
                                    .w(px(110.0))
                                    .gap(px(SPACE_XS))
                                    .child(
                                        div()
                                            .text_size(px(FONT_HELP_PX))
                                            .text_color(palette.ink_secondary)
                                            .child(i18n.text("settings", "font_size").to_string()),
                                    )
                                    .child(Input::new(&form.font_size)),
                            )
                            .child(
                                v_flex()
                                    .w(px(140.0))
                                    .gap(px(SPACE_XS))
                                    .child(
                                        div()
                                            .text_size(px(FONT_HELP_PX))
                                            .text_color(palette.ink_secondary)
                                            .child(
                                                i18n.text("settings", "scrollback_lines")
                                                    .to_string(),
                                            ),
                                    )
                                    .child(Input::new(&form.scrollback_lines)),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap(px(SPACE_XS))
                            .child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_secondary)
                                    .child(i18n.text("settings", "color_scheme").to_string()),
                            )
                            .child(scheme_row),
                    )
                    .child(
                        h_flex().items_center().gap(rems(0.5)).child(
                            Button::new("toggle-paste-guard")
                                .label(i18n.text("settings", "paste_protection"))
                                .when(settings.terminal.paste_protection, ButtonVariants::primary)
                                .when(!settings.terminal.paste_protection, ButtonVariants::ghost)
                                .on_click(move |_, window, cx| paste_cb(window, cx)),
                        ),
                    )
                    .child(
                        v_flex()
                            .gap(px(SPACE_XS))
                            .child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_secondary)
                                    .child(i18n.text("settings", "osc52_policy").to_string()),
                            )
                            .child(osc_row),
                    )
                    .child(
                        v_flex()
                            .max_w(px(360.0))
                            .gap(px(SPACE_XS))
                            .child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_secondary)
                                    .child(
                                        i18n.text("settings", "local_shell_program").to_string(),
                                    ),
                            )
                            .child(Input::new(&form.local_shell_program))
                            .child(
                                div()
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_tertiary)
                                    .child(i18n.text("settings", "local_shell_auto").to_string()),
                            ),
                    )
                    .child(
                        h_flex().justify_end().child(
                            Button::new("save-terminal-settings")
                                .primary()
                                .label(i18n.text("common", "save"))
                                .on_click(move |_, window, cx| save_cb(window, cx)),
                        ),
                    );

                content = content.child(settings_card(
                    i18n.text("settings", "terminal_section"),
                    body.into_any_element(),
                    palette,
                ));
            }
            SettingsCategory::Monitor => {
                let body = v_flex()
                    .w_full()
                    .child(settings_row(
                        i18n.text("settings", "monitor_interval"),
                        monitor_interval_row(settings, callbacks).into_any_element(),
                        palette,
                    ))
                    .child(
                        div()
                            .px(px(SPACE_LG))
                            .py(px(SPACE_MD))
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(i18n.text("settings", "monitor_thresholds_hint").to_string()),
                    );
                content = content.child(settings_card(
                    i18n.text("settings", "cat_monitor"),
                    body.into_any_element(),
                    palette,
                ));
            }
            SettingsCategory::BackupAndVault => {
                content = content
                    .child(render_backup_card(
                        backup_ui,
                        &form.backup,
                        i18n,
                        security_callbacks,
                        cx,
                    ))
                    .child(render_vault_card(
                        settings,
                        vault_status,
                        local_vault_initialized,
                        local_vault_unlocked,
                        &form.vault,
                        i18n,
                        security_callbacks,
                        cx,
                    ));
            }
            SettingsCategory::Sync => {
                content = content.child(render_sync_card(
                    settings,
                    sync_ui,
                    &form.sync,
                    i18n,
                    security_callbacks,
                    cx,
                ));
            }
            SettingsCategory::Shortcuts => {
                let shortcuts = [
                    ("shortcut_palette", "Ctrl+K / Ctrl+Shift+P"),
                    ("shortcut_new_session", "Ctrl+N"),
                    ("shortcut_sidebar", "Ctrl+B"),
                    ("shortcut_sessions", "Ctrl+1..9"),
                    ("shortcut_find", "Ctrl+Shift+F"),
                    ("shortcut_copy_paste", "Ctrl+Shift+C / V"),
                    ("shortcut_save", "Ctrl+S"),
                ];
                let mut rows = v_flex().w_full();
                for (key, binding) in shortcuts {
                    rows = rows.child(settings_row(
                        i18n.text("settings", key),
                        keycap(binding, palette),
                        palette,
                    ));
                }
                content = content.child(settings_card(
                    i18n.text("settings", "shortcuts_title"),
                    rows.into_any_element(),
                    palette,
                ));
            }
            SettingsCategory::About => {
                let version = env!("CARGO_PKG_VERSION");
                let body = v_flex()
                    .w_full()
                    .child(
                        v_flex()
                            .px(px(SPACE_LG))
                            .py(px(SPACE_MD))
                            .gap(px(SPACE_XS))
                            .border_b(px(1.0))
                            .border_color(palette.hairline)
                            .child(
                                div()
                                    .text_size(px(FONT_TITLE_PX + 2.0))
                                    .font_weight(gpui_kit::FontWeight::BOLD)
                                    .text_color(palette.ink_primary)
                                    .child(i18n.text("app", "name").to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(FONT_BODY_PX))
                                    .text_color(palette.ink_secondary)
                                    .child(i18n.text("settings", "about_description").to_string()),
                            ),
                    )
                    .child(settings_row(
                        i18n.text("settings", "about_version"),
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(FONT_CODE_PX))
                            .text_color(palette.ink_primary)
                            .child(version.to_string())
                            .into_any_element(),
                        palette,
                    ))
                    .child(settings_row(
                        i18n.text("settings", "about_license"),
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(FONT_CODE_PX))
                            .text_color(palette.ink_secondary)
                            .child("MIT")
                            .into_any_element(),
                        palette,
                    ));
                content = content.child(settings_card(
                    i18n.text("settings", "about_title"),
                    body.into_any_element(),
                    palette,
                ));
            }
        }
    }

    h_flex()
        .size_full()
        .bg(palette.window)
        .overflow_hidden()
        .child(sidebar)
        .child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .h_full()
                .child(content)
                .overflow_y_scrollbar(),
        )
}

fn monitor_interval_row(settings: &AppSettings, callbacks: &SettingsCallbacks) -> impl IntoElement {
    let mut row = h_flex().gap(px(SPACE_XS)).flex_wrap();
    for interval_secs in
        crate::views::monitor::monitor_interval_presets(settings.monitor.interval_secs)
    {
        let cb = callbacks.on_set_monitor_interval.clone();
        let active = settings.monitor.interval_secs == interval_secs;
        let btn = Button::new(ElementId::Name(
            format!("monitor-interval-{interval_secs}").into(),
        ))
        .label(format!("{interval_secs}s"))
        .when(active, ButtonVariants::primary)
        .when(!active, ButtonVariants::ghost);
        row = row.child(btn.on_click(move |_event, window, cx| cb(interval_secs, window, cx)));
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_inline_search_matches_english_and_vietnamese_queries() {
        assert_eq!(filter_settings_categories("").len(), 7);
        assert_eq!(filter_settings_categories("   ").len(), 7);

        // English queries
        assert_eq!(
            filter_settings_categories("scrollback"),
            vec![SettingsCategory::Terminal]
        );
        assert_eq!(
            filter_settings_categories("webdav"),
            vec![SettingsCategory::Sync]
        );
        assert_eq!(
            filter_settings_categories("vault"),
            vec![SettingsCategory::BackupAndVault]
        );
        assert_eq!(
            filter_settings_categories("ctrl+k"),
            vec![SettingsCategory::Shortcuts]
        );

        // Vietnamese queries
        assert_eq!(
            filter_settings_categories("phông chữ"),
            vec![SettingsCategory::Terminal]
        );
        assert_eq!(
            filter_settings_categories("đồng bộ"),
            vec![SettingsCategory::Sync]
        );
        assert_eq!(
            filter_settings_categories("giám sát"),
            vec![SettingsCategory::Monitor]
        );
        assert_eq!(
            filter_settings_categories("sao lưu"),
            vec![SettingsCategory::BackupAndVault]
        );
        assert_eq!(
            filter_settings_categories("phím tắt"),
            vec![SettingsCategory::Shortcuts]
        );
        assert!(filter_settings_categories("zzzz-nonexistent").is_empty());
    }
}
