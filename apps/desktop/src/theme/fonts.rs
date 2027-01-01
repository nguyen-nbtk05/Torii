//! Terminal font discovery, built-in Nerd Font symbol routing, canonical family matching,
//! and paired top-to-bottom dropdown options for `Settings -> Text` and GPU terminal rendering.

use std::collections::HashSet;

use gpui_kit::component::h_flex;
use gpui_kit::component::select::SelectItem;
use gpui_kit::{
    AnyElement, App, FontFallbacks, FontWeight, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};

use super::{
    BUNDLED_TERMINAL_FAMILIES, FONT_AXIS_PX, FONT_HELP_PX, MONO_FONT_FAMILY, RADIUS_XS,
    SYMBOLS_NERD_FONT_FAMILY, UiPalette,
};

/// Ordered catalog pairing bundled and popular OS coding monospace families with their
/// Nerd Font variants right underneath each family.
///
/// Only fonts that are actually available (bundled inside Torii or installed on the user's OS)
/// are listed in the dropdown so every selectable entry works immediately without manual setup.
pub const CURATED_TERMINAL_FONT_ORDER: &[&str] = &[
    // JetBrains Mono pair (built-in)
    MONO_FONT_FAMILY,
    "JetBrainsMono Nerd Font",
    "JetBrainsMono Nerd Font Mono",
    // Maple Mono pair (built-in)
    "Maple Mono",
    "Maple Mono NF",
    "Maple Mono NF CN",
    // Cascadia / Caskaydia pair (Windows built-in + NF)
    "Cascadia Code",
    "Cascadia Mono",
    "CaskaydiaCove Nerd Font",
    "CaskaydiaMono Nerd Font",
    // Fira Code pair (built-in)
    "Fira Code",
    "FiraCode Nerd Font",
    // Hack pair (built-in)
    "Hack",
    "Hack Nerd Font",
    // IBM Plex Mono pair (built-in)
    "IBM Plex Mono",
    "BlexMono Nerd Font",
    // Other popular coding & system monospace families
    "MesloLGS NF",
    "Iosevka",
    "Iosevka Nerd Font",
    "Consolas",
    "Source Code Pro",
    "Ubuntu Mono",
    "DejaVu Sans Mono",
    "Liberation Mono",
    "SF Mono",
    "Menlo",
];

const SYMBOL_NERD_FONT_PACKS: &[&str] = &[SYMBOLS_NERD_FONT_FAMILY, "Symbols Nerd Font"];

const OS_MONOSPACE_FALLBACKS: &[&str] = &[
    "Cascadia Mono",
    "Cascadia Code",
    "Consolas",
    "DejaVu Sans Mono",
    "Liberation Mono",
    "Noto Sans Mono",
    "Menlo",
    "SF Mono",
    "Courier New",
];

const MAX_NERD_FALLBACK_FONTS: usize = 3;
const MAX_MONO_FALLBACK_FONTS: usize = 3;

/// Return `true` when `family` is one of the coding monospace families bundled inside Torii.
pub fn is_bundled_terminal_font(family: &str) -> bool {
    let trimmed = family.trim();
    BUNDLED_TERMINAL_FAMILIES
        .iter()
        .any(|bundled| bundled.eq_ignore_ascii_case(trimmed))
}

/// Return `true` when `ch` belongs to the Nerd Font v3 icon ranges (Private Use Area BMP,
/// Supplementary PUA-A Material Design Icons, IEC power symbols, and Octicon heavy marks)
/// that should be routed to Torii's bundled `Symbols Nerd Font Mono` when the primary font
/// is not itself a Nerd Font.
pub const fn is_nerd_font_symbol_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{23FB}'..='\u{23FE}'
            | '\u{2665}'
            | '\u{26A1}'
            | '\u{2B58}'
            | '\u{E000}'..='\u{F8FF}'
            | '\u{F0000}'..='\u{FFFFD}'
    )
}

/// One selectable font option rendered inside the `Settings -> Text` dropdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFontOption {
    pub family: String,
    pub is_builtin: bool,
    pub is_installed: bool,
    pub is_nerd_font: bool,
    pub builtin_label: SharedString,
}

