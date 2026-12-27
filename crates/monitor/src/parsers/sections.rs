//! Splitter for `===TORII_SECTION:<name>===` delimited probe output.

use std::collections::BTreeMap;

const SECTION_PREFIX: &str = "===TORII_SECTION:";
const SECTION_SUFFIX: &str = "===";

/// Split probe output strictly on exact full-line section markers.
///
/// Any MOTD/profile noise before the first marker is ignored, `\r\n` line
/// endings are tolerated, and missing or empty sections simply stay absent
/// (or empty) in the returned map.
pub fn split_sections(text: &str) -> BTreeMap<String, String> {
    let mut sections: BTreeMap<String, String> = BTreeMap::new();
    let mut current: Option<String> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r').trim();
        if line.starts_with(SECTION_PREFIX) && line.ends_with(SECTION_SUFFIX) {
            let name = &line[SECTION_PREFIX.len()..line.len() - SECTION_SUFFIX.len()];
            if !name.is_empty() && !name.contains(|ch: char| ch.is_whitespace()) {
                current = Some(name.to_string());
                sections.entry(name.to_string()).or_default();
                continue;
            }
        }
        if let Some(name) = &current {
            if let Some(body) = sections.get_mut(name) {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(raw_line.trim_end_matches('\r'));
            }
        }
    }
    sections
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_on_markers_and_ignores_motd_noise() {
        let text = "Welcome to host\r\n===TORII_SECTION:platform===\r\nLinux\r\n===TORII_SECTION:cpu===\ncpu 1 2 3\n";
        let sections = split_sections(text);
        assert_eq!(sections.get("platform").map(String::as_str), Some("Linux"));
        assert_eq!(sections.get("cpu").map(String::as_str), Some("cpu 1 2 3"));
    }

    #[test]
    fn tolerates_missing_and_empty_sections() {
        let text = "===TORII_SECTION:platform===\nLinux\n===TORII_SECTION:mem===\n";
        let sections = split_sections(text);
        assert_eq!(sections.get("mem").map(String::as_str), Some(""));
        assert!(!sections.contains_key("net"));
        assert!(split_sections("no markers at all").is_empty());
        assert!(split_sections("").is_empty());
    }
}
