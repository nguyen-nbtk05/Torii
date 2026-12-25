//! Validate maintained Markdown documentation: relative links, heading anchors,
//! single-line prose paragraphs, forbidden patterns, duplicate shell commands,
//! README overview scope guardrails, and bilingual EN-VI heading parity.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::policy::{
    BilingualPair, DocsPolicy, ForbiddenPattern, PatternException, PatternKind,
    ReadmeOverviewScope, ScopeException, glob_matches, path_matches_globs,
};

const EXTERNAL_LINK_PREFIXES: &[&str] = &["http://", "https://", "mailto:", "file://", "data:"];
const SHELL_FENCE_LANGS: &[&str] = &["bash", "sh", "zsh", "shell", "powershell", "pwsh"];
const IGNORED_DOTTED_SUFFIXES: &[&str] = &[
    "md",
    "markdown",
    "json",
    "jsonc",
    "toml",
    "yaml",
    "yml",
    "rs",
    "py",
    "html",
    "pdf",
    "sarif",
    "txt",
    "sh",
    "ps1",
    "js",
    "ts",
    "css",
    "csv",
    "xml",
    "lock",
    "example",
    "com",
    "org",
    "io",
    "net",
    "dev",
    "local",
    "localhost",
];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DocViolation {
    pub path: String,
    pub line: usize,
    pub check: String,
    pub detail: String,
}

impl DocViolation {
    pub fn render(&self) -> String {
        format!(
            "{}:{} [{}]: {}",
            self.path, self.line, self.check, self.detail
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingEntry {
    pub level: usize,
    pub slug: String,
    pub text: String,
    pub line: usize,
}

#[derive(Debug, Clone)]
struct FencedBlock {
    start_line: usize,
    lang: String,
    body_lines: Vec<String>,
}

struct MarkdownLine<'a> {
    line_no: usize,
    text: &'a str,
    in_non_prose: bool,
    fence_lang: String,
}

fn frontmatter_end_line(lines: &[&str]) -> usize {
    if lines.first().map(|s| s.trim()) != Some("---") {
        return 0;
    }
    for (idx, line) in lines.iter().enumerate().skip(1) {
        if line.trim() == "---" {
            return idx + 1;
        }
    }
    0
}

fn parse_fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let trimmed = line.trim_start();
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        Some((first, count, &trimmed[count..]))
    } else {
        None
    }
}

fn iter_markdown_lines(source: &str) -> Vec<MarkdownLine<'_>> {
    let raw_lines: Vec<&str> = source.lines().collect();
    let fm_end = frontmatter_end_line(&raw_lines);
    let mut out = Vec::with_capacity(raw_lines.len());
    let mut in_fence = false;
    let mut fence_char = ' ';
    let mut fence_len = 0usize;
    let mut fence_lang = String::new();

    for (idx, &line) in raw_lines.iter().enumerate() {
        let line_no = idx + 1;
        if line_no <= fm_end {
            out.push(MarkdownLine {
                line_no,
                text: line,
                in_non_prose: true,
                fence_lang: String::new(),
            });
            continue;
        }

        if let Some((ch, count, info)) = parse_fence_marker(line) {
            if !in_fence {
                in_fence = true;
                fence_char = ch;
                fence_len = count;
                fence_lang = info
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                out.push(MarkdownLine {
                    line_no,
                    text: line,
                    in_non_prose: true,
                    fence_lang: fence_lang.clone(),
                });
                continue;
            } else if ch == fence_char && count >= fence_len && info.trim().is_empty() {
                out.push(MarkdownLine {
                    line_no,
                    text: line,
                    in_non_prose: true,
                    fence_lang: fence_lang.clone(),
                });
                in_fence = false;
                fence_lang.clear();
                continue;
            }
        }

        out.push(MarkdownLine {
            line_no,
            text: line,
            in_non_prose: in_fence,
            fence_lang: fence_lang.clone(),
        });
    }

    out
}

