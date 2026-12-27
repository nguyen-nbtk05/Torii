//! In-buffer find and replace operations.

use std::ops::Range;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub needle: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchDirection {
    Forward,
    Backward,
}

fn word_character(character: char) -> bool {
    character == '_' || character.is_alphanumeric() || unicode_ident::is_xid_continue(character)
}

fn whole_word_at(text: &str, range: &Range<usize>) -> bool {
    !text[..range.start]
        .chars()
        .next_back()
        .is_some_and(word_character)
        && !text[range.end..].chars().next().is_some_and(word_character)
}

/// Case lowering can expand a single code point into multiple code points. Keep
/// a boundary map so a match never slices through UTF-8 or a case expansion.
fn fold(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut folded = String::with_capacity(text.len());
    let mut boundaries = Vec::with_capacity(text.chars().count() + 1);
    for (offset, character) in text.char_indices() {
        boundaries.push((folded.len(), offset));
        folded.extend(character.to_lowercase());
    }
    boundaries.push((folded.len(), text.len()));
    (folded, boundaries)
}

/// Return non-overlapping literal matches expressed as safe original UTF-8 byte ranges.
pub fn find_matches(text: &str, query: &SearchQuery) -> Vec<Range<usize>> {
    if query.needle.is_empty() {
        return Vec::new();
    }
    let (haystack, needle, boundaries) = if query.case_sensitive {
        (
            std::borrow::Cow::Borrowed(text),
            std::borrow::Cow::Borrowed(query.needle.as_str()),
            None,
        )
    } else {
        let (folded, boundaries) = fold(text);
        let needle: String = query.needle.chars().flat_map(char::to_lowercase).collect();
        (
            std::borrow::Cow::Owned(folded),
            std::borrow::Cow::Owned(needle),
            Some(boundaries),
        )
    };

    let original_offset = |offset| {
        if let Some(boundaries) = &boundaries {
            boundaries
                .binary_search_by_key(&offset, |&(folded, _)| folded)
                .ok()
                .map(|index| boundaries[index].1)
        } else {
            Some(offset)
        }
    };
    let mut matches = Vec::new();
    let mut offset = 0;
    while let Some(relative) = haystack[offset..].find(needle.as_ref()) {
        let start = offset + relative;
        let end = start + needle.len();
        if let Some(original_start) = original_offset(start)
            && let Some(original_end) = original_offset(end)
        {
            let range = original_start..original_end;
            if !query.whole_word || whole_word_at(text, &range) {
                matches.push(range);
                offset = end;
                continue;
            }
        }
        // A folded-boundary or word-boundary rejection may overlap a later match.
        offset = start + haystack[start..].chars().next().map_or(1, char::len_utf8);
    }
    matches
}

/// Find the next or previous match relative to an original UTF-8 byte offset,
/// wrapping at the document boundary.
pub fn find_next(
    text: &str,
    query: &SearchQuery,
    offset: usize,
    direction: SearchDirection,
) -> Option<Range<usize>> {
    let matches = find_matches(text, query);
    match direction {
        SearchDirection::Forward => matches
            .iter()
            .find(|range| range.start >= offset)
            .or_else(|| matches.first())
            .cloned(),
        SearchDirection::Backward => matches
            .iter()
            .rev()
            .find(|range| range.end <= offset)
            .or_else(|| matches.last())
            .cloned(),
    }
}

/// Replace all matching literals and return the new text with the replacement count.
pub fn replace_all(text: &str, query: &SearchQuery, replacement: &str) -> (String, usize) {
    let matches = find_matches(text, query);
    let mut result = String::with_capacity(text.len());
    let mut start = 0;
    for range in &matches {
        result.push_str(&text[start..range.start]);
        result.push_str(replacement);
        start = range.end;
    }
    result.push_str(&text[start..]);
    (result, matches.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_unicode_search_replace_and_case_expansion() {
        let text = "Việt VIỆT việt; ViệtNam İ i\u{307} 🙂";
        let mut query = SearchQuery {
            needle: "việt".into(),
            case_sensitive: false,
            whole_word: true,
        };
        let matches = find_matches(text, &query);
        assert_eq!(
            matches
                .iter()
                .map(|range| &text[range.clone()])
                .collect::<Vec<_>>(),
            ["Việt", "VIỆT", "việt"]
        );
        assert_eq!(
            replace_all(text, &query, "⭐"),
            ("⭐ ⭐ ⭐; ViệtNam İ i\u{307} 🙂".into(), 3)
        );
        query.needle = "i\u{307}".into();
        assert_eq!(
            find_matches(text, &query)
                .iter()
                .map(|range| &text[range.clone()])
                .collect::<Vec<_>>(),
            ["İ", "i\u{307}"]
        );
        query.needle = "i".into();
        assert!(find_matches("İ", &query).is_empty());
        assert!(find_matches("i\u{307}", &query).is_empty());
        query.needle = "🙂".into();
        assert_eq!(replace_all(text, &query, "🌸").1, 1);
    }

    #[test]
    fn navigates_with_wrap_and_respects_literal_case() {
        let query = SearchQuery {
            needle: "Hi".into(),
            case_sensitive: true,
            whole_word: false,
        };
        let text = "Hi hi Hi";
        assert_eq!(find_matches(text, &query), [0..2, 6..8]);
        assert_eq!(
            find_next(text, &query, 2, SearchDirection::Forward),
            Some(6..8)
        );
        assert_eq!(
            find_next(text, &query, 8, SearchDirection::Forward),
            Some(0..2)
        );
        assert_eq!(
            find_next(text, &query, 6, SearchDirection::Backward),
            Some(0..2)
        );
        assert_eq!(
            find_next(text, &query, 0, SearchDirection::Backward),
            Some(6..8)
        );
        assert!(find_matches(text, &SearchQuery::default()).is_empty());
    }
}