impl SelectItem for TerminalFontOption {
    type Value = String;

    fn title(&self) -> SharedString {
        SharedString::from(self.family.clone())
    }

    fn display_title(&self) -> Option<AnyElement> {
        let mut label = div()
            .min_w(px(0.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .truncate()
            .child(self.family.clone());
        if self.is_installed {
            label = label.font_family(self.family.clone());
        }
        Some(label.into_any_element())
    }

    fn render(&self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        let mut name_div = div()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .truncate()
            .text_size(px(FONT_HELP_PX))
            .text_color(if self.is_installed {
                palette.ink_primary
            } else {
                palette.ink_tertiary
            })
            .child(self.family.clone());
        if self.is_installed {
            name_div = name_div.font_family(self.family.clone());
        }

        let mut row = h_flex()
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .items_center()
            .gap(px(6.0))
            .child(name_div);
        if self.is_nerd_font {
            row = row.child(
                div()
                    .flex_none()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(RADIUS_XS))
                    .bg(if self.is_installed {
                        palette.accent_fill
                    } else {
                        palette.control_fill
                    })
                    .text_size(px(FONT_AXIS_PX))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if self.is_installed {
                        palette.accent
                    } else {
                        palette.ink_tertiary
                    })
                    .child("NF"),
            );
        } else if self.is_builtin {
            row = row.child(
                div()
                    .flex_none()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(RADIUS_XS))
                    .bg(palette.control_fill)
                    .text_size(px(FONT_AXIS_PX))
                    .text_color(palette.ink_secondary)
                    .child(self.builtin_label.clone()),
            );
        }
        row
    }

    fn value(&self) -> &Self::Value {
        &self.family
    }

    fn matches(&self, query: &str) -> bool {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return true;
        }
        let lower = trimmed.to_ascii_lowercase();
        if self.family.to_ascii_lowercase().contains(&lower) {
            return true;
        }
        let compact_query = compact_alnum_key(trimmed);
        if !compact_query.is_empty() && compact_alnum_key(&self.family).contains(&compact_query) {
            return true;
        }
        self.is_nerd_font && (lower == "nf" || lower == "nerd" || lower == "nerd font")
    }
}

/// Effective terminal font configuration ready for GPU text shaping and Settings previews.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTerminalFont {
    pub configured_family: String,
    pub primary_family: String,
    pub matched_installed: bool,
    pub is_builtin: bool,
    pub is_nerd_font: bool,
    pub nerd_font_fallback: Option<String>,
    pub fallbacks: Option<FontFallbacks>,
}