fn extract_fenced_blocks(source: &str) -> Vec<FencedBlock> {
    let raw_lines: Vec<&str> = source.lines().collect();
    let fm_end = frontmatter_end_line(&raw_lines);
    let mut blocks = Vec::new();
    let mut in_fence = false;
    let mut fence_char = ' ';
    let mut fence_len = 0usize;
    let mut fence_lang = String::new();
    let mut start_line = 0usize;
    let mut body_lines = Vec::new();

    for (idx, &line) in raw_lines.iter().enumerate() {
        let line_no = idx + 1;
        if line_no <= fm_end {
            continue;
        }
        if let Some((ch, count, info)) = parse_fence_marker(line) {
            if !in_fence {
                in_fence = true;
                fence_char = ch;
                fence_len = count;
                fence_lang = info
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                start_line = line_no;
                body_lines.clear();
                continue;
            } else if ch == fence_char && count >= fence_len && info.trim().is_empty() {
                blocks.push(FencedBlock {
                    start_line,
                    lang: fence_lang.clone(),
                    body_lines: std::mem::take(&mut body_lines),
                });
                in_fence = false;
                fence_lang.clear();
                continue;
            }
        }
        if in_fence {
            body_lines.push(line.to_string());
        }
    }

    if in_fence {
        blocks.push(FencedBlock {
            start_line,
            lang: fence_lang,
            body_lines,
        });
    }
    blocks
}

/// Convert heading text into a GitHub-compatible Markdown anchor slug.
pub fn github_slug(text: &str) -> String {
    let stripped_links = strip_markdown_links_keep_label(text);
    let stripped_code: String = stripped_links.chars().filter(|&c| c != '`').collect();
    let mut slug = String::new();
    for ch in stripped_code.trim().to_lowercase().chars() {
        if ch == ' ' || ch == '-' {
            slug.push('-');
        } else if ch.is_alphanumeric() || ch == '_' {
            slug.push(ch);
        }
    }
    slug
}

fn strip_markdown_links_keep_label(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '['
            && let Some(close_bracket) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let cb = i + 1 + close_bracket;
            if cb + 1 < chars.len()
                && chars[cb + 1] == '('
                && let Some(close_paren) = chars[cb + 2..].iter().position(|&c| c == ')')
            {
                for &ch in &chars[i + 1..cb] {
                    out.push(ch);
                }
                i = cb + 2 + close_paren + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn extract_headings(source: &str) -> Vec<HeadingEntry> {
    let mut entries = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for item in iter_markdown_lines(source) {
        if item.in_non_prose {
            continue;
        }
        let trimmed = item.text.trim_start();
        let level = trimmed.bytes().take_while(|&b| b == b'#').count();
        if !(1..=6).contains(&level) || trimmed.as_bytes().get(level) != Some(&b' ') {
            continue;
        }
        let raw_text = trimmed[level + 1..].trim().to_string();
        let base_slug = github_slug(&raw_text);
        let count = seen.entry(base_slug.clone()).or_insert(0);
        let slug = if *count == 0 {
            base_slug
        } else {
            format!("{base_slug}-{}", *count)
        };
        *count += 1;
        entries.push(HeadingEntry {
            level,
            slug,
            text: raw_text,
            line: item.line_no,
        });
    }
    entries
}

fn strip_inline_code(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_code = false;
    for ch in line.chars() {
        if ch == '`' {
            in_code = !in_code;
        } else if !in_code {
            out.push(ch);
        }
    }
    out
}

fn extract_markdown_links(line: &str) -> Vec<String> {
    let cleaned = strip_inline_code(line);
    let chars: Vec<char> = cleaned.chars().collect();
    let mut targets = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '['
            && (i == 0 || chars[i - 1] != '!')
            && let Some(rel_cb) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let cb = i + 1 + rel_cb;
            if cb + 1 < chars.len()
                && chars[cb + 1] == '('
                && let Some(rel_cp) = chars[cb + 2..].iter().position(|&c| c == ')')
            {
                let cp = cb + 2 + rel_cp;
                let raw: String = chars[cb + 2..cp].iter().collect();
                targets.push(clean_link_target(&raw));
                i = cp + 1;
                continue;
            }
        }
        i += 1;
    }

    targets
}

fn clean_link_target(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('<')
        && let Some(end) = rest.find('>')
    {
        return rest[..end].trim().to_string();
    }
    // Strip optional link title `path "title"` or `path 'title'`.
    for quote in ['"', '\''] {
        if let Some(idx) = trimmed.find(quote) {
            return trimmed[..idx].trim().to_string();
        }
    }
    trimmed.to_string()
}

