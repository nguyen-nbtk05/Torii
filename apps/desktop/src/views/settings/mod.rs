//! Three-column Settings view matching `DESIGN.md` and the Fork Settings aesthetic:
//!
//! - Top floating pill bar (`< | >` category history, `Reset | Preview` toggle pill, borderless
//!   pill `Search settings`).
//! - Borderless `188px` Sub-Sidebar (`Torii` & `Terminal` sentence-case groups + `About`) with
//!   neutral `sub_selected` active pills and Indigo active Lucide icons.
//! - Detail pane with shadow-lifted `r=16px` paper cards, native `Switch` controls, aligned `?`
//!   help icons, live `Colors` terminal playground + 4-column Theme Preview Card grid, and
//!   elevated `Keyboard` keycaps.

pub mod security_sync_cards;

use domain::model::{AppSettings, Osc52Policy, UiLocale, UiThemeMode};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, App, ElementId, Entity, Font, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, div, px, relative,
};
use terminal::{BUNDLED_THEMES, TerminalColorScheme, resolve_bundled_theme};

use crate::app::i18n::I18n;
use crate::app::state::{BackupUiState, SyncUiState};
use crate::app::vault_store::VaultUiStatus;
use crate::components::privacy::PrivacyRedactionLevel;
use crate::components::ui::{inset_hairline, ui_icon};
use crate::components::{ActionCallback, ValueCallback};
use crate::theme::fonts::{ResolvedTerminalFont, TerminalFontOption, build_terminal_font_catalog};
use crate::theme::motion::page_arrival_animation;
use crate::theme::{
    FLOATING_PILL_HEIGHT_PX, FONT_AXIS_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_DISPLAY_PX,
    FONT_HELP_PX, FONT_LABEL_PX, FONT_TITLE_PX, PAGE_PADDING_X_PX, RADIUS_CARD, RADIUS_LG,
    RADIUS_MD, RADIUS_PILL, RADIUS_SM, RADIUS_XS, SETTINGS_SIDEBAR_WIDTH_PX, SPACE_LG, SPACE_MD,
    SPACE_SM, SPACE_XS, SPACE_XXL, TOP_BAR_HEIGHT_PX, UiPalette, rgb_u8_to_hsla,
};

pub use security_sync_cards::{
    BackupForm, SecuritySyncCallbacks, SyncForm, VaultForm, render_backup_card, render_sync_card,
    render_vault_card,
};

/// Category sections listed in the borderless `188px` Settings sub-sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SettingsCategory {
    #[default]
    General,
    BackupAndVault,
    Sync,
    Monitor,
    TerminalText,
    TerminalColors,
    TerminalBehavior,
    Keyboard,
    About,
}

impl SettingsCategory {
    pub const ALL: [Self; 9] = [
        Self::General,
        Self::BackupAndVault,
        Self::Sync,
        Self::Monitor,
        Self::TerminalText,
        Self::TerminalColors,
        Self::TerminalBehavior,
        Self::Keyboard,
        Self::About,
    ];

    pub const TORII_GROUP: [Self; 4] = [
        Self::General,
        Self::BackupAndVault,
        Self::Sync,
        Self::Monitor,
    ];

    pub const TERMINAL_GROUP: [Self; 4] = [
        Self::TerminalText,
        Self::TerminalColors,
        Self::TerminalBehavior,
        Self::Keyboard,
    ];

    pub fn locale_key(self) -> &'static str {
        match self {
            Self::General => "cat_general",
            Self::BackupAndVault => "cat_backup_vault",
            Self::Sync => "cat_sync",
            Self::Monitor => "cat_monitor",
            Self::TerminalText => "cat_text",
            Self::TerminalColors => "cat_colors",
            Self::TerminalBehavior => "cat_behavior",
            Self::Keyboard => "cat_shortcuts",
            Self::About => "cat_about",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::General => IconName::Settings,
            Self::BackupAndVault => IconName::Shield,
            Self::Sync => IconName::Cloud,
            Self::Monitor => IconName::Activity,
            Self::TerminalText => IconName::Type,
            Self::TerminalColors => IconName::Palette,
            Self::TerminalBehavior => IconName::SlidersHorizontal,
            Self::Keyboard => IconName::Keyboard,
            Self::About => IconName::Info,
        }
    }

    /// Bilingual English + Vietnamese search keywords indexed by the inline filter.
    fn search_haystack(self) -> &'static str {
        match self {
            Self::General => {
                "general language english vietnamese tiếng việt appearance theme light dark system giao diện sáng tối privacy redaction ẩn dữ liệu session tabs thanh tab workspace chung"
            }
            Self::BackupAndVault => {
                "backup restore archive export import merge replace vault local master password auto lock keyring sao lưu khôi phục kho bí mật mật khẩu tự khóa"
            }
            Self::Sync => {
                "sync e2ee end to end encrypted webdav s3 git backend passphrase rebootstrap đồng bộ mã hóa đầu cuối máy chủ lưu trữ nạp lại"
            }
            Self::Monitor => {
                "monitor interval sampling cpu memory disk network gpu threshold giám sát khoảng lấy mẫu chu kỳ cảnh báo ngưỡng"
            }
            Self::TerminalText => {
                "terminal text font family nerd font maple mono cascadia fira hack meslo iosevka consolas jetbrains size scrollback lines phông chữ cỡ chữ dòng lịch sử cuộn"
            }
            Self::TerminalColors => {
                "terminal colors color scheme theme palette preview tokyo night catppuccin mocha macchiato latte dracula nord gruvbox one dark rose pine dawn kanagawa solarized github torii dark light bảng màu sắc giao diện xem trước"
            }
            Self::TerminalBehavior => {
                "terminal behavior paste protection osc52 clipboard local shell bảo vệ dán bảng tạm shell cục bộ hành vi"
            }
            Self::Keyboard => {
                "keyboard shortcuts hotkeys keybindings ctrl+shift+p ctrl+shift+n ctrl+shift+b ctrl+k ctrl+n ctrl+b ctrl+shift+f ctrl+s esc phím tắt bàn phím điều khiển"
            }
            Self::About => {
                "about version torii license mit rust gpui giới thiệu phiên bản giấy phép thông tin"
            }
        }
    }
}