fn compact_alnum_key(name: &str) -> String {
    name.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn expand_nerd_shorthand_key(name: &str) -> String {
    let mut expanded = Vec::new();
    for raw_token in name.split(|ch: char| ch.is_whitespace() || ch == '-' || ch == '_') {
        if raw_token.is_empty() {
            continue;
        }
        let lower = raw_token.to_ascii_lowercase();
        match lower.as_str() {
            "nf" => expanded.push("nerdfont".to_string()),
            "nfm" => expanded.push("nerdfontmono".to_string()),
            "nfp" => expanded.push("nerdfontpropo".to_string()),
            other => expanded.push(other.to_string()),
        }
    }
    expanded.concat()
}

/// Return `true` when `family` is a symbol-only Nerd Font pack (suitable for glyph fallback
/// rather than primary Latin monospace text).
pub fn is_symbol_only_nerd_font(family: &str) -> bool {
    let lower = family.trim().to_ascii_lowercase();
    lower.starts_with("symbols nerd font") || lower == "symbols nf"
}

/// Return `true` when `family` identifies a Nerd Font patched typeface.
pub fn is_nerd_font_family(family: &str) -> bool {
    let lower = family.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower.contains("nerd font") || lower.contains("nerdfont") {
        return true;
    }
    lower
        .split(|ch: char| ch.is_whitespace() || ch == '-' || ch == '_')
        .any(|token| matches!(token, "nf" | "nfm" | "nfp" | "nerd"))
}

/// Return `true` when an installed OS font family is a strong monospace or Nerd Font
/// candidate for terminal rendering (excluding Windows composite meta-fonts and pure symbol packs).
pub fn is_terminal_monospace_candidate(family: &str) -> bool {
    let trimmed = family.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("global ") || is_symbol_only_nerd_font(trimmed) {
        return false;
    }
    if is_nerd_font_family(trimmed) || is_bundled_terminal_font(trimmed) {
        return true;
    }
    if CURATED_TERMINAL_FONT_ORDER
        .iter()
        .any(|preset| preset.eq_ignore_ascii_case(trimmed))
    {
        return true;
    }

    const MONO_KEYWORDS: &[&str] = &[
        "mono",
        "code",
        "consolas",
        "courier",
        "menlo",
        "monaco",
        "iosevka",
        "inconsolata",
        "fira",
        "maple",
        "cascadia",
        "caskaydia",
        "meslo",
        "jetbrains",
        "victor",
        "sarasa",
        "fantasque",
        "monaspace",
        "commitmono",
        "0xproto",
        "lilex",
        "terminess",
        "agave",
        "mononoki",
        "pragmata",
        "cousine",
        "fixedsys",
        "lucida console",
        "anonymous pro",
        "hermit",
    ];
    if MONO_KEYWORDS.iter().any(|kw| lower.contains(kw)) {
        return true;
    }

    lower
        .split(|ch: char| ch.is_whitespace() || ch == '-' || ch == '_')
        .any(|token| token == "hack")
}

/// Resolve a user-configured font name to its canonical bundled or OS-installed family name.
///
/// Matches exact case-insensitive names first, then compact space/hyphen-insensitive forms
/// (such as `"MapleMono-NF"` -> `"Maple Mono NF"`), and finally Nerd Font shorthand aliases
/// (such as `"JetBrainsMono NF"` <-> `"JetBrainsMono Nerd Font"`).
pub fn resolve_installed_font_family(
    requested: &str,
    installed_fonts: &[String],
) -> Option<String> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return Some(MONO_FONT_FAMILY.to_string());
    }

    // 1. Exact case-insensitive match against installed OS fonts or Torii's bundled families.
    if let Some(exact) = installed_fonts
        .iter()
        .find(|name| name.eq_ignore_ascii_case(trimmed))
    {
        return Some(exact.clone());
    }
    if let Some(bundled) = BUNDLED_TERMINAL_FAMILIES
        .iter()
        .find(|name| name.eq_ignore_ascii_case(trimmed))
    {
        return Some((*bundled).to_string());
    }

    // 2. Compact alphanumeric match (ignores spaces, hyphens, underscores).
    let requested_compact = compact_alnum_key(trimmed);
    if !requested_compact.is_empty() {
        if let Some(compact_match) = installed_fonts
            .iter()
            .find(|name| compact_alnum_key(name) == requested_compact)
        {
            return Some(compact_match.clone());
        }
        if let Some(bundled_match) = BUNDLED_TERMINAL_FAMILIES
            .iter()
            .find(|name| compact_alnum_key(name) == requested_compact)
        {
            return Some((*bundled_match).to_string());
        }
    }

    // 3. Nerd Font shorthand equivalence (`NF` <-> `Nerd Font`, `NFM` <-> `Nerd Font Mono`).
    let requested_expanded = expand_nerd_shorthand_key(trimmed);
    if !requested_expanded.is_empty()
        && let Some(nerd_match) = installed_fonts
            .iter()
            .find(|name| expand_nerd_shorthand_key(name) == requested_expanded)
    {
        return Some(nerd_match.clone());
    }

    None
}