fn normalize_relative(base_dir: &str, target: &str) -> Option<String> {
    let joined = if base_dir.is_empty() {
        PathBuf::from(target)
    } else {
        Path::new(base_dir).join(target)
    };
    let mut parts: Vec<String> = Vec::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(parts.join("/"))
}

fn headings_for_path<'a>(
    rel_path: &str,
    root: &Path,
    cache: &'a mut BTreeMap<String, Vec<HeadingEntry>>,
) -> &'a [HeadingEntry] {
    if !cache.contains_key(rel_path) {
        let entries = fs::read_to_string(root.join(rel_path))
            .map(|src| extract_headings(&src))
            .unwrap_or_default();
        cache.insert(rel_path.to_string(), entries);
    }
    cache.get(rel_path).map(Vec::as_slice).unwrap_or(&[])
}

pub fn check_relative_links_and_anchors(
    source: &str,
    path: &str,
    root: &Path,
    cache: &mut BTreeMap<String, Vec<HeadingEntry>>,
) -> Vec<DocViolation> {
    if !cache.contains_key(path) {
        cache.insert(path.to_string(), extract_headings(source));
    }

    let current_dir = Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let mut violations = Vec::new();

    for item in iter_markdown_lines(source) {
        if item.in_non_prose {
            continue;
        }
        for target in extract_markdown_links(item.text) {
            if target.is_empty()
                || EXTERNAL_LINK_PREFIXES
                    .iter()
                    .any(|prefix| target.starts_with(prefix))
            {
                continue;
            }

            let (path_part, anchor) = match target.split_once('#') {
                Some((p, a)) => (p, Some(a)),
                None => (target.as_str(), None),
            };

            if path_part.is_empty() {
                if let Some(anchor_slug) = anchor {
                    let valid = headings_for_path(path, root, cache)
                        .iter()
                        .any(|h| h.slug == anchor_slug);
                    if !valid {
                        violations.push(DocViolation {
                            path: path.to_string(),
                            line: item.line_no,
                            check: "relative-anchor".to_string(),
                            detail: format!("missing same-file heading anchor #{anchor_slug}"),
                        });
                    }
                }
                continue;
            }

            let Some(resolved) = normalize_relative(&current_dir, path_part) else {
                violations.push(DocViolation {
                    path: path.to_string(),
                    line: item.line_no,
                    check: "relative-link".to_string(),
                    detail: format!("link escapes repository root: {target}"),
                });
                continue;
            };

            let target_path = root.join(&resolved);
            if !target_path.exists() {
                violations.push(DocViolation {
                    path: path.to_string(),
                    line: item.line_no,
                    check: "relative-link".to_string(),
                    detail: format!("missing target '{resolved}' referenced by '{target}'"),
                });
                continue;
            }

            if let Some(anchor_slug) = anchor
                && !anchor_slug.is_empty()
                && target_path.is_file()
                && (resolved.ends_with(".md") || resolved.ends_with(".markdown"))
            {
                let valid = headings_for_path(&resolved, root, cache)
                    .iter()
                    .any(|h| h.slug == anchor_slug);
                if !valid {
                    violations.push(DocViolation {
                        path: path.to_string(),
                        line: item.line_no,
                        check: "relative-anchor".to_string(),
                        detail: format!("missing anchor #{anchor_slug} in {resolved}"),
                    });
                }
            }
        }
    }

    violations
}

fn is_non_prose_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.starts_with('#')
        || trimmed.starts_with('|')
        || trimmed.starts_with('-')
        || trimmed.starts_with('*')
        || trimmed.starts_with('>')
        || trimmed.starts_with("---")
        || trimmed.starts_with("===")
        || trimmed.starts_with("<!--")
    {
        return true;
    }
    // Ordered list item: `1. ` or `1) `
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &trimmed[digits..];
        if rest.starts_with(". ") || rest.starts_with(") ") {
            return true;
        }
    }
    // Reference link definition: `[label]: url`
    trimmed.starts_with('[') && trimmed.contains("]: ")
}

