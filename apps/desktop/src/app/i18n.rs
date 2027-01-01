//! Embedded `en` / `vi` localization catalog loader with runtime switching and parity tests.

use std::collections::BTreeMap;

use domain::model::UiLocale;

const EN_CATALOG_TOML: &str = include_str!("../../../../assets/locales/en.toml");
const VI_CATALOG_TOML: &str = include_str!("../../../../assets/locales/vi.toml");

type LocaleTable = BTreeMap<String, BTreeMap<String, String>>;

/// Runtime localization handle serving UI strings for the active [`UiLocale`].
#[derive(Debug, Clone)]
pub struct I18n {
    locale: UiLocale,
    en: LocaleTable,
    vi: LocaleTable,
}

impl Default for I18n {
    fn default() -> Self {
        Self::new(UiLocale::En)
    }
}

impl I18n {
    /// Load both embedded localization catalogs and select `locale`.
    pub fn new(locale: UiLocale) -> Self {
        let en = parse_catalog(EN_CATALOG_TOML);
        let vi = parse_catalog(VI_CATALOG_TOML);
        Self { locale, en, vi }
    }

    /// Return the currently active interface locale.
    pub fn locale(&self) -> UiLocale {
        self.locale
    }

    /// Switch the active interface locale immediately.
    pub fn set_locale(&mut self, locale: UiLocale) {
        self.locale = locale;
    }

    /// Look up a localized string by TOML section and key, falling back to English.
    pub fn text<'a>(&'a self, section: &str, key: &'a str) -> &'a str {
        let active = match self.locale {
            UiLocale::En => &self.en,
            UiLocale::Vi => &self.vi,
        };
        active
            .get(section)
            .and_then(|entries| entries.get(key))
            .or_else(|| self.en.get(section).and_then(|entries| entries.get(key)))
            .map(String::as_str)
            .unwrap_or(key)
    }

    /// Format a localized template string replacing `{name}` placeholders.
    pub fn format(&self, section: &str, key: &str, replacements: &[(&str, &str)]) -> String {
        let mut rendered = self.text(section, key).to_string();
        for (name, value) in replacements {
            let token = format!("{{{name}}}");
            rendered = rendered.replace(&token, value);
        }
        rendered
    }
}

fn parse_catalog(source: &str) -> LocaleTable {
    toml::from_str(source).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn collect_keys(table: &LocaleTable) -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        for (section, entries) in table {
            for key in entries.keys() {
                keys.insert(format!("{section}.{key}"));
            }
        }
        keys
    }

    fn extract_placeholders(value: &str) -> BTreeSet<String> {
        let mut tokens = BTreeSet::new();
        let mut rest = value;
        while let Some(open) = rest.find('{') {
            let after_open = &rest[open + 1..];
            let Some(close) = after_open.find('}') else {
                break;
            };
            tokens.insert(after_open[..close].to_string());
            rest = &after_open[close + 1..];
        }
        tokens
    }

    #[test]
    fn en_and_vi_catalogs_have_full_key_and_placeholder_parity() {
        let en: LocaleTable = toml::from_str(EN_CATALOG_TOML).expect("valid en.toml");
        let vi: LocaleTable = toml::from_str(VI_CATALOG_TOML).expect("valid vi.toml");
        let en_keys = collect_keys(&en);
        let vi_keys = collect_keys(&vi);
        assert_eq!(
            en_keys, vi_keys,
            "locale catalogs must share identical keys"
        );

        for (section, entries) in &en {
            for (key, en_value) in entries {
                let vi_value = &vi[section][key];
                assert_eq!(
                    extract_placeholders(en_value),
                    extract_placeholders(vi_value),
                    "placeholder mismatch for {section}.{key}"
                );
            }
        }

        let mut i18n = I18n::new(UiLocale::En);
        assert_eq!(i18n.text("nav", "servers"), "Servers");
        i18n.set_locale(UiLocale::Vi);
        assert_eq!(i18n.text("nav", "servers"), "Máy chủ");
        assert!(
            i18n.format("terminal", "paste_message", &[("lines", "5")])
                .contains('5')
        );
        for required_section in ["remote_desktop", "backup", "vault", "sync"] {
            assert!(
                en.contains_key(required_section),
                "missing localization section '{required_section}'"
            );
        }
        assert_eq!(i18n.text("workspace", "remote_desktop"), "Màn hình từ xa");
    }
}