/// Resolve the effective primary terminal font family and smart Nerd Font / monospace fallback
/// stack from `configured_family` and the OS font inventory reported by GPUI's text system.
///
/// Every bundled and OS-installed font automatically gets Nerd Font v3 symbol coverage via
/// Torii's bundled `Symbols Nerd Font Mono` PUA run splitter (plus any OS-installed Nerd Font
/// fallbacks in DirectWrite/Fontconfig).
pub fn resolve_terminal_font_spec(
    configured_family: &str,
    installed_fonts: &[String],
) -> ResolvedTerminalFont {
    let trimmed = configured_family.trim();
    let configured = if trimmed.is_empty() {
        MONO_FONT_FAMILY.to_string()
    } else {
        trimmed.to_string()
    };

    let matched = resolve_installed_font_family(&configured, installed_fonts);
    let matched_installed = matched.is_some();
    let primary_family = matched.unwrap_or_else(|| MONO_FONT_FAMILY.to_string());
    let is_builtin = is_bundled_terminal_font(&primary_family);
    let is_nerd_font = is_nerd_font_family(&primary_family);

    let mut fallback_list: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(primary_family.to_ascii_lowercase());

    let mut push_if_installed = |candidate: &str, target: &mut Vec<String>| -> bool {
        let Some(exact) = installed_fonts
            .iter()
            .find(|name| name.eq_ignore_ascii_case(candidate))
        else {
            return false;
        };
        let key = exact.to_ascii_lowercase();
        if seen.insert(key) {
            target.push(exact.clone());
            true
        } else {
            false
        }
    };

    // 1. Add up to `MAX_NERD_FALLBACK_FONTS` installed Nerd Font packs.
    let mut nerd_fallbacks: Vec<String> = Vec::new();
    for pack in SYMBOL_NERD_FONT_PACKS {
        if nerd_fallbacks.len() >= MAX_NERD_FALLBACK_FONTS {
            break;
        }
        push_if_installed(pack, &mut nerd_fallbacks);
    }
    for family in CURATED_TERMINAL_FONT_ORDER
        .iter()
        .filter(|name| is_nerd_font_family(name))
    {
        if nerd_fallbacks.len() >= MAX_NERD_FALLBACK_FONTS {
            break;
        }
        push_if_installed(family, &mut nerd_fallbacks);
    }
    for installed in installed_fonts {
        if nerd_fallbacks.len() >= MAX_NERD_FALLBACK_FONTS {
            break;
        }
        if is_nerd_font_family(installed) {
            push_if_installed(installed, &mut nerd_fallbacks);
        }
    }

    let nerd_font_fallback = if is_nerd_font {
        None
    } else {
        nerd_fallbacks
            .first()
            .cloned()
            .or_else(|| Some(SYMBOLS_NERD_FONT_FAMILY.to_string()))
    };
    fallback_list.extend(nerd_fallbacks);

    // 2. Append up to `MAX_MONO_FALLBACK_FONTS` installed OS monospace fallbacks.
    let mut mono_added = 0usize;
    for candidate in OS_MONOSPACE_FALLBACKS {
        if mono_added >= MAX_MONO_FALLBACK_FONTS {
            break;
        }
        if push_if_installed(candidate, &mut fallback_list) {
            mono_added += 1;
        }
    }

    let fallbacks = (!fallback_list.is_empty()).then(|| FontFallbacks::from_fonts(fallback_list));

    ResolvedTerminalFont {
        configured_family: configured,
        primary_family,
        matched_installed,
        is_builtin,
        is_nerd_font,
        nerd_font_fallback,
        fallbacks,
    }
}

