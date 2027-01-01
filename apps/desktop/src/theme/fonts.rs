//! Terminal font discovery, canonical Nerd Font matching, smart glyph fallback chains,
//! and paired top-to-bottom dropdown options for `Settings -> Text` and GPU terminal rendering.

use std::collections::HashSet;

use gpui_kit::component::h_flex;
use gpui_kit::component::select::SelectItem;
use gpui_kit::{
    AnyElement, App, FontFallbacks, FontWeight, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};

use super::{FONT_AXIS_PX, FONT_HELP_PX, MONO_FONT_FAMILY, RADIUS_XS, UiPalette};

/// Curated terminal font preset entry used to build a predictable paired top-to-bottom
/// dropdown list (each coding family paired with its Nerd Font variant right underneath).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CuratedFontPreset {
    pub family: &'static str,
    pub is_nerd_font: bool,
    pub always_listed: bool,
}

/// Ordered catalog pairing popular coding monospace families with their Nerd Font variants.
pub const CURATED_TERMINAL_FONTS: &[CuratedFontPreset] = &[
    // JetBrains Mono pair
    CuratedFontPreset {
        family: MONO_FONT_FAMILY,
        is_nerd_font: false,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "JetBrainsMono Nerd Font",
        is_nerd_font: true,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "JetBrainsMono Nerd Font Mono",
        is_nerd_font: true,
        always_listed: false,
    },
    // Maple Mono pair
    CuratedFontPreset {
        family: "Maple Mono",
        is_nerd_font: false,
        always_listed: false,
    },
    CuratedFontPreset {
        family: "Maple Mono NF",
        is_nerd_font: true,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "Maple Mono NF CN",
        is_nerd_font: true,
        always_listed: false,
    },
    // Cascadia / Caskaydia pair
    CuratedFontPreset {
        family: "Cascadia Code",
        is_nerd_font: false,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "Cascadia Mono",
        is_nerd_font: false,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "CaskaydiaCove Nerd Font",
        is_nerd_font: true,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "CaskaydiaMono Nerd Font",
        is_nerd_font: true,
        always_listed: false,
    },
    // Fira Code pair
    CuratedFontPreset {
        family: "Fira Code",
        is_nerd_font: false,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "FiraCode Nerd Font",
        is_nerd_font: true,
        always_listed: true,
    },
    // Meslo
    CuratedFontPreset {
        family: "MesloLGS NF",
        is_nerd_font: true,
        always_listed: true,
    },
    // Hack pair
    CuratedFontPreset {
        family: "Hack",
        is_nerd_font: false,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "Hack Nerd Font",
        is_nerd_font: true,
        always_listed: true,
    },
    // Iosevka pair
    CuratedFontPreset {
        family: "Iosevka",
        is_nerd_font: false,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "Iosevka Nerd Font",
        is_nerd_font: true,
        always_listed: true,
    },
    // Classic system & coding monospace families
    CuratedFontPreset {
        family: "Consolas",
        is_nerd_font: false,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "Source Code Pro",
        is_nerd_font: false,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "IBM Plex Mono",
        is_nerd_font: false,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "Ubuntu Mono",
        is_nerd_font: false,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "DejaVu Sans Mono",
        is_nerd_font: false,
        always_listed: true,
    },
    CuratedFontPreset {
        family: "Liberation Mono",
        is_nerd_font: false,
        always_listed: false,
    },
    CuratedFontPreset {
        family: "SF Mono",
        is_nerd_font: false,
        always_listed: false,
    },
    CuratedFontPreset {
        family: "Menlo",
        is_nerd_font: false,
        always_listed: false,
    },
];

const SYMBOL_NERD_FONT_PACKS: &[&str] = &["Symbols Nerd Font Mono", "Symbols Nerd Font"];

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

/// One selectable font option rendered inside the `Settings -> Text` dropdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFontOption {
    pub family: String,
    pub is_builtin: bool,
    pub is_installed: bool,
    pub is_nerd_font: bool,
}