pub fn check_single_line_prose(source: &str, path: &str) -> Vec<DocViolation> {
    let mut violations = Vec::new();
    let mut previous_was_prose = false;

    for item in iter_markdown_lines(source) {
        if item.in_non_prose || is_non_prose_line(item.text) {
            previous_was_prose = false;
            continue;
        }
        if previous_was_prose {
            violations.push(DocViolation {
                path: path.to_string(),
                line: item.line_no,
                check: "single-line-prose".to_string(),
                detail:
                    "prose paragraph spans multiple physical lines; keep each paragraph on one line"
                        .to_string(),
            });
        }
        previous_was_prose = true;
    }

    violations
}

fn find_pr_reference(line: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        if bytes[i] == b'P'
            && bytes[i + 1] == b'R'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'#' {
                let digit_start = j + 1;
                let mut k = digit_start;
                while k < bytes.len() && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                if k > digit_start {
                    return Some(line[i..k].to_string());
                }
            }
        }
        i += 1;
    }
    None
}

pub fn check_forbidden_patterns(
    source: &str,
    path: &str,
    patterns: &[ForbiddenPattern],
    exceptions: &[PatternException],
) -> Vec<DocViolation> {
    let exempted: BTreeSet<(&str, &str)> = exceptions
        .iter()
        .map(|item| (item.path.as_str(), item.pattern_id.as_str()))
        .collect();

    let active: Vec<&ForbiddenPattern> = patterns
        .iter()
        .filter(|entry| {
            !exempted.contains(&(path, entry.id.as_str()))
                && path_matches_globs(path, &entry.include_globs, &entry.exclude_globs)
        })
        .collect();

    if active.is_empty() {
        return Vec::new();
    }

    let mut violations = Vec::new();
    for item in iter_markdown_lines(source) {
        if item.in_non_prose {
            continue;
        }
        let lower = item.text.to_lowercase();
        for entry in &active {
            let matched = match entry.kind {
                PatternKind::Substring => {
                    if !entry.needle.is_empty() && item.text.contains(&entry.needle) {
                        Some(entry.needle.clone())
                    } else {
                        None
                    }
                }
                PatternKind::SubstringCi => {
                    let needle_lower = entry.needle.to_lowercase();
                    if !needle_lower.is_empty() && lower.contains(&needle_lower) {
                        Some(entry.needle.clone())
                    } else {
                        None
                    }
                }
                PatternKind::PrReference => find_pr_reference(item.text),
            };
            if let Some(hit) = matched {
                violations.push(DocViolation {
                    path: path.to_string(),
                    line: item.line_no,
                    check: format!("pattern:{}", entry.id),
                    detail: format!("matched '{hit}': {}", entry.message),
                });
            }
        }
    }

    violations
}

pub fn check_duplicate_fenced_commands(source: &str, path: &str) -> Vec<DocViolation> {
    let mut violations = Vec::new();
    let mut previous_cmd = String::new();
    let mut in_shell = false;

    for item in iter_markdown_lines(source) {
        if !item.in_non_prose || !SHELL_FENCE_LANGS.contains(&item.fence_lang.as_str()) {
            previous_cmd.clear();
            in_shell = false;
            continue;
        }
        if !in_shell {
            in_shell = true;
            previous_cmd.clear();
            continue;
        }
        let trimmed = item.text.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with("```")
            || trimmed.starts_with("~~~")
        {
            previous_cmd.clear();
            continue;
        }
        if trimmed.ends_with('\\') || previous_cmd.ends_with('\\') {
            previous_cmd = trimmed.to_string();
            continue;
        }
        if trimmed == previous_cmd {
            violations.push(DocViolation {
                path: path.to_string(),
                line: item.line_no,
                check: "duplicate-shell-command".to_string(),
                detail: format!("consecutive duplicate shell command '{trimmed}'"),
            });
        }
        previous_cmd = trimmed.to_string();
    }

    violations
}

fn is_internal_field_identifier(token: &str) -> bool {
    if let Some((_, suffix)) = token.rsplit_once('.')
        && IGNORED_DOTTED_SUFFIXES.contains(&suffix.to_ascii_lowercase().as_str())
    {
        return false;
    }
    let has_snake = token.contains('_') && !token.starts_with('_') && !token.ends_with('_');
    let has_dot = token.contains('.') && !token.starts_with('.') && !token.ends_with('.');
    (has_snake || has_dot)
        && token
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
        && token.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
}