/// Build the unified, top-to-bottom paired dropdown list for `Settings -> Text` containing
/// ONLY fonts that are immediately usable on this machine (Torii's 5 bundled coding families
/// plus any installed OS monospace & Nerd Fonts), followed by `active_family` only if a synced
/// setting references a font not installed locally.
pub fn build_terminal_font_dropdown_list(
    installed_fonts: &[String],
    active_family: &str,
    builtin_label: &str,
) -> (Vec<TerminalFontOption>, Option<usize>) {
    let mut options: Vec<TerminalFontOption> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let builtin_badge = SharedString::from(builtin_label.to_string());

    // 1. Curated paired order — include every family that is bundled OR installed on this OS.
    for &preset in CURATED_TERMINAL_FONT_ORDER {
        let is_builtin = is_bundled_terminal_font(preset);
        let installed_exact = installed_fonts
            .iter()
            .find(|name| name.eq_ignore_ascii_case(preset))
            .cloned();
        if !is_builtin && installed_exact.is_none() {
            continue;
        }
        let family = installed_exact.unwrap_or_else(|| preset.to_string());
        if seen.insert(family.to_ascii_lowercase()) {
            options.push(TerminalFontOption {
                is_builtin,
                is_installed: true,
                is_nerd_font: is_nerd_font_family(&family),
                builtin_label: builtin_badge.clone(),
                family,
            });
        }
    }

    // 2. Any additional monospace or Nerd Fonts installed on this OS (sorted alphabetically).
    let mut extra_installed: Vec<&String> = installed_fonts
        .iter()
        .filter(|name| {
            is_terminal_monospace_candidate(name) && !seen.contains(&name.to_ascii_lowercase())
        })
        .collect();
    extra_installed.sort_by_key(|name| name.to_ascii_lowercase());
    for name in extra_installed {
        if seen.insert(name.to_ascii_lowercase()) {
            options.push(TerminalFontOption {
                family: name.clone(),
                is_builtin: is_bundled_terminal_font(name),
                is_installed: true,
                is_nerd_font: is_nerd_font_family(name),
                builtin_label: builtin_badge.clone(),
            });
        }
    }

    // 3. Preserve an unlisted synced custom font at the end so persisted state stays visible.
    let active_trimmed = active_family.trim();
    let canonical_active = if active_trimmed.is_empty() {
        MONO_FONT_FAMILY.to_string()
    } else {
        resolve_installed_font_family(active_trimmed, installed_fonts)
            .unwrap_or_else(|| active_trimmed.to_string())
    };
    if seen.insert(canonical_active.to_ascii_lowercase()) {
        let is_installed =
            resolve_installed_font_family(&canonical_active, installed_fonts).is_some();
        options.push(TerminalFontOption {
            is_builtin: is_bundled_terminal_font(&canonical_active),
            is_installed,
            is_nerd_font: is_nerd_font_family(&canonical_active),
            builtin_label: builtin_badge,
            family: canonical_active.clone(),
        });
    }

    let selected_index = options
        .iter()
        .position(|opt| opt.family.eq_ignore_ascii_case(&canonical_active));

    (options, selected_index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_windows_fonts() -> Vec<String> {
        vec![
            "Arial".into(),
            "Cascadia Code".into(),
            "Cascadia Mono".into(),
            "Consolas".into(),
            "Fira Code".into(),
            "Global Monospace".into(),
            "Hack".into(),
            "IBM Plex Mono".into(),
            "JetBrains Mono".into(),
            "Maple Mono".into(),
            "Maple Mono NF".into(),
            "Segoe UI".into(),
            "Symbols Nerd Font Mono".into(),
            "Victor Mono".into(),
        ]
    }

    #[test]
    fn nerd_font_detection_and_symbol_codepoint_ranges_are_accurate() {
        assert!(is_nerd_font_family("Maple Mono NF"));
        assert!(is_nerd_font_family("Maple Mono NF CN"));
        assert!(is_nerd_font_family("MesloLGS NF"));
        assert!(is_nerd_font_family("JetBrainsMono Nerd Font"));
        assert!(is_nerd_font_family("CaskaydiaCove NFM"));
        assert!(is_nerd_font_family("Symbols Nerd Font Mono"));

        assert!(!is_nerd_font_family("JetBrains Mono"));
        assert!(!is_nerd_font_family("Maple Mono"));
        assert!(!is_nerd_font_family("Cascadia Code"));
        assert!(!is_nerd_font_family("Info Sans"));

        // Powerline, folder, Windows logo, clock, Material Design, power symbols
        assert!(is_nerd_font_symbol_char('\u{e0b0}'));
        assert!(is_nerd_font_symbol_char('\u{e0a0}'));
        assert!(is_nerd_font_symbol_char('\u{e5ff}'));
        assert!(is_nerd_font_symbol_char('\u{f17a}'));
        assert!(is_nerd_font_symbol_char('\u{f017}'));
        assert!(is_nerd_font_symbol_char('\u{f024b}'));
        assert!(is_nerd_font_symbol_char('\u{23fb}'));

        // Normal ASCII, Vietnamese, and standard box-drawing stay on the primary coding font
        assert!(!is_nerd_font_symbol_char('A'));
        assert!(!is_nerd_font_symbol_char('ế'));
        assert!(!is_nerd_font_symbol_char('─'));
        assert!(!is_nerd_font_symbol_char(' '));
    }

    #[test]
    fn bundled_families_always_resolve_even_on_bare_os_without_extra_fonts() {
        let bare_os: Vec<String> = vec!["Segoe UI".into()];
        for &family in BUNDLED_TERMINAL_FAMILIES {
            let resolved = resolve_terminal_font_spec(family, &bare_os);
            assert_eq!(resolved.primary_family, family);
            assert!(resolved.matched_installed);
            assert!(resolved.is_builtin);
            assert_eq!(
                resolved.nerd_font_fallback.as_deref(),
                Some(SYMBOLS_NERD_FONT_FAMILY)
            );
        }

        let (options, selected) =
            build_terminal_font_dropdown_list(&bare_os, "Maple Mono", "Sẵn có");
        assert_eq!(options[0].builtin_label.as_ref(), "Sẵn có");
        let names: Vec<&str> = options.iter().map(|opt| opt.family.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "JetBrains Mono",
                "Maple Mono",
                "Fira Code",
                "Hack",
                "IBM Plex Mono"
            ]
        );
        assert_eq!(selected, Some(1));
        assert!(options.iter().all(|opt| opt.is_installed && opt.is_builtin));
    }

    #[test]
    fn dropdown_list_pairs_bundled_and_installed_os_fonts_without_dead_uninstalled_entries() {
        let installed = sample_windows_fonts();
        let (options, selected) =
            build_terminal_font_dropdown_list(&installed, "MapleMono-NF", "Built-in");

        let names: Vec<&str> = options.iter().map(|opt| opt.family.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "JetBrains Mono",
                "Maple Mono",
                "Maple Mono NF",
                "Cascadia Code",
                "Cascadia Mono",
                "Fira Code",
                "Hack",
                "IBM Plex Mono",
                "Consolas",
                "Victor Mono",
            ]
        );
        assert_eq!(selected, Some(2));
        // Every entry in the default dropdown is actually installed & usable (zero dead options).
        assert!(options.iter().all(|opt| opt.is_installed));
        // Symbol-only pack and composite/UI fonts never pollute primary font choices.
        assert!(!names.contains(&"Symbols Nerd Font Mono"));
        assert!(!names.contains(&"Global Monospace"));
        assert!(!names.contains(&"Segoe UI"));

        // Fuzzy search supports compact names and NF shorthand.
        assert!(options[2].matches("maple"));
        assert!(options[2].matches("maplemono"));
        assert!(options[2].matches("nf"));
        assert!(!options[0].matches("nf"));

        // Uninstalled synced custom font is preserved cleanly if explicitly persisted.
        let (custom_opts, custom_idx) =
            build_terminal_font_dropdown_list(&installed, "PragmataPro Liga", "Built-in");
        assert_eq!(
            custom_idx
                .and_then(|ix| custom_opts.get(ix))
                .map(|o| (o.family.as_str(), o.is_installed)),
            Some(("PragmataPro Liga", false))
        );
    }

    #[test]
    fn fuzzy_resolution_normalizes_case_spacing_and_nerd_shorthand() {
        let installed = sample_windows_fonts();
        assert_eq!(
            resolve_installed_font_family("maple mono nf", &installed).as_deref(),
            Some("Maple Mono NF")
        );
        assert_eq!(
            resolve_installed_font_family("MapleMono-NF", &installed).as_deref(),
            Some("Maple Mono NF")
        );
        assert_eq!(
            resolve_installed_font_family("Maple Mono Nerd Font", &installed).as_deref(),
            Some("Maple Mono NF")
        );
        assert_eq!(
            resolve_installed_font_family("firacode", &installed).as_deref(),
            Some("Fira Code")
        );
        assert_eq!(
            resolve_installed_font_family("Unknown Font", &installed),
            None
        );
    }
}