impl SelectItem for TerminalFontOption {
    type Value = String;

    fn title(&self) -> SharedString {
        SharedString::from(self.family.clone())
    }

    fn display_title(&self) -> Option<AnyElement> {
        let mut label = div().whitespace_nowrap().child(self.family.clone());
        if self.is_installed {
            label = label.font_family(self.family.clone());
        }
        Some(label.into_any_element())
    }

    fn render(&self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        let mut name_div = div()
            .text_size(px(FONT_HELP_PX))
            .text_color(if self.is_installed {
                palette.ink_primary
            } else {
                palette.ink_tertiary
            })
            .whitespace_nowrap()
            .child(self.family.clone());
        if self.is_installed {
            name_div = name_div.font_family(self.family.clone());
        }

        let mut row = h_flex().items_center().gap(px(6.0)).child(name_div);
        if self.is_nerd_font {
            row = row.child(
                div()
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
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(RADIUS_XS))
                    .bg(palette.control_fill)
                    .text_size(px(FONT_AXIS_PX))
                    .text_color(palette.ink_secondary)
                    .child("Built-in"),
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
    if is_nerd_font_family(trimmed) {
        return true;
    }
    if CURATED_TERMINAL_FONTS
        .iter()
        .any(|preset| preset.family.eq_ignore_ascii_case(trimmed))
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

/// Resolve a user-configured font name to its canonical installed/bundled family name.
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

    // 1. Exact case-insensitive match against installed fonts or bundled JetBrains Mono.
    if let Some(exact) = installed_fonts
        .iter()
        .find(|name| name.eq_ignore_ascii_case(trimmed))
    {
        return Some(exact.clone());
    }
    if trimmed.eq_ignore_ascii_case(MONO_FONT_FAMILY) {
        return Some(MONO_FONT_FAMILY.to_string());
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
        if compact_alnum_key(MONO_FONT_FAMILY) == requested_compact {
            return Some(MONO_FONT_FAMILY.to_string());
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
/// When `configured_family` is not installed on this device, rendering falls back to Torii's
/// bundled `JetBrains Mono` rather than a proportional system UI font so terminal columns stay
/// strictly aligned, while preserving `configured_family` for user visibility and cross-device sync.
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
    let is_builtin = primary_family.eq_ignore_ascii_case(MONO_FONT_FAMILY);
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

    // 1. Add up to `MAX_NERD_FALLBACK_FONTS` installed Nerd Font packs (starting with
    // symbol-only packs, then curated Nerd Fonts like Maple Mono NF, then any other OS NF).
    let mut nerd_fallbacks: Vec<String> = Vec::new();
    for pack in SYMBOL_NERD_FONT_PACKS {
        if nerd_fallbacks.len() >= MAX_NERD_FALLBACK_FONTS {
            break;
        }
        push_if_installed(pack, &mut nerd_fallbacks);
    }
    for preset in CURATED_TERMINAL_FONTS.iter().filter(|p| p.is_nerd_font) {
        if nerd_fallbacks.len() >= MAX_NERD_FALLBACK_FONTS {
            break;
        }
        push_if_installed(preset.family, &mut nerd_fallbacks);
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
        nerd_fallbacks.first().cloned()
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

/// Build the unified, top-to-bottom paired dropdown list for `Settings -> Text` along with
/// the index of the currently active font family.
///
/// Follows the natural paired sequence (`JetBrains Mono` -> `JetBrainsMono Nerd Font` ->
/// `Maple Mono NF` -> `Cascadia Code` -> `Cascadia Mono` -> `CaskaydiaCove Nerd Font` -> ...),
/// appends any additional monospace or Nerd Fonts installed on the OS alphabetically, and ensures
/// `active_family` is always represented in the list.
pub fn build_terminal_font_dropdown_list(
    installed_fonts: &[String],
    active_family: &str,
) -> (Vec<TerminalFontOption>, Option<usize>) {
    let mut options: Vec<TerminalFontOption> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // 1. Paired curated list in predictable top-to-bottom order.
    for preset in CURATED_TERMINAL_FONTS {
        let is_builtin = preset.family.eq_ignore_ascii_case(MONO_FONT_FAMILY);
        let installed_exact = installed_fonts
            .iter()
            .find(|name| name.eq_ignore_ascii_case(preset.family))
            .cloned();
        let is_installed = is_builtin || installed_exact.is_some();
        if !preset.always_listed && !is_installed {
            continue;
        }
        let family = installed_exact.unwrap_or_else(|| preset.family.to_string());
        if seen.insert(family.to_ascii_lowercase()) {
            options.push(TerminalFontOption {
                family,
                is_builtin,
                is_installed,
                is_nerd_font: preset.is_nerd_font,
            });
        }
    }

    // 2. Any additional monospace or Nerd Fonts installed on the OS (sorted alphabetically).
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
                is_builtin: false,
                is_installed: true,
                is_nerd_font: is_nerd_font_family(name),
            });
        }
    }

    // 3. Guarantee the currently configured family appears so the dropdown reflects persisted state.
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
            is_builtin: canonical_active.eq_ignore_ascii_case(MONO_FONT_FAMILY),
            is_installed,
            is_nerd_font: is_nerd_font_family(&canonical_active),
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
            "Global Monospace".into(),
            "JetBrains Mono".into(),
            "Maple Mono NF".into(),
            "Segoe UI".into(),
            "Victor Mono".into(),
        ]
    }

