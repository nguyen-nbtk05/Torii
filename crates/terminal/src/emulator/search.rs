//! Forward and backward text search across scrollback history and visible viewport.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;

/// Query options for scrollback and viewport search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub case_sensitive: bool,
}

impl SearchQuery {
    pub fn new(text: impl Into<String>, case_sensitive: bool) -> Self {
        Self {
            text: text.into(),
            case_sensitive,
        }
    }
}

/// Match location within the terminal scrollback grid (negative lines lie in history).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub line: i32,
    pub start_col: usize,
    pub end_col: usize,
    pub snippet: String,
}

/// Search every line from the oldest scrollback row through the bottom viewport row.
pub fn search_scrollback<T>(term: &Term<T>, query: &SearchQuery) -> Vec<SearchMatch> {
    if query.text.is_empty() {
        return Vec::new();
    }

    let grid = term.grid();
    let cols = grid.columns();
    let top_line = grid.topmost_line().0;
    let bottom_line = grid.bottommost_line().0;
    let needle = if query.case_sensitive {
        query.text.clone()
    } else {
        query.text.to_lowercase()
    };

    let mut matches = Vec::new();
    for line_index in top_line..=bottom_line {
        let mut line_text = String::with_capacity(cols);
        let mut haystack = String::with_capacity(cols);
        let mut haystack_byte_to_col = Vec::with_capacity(cols);
        for col_index in 0..cols {
            let cell = &grid[Point::new(Line(line_index), Column(col_index))];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let mut cell_text = String::new();
            cell_text.push(cell.c);
            if let Some(extra) = cell.zerowidth() {
                for combining in extra {
                    cell_text.push(*combining);
                }
            }
            line_text.push_str(&cell_text);
            let folded = if query.case_sensitive {
                cell_text
            } else {
                cell_text.to_lowercase()
            };
            let folded_start = haystack.len();
            haystack.push_str(&folded);
            for _ in folded_start..haystack.len() {
                haystack_byte_to_col.push(col_index);
            }
        }

        let trimmed = line_text.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        let trimmed_haystack = haystack.trim_end();

        let mut search_from = 0usize;
        while let Some(relative_byte) = trimmed_haystack[search_from..].find(&needle) {
            let match_start = search_from + relative_byte;
            let match_end = match_start + needle.len();
            let start_col = haystack_byte_to_col.get(match_start).copied().unwrap_or(0);
            let end_col = haystack_byte_to_col
                .get(match_end.saturating_sub(1))
                .copied()
                .map(|col| col + 1)
                .unwrap_or(start_col + 1);
            matches.push(SearchMatch {
                line: line_index,
                start_col,
                end_col,
                snippet: trimmed.to_string(),
            });
            search_from = match_end.max(search_from + 1);
            if search_from >= trimmed_haystack.len() {
                break;
            }
        }
    }

    matches
}