fn is_json_key_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix('"')
        && let Some(end) = rest.find('"')
    {
        let key = &rest[..end];
        let after = rest[end + 1..].trim_start();
        return !key.is_empty() && after.starts_with(':');
    }
    false
}

fn is_table_separator(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.contains('|')
        && trimmed.contains('-')
        && trimmed
            .chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

fn extract_bullet_field_token(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let rest = if let Some(r) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
    {
        r
    } else {
        let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        trimmed[digits..]
            .strip_prefix(". ")
            .or_else(|| trimmed[digits..].strip_prefix(") "))?
    };
    let rest = rest.trim_start().trim_start_matches('*');
    let inner = rest.strip_prefix('`')?;
    let end = inner.find('`')?;
    let token = &inner[..end];
    if is_internal_field_identifier(token) {
        Some(token)
    } else {
        None
    }
}

fn extract_table_first_cell_field(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    if !trimmed.contains('|') || is_table_separator(trimmed) {
        return None;
    }
    let first_cell = trimmed.trim_matches('|').split('|').next()?.trim();
    let stripped = first_cell.trim_matches('*');
    let token = stripped.strip_prefix('`')?.strip_suffix('`')?;
    if is_internal_field_identifier(token) {
        Some(token)
    } else {
        None
    }
}

fn count_inline_code_and_internal_ids(line: &str) -> (usize, usize) {
    let no_links = strip_markdown_links_keep_label(line);
    let mut inline_code_count = 0usize;
    let mut in_code = false;
    for ch in no_links.chars() {
        if ch == '`' {
            if in_code {
                inline_code_count += 1;
            }
            in_code = !in_code;
        }
    }

    let mut internal_ids = 0usize;
    for raw_word in no_links.split_whitespace() {
        if raw_word.contains("http://") || raw_word.contains("https://") {
            continue;
        }
        let cleaned =
            raw_word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.');
        if is_internal_field_identifier(cleaned) {
            internal_ids += 1;
        }
    }
    (inline_code_count, internal_ids)
}

pub fn check_readme_overview_scope(
    source: &str,
    path: &str,
    scope: Option<&ReadmeOverviewScope>,
    exceptions: &[ScopeException],
) -> Vec<DocViolation> {
    let Some(cfg) = scope else {
        return Vec::new();
    };
    if cfg.path_globs.is_empty() || !path_matches_globs(path, &cfg.path_globs, &cfg.exclude_globs) {
        return Vec::new();
    }

    let exempted: BTreeSet<(&str, &str)> = exceptions
        .iter()
        .map(|item| (item.path.as_str(), item.check.as_str()))
        .collect();

    let lines_len = source.lines().count();
    let mut overview_end_line = lines_len + 1;
    let prefixes: Vec<String> = cfg
        .usage_boundary_headings
        .iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    for heading in extract_headings(source) {
        if heading.level == 2 {
            let norm = heading.text.trim().to_lowercase();
            if prefixes.iter().any(|p| norm == *p || norm.starts_with(p)) {
                overview_end_line = heading.line;
                break;
            }
        }
    }

    let mut violations = Vec::new();
    let mut push_violation = |line: usize, check: &str, detail: String| {
        if !exempted.contains(&(path, check)) {
            violations.push(DocViolation {
                path: path.to_string(),
                line,
                check: check.to_string(),
                detail,
            });
        }
    };

    for block in extract_fenced_blocks(source) {
        let json_key_lines = block
            .body_lines
            .iter()
            .filter(|l| is_json_key_line(l))
            .count();
        let is_schema = cfg.disallowed_overview_fence_langs.contains(&block.lang)
            || (block.lang.is_empty() && json_key_lines >= 2);
        if !is_schema {
            continue;
        }
        if block.start_line < overview_end_line {
            let kind = if block.lang.is_empty() {
                "unlabeled"
            } else {
                block.lang.as_str()
            };
            push_violation(
                block.start_line,
                "readme-overview-schema-block",
                format!(
                    "fenced '{kind}' schema or code block appears inside README overview; move full specifications to docs/contracts/ and cross-link"
                ),
            );
        } else if cfg.max_body_schema_block_lines > 0
            && block.body_lines.len() > cfg.max_body_schema_block_lines
        {
            push_violation(
                block.start_line,
                "readme-body-schema-block",
                format!(
                    "fenced schema block spans {} lines (max {} in README body); summarize usage and link to docs/contracts/",
                    block.body_lines.len(),
                    cfg.max_body_schema_block_lines
                ),
            );
        }
    }

    let mut run_kind = "";
    let mut run_region = "";
    let mut run_start = 0usize;
    let mut run_len = 0usize;

    let flush = |run_kind: &mut &str,
                 run_region: &mut &str,
                 run_start: &mut usize,
                 run_len: &mut usize,
                 push_fn: &mut dyn FnMut(usize, &str, String)| {
        if *run_region == "overview" && *run_len >= cfg.min_overview_field_list_run {
            push_fn(
                *run_start,
                "readme-overview-field-list",
                format!(
                    "{} consecutive internal field items in README overview; summarize purpose and move field inventories to docs/contracts/",
                    *run_len
                ),
            );
        } else if *run_region == "body"
            && cfg.min_body_field_list_run > 0
            && *run_len >= cfg.min_body_field_list_run
        {
            push_fn(
                *run_start,
                "readme-body-field-list",
                format!(
                    "{} consecutive internal field items in README (max {}); move exhaustive field tables to docs/contracts/",
                    *run_len,
                    cfg.min_body_field_list_run - 1
                ),
            );
        }
        *run_kind = "";
        *run_region = "";
        *run_start = 0;
        *run_len = 0;
    };

    for item in iter_markdown_lines(source) {
        if item.in_non_prose {
            flush(
                &mut run_kind,
                &mut run_region,
                &mut run_start,
                &mut run_len,
                &mut push_violation,
            );
            continue;
        }
        let trimmed = item.text.trim();
        let region = if item.line_no < overview_end_line {
            "overview"
        } else {
            "body"
        };
        if trimmed.is_empty() || trimmed.starts_with('#') {
            flush(
                &mut run_kind,
                &mut run_region,
                &mut run_start,
                &mut run_len,
                &mut push_violation,
            );
            continue;
        }

        if extract_bullet_field_token(item.text).is_some() {
            if run_kind == "bullet" && run_region == region {
                run_len += 1;
            } else {
                flush(
                    &mut run_kind,
                    &mut run_region,
                    &mut run_start,
                    &mut run_len,
                    &mut push_violation,
                );
                run_kind = "bullet";
                run_region = region;
                run_start = item.line_no;
                run_len = 1;
            }
        } else if extract_table_first_cell_field(item.text).is_some() {
            if run_kind == "table" && run_region == region {
                run_len += 1;
            } else {
                flush(
                    &mut run_kind,
                    &mut run_region,
                    &mut run_start,
                    &mut run_len,
                    &mut push_violation,
                );
                run_kind = "table";
                run_region = region;
                run_start = item.line_no;
                run_len = 1;
            }
        } else if !is_table_separator(trimmed) {
            flush(
                &mut run_kind,
                &mut run_region,
                &mut run_start,
                &mut run_len,
                &mut push_violation,
            );
        }

        if region == "overview"
            && !trimmed.starts_with('#')
            && !trimmed.starts_with('|')
            && !is_table_separator(trimmed)
        {
            let (inline_cnt, id_cnt) = count_inline_code_and_internal_ids(item.text);
            if inline_cnt > cfg.max_overview_inline_code_tokens
                || id_cnt > cfg.max_overview_internal_identifiers
            {
                push_violation(
                    item.line_no,
                    "readme-overview-identifier-density",
                    format!(
                        "dense implementation identifiers in README overview ({inline_cnt} inline code tokens, {id_cnt} internal identifiers; max {}/{})",
                        cfg.max_overview_inline_code_tokens, cfg.max_overview_internal_identifiers
                    ),
                );
            }
        }
    }

    flush(
        &mut run_kind,
        &mut run_region,
        &mut run_start,
        &mut run_len,
        &mut push_violation,
    );
    violations
}

pub fn check_bilingual_heading_parity(
    pairs: &[BilingualPair],
    root: &Path,
    cache: &mut BTreeMap<String, Vec<HeadingEntry>>,
) -> Vec<DocViolation> {
    let mut violations = Vec::new();
    for pair in pairs {
        let en = pair.en.replace('\\', "/");
        let vi = pair.vi.replace('\\', "/");
        if !root.join(&en).is_file() {
            violations.push(DocViolation {
                path: en.clone(),
                line: 1,
                check: "bilingual-parity".to_string(),
                detail: format!("missing English document for pair with {vi}"),
            });
            continue;
        }
        if !root.join(&vi).is_file() {
            violations.push(DocViolation {
                path: vi.clone(),
                line: 1,
                check: "bilingual-parity".to_string(),
                detail: format!("missing Vietnamese document for pair with {en}"),
            });
            continue;
        }

        let en_headings = headings_for_path(&en, root, cache).to_vec();
        let vi_headings = headings_for_path(&vi, root, cache).to_vec();
        let en_levels: Vec<usize> = en_headings.iter().map(|h| h.level).collect();
        let vi_levels: Vec<usize> = vi_headings.iter().map(|h| h.level).collect();
        if en_levels == vi_levels {
            continue;
        }

        let mut mismatch_line = 1usize;
        let mut detail = format!(
            "{} headings vs {} in {vi}",
            en_headings.len(),
            vi_headings.len()
        );
        for idx in 0..en_headings.len().min(vi_headings.len()) {
            if en_headings[idx].level != vi_headings[idx].level {
                mismatch_line = en_headings[idx].line;
                detail = format!(
                    "heading level mismatch at index {idx}: H{} ('{}') vs {vi}:{} H{} ('{}')",
                    en_headings[idx].level,
                    en_headings[idx].text,
                    vi_headings[idx].line,
                    vi_headings[idx].level,
                    vi_headings[idx].text
                );
                break;
            }
        }
        violations.push(DocViolation {
            path: en,
            line: mismatch_line,
            check: "bilingual-parity".to_string(),
            detail,
        });
    }
    violations
}

pub fn scan_documentation(root: &Path, files: &[String], policy: &DocsPolicy) -> Vec<DocViolation> {
    let mut cache: BTreeMap<String, Vec<HeadingEntry>> = BTreeMap::new();
    let mut violations = Vec::new();

    for rel in files {
        if !policy
            .maintained_globs
            .iter()
            .any(|pattern| glob_matches(pattern, rel))
        {
            continue;
        }
        let Ok(source) = fs::read_to_string(root.join(rel)) else {
            continue;
        };
        cache.insert(rel.clone(), extract_headings(&source));
        violations.extend(check_relative_links_and_anchors(
            &source, rel, root, &mut cache,
        ));
        violations.extend(check_single_line_prose(&source, rel));
        violations.extend(check_forbidden_patterns(
            &source,
            rel,
            &policy.forbidden_patterns,
            &policy.pattern_exceptions,
        ));
        violations.extend(check_duplicate_fenced_commands(&source, rel));
        violations.extend(check_readme_overview_scope(
            &source,
            rel,
            policy.readme_overview_scope.as_ref(),
            &policy.scope_exceptions,
        ));
    }

    violations.extend(check_bilingual_heading_parity(
        &policy.bilingual_pairs,
        root,
        &mut cache,
    ));
    violations.sort();
    violations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_line_prose_flags_wrapped_paragraphs() {
        let md = "# Title\n\nFirst line of paragraph\nsecond line of same paragraph.\n\n- bullet 1\n- bullet 2\n";
        let violations = check_single_line_prose(md, "docs/test.md");
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].line, 4);
    }

    #[test]
    fn duplicate_shell_commands_are_detected() {
        let md = "```bash\ncargo test\ncargo test\n```\n";
        let violations = check_duplicate_fenced_commands(md, "README.md");
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].line, 3);
    }

    #[test]
    fn forbidden_pr_reference_is_detected() {
        let patterns = vec![ForbiddenPattern {
            id: "internal_pr_reference".to_string(),
            kind: PatternKind::PrReference,
            needle: String::new(),
            message: "do not embed PR numbers".to_string(),
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
        }];
        let md = "# Guide\n\nMerged in PR #42.\n";
        let violations = check_forbidden_patterns(md, "docs/guide.md", &patterns, &[]);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].check, "pattern:internal_pr_reference");
    }

    #[test]
    fn github_slug_handles_vietnamese_and_punctuation() {
        assert_eq!(github_slug("1. Bố cục mã nguồn"), "1-bố-cục-mã-nguồn");
        assert_eq!(github_slug("SSH & SFTP"), "ssh--sftp");
    }
}