    #[test]
    fn nerd_font_detection_matches_variants_without_false_positives() {
        assert!(is_nerd_font_family("Maple Mono NF"));
        assert!(is_nerd_font_family("Maple Mono NF CN"));
        assert!(is_nerd_font_family("MesloLGS NF"));
        assert!(is_nerd_font_family("JetBrainsMono Nerd Font"));
        assert!(is_nerd_font_family("CaskaydiaCove NFM"));
        assert!(is_nerd_font_family("Symbols Nerd Font Mono"));

        assert!(!is_nerd_font_family("JetBrains Mono"));
        assert!(!is_nerd_font_family("Cascadia Code"));
        assert!(!is_nerd_font_family("Consolas"));
        assert!(!is_nerd_font_family("Info Sans"));
        assert!(!is_nerd_font_family("Configure Mono"));
    }

    #[test]
    fn fuzzy_resolution_normalizes_case_spacing_and_nerd_shorthand() {
        let installed = sample_windows_fonts();
        assert_eq!(
            resolve_installed_font_family("maple mono nf", &installed).as_deref(),
            Some("Maple Mono NF")
        );
        assert_eq!(
            resolve_installed_font_family("MapleMono NF", &installed).as_deref(),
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
            resolve_installed_font_family("cascadiacode", &installed).as_deref(),
            Some("Cascadia Code")
        );

        let linux_fonts = vec![
            "DejaVu Sans Mono".into(),
            "JetBrainsMono Nerd Font".into(),
            "Symbols Nerd Font Mono".into(),
        ];
        assert_eq!(
            resolve_installed_font_family("JetBrainsMono NF", &linux_fonts).as_deref(),
            Some("JetBrainsMono Nerd Font")
        );
        // Non-NF request must not accidentally jump to an NF family.
        assert_eq!(
            resolve_installed_font_family("JetBrains Mono", &linux_fonts).as_deref(),
            Some("JetBrains Mono")
        );
        assert_eq!(
            resolve_installed_font_family("Unknown Font", &installed),
            None
        );
    }