/// Fold Vietnamese diacritics (NFC and NFD combining marks) and `đ/Đ` into lowercase ASCII
/// so unaccented Vietnamese searches (`"phim tat"`, `"mau"`, `"dong bo"`) match reliably.
pub fn fold_vietnamese_ascii(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars().flat_map(char::to_lowercase) {
        if ('\u{0300}'..='\u{036f}').contains(&ch) {
            continue;
        }
        let mapped = match ch {
            'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ'
            | 'ẩ' | 'ẫ' | 'ậ' => 'a',
            'đ' => 'd',
            'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' => {
                'e'
            }
            'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' => 'i',
            'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ'
            | 'ở' | 'ỡ' | 'ợ' => 'o',
            'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' => {
                'u'
            }
            'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' => 'y',
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// Filter Settings categories live across English, accented Vietnamese, and unaccented Vietnamese.
///
/// Accented Vietnamese tokens (`"màu"`) match strictly against accented text so `"màu"` does not
/// match `"mẫu"`; unaccented ASCII tokens (`"mau"`, `"phim tat"`, `"dong bo"`) fold diacritics.
pub fn filter_settings_categories(query: &str) -> Vec<SettingsCategory> {
    let lower = query.trim().to_lowercase();
    if lower.is_empty() {
        return SettingsCategory::ALL.to_vec();
    }
    let tokens: Vec<(&str, bool)> = lower
        .split_whitespace()
        .map(|tok| (tok, !tok.is_ascii()))
        .collect();
    SettingsCategory::ALL
        .into_iter()
        .filter(|cat| {
            let raw = cat.search_haystack();
            let folded = fold_vietnamese_ascii(raw);
            tokens.iter().all(|&(tok, has_diacritics)| {
                if has_diacritics {
                    raw.contains(tok)
                } else {
                    folded.contains(tok)
                }
            })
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
    pub on_back: ActionCallback,
    pub on_forward: ActionCallback,
    pub on_toggle_preview: ActionCallback,
    pub on_reset_terminal: ActionCallback,
    pub on_set_locale: ValueCallback<UiLocale>,
    pub on_set_theme_mode: ValueCallback<UiThemeMode>,
    pub on_set_privacy_redaction: ValueCallback<PrivacyRedactionLevel>,
    pub on_toggle_always_show_session_tabs: ActionCallback,
    pub on_set_terminal_theme: ValueCallback<String>,
    pub on_toggle_paste_guard: ActionCallback,
    pub on_set_osc52_policy: ValueCallback<Osc52Policy>,
    pub on_set_monitor_interval: ValueCallback<u16>,
    pub on_select_font_family: ValueCallback<String>,
    pub on_rescan_fonts: ActionCallback,
    pub on_save_terminal: ActionCallback,
}

fn settings_card(eyebrow: &str, body: AnyElement, palette: UiPalette) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(6.0))
        .child(
            div()
                .px(px(4.0))
                .text_size(px(FONT_LABEL_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(eyebrow.to_uppercase()),
        )
        .child(
            v_flex()
                .w_full()
                .rounded(px(RADIUS_CARD))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .shadow(palette.card_shadow())
                .overflow_hidden()
                .child(body),
        )
        .into_any_element()
}

fn settings_row(
    title: &str,
    subtitle: Option<&str>,
    control: AnyElement,
    show_help_badge: bool,
    palette: UiPalette,
) -> AnyElement {
    let mut left = v_flex().flex_grow(1.0).flex_shrink(1.0).gap(px(2.0)).child(
        div()
            .text_size(px(FONT_BODY_PX))
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .text_color(palette.ink_primary)
            .child(title.to_string()),
    );
    if let Some(help) = subtitle {
        left = left.child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_secondary)
                .child(help.to_string()),
        );
    }

    h_flex()
        .w_full()
        .min_h(px(54.0))
        .px(px(18.0))
        .py(px(10.0))
        .gap(px(SPACE_MD))
        .items_center()
        .justify_between()
        .child(left)
        .child(
            h_flex()
                .flex_none()
                .gap(px(10.0))
                .items_center()
                .child(control)
                .when(show_help_badge, |row| {
                    row.child(ui_icon(
                        IconName::CircleQuestionMark,
                        15.0,
                        palette.ink_tertiary,
                    ))
                }),
        )
        .into_any_element()
}

fn keycap(label: &str, palette: UiPalette) -> AnyElement {
    div()
        .px(px(8.0))
        .py(px(3.5))
        .rounded(px(RADIUS_SM))
        .bg(palette.surface_elevated)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.keycap_shadow())
        .font_family("JetBrains Mono")
        .text_size(px(FONT_HELP_PX + 0.5))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(palette.ink_primary)
        .child(label.to_string())
        .into_any_element()
}

fn render_terminal_playground_card(
    scheme: &TerminalColorScheme,
    settings: &AppSettings,
    resolved_font: &ResolvedTerminalFont,
    i18n: &I18n,
    callbacks: &SettingsCallbacks,
    palette: UiPalette,
) -> AnyElement {
    let preview_font = Font {
        family: resolved_font.primary_family.clone().into(),
        fallbacks: resolved_font.fallbacks.clone(),
        ..Default::default()
    };
    let term_bg = rgb_u8_to_hsla(
        scheme.background.r,
        scheme.background.g,
        scheme.background.b,
    );
    let term_fg = rgb_u8_to_hsla(
        scheme.foreground.r,
        scheme.foreground.g,
        scheme.foreground.b,
    );
    let term_cyan = rgb_u8_to_hsla(
        scheme.ansi_colors[6].r,
        scheme.ansi_colors[6].g,
        scheme.ansi_colors[6].b,
    );
    let term_yellow = rgb_u8_to_hsla(
        scheme.ansi_colors[3].r,
        scheme.ansi_colors[3].g,
        scheme.ansi_colors[3].b,
    );
    let term_green = rgb_u8_to_hsla(
        scheme.ansi_colors[2].r,
        scheme.ansi_colors[2].g,
        scheme.ansi_colors[2].b,
    );
    let sel_bg = rgb_u8_to_hsla(
        scheme.selection_background.r,
        scheme.selection_background.g,
        scheme.selection_background.b,
    );
    let sel_fg = rgb_u8_to_hsla(
        scheme.selection_foreground.r,
        scheme.selection_foreground.g,
        scheme.selection_foreground.b,
    );
    let cursor_col = rgb_u8_to_hsla(scheme.cursor.r, scheme.cursor.g, scheme.cursor.b);

    let preview_font_px = settings.terminal.font_size.clamp(11.0, 18.0);
    let light_cb = callbacks.on_set_theme_mode.clone();
    let dark_cb = callbacks.on_set_theme_mode.clone();
    let is_light_selected = !palette.is_dark;

    // 16-swatch ANSI palette strip.
    let mut ansi_bar = h_flex()
        .w_full()
        .h(px(14.0))
        .gap(px(2.0))
        .rounded(px(RADIUS_XS))
        .overflow_hidden();
    for color in &scheme.ansi_colors {
        ansi_bar = ansi_bar.child(
            div()
                .flex_grow(1.0)
                .h_full()
                .rounded(px(2.0))
                .bg(rgb_u8_to_hsla(color.r, color.g, color.b)),
        );
    }

    v_flex()
        .w_full()
        .p(px(18.0))
        .gap(px(SPACE_MD))
        .rounded(px(RADIUS_CARD))
        .bg(palette.surface)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.card_shadow())
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(FONT_LABEL_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_secondary)
                        .child(i18n.text("settings", "preview_eyebrow").to_uppercase()),
                )
                .child(
                    h_flex()
                        .h(px(26.0))
                        .p(px(2.0))
                        .gap(px(2.0))
                        .rounded(px(RADIUS_MD))
                        .bg(palette.control_fill)
                        .child(
                            h_flex()
                                .id("preview-ui-light")
                                .h(px(22.0))
                                .px(px(10.0))
                                .items_center()
                                .rounded(px(RADIUS_SM))
                                .cursor_pointer()
                                .when(is_light_selected, |el| el.bg(palette.accent))
                                .on_click(move |_, window, cx| {
                                    light_cb(UiThemeMode::Light, window, cx)
                                })
                                .child(
                                    div()
                                        .text_size(px(FONT_HELP_PX))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(if is_light_selected {
                                            palette.on_accent
                                        } else {
                                            palette.ink_primary
                                        })
                                        .child(i18n.text("settings", "theme_light").to_string()),
                                ),
                        )
                        .child(
                            h_flex()
                                .id("preview-ui-dark")
                                .h(px(22.0))
                                .px(px(10.0))
                                .items_center()
                                .rounded(px(RADIUS_SM))
                                .cursor_pointer()
                                .when(!is_light_selected, |el| el.bg(palette.accent))
                                .on_click(move |_, window, cx| {
                                    dark_cb(UiThemeMode::Dark, window, cx)
                                })
                                .child(
                                    div()
                                        .text_size(px(FONT_HELP_PX))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(if !is_light_selected {
                                            palette.on_accent
                                        } else {
                                            palette.ink_primary
                                        })
                                        .child(i18n.text("settings", "theme_dark").to_string()),
                                ),
                        ),
                ),
        )
        .child(
            // Mini terminal window.
            v_flex()
                .w_full()
                .rounded(px(RADIUS_LG))
                .bg(term_bg)
                .border(px(1.0))
                .border_color(palette.hairline)
                .overflow_hidden()
                .child(
                    h_flex()
                        .w_full()
                        .h(px(30.0))
                        .px(px(SPACE_MD))
                        .gap(px(8.0))
                        .items_center()
                        .bg(palette.terminal_chrome)
                        .child(ui_icon(
                            IconName::SquareTerminal,
                            13.0,
                            palette.terminal_fg.opacity(0.75),
                        ))
                        .child(
                            div()
                                .text_size(px(FONT_HELP_PX))
                                .text_color(palette.terminal_fg.opacity(0.75))
                                .child(format!(
                                    "torii — {} · {} ({:.1}pt)",
                                    scheme.name, resolved_font.primary_family, preview_font_px
                                )),
                        ),
                )
                .child(
                    v_flex()
                        .w_full()
                        .min_h(px(142.0))
                        .p(px(SPACE_LG))
                        .gap(px(6.0))
                        .font(preview_font.clone())
                        .text_size(px(preview_font_px))
                        .child(
                            div()
                                .text_color(term_cyan)
                                .child("Torii Terminal · Xin chào · == != => ->"),
                        )
                        .child(
                            h_flex()
                                .gap(px(10.0))
                                .items_center()
                                .flex_wrap()
                                .child(div().text_color(term_cyan).child("\u{f17a} ops@torii"))
                                .child(div().text_color(term_yellow).child("\u{e5ff} ~/torii"))
                                .child(div().text_color(term_green).child("\u{e0a0} main"))
                                .child(
                                    div()
                                        .text_color(term_fg.opacity(0.75))
                                        .child("\u{f017} 16:13"),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap(px(6.0))
                                .items_center()
                                .child(div().text_color(term_yellow).child("ops@torii ~ >"))
                                .child(div().text_color(term_green).child("ssh prod-api"))
                                .child(
                                    div().w(px(7.0)).h(px(preview_font_px + 2.0)).bg(cursor_col),
                                ),
                        ),
                ),
        )
        .child(ansi_bar)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(RADIUS_XS))
                        .bg(sel_bg)
                        .font(preview_font)
                        .text_size(px(FONT_HELP_PX))
                        .text_color(sel_fg)
                        .child(i18n.text("settings", "selected_text_sample").to_string()),
                )
                .child(
                    h_flex()
                        .gap(px(6.0))
                        .items_center()
                        .child(
                            div()
                                .text_size(px(FONT_HELP_PX))
                                .text_color(palette.ink_secondary)
                                .child(i18n.text("settings", "cursor_label").to_string()),
                        )
                        .child(
                            div()
                                .w(px(10.0))
                                .h(px(16.0))
                                .rounded(px(2.0))
                                .bg(cursor_col)
                                .border(px(1.0))
                                .border_color(palette.hairline),
                        ),
                ),
        )
        .into_any_element()
}

