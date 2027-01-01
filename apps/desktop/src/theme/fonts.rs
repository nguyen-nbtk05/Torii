//! Terminal font discovery, canonical Nerd Font matching, smart glyph fallback chains,
//! and curated font picker catalogs for `Settings -> Text` and GPU terminal rendering.

use std::collections::HashSet;

use gpui_kit::FontFallbacks;

use super::MONO_FONT_FAMILY;

/// Curated terminal font preset entry used to rank installed OS fonts and surface popular
/// Nerd Fonts and coding monospace typefaces in `Settings -> Text`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CuratedFontPreset {
    pub family: &'static str,
    pub is_nerd_font: bool,
    pub show_when_uninstalled: bool,
}

/// Ordered catalog of curated monospace and Nerd Font families.
///
/// Bundled `JetBrains Mono` is always available; installed OS matches are promoted to the
/// active one-click picker, while uninstalled high-value presets remain discoverable.
pub const CURATED_TERMINAL_FONTS: &[CuratedFontPreset] = &[
    CuratedFontPreset {
        family: MONO_FONT_FAMILY,
        is_nerd_font: false,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "Maple Mono NF",
        is_nerd_font: true,
        show_when_uninstalled: true,
    },
    CuratedFontPreset {
        family: "Maple Mono NF CN",
        is_nerd_font: true,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "Maple Mono",
        is_nerd_font: false,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "JetBrainsMono Nerd Font",
        is_nerd_font: true,
        show_when_uninstalled: true,
    },
    CuratedFontPreset {
        family: "JetBrainsMono Nerd Font Mono",
        is_nerd_font: true,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "CaskaydiaCove Nerd Font",
        is_nerd_font: true,
        show_when_uninstalled: true,
    },
    CuratedFontPreset {
        family: "CaskaydiaMono Nerd Font",
        is_nerd_font: true,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "MesloLGS NF",
        is_nerd_font: true,
        show_when_uninstalled: true,
    },
    CuratedFontPreset {
        family: "FiraCode Nerd Font",
        is_nerd_font: true,
        show_when_uninstalled: true,
    },
    CuratedFontPreset {
        family: "Hack Nerd Font",
        is_nerd_font: true,
        show_when_uninstalled: true,
    },
    CuratedFontPreset {
        family: "Iosevka Nerd Font",
        is_nerd_font: true,
        show_when_uninstalled: true,
    },
    CuratedFontPreset {
        family: "Cascadia Code",
        is_nerd_font: false,
        show_when_uninstalled: true,
    },
    CuratedFontPreset {
        family: "Cascadia Mono",
        is_nerd_font: false,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "Fira Code",
        is_nerd_font: false,
        show_when_uninstalled: true,
    },
    CuratedFontPreset {
        family: "Consolas",
        is_nerd_font: false,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "Source Code Pro",
        is_nerd_font: false,
        show_when_uninstalled: true,
    },
    CuratedFontPreset {
        family: "IBM Plex Mono",
        is_nerd_font: false,
        show_when_uninstalled: true,
    },
    CuratedFontPreset {
        family: "Hack",
        is_nerd_font: false,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "Iosevka",
        is_nerd_font: false,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "Ubuntu Mono",
        is_nerd_font: false,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "DejaVu Sans Mono",
        is_nerd_font: false,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "Liberation Mono",
        is_nerd_font: false,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "SF Mono",
        is_nerd_font: false,
        show_when_uninstalled: false,
    },
    CuratedFontPreset {
        family: "Menlo",
        is_nerd_font: false,
        show_when_uninstalled: false,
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
const MAX_UNINSTALLED_PRESETS: usize = 8;

/// One selectable font pill rendered inside `Settings -> Text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFontOption {
    pub family: String,
    pub is_builtin: bool,
    pub is_installed: bool,
    pub is_nerd_font: bool,
}

/// Split font picker catalog separating immediately usable installed/built-in fonts
/// from recommended uninstalled presets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFontCatalog {
    pub available: Vec<TerminalFontOption>,
    pub recommended_presets: Vec<TerminalFontOption>,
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

/// Build the `Settings -> Text` font picker catalog from GPUI's discovered fonts.
///
/// `available` always starts with bundled `JetBrains Mono`, followed by installed Nerd Fonts
/// (promoting curated fonts like `Maple Mono NF` first), and then installed monospace fonts.
/// `recommended_presets` surfaces popular uninstalled Nerd Fonts and coding typefaces.
pub fn build_terminal_font_catalog(installed_fonts: &[String]) -> TerminalFontCatalog {
    let mut available: Vec<TerminalFontOption> = Vec::new();
    let mut seen_available: HashSet<String> = HashSet::new();

    // Always list bundled JetBrains Mono first.
    seen_available.insert(MONO_FONT_FAMILY.to_ascii_lowercase());
    available.push(TerminalFontOption {
        family: MONO_FONT_FAMILY.to_string(),
        is_builtin: true,
        is_installed: true,
        is_nerd_font: false,
    });

    // Curated installed Nerd Fonts first (so Maple Mono NF, JetBrainsMono Nerd Font, etc. shine).
    for preset in CURATED_TERMINAL_FONTS.iter().filter(|p| p.is_nerd_font) {
        if let Some(exact) = installed_fonts
            .iter()
            .find(|name| name.eq_ignore_ascii_case(preset.family))
            && seen_available.insert(exact.to_ascii_lowercase())
        {
            available.push(TerminalFontOption {
                family: exact.clone(),
                is_builtin: false,
                is_installed: true,
                is_nerd_font: true,
            });
        }
    }

    // Remaining installed OS Nerd Fonts (sorted alphabetically).
    let mut extra_nerd: Vec<&String> = installed_fonts
        .iter()
        .filter(|name| {
            is_nerd_font_family(name)
                && !is_symbol_only_nerd_font(name)
                && !seen_available.contains(&name.to_ascii_lowercase())
        })
        .collect();
    extra_nerd.sort_by_key(|name| name.to_ascii_lowercase());
    for name in extra_nerd {
        if seen_available.insert(name.to_ascii_lowercase()) {
            available.push(TerminalFontOption {
                family: name.clone(),
                is_builtin: false,
                is_installed: true,
                is_nerd_font: true,
            });
        }
    }

    // Curated installed non-NF monospace fonts (Cascadia Code, Cascadia Mono, Consolas, etc.).
    for preset in CURATED_TERMINAL_FONTS.iter().filter(|p| !p.is_nerd_font) {
        if let Some(exact) = installed_fonts
            .iter()
            .find(|name| name.eq_ignore_ascii_case(preset.family))
            && seen_available.insert(exact.to_ascii_lowercase())
        {
            available.push(TerminalFontOption {
                family: exact.clone(),
                is_builtin: false,
                is_installed: true,
                is_nerd_font: false,
            });
        }
    }

    // Any other installed OS monospace coding fonts (sorted alphabetically).
    let mut extra_mono: Vec<&String> = installed_fonts
        .iter()
        .filter(|name| {
            is_terminal_monospace_candidate(name)
                && !seen_available.contains(&name.to_ascii_lowercase())
        })
        .collect();
    extra_mono.sort_by_key(|name| name.to_ascii_lowercase());
    for name in extra_mono {
        if seen_available.insert(name.to_ascii_lowercase()) {
            available.push(TerminalFontOption {
                family: name.clone(),
                is_builtin: false,
                is_installed: true,
                is_nerd_font: is_nerd_font_family(name),
            });
        }
    }

    // Uninstalled popular presets for discovery or cross-device synced configs.
    let mut recommended_presets: Vec<TerminalFontOption> = Vec::new();
    for preset in CURATED_TERMINAL_FONTS
        .iter()
        .filter(|p| p.show_when_uninstalled)
    {
        if recommended_presets.len() >= MAX_UNINSTALLED_PRESETS {
            break;
        }
        if !seen_available.contains(&preset.family.to_ascii_lowercase()) {
            recommended_presets.push(TerminalFontOption {
                family: preset.family.to_string(),
                is_builtin: false,
                is_installed: false,
                is_nerd_font: preset.is_nerd_font,
            });
        }
    }

    TerminalFontCatalog {
        available,
        recommended_presets,
    }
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
    fn catalog_ranks_builtin_then_installed_nerd_fonts_and_filters_composite_fonts() {
        let installed = sample_windows_fonts();
        let catalog = build_terminal_font_catalog(&installed);

        let available_names: Vec<&str> = catalog
            .available
            .iter()
            .map(|opt| opt.family.as_str())
            .collect();
        assert_eq!(
            available_names,
            vec![
                "JetBrains Mono",
                "Maple Mono NF",
                "Cascadia Code",
                "Cascadia Mono",
                "Consolas",
            ]
        );
        assert!(catalog.available[0].is_builtin);
        assert!(catalog.available[1].is_nerd_font);
        assert!(!available_names.contains(&"Global Monospace"));
        assert!(!available_names.contains(&"Arial"));
        assert!(!available_names.contains(&"Segoe UI"));

        // Uninstalled curated presets exclude fonts already available on the device.
        let recommended_names: Vec<&str> = catalog
            .recommended_presets
            .iter()
            .map(|opt| opt.family.as_str())
            .collect();
        assert!(!recommended_names.contains(&"Maple Mono NF"));
        assert!(!recommended_names.contains(&"Cascadia Code"));
        assert!(recommended_names.contains(&"JetBrainsMono Nerd Font"));
        assert!(recommended_names.contains(&"MesloLGS NF"));
        assert!(catalog.recommended_presets.len() <= MAX_UNINSTALLED_PRESETS);
    }
}