    #[test]
    fn resolved_spec_adds_installed_nerd_font_fallback_and_keeps_missing_fonts_monospace() {
        let installed = sample_windows_fonts();

        // Built-in JetBrains Mono automatically picks up Maple Mono NF for Nerd Font glyphs.
        let jb = resolve_terminal_font_spec("JetBrains Mono", &installed);
        assert_eq!(jb.primary_family, "JetBrains Mono");
        assert!(jb.matched_installed);
        assert!(jb.is_builtin);
        assert!(!jb.is_nerd_font);
        assert_eq!(jb.nerd_font_fallback.as_deref(), Some("Maple Mono NF"));
        let fallbacks = jb
            .fallbacks
            .as_ref()
            .expect("fallback stack should include installed Nerd Font");
        assert_eq!(
            fallbacks.fallback_list().first().map(String::as_str),
            Some("Maple Mono NF")
        );

        // Selecting Maple Mono NF renders natively without duplicating itself in fallbacks.
        let maple = resolve_terminal_font_spec("MapleMono-NF", &installed);
        assert_eq!(maple.primary_family, "Maple Mono NF");
        assert!(maple.matched_installed);
        assert!(!maple.is_builtin);
        assert!(maple.is_nerd_font);
        assert_eq!(maple.nerd_font_fallback, None);
        assert!(
            maple
                .fallbacks
                .as_ref()
                .is_some_and(|fb| !fb.fallback_list().iter().any(|f| f == "Maple Mono NF"))
        );

        // Missing font stays monospace by falling back to bundled JetBrains Mono + Maple Mono NF.
        let missing = resolve_terminal_font_spec("FiraCode Nerd Font", &installed);
        assert_eq!(missing.configured_family, "FiraCode Nerd Font");
        assert_eq!(missing.primary_family, "JetBrains Mono");
        assert!(!missing.matched_installed);
        assert_eq!(missing.nerd_font_fallback.as_deref(), Some("Maple Mono NF"));
    }

    #[test]
    fn dropdown_list_keeps_paired_top_to_bottom_order_and_marks_installed_status() {
        let installed = sample_windows_fonts();
        let (options, selected) = build_terminal_font_dropdown_list(&installed, "MapleMono-NF");

        let names: Vec<&str> = options.iter().map(|opt| opt.family.as_str()).collect();
        // Paired sequence: JetBrains Mono -> JetBrainsMono Nerd Font -> Maple Mono NF -> Cascadia ...
        assert_eq!(names[0], "JetBrains Mono");
        assert_eq!(names[1], "JetBrainsMono Nerd Font");
        assert_eq!(names[2], "Maple Mono NF");
        assert_eq!(names[3], "Cascadia Code");
        assert_eq!(names[4], "Cascadia Mono");
        assert_eq!(names[5], "CaskaydiaCove Nerd Font");

        // Selected index resolves normalized active font cleanly.
        assert_eq!(selected, Some(2));

        // Installed flags match OS inventory; extra OS mono fonts are included while composite/UI fonts are filtered out.
        assert!(options[0].is_builtin && options[0].is_installed);
        assert!(!options[1].is_installed && options[1].is_nerd_font);
        assert!(options[2].is_installed && options[2].is_nerd_font);
        assert!(names.contains(&"Victor Mono"));
        assert!(!names.contains(&"Global Monospace"));
        assert!(!names.contains(&"Arial"));
        assert!(!names.contains(&"Segoe UI"));

        // Search helper supports compact queries and NF shorthand.
        assert!(options[2].matches("maple"));
        assert!(options[2].matches("maplemono"));
        assert!(options[2].matches("nf"));
        assert!(!options[0].matches("nf"));

        // Unlisted synced custom font is preserved at the end and selected cleanly.
        let (custom_opts, custom_idx) =
            build_terminal_font_dropdown_list(&installed, "PragmataPro Liga");
        assert_eq!(
            custom_idx
                .and_then(|ix| custom_opts.get(ix))
                .map(|o| o.family.as_str()),
            Some("PragmataPro Liga")
        );
    }
}