/// Minimum available Settings content width (in logical px) before collapsing the `188px`
/// vertical sub-sidebar into a compact horizontal category selector strip (for example on a
/// `940px` window with the `216px` main sidebar expanded -> `724px`).
pub const SETTINGS_COMPACT_WIDTH_THRESHOLD_PX: f32 = 760.0;

/// Return `true` when the Settings detail viewport is narrow enough that the `188px` vertical
/// sub-sidebar should fold into a compact horizontal category strip above the cards.
pub fn is_compact_settings_layout(available_width_px: f32) -> bool {
    available_width_px < SETTINGS_COMPACT_WIDTH_THRESHOLD_PX
}

/// Render the responsive Settings view (vertical `188px` sub-sidebar on wide viewports, compact
/// horizontal category strip on narrow windows + top pill bar + shadow-lifted cards).
#[allow(clippy::too_many_arguments)]
pub fn render_settings_view(
    selected_category: SettingsCategory,
    can_back: bool,
    can_forward: bool,
    animate_detail: bool,
    preview_visible: bool,
    always_show_session_tabs: bool,
    privacy_redaction: PrivacyRedactionLevel,
    available_width_px: f32,
    installed_fonts: &[String],
    resolved_font: &ResolvedTerminalFont,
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
    let compact_layout = is_compact_settings_layout(available_width_px);
    let query = form.search.read(cx).value().to_string();
    let filtering = !query.trim().is_empty();
    let matched_categories = filter_settings_categories(&query);
    let active_scheme = resolve_bundled_theme(&settings.terminal.theme_name);

    // 1. Top floating toolbar spanning across Sub-Sidebar + Detail Column.
    let back_cb = callbacks.on_back.clone();
    let fwd_cb = callbacks.on_forward.clone();
    let reset_cb = callbacks.on_reset_terminal.clone();
    let preview_cb = callbacks.on_toggle_preview.clone();

    let nav_history_pill = h_flex()
        .h(px(FLOATING_PILL_HEIGHT_PX))
        .rounded(px(RADIUS_PILL))
        .bg(palette.pill)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.pill_shadow())
        .overflow_hidden()
        .child(
            div()
                .id("settings-nav-back")
                .w(px(34.0))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded_l(px(RADIUS_PILL))
                .opacity(if can_back { 1.0 } else { 0.35 })
                .when(can_back, |el| {
                    el.cursor_pointer().hover(move |s| s.bg(palette.row_hover))
                })
                .on_click(move |_, window, cx| {
                    if can_back {
                        back_cb(window, cx);
                    }
                })
                .child(ui_icon(IconName::ChevronLeft, 15.0, palette.ink_primary)),
        )
        .child(div().w(px(1.0)).h(px(16.0)).bg(palette.hairline))
        .child(
            div()
                .id("settings-nav-forward")
                .w(px(34.0))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded_r(px(RADIUS_PILL))
                .opacity(if can_forward { 1.0 } else { 0.35 })
                .when(can_forward, |el| {
                    el.cursor_pointer().hover(move |s| s.bg(palette.row_hover))
                })
                .on_click(move |_, window, cx| {
                    if can_forward {
                        fwd_cb(window, cx);
                    }
                })
                .child(ui_icon(IconName::ChevronRight, 15.0, palette.ink_primary)),
        );

    let actions_pill = h_flex()
        .h(px(FLOATING_PILL_HEIGHT_PX))
        .rounded(px(RADIUS_PILL))
        .bg(palette.pill)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.pill_shadow())
        .overflow_hidden()
        .child(
            h_flex()
                .id("settings-reset-terminal")
                .h_full()
                .px(px(12.0))
                .gap(px(6.0))
                .items_center()
                .rounded_l(px(RADIUS_PILL))
                .cursor_pointer()
                .hover(move |s| s.bg(palette.row_hover))
                .on_click(move |_, window, cx| reset_cb(window, cx))
                .child(ui_icon(IconName::RotateCcw, 13.0, palette.ink_primary))
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX - 0.5))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_primary)
                        .whitespace_nowrap()
                        .child(i18n.text("settings", "reset_terminal").to_string()),
                ),
        )
        .child(div().w(px(1.0)).h(px(16.0)).bg(palette.hairline))
        .child(
            h_flex()
                .id("settings-toggle-preview")
                .h_full()
                .px(px(12.0))
                .gap(px(6.0))
                .items_center()
                .rounded_r(px(RADIUS_PILL))
                .cursor_pointer()
                .when(preview_visible, |el| el.bg(palette.accent))
                .when(!preview_visible, |el| {
                    el.hover(move |s| s.bg(palette.row_hover))
                })
                .on_click(move |_, window, cx| preview_cb(window, cx))
                .child(ui_icon(
                    IconName::PanelLeft,
                    13.0,
                    if preview_visible {
                        palette.on_accent
                    } else {
                        palette.ink_primary
                    },
                ))
                .child(
                    div()
                        .text_size(px(FONT_BODY_PX - 0.5))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(if preview_visible {
                            palette.on_accent
                        } else {
                            palette.ink_primary
                        })
                        .whitespace_nowrap()
                        .child(i18n.text("settings", "preview_toggle").to_string()),
                ),
        );

    let search_pill = h_flex()
        .w(px(if compact_layout { 164.0 } else { 210.0 }))
        .h(px(FLOATING_PILL_HEIGHT_PX))
        .px(px(12.0))
        .gap(px(6.0))
        .items_center()
        .rounded(px(RADIUS_PILL))
        .bg(palette.control_fill)
        .border(px(1.0))
        .border_color(palette.hairline)
        .child(ui_icon(IconName::Search, 14.0, palette.ink_tertiary))
        .child(
            div()
                .flex_grow(1.0)
                .flex_basis(relative(0.0))
                .child(Input::new(&form.search).appearance(false)),
        );

    let top_bar = h_flex()
        .w_full()
        .h(px(TOP_BAR_HEIGHT_PX))
        .pl(px(SPACE_MD))
        .pr(px(PAGE_PADDING_X_PX))
        .gap(px(10.0))
        .items_center()
        .justify_between()
        .flex_none()
        .child(nav_history_pill)
        .child(
            h_flex()
                .gap(px(10.0))
                .items_center()
                .child(actions_pill)
                .child(search_pill),
        );

    // 2. Borderless `188px` Sub-Sidebar (`Torii` & `Terminal` sentence-case groups + `About`).
    let render_sub_item = |cat: SettingsCategory| {
        let active = !filtering && selected_category == cat;
        let cb = callbacks.on_select_category.clone();
        h_flex()
            .id(ElementId::Name(
                format!("settings-cat-{}", cat.locale_key()).into(),
            ))
            .w_full()
            .h(px(30.0))
            .px(px(10.0))
            .gap(px(9.0))
            .items_center()
            .rounded(px(RADIUS_MD))
            .cursor_pointer()
            .when(active, |el| el.bg(palette.sub_selected))
            .when(!active, |el| el.hover(move |s| s.bg(palette.row_hover)))
            .on_click(move |_, window, cx| cb(cat, window, cx))
            .child(ui_icon(
                cat.icon(),
                14.0,
                if active {
                    palette.accent
                } else {
                    palette.ink_secondary
                },
            ))
            .child(
                div()
                    .text_size(px(FONT_BODY_PX))
                    .font_weight(if active {
                        gpui_kit::FontWeight::MEDIUM
                    } else {
                        gpui_kit::FontWeight::NORMAL
                    })
                    .text_color(palette.ink_primary)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(i18n.text("settings", cat.locale_key()).to_string()),
            )
    };

    let mut sub_sidebar = v_flex()
        .w(px(SETTINGS_SIDEBAR_WIDTH_PX))
        .flex_none()
        .h_full()
        .px(px(SPACE_MD))
        .pt(px(SPACE_XS))
        .pb(px(SPACE_LG))
        .gap(px(2.0))
        .bg(palette.window);

    let torii_visible: Vec<SettingsCategory> = SettingsCategory::TORII_GROUP
        .into_iter()
        .filter(|c| matched_categories.contains(c))
        .collect();
    if !torii_visible.is_empty() {
        sub_sidebar = sub_sidebar.child(
            div()
                .px(px(10.0))
                .pt(px(4.0))
                .pb(px(4.0))
                .text_size(px(FONT_HELP_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_tertiary)
                .child(i18n.text("app", "name").to_string()),
        );
        for cat in torii_visible {
            sub_sidebar = sub_sidebar.child(render_sub_item(cat));
        }
    }

    let term_visible: Vec<SettingsCategory> = SettingsCategory::TERMINAL_GROUP
        .into_iter()
        .filter(|c| matched_categories.contains(c))
        .collect();
    if !term_visible.is_empty() {
        sub_sidebar = sub_sidebar.child(
            div()
                .px(px(10.0))
                .pt(px(14.0))
                .pb(px(4.0))
                .text_size(px(FONT_HELP_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_tertiary)
                .child(i18n.text("settings", "terminal_section").to_string()),
        );
        for cat in term_visible {
            sub_sidebar = sub_sidebar.child(render_sub_item(cat));
        }
    }

    if matched_categories.contains(&SettingsCategory::About) {
        sub_sidebar = sub_sidebar
            .child(div().h(px(12.0)))
            .child(render_sub_item(SettingsCategory::About));
    }

    // 3. Detail column.
    let categories_to_render: Vec<SettingsCategory> = if filtering {
        matched_categories.clone()
    } else {
        vec![selected_category]
    };

    let mut content = v_flex()
        .w_full()
        .px(px(PAGE_PADDING_X_PX))
        .pt(px(SPACE_XS))
        .pb(px(SPACE_XXL))
        .gap(px(SPACE_LG));

    if !filtering {
        content = content.child(
            div()
                .text_size(px(FONT_DISPLAY_PX - 2.0))
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(palette.ink_primary)
                .child(
                    i18n.text("settings", selected_category.locale_key())
                        .to_string(),
                ),
        );
    }

    if categories_to_render.is_empty() {
        content = content.child(
            div()
                .p(px(SPACE_LG))
                .rounded(px(RADIUS_CARD))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .shadow(palette.card_shadow())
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
                    theme_row = theme_row.child(
                        Button::new(id)
                            .label(label)
                            .when(active, ButtonVariants::primary)
                            .when(!active, ButtonVariants::ghost)
                            .on_click(move |_, window, cx| cb(mode, window, cx)),
                    );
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
                let tabs_switch = Switch::new("settings-always-show-tabs")
                    .checked(always_show_session_tabs)
                    .color(palette.accent)
                    .on_click(move |_checked, window, cx| tabs_cb(window, cx))
                    .into_any_element();

                content = content.child(settings_card(
                    i18n.text("settings", "cat_general"),
                    v_flex()
                        .w_full()
                        .child(settings_row(
                            i18n.text("settings", "language"),
                            None,
                            locale_row,
                            true,
                            palette,
                        ))
                        .child(inset_hairline(palette))
                        .child(settings_row(
                            i18n.text("settings", "ui_theme"),
                            None,
                            theme_row.into_any_element(),
                            true,
                            palette,
                        ))
                        .child(inset_hairline(palette))
                        .child(settings_row(
                            i18n.text("settings", "privacy_redaction"),
                            None,
                            privacy_row.into_any_element(),
                            true,
                            palette,
                        ))
                        .child(inset_hairline(palette))
                        .child(settings_row(
                            i18n.text("settings", "always_show_session_tabs"),
                            Some(i18n.text("settings", "workspace_section")),
                            tabs_switch,
                            true,
                            palette,
                        ))
                        .into_any_element(),
                    palette,
                ));
            }
            SettingsCategory::TerminalText => {
                if preview_visible {
                    content = content.child(render_terminal_playground_card(
                        &active_scheme,
                        settings,
                        resolved_font,
                        i18n,
                        callbacks,
                        palette,
                    ));
                }
                let save_cb = callbacks.on_save_terminal.clone();
                let rescan_cb = callbacks.on_rescan_fonts.clone();
                let font_catalog = build_terminal_font_catalog(installed_fonts);
                let active_configured = settings.terminal.font_family.trim();

                let (status_label, status_color, status_bg) = if !resolved_font.matched_installed {
                    (
                        i18n.format(
                            "settings",
                            "font_status_missing_fallback",
                            &[("fallback", &resolved_font.primary_family)],
                        ),
                        palette.warning,
                        palette.warning.opacity(0.14),
                    )
                } else if resolved_font.is_nerd_font {
                    (
                        i18n.text("settings", "font_status_installed_nerd")
                            .to_string(),
                        palette.success,
                        palette.success_halo,
                    )
                } else if resolved_font.is_builtin {
                    (
                        i18n.text("settings", "font_status_builtin").to_string(),
                        palette.accent,
                        palette.accent_fill,
                    )
                } else {
                    (
                        i18n.text("settings", "font_status_installed").to_string(),
                        palette.success,
                        palette.success_halo,
                    )
                };

                let render_font_chip = |opt: &TerminalFontOption, idx: usize, section: &str| {
                    let active = opt.family.eq_ignore_ascii_case(active_configured)
                        || (resolved_font.matched_installed
                            && opt
                                .family
                                .eq_ignore_ascii_case(&resolved_font.primary_family));
                    let cb = callbacks.on_select_font_family.clone();
                    let family_owned = opt.family.clone();
                    let mut chip = h_flex()
                        .id(ElementId::Name(format!("term-font-{section}-{idx}").into()))
                        .h(px(30.0))
                        .px(px(10.0))
                        .gap(px(6.0))
                        .items_center()
                        .rounded(px(RADIUS_MD))
                        .cursor_pointer()
                        .border(px(1.0))
                        .bg(if active {
                            palette.accent_fill
                        } else if opt.is_installed {
                            palette.surface_elevated
                        } else {
                            palette.control_fill.opacity(0.55)
                        })
                        .border_color(if active {
                            palette.accent
                        } else {
                            palette.hairline
                        })
                        .when(!active, |el| el.hover(move |s| s.bg(palette.row_hover)))
                        .on_click(move |_, window, cx| cb(family_owned.clone(), window, cx));

                    if active {
                        chip = chip.child(ui_icon(IconName::Check, 12.0, palette.accent));
                    }

                    let mut name_div = div()
                        .text_size(px(FONT_HELP_PX))
                        .font_weight(if active {
                            gpui_kit::FontWeight::SEMIBOLD
                        } else {
                            gpui_kit::FontWeight::MEDIUM
                        })
                        .text_color(if active {
                            palette.accent
                        } else if opt.is_installed {
                            palette.ink_primary
                        } else {
                            palette.ink_secondary
                        })
                        .whitespace_nowrap()
                        .child(opt.family.clone());
                    if opt.is_installed {
                        name_div = name_div.font_family(opt.family.clone());
                    }
                    chip = chip.child(name_div);

                    if opt.is_nerd_font {
                        chip = chip.child(
                            div()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded(px(RADIUS_XS))
                                .bg(if active {
                                    palette.accent
                                } else {
                                    palette.accent_fill
                                })
                                .text_size(px(FONT_AXIS_PX))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(if active {
                                    palette.on_accent
                                } else {
                                    palette.accent
                                })
                                .child("NF"),
                        );
                    } else if opt.is_builtin {
                        chip = chip.child(
                            div()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded(px(RADIUS_XS))
                                .bg(palette.control_fill)
                                .text_size(px(FONT_AXIS_PX))
                                .text_color(palette.ink_secondary)
                                .child(i18n.text("settings", "font_badge_builtin").to_string()),
                        );
                    }

                    chip
                };

                let mut available_chips = h_flex().w_full().gap(px(6.0)).flex_wrap();
                for (idx, opt) in font_catalog.available.iter().enumerate() {
                    available_chips = available_chips.child(render_font_chip(opt, idx, "avail"));
                }

                let mut picker_section = v_flex()
                    .w_full()
                    .px(px(18.0))
                    .py(px(12.0))
                    .gap(px(SPACE_SM))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_SM))
                            .flex_wrap()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(SPACE_SM))
                                    .child(
                                        div()
                                            .text_size(px(FONT_HELP_PX))
                                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                                            .text_color(palette.ink_secondary)
                                            .child(
                                                i18n.text("settings", "font_options_available")
                                                    .to_string(),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(RADIUS_PILL))
                                            .bg(status_bg)
                                            .text_size(px(FONT_AXIS_PX))
                                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                                            .text_color(status_color)
                                            .child(status_label),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .id("rescan-terminal-fonts")
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .gap(px(5.0))
                                    .items_center()
                                    .rounded(px(RADIUS_SM))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(palette.row_hover))
                                    .on_click(move |_, window, cx| rescan_cb(window, cx))
                                    .child(ui_icon(
                                        IconName::RefreshCw,
                                        12.0,
                                        palette.ink_secondary,
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(FONT_HELP_PX))
                                            .text_color(palette.ink_secondary)
                                            .child(
                                                i18n.text("settings", "font_rescan").to_string(),
                                            ),
                                    ),
                            ),
                    )
                    .child(available_chips);

                if let Some(nerd_fb) = &resolved_font.nerd_font_fallback {
                    picker_section = picker_section.child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(i18n.format(
                                "settings",
                                "font_nerd_fallback_active",
                                &[("font", nerd_fb)],
                            )),
                    );
                } else if !resolved_font.is_nerd_font {
                    picker_section = picker_section.child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_tertiary)
                            .child(i18n.text("settings", "font_nerd_install_hint").to_string()),
                    );
                }

                if !font_catalog.recommended_presets.is_empty() {
                    let mut preset_chips = h_flex().w_full().gap(px(6.0)).flex_wrap();
                    for (idx, opt) in font_catalog.recommended_presets.iter().enumerate() {
                        preset_chips = preset_chips.child(render_font_chip(opt, idx, "preset"));
                    }
                    picker_section = picker_section
                        .child(
                            div()
                                .pt(px(4.0))
                                .text_size(px(FONT_HELP_PX))
                                .text_color(palette.ink_tertiary)
                                .child(i18n.text("settings", "font_options_presets").to_string()),
                        )
                        .child(preset_chips);
                }

                let font_card = v_flex()
                    .w_full()
                    .child(settings_row(
                        i18n.text("settings", "font_family"),
                        Some(i18n.text("settings", "font_family_help")),
                        div()
                            .w(px(236.0))
                            .child(Input::new(&form.font_family))
                            .into_any_element(),
                        true,
                        palette,
                    ))
                    .child(inset_hairline(palette))
                    .child(picker_section)
                    .child(inset_hairline(palette))
                    .child(settings_row(
                        i18n.text("settings", "font_size"),
                        Some(i18n.text("settings", "font_size_help")),
                        div()
                            .w(px(110.0))
                            .child(Input::new(&form.font_size))
                            .into_any_element(),
                        true,
                        palette,
                    ))
                    .child(inset_hairline(palette))
                    .child(settings_row(
                        i18n.text("settings", "scrollback_lines"),
                        Some(i18n.text("settings", "scrollback_help")),
                        div()
                            .w(px(140.0))
                            .child(Input::new(&form.scrollback_lines))
                            .into_any_element(),
                        true,
                        palette,
                    ))
                    .child(inset_hairline(palette))
                    .child(
                        h_flex().px(px(18.0)).py(px(12.0)).justify_end().child(
                            Button::new("save-terminal-settings")
                                .primary()
                                .label(i18n.text("common", "save"))
                                .on_click(move |_, window, cx| save_cb(window, cx)),
                        ),
                    );
                content = content.child(settings_card(
                    i18n.text("settings", "font_eyebrow"),
                    font_card.into_any_element(),
                    palette,
                ));
            }
            SettingsCategory::TerminalColors => {
                content = content.child(render_terminal_playground_card(
                    &active_scheme,
                    settings,
                    resolved_font,
                    i18n,
                    callbacks,
                    palette,
                ));

                // Grouped Dark & Light Theme Preview Card grids rendered in each theme's real palette.
                let render_scheme_card = |slug: &str, scheme: TerminalColorScheme| {
                    let slug_owned = slug.to_string();
                    let active = settings.terminal.theme_name == slug;
                    let cb = callbacks.on_set_terminal_theme.clone();
                    let bg = rgb_u8_to_hsla(
                        scheme.background.r,
                        scheme.background.g,
                        scheme.background.b,
                    );
                    let fg = rgb_u8_to_hsla(
                        scheme.foreground.r,
                        scheme.foreground.g,
                        scheme.foreground.b,
                    );
                    let prompt_color = rgb_u8_to_hsla(
                        scheme.ansi_colors[2].r,
                        scheme.ansi_colors[2].g,
                        scheme.ansi_colors[2].b,
                    );
                    let mut mini_swatches = h_flex().w_full().h(px(6.0)).gap(px(2.0));
                    for c in &scheme.ansi_colors[0..8] {
                        mini_swatches = mini_swatches.child(
                            div()
                                .flex_grow(1.0)
                                .h_full()
                                .rounded(px(1.5))
                                .bg(rgb_u8_to_hsla(c.r, c.g, c.b)),
                        );
                    }
                    let display_label = match slug {
                        "torii-dark" => i18n.text("settings", "scheme_torii_dark").to_string(),
                        "torii-light" => i18n.text("settings", "scheme_torii_light").to_string(),
                        _ => scheme.name,
                    };

                    v_flex()
                        .id(ElementId::Name(format!("term-scheme-{slug}").into()))
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(px(164.0))
                        .min_w(px(154.0))
                        .max_w(px(260.0))
                        .p(px(10.0))
                        .gap(px(6.0))
                        .rounded(px(RADIUS_LG))
                        .bg(bg)
                        .border(px(if active { 2.0 } else { 1.0 }))
                        .border_color(if active {
                            palette.accent
                        } else {
                            palette.hairline
                        })
                        .cursor_pointer()
                        .on_click(move |_, window, cx| cb(slug_owned.clone(), window, cx))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_size(px(FONT_HELP_PX))
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(fg)
                                        .whitespace_nowrap()
                                        .child(display_label),
                                )
                                .when(active, |row| {
                                    row.child(ui_icon(IconName::Check, 13.0, palette.accent))
                                }),
                        )
                        .child(mini_swatches)
                        .child(
                            div()
                                .font(Font {
                                    family: resolved_font.primary_family.clone().into(),
                                    fallbacks: resolved_font.fallbacks.clone(),
                                    ..Default::default()
                                })
                                .text_size(px(FONT_AXIS_PX))
                                .text_color(prompt_color)
                                .whitespace_nowrap()
                                .child(
                                    if resolved_font.is_nerd_font
                                        || resolved_font.nerd_font_fallback.is_some()
                                    {
                                        "\u{e0a0} main · torii"
                                    } else {
                                        "> torii ~/project"
                                    },
                                ),
                        )
                };

                let mut dark_grid = h_flex().w_full().gap(px(SPACE_SM)).flex_wrap();
                let mut light_grid = h_flex().w_full().gap(px(SPACE_SM)).flex_wrap();
                let mut dark_count = 0usize;
                let mut light_count = 0usize;
                for (slug, _) in BUNDLED_THEMES {
                    let scheme = resolve_bundled_theme(slug);
                    if scheme.is_dark {
                        dark_count += 1;
                        dark_grid = dark_grid.child(render_scheme_card(slug, scheme));
                    } else {
                        light_count += 1;
                        light_grid = light_grid.child(render_scheme_card(slug, scheme));
                    }
                }

                content = content.child(settings_card(
                    i18n.text("settings", "color_scheme"),
                    v_flex()
                        .w_full()
                        .child(
                            v_flex()
                                .w_full()
                                .p(px(18.0))
                                .gap(px(SPACE_SM))
                                .child(
                                    div()
                                        .text_size(px(FONT_HELP_PX))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(palette.ink_secondary)
                                        .child(format!(
                                            "{} ({dark_count})",
                                            i18n.text("settings", "themes_dark_group")
                                        )),
                                )
                                .child(dark_grid),
                        )
                        .child(inset_hairline(palette))
                        .child(
                            v_flex()
                                .w_full()
                                .p(px(18.0))
                                .gap(px(SPACE_SM))
                                .child(
                                    div()
                                        .text_size(px(FONT_HELP_PX))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(palette.ink_secondary)
                                        .child(format!(
                                            "{} ({light_count})",
                                            i18n.text("settings", "themes_light_group")
                                        )),
                                )
                                .child(light_grid),
                        )
                        .into_any_element(),
                    palette,
                ));
            }
            SettingsCategory::TerminalBehavior => {
                let paste_cb = callbacks.on_toggle_paste_guard.clone();
                let paste_switch = Switch::new("toggle-paste-guard")
                    .checked(settings.terminal.paste_protection)
                    .color(palette.accent)
                    .on_click(move |_checked, window, cx| paste_cb(window, cx))
                    .into_any_element();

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

                let save_cb = callbacks.on_save_terminal.clone();
                content = content
                    .child(settings_card(
                        i18n.text("settings", "clipboard_eyebrow"),
                        v_flex()
                            .w_full()
                            .child(settings_row(
                                i18n.text("settings", "paste_protection"),
                                None,
                                paste_switch,
                                true,
                                palette,
                            ))
                            .child(inset_hairline(palette))
                            .child(settings_row(
                                i18n.text("settings", "osc52_policy"),
                                None,
                                osc_row.into_any_element(),
                                true,
                                palette,
                            ))
                            .into_any_element(),
                        palette,
                    ))
                    .child(settings_card(
                        i18n.text("settings", "local_shell_program"),
                        v_flex()
                            .w_full()
                            .child(settings_row(
                                i18n.text("settings", "local_shell_program"),
                                Some(i18n.text("settings", "local_shell_auto")),
                                div()
                                    .w(px(240.0))
                                    .child(Input::new(&form.local_shell_program))
                                    .into_any_element(),
                                true,
                                palette,
                            ))
                            .child(inset_hairline(palette))
                            .child(
                                h_flex().px(px(18.0)).py(px(12.0)).justify_end().child(
                                    Button::new("save-shell-settings")
                                        .primary()
                                        .label(i18n.text("common", "save"))
                                        .on_click(move |_, window, cx| save_cb(window, cx)),
                                ),
                            )
                            .into_any_element(),
                        palette,
                    ));
            }
            SettingsCategory::Monitor => {
                let body = v_flex()
                    .w_full()
                    .child(settings_row(
                        i18n.text("settings", "monitor_interval"),
                        Some(i18n.text("settings", "monitor_thresholds_hint")),
                        monitor_interval_row(settings, callbacks).into_any_element(),
                        true,
                        palette,
                    ))
                    .into_any_element();
                content = content.child(settings_card(
                    i18n.text("settings", "cat_monitor"),
                    body,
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
            SettingsCategory::Keyboard => {
                let nav_shortcuts = [
                    ("shortcut_palette", "Ctrl+Shift+P"),
                    ("shortcut_new_session", "Ctrl+Shift+N"),
                    ("shortcut_sidebar", "Ctrl+Shift+B"),
                    ("shortcut_sessions", "Ctrl+1..9"),
                    ("shortcut_return_terminal", "Esc"),
                ];
                let mut nav_rows = v_flex().w_full();
                for (idx, (key, binding)) in nav_shortcuts.iter().enumerate() {
                    if idx > 0 {
                        nav_rows = nav_rows.child(inset_hairline(palette));
                    }
                    nav_rows = nav_rows.child(settings_row(
                        i18n.text("settings", key),
                        None,
                        keycap(binding, palette),
                        false,
                        palette,
                    ));
                }
                nav_rows = nav_rows.child(inset_hairline(palette)).child(
                    div()
                        .px(px(18.0))
                        .py(px(10.0))
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .child(
                            i18n.text("settings", "shortcut_terminal_passthrough_note")
                                .to_string(),
                        ),
                );

                let editor_shortcuts = [
                    ("shortcut_find", "Ctrl+Shift+F"),
                    ("shortcut_copy_paste", "Ctrl+Shift+C / V"),
                    ("shortcut_save", "Ctrl+S"),
                ];
                let mut editor_rows = v_flex().w_full();
                for (idx, (key, binding)) in editor_shortcuts.iter().enumerate() {
                    if idx > 0 {
                        editor_rows = editor_rows.child(inset_hairline(palette));
                    }
                    editor_rows = editor_rows.child(settings_row(
                        i18n.text("settings", key),
                        None,
                        keycap(binding, palette),
                        false,
                        palette,
                    ));
                }

                content = content
                    .child(settings_card(
                        i18n.text("palette", "category_navigation"),
                        nav_rows.into_any_element(),
                        palette,
                    ))
                    .child(settings_card(
                        i18n.text("settings", "clipboard_eyebrow"),
                        editor_rows.into_any_element(),
                        palette,
                    ));
            }
            SettingsCategory::About => {
                let version = env!("CARGO_PKG_VERSION");
                let body = v_flex()
                    .w_full()
                    .child(
                        v_flex()
                            .px(px(18.0))
                            .py(px(14.0))
                            .gap(px(SPACE_XS))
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
                    .child(inset_hairline(palette))
                    .child(settings_row(
                        i18n.text("settings", "about_version"),
                        None,
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(FONT_CODE_PX))
                            .text_color(palette.ink_primary)
                            .child(version.to_string())
                            .into_any_element(),
                        false,
                        palette,
                    ))
                    .child(inset_hairline(palette))
                    .child(settings_row(
                        i18n.text("settings", "about_license"),
                        None,
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(FONT_CODE_PX))
                            .text_color(palette.ink_secondary)
                            .child("MIT")
                            .into_any_element(),
                        false,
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

    let detail_body = if animate_detail {
        content
            .with_animation(
                ElementId::Name(
                    format!(
                        "settings-detail-arrival-{}",
                        if filtering {
                            "search"
                        } else {
                            selected_category.locale_key()
                        }
                    )
                    .into(),
                ),
                page_arrival_animation(),
                |el, delta| el.opacity(delta),
            )
            .into_any_element()
    } else {
        content.into_any_element()
    };

    let detail_scroll = div()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0))
        .w_full()
        .h_full()
        .child(detail_body)
        .overflow_y_scrollbar();

    let body_section = if compact_layout {
        let mut strip = h_flex()
            .w_full()
            .flex_none()
            .px(px(PAGE_PADDING_X_PX))
            .pt(px(2.0))
            .pb(px(SPACE_SM))
            .gap(px(6.0))
            .flex_wrap()
            .items_center()
            .border_b(px(1.0))
            .border_color(palette.hairline);

        for cat in &matched_categories {
            let cat = *cat;
            let active = !filtering && selected_category == cat;
            let cb = callbacks.on_select_category.clone();
            strip = strip.child(
                h_flex()
                    .id(ElementId::Name(
                        format!("settings-compact-cat-{}", cat.locale_key()).into(),
                    ))
                    .h(px(28.0))
                    .px(px(10.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .cursor_pointer()
                    .bg(if active {
                        palette.accent
                    } else {
                        palette.surface
                    })
                    .border(px(1.0))
                    .border_color(if active {
                        palette.accent
                    } else {
                        palette.hairline
                    })
                    .when(!active, |el| el.hover(move |s| s.bg(palette.row_hover)))
                    .on_click(move |_, window, cx| cb(cat, window, cx))
                    .child(ui_icon(
                        cat.icon(),
                        13.0,
                        if active {
                            palette.on_accent
                        } else {
                            palette.ink_secondary
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .font_weight(if active {
                                gpui_kit::FontWeight::SEMIBOLD
                            } else {
                                gpui_kit::FontWeight::MEDIUM
                            })
                            .text_color(if active {
                                palette.on_accent
                            } else {
                                palette.ink_primary
                            })
                            .whitespace_nowrap()
                            .child(i18n.text("settings", cat.locale_key()).to_string()),
                    ),
            );
        }

        v_flex()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .flex_basis(relative(0.0))
            .w_full()
            .overflow_hidden()
            .child(strip)
            .child(detail_scroll)
            .into_any_element()
    } else {
        h_flex()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .flex_basis(relative(0.0))
            .w_full()
            .overflow_hidden()
            .child(sub_sidebar)
            .child(detail_scroll)
            .into_any_element()
    };

    v_flex()
        .size_full()
        .bg(palette.window)
        .overflow_hidden()
        .child(top_bar)
        .child(body_section)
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
        assert_eq!(filter_settings_categories("").len(), 9);
        assert_eq!(filter_settings_categories("   ").len(), 9);

        // English queries
        assert_eq!(
            filter_settings_categories("scrollback"),
            vec![SettingsCategory::TerminalText]
        );
        assert_eq!(
            filter_settings_categories("nerd font"),
            vec![SettingsCategory::TerminalText]
        );
        assert_eq!(
            filter_settings_categories("maple"),
            vec![SettingsCategory::TerminalText]
        );
        assert_eq!(
            filter_settings_categories("tokyo"),
            vec![SettingsCategory::TerminalColors]
        );
        assert_eq!(
            filter_settings_categories("dracula"),
            vec![SettingsCategory::TerminalColors]
        );
        assert_eq!(
            filter_settings_categories("kanagawa"),
            vec![SettingsCategory::TerminalColors]
        );
        assert_eq!(
            filter_settings_categories("osc52"),
            vec![SettingsCategory::TerminalBehavior]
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
            vec![SettingsCategory::Keyboard]
        );

        // Vietnamese queries
        assert_eq!(
            filter_settings_categories("phông chữ"),
            vec![SettingsCategory::TerminalText]
        );
        assert_eq!(
            filter_settings_categories("bảng màu"),
            vec![SettingsCategory::TerminalColors]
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
            vec![SettingsCategory::Keyboard]
        );

        // Accented Vietnamese stays exact (`"màu"` does not collide with `"lấy mẫu"`).
        assert_eq!(
            filter_settings_categories("màu"),
            vec![SettingsCategory::TerminalColors]
        );

        // Unaccented Vietnamese queries (`mục 23`)
        assert_eq!(
            filter_settings_categories("phim tat"),
            vec![SettingsCategory::Keyboard]
        );
        assert!(filter_settings_categories("mau").contains(&SettingsCategory::TerminalColors));
        assert_eq!(
            filter_settings_categories("mau sac"),
            vec![SettingsCategory::TerminalColors]
        );
        assert_eq!(
            filter_settings_categories("dong bo"),
            vec![SettingsCategory::Sync]
        );
        assert_eq!(
            filter_settings_categories("kho bi mat"),
            vec![SettingsCategory::BackupAndVault]
        );
        assert_eq!(
            filter_settings_categories("giam sat"),
            vec![SettingsCategory::Monitor]
        );
        assert_eq!(
            filter_settings_categories("phong chu"),
            vec![SettingsCategory::TerminalText]
        );
        assert_eq!(
            filter_settings_categories("ctrl+shift+p"),
            vec![SettingsCategory::Keyboard]
        );
    }

    #[test]
    fn narrow_settings_viewport_collapses_sub_sidebar_into_horizontal_strip() {
        // 940px window with 216px expanded main sidebar -> 724px available -> compact strip.
        assert!(is_compact_settings_layout(724.0));
        // 1040px window with 216px expanded main sidebar -> 824px available -> vertical sub-sidebar.
        assert!(!is_compact_settings_layout(824.0));
        // Exact boundary check.
        assert!(is_compact_settings_layout(
            SETTINGS_COMPACT_WIDTH_THRESHOLD_PX - 1.0
        ));
        assert!(!is_compact_settings_layout(
            SETTINGS_COMPACT_WIDTH_THRESHOLD_PX
        ));
    }
}
