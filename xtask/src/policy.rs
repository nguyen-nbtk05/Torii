//! Policy loading, glob matching, and repository file discovery.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const POLICY_REL_PATH: &str = "xtask/policy.toml";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenPath {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifierException {
    pub path: String,
    pub identifier: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownException {
    pub path: String,
    pub text: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct NamingPolicy {
    pub identifier_exceptions: Vec<IdentifierException>,
    pub markdown_exceptions: Vec<MarkdownException>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BilingualPair {
    pub en: String,
    pub vi: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForbiddenPattern {
    pub id: String,
    pub kind: PatternKind,
    pub needle: String,
    pub message: String,
    pub include_globs: Vec<String>,
    pub exclude_globs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternKind {
    Substring,
    SubstringCi,
    PrReference,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternException {
    pub path: String,
    pub pattern_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeException {
    pub path: String,
    pub check: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct ReadmeOverviewScope {
    pub path_globs: Vec<String>,
    pub exclude_globs: Vec<String>,
    pub usage_boundary_headings: Vec<String>,
    pub disallowed_overview_fence_langs: Vec<String>,
    pub max_overview_inline_code_tokens: usize,
    pub max_overview_internal_identifiers: usize,
    pub min_overview_field_list_run: usize,
    pub max_body_schema_block_lines: usize,
    pub min_body_field_list_run: usize,
}

#[derive(Debug, Clone, Default)]
pub struct DocsPolicy {
    pub maintained_globs: Vec<String>,
    pub bilingual_pairs: Vec<BilingualPair>,
    pub forbidden_patterns: Vec<ForbiddenPattern>,
    pub pattern_exceptions: Vec<PatternException>,
    pub scope_exceptions: Vec<ScopeException>,
    pub readme_overview_scope: Option<ReadmeOverviewScope>,
}

#[derive(Debug, Clone)]
pub struct Policy {
    pub frozen_paths: Vec<FrozenPath>,
    pub naming: NamingPolicy,
    pub docs: DocsPolicy,
}

pub fn workspace_root() -> Result<PathBuf, String> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .ok_or_else(|| "cannot locate workspace root above xtask".to_string())?;
    root.canonicalize()
        .map_err(|err| format!("cannot resolve workspace root: {err}"))
}

pub fn read_policy(root: &Path) -> Result<Policy, String> {
    let policy_path = root.join(POLICY_REL_PATH);
    let content = fs::read_to_string(&policy_path)
        .map_err(|err| format!("cannot read '{}': {err}", policy_path.display()))?;
    parse_policy(&content)
}

pub fn maintained_files(root: &Path, frozen_paths: &[FrozenPath]) -> Vec<String> {
    let candidates = git_ls_files(root).unwrap_or_else(|| walk_files(root));
    let mut result: Vec<String> = candidates
        .into_iter()
        .filter(|rel| {
            !frozen_paths
                .iter()
                .any(|entry| glob_matches(&entry.path, rel))
                && root.join(rel).is_file()
        })
        .collect();
    result.sort();
    result.dedup();
    result
}

fn git_ls_files(root: &Path) -> Option<Vec<String>> {
    let output = Command::new("git")
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .current_dir(root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let files = output
        .stdout
        .split(|&byte| byte == 0)
        .filter(|slice| !slice.is_empty())
        .filter_map(|slice| std::str::from_utf8(slice).ok())
        .map(|s| s.replace('\\', "/"))
        .collect();
    Some(files)
}

fn walk_files(root: &Path) -> Vec<String> {
    let mut collected = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if name == ".git" || name == "target" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                collected.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    collected
}

/// Match a path against a gitignore/fnmatch-style glob supporting `*`, `?`, and `**`.
pub fn glob_matches(pattern: &str, path: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = path.chars().collect();
    glob_match_impl(&p, &t)
}

fn glob_match_impl(pattern: &[char], text: &[char]) -> bool {
    let mut pi = 0;
    let mut ti = 0;
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < text.len() {
        if pi < pattern.len() && pattern[pi] == '*' {
            // Collapse consecutive '*' (including '**' and '**/').
            let mut next_pi = pi;
            while next_pi < pattern.len() && pattern[next_pi] == '*' {
                next_pi += 1;
            }
            let is_double = next_pi - pi >= 2;
            if is_double && next_pi < pattern.len() && pattern[next_pi] == '/' {
                // `**/` matches zero or more path segments.
                if glob_match_impl(&pattern[next_pi + 1..], &text[ti..]) {
                    return true;
                }
            }
            star_pi = Some(next_pi);
            star_ti = ti;
            pi = next_pi;
        } else if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(saved_pi) = star_pi {
            star_ti += 1;
            ti = star_ti;
            pi = saved_pi;
        } else {
            return false;
        }
    }

    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

pub fn path_matches_globs(path: &str, include: &[String], exclude: &[String]) -> bool {
    if !include.is_empty() && !include.iter().any(|g| glob_matches(g, path)) {
        return false;
    }
    if exclude.iter().any(|g| glob_matches(g, path)) {
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// Minimal strict TOML subset parser tailored for `xtask/policy.toml`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum TomlValue {
    Str(String),
    Int(i64),
    #[expect(dead_code)]
    Bool(bool),
    Array(Vec<TomlValue>),
    Table(BTreeMap<String, TomlValue>),
}

impl TomlValue {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    fn as_usize(&self) -> Option<usize> {
        match self {
            Self::Int(n) if *n >= 0 => usize::try_from(*n).ok(),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[TomlValue]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    fn as_table(&self) -> Option<&BTreeMap<String, TomlValue>> {
        match self {
            Self::Table(map) => Some(map),
            _ => None,
        }
    }
}

struct TomlParser<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> TomlParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            src: input.as_bytes(),
            pos: 0,
            line: 1,
        }
    }

    fn parse_document(&mut self) -> Result<BTreeMap<String, BTreeMap<String, TomlValue>>, String> {
        let mut sections: BTreeMap<String, BTreeMap<String, TomlValue>> = BTreeMap::new();
        let mut current = String::new();
        sections.insert(current.clone(), BTreeMap::new());

        loop {
            self.skip_ws_and_comments();
            if self.eof() {
                break;
            }
            if self.peek() == Some(b'[') {
                self.pos += 1;
                let start = self.pos;
                while let Some(byte) = self.peek() {
                    if byte == b']' || byte == b'\n' {
                        break;
                    }
                    self.pos += 1;
                }
                if self.peek() != Some(b']') {
                    return Err(format!("line {}: unterminated section header", self.line));
                }
                let name = std::str::from_utf8(&self.src[start..self.pos])
                    .map_err(|err| format!("line {}: invalid UTF-8: {err}", self.line))?
                    .trim()
                    .to_string();
                self.pos += 1;
                current = name;
                sections.entry(current.clone()).or_default();
                continue;
            }

            let key = self.parse_key()?;
            self.skip_inline_ws();
            self.expect_byte(b'=')?;
            self.skip_inline_ws();
            let value = self.parse_value()?;
            sections
                .entry(current.clone())
                .or_default()
                .insert(key, value);
        }

        Ok(sections)
    }

    fn parse_value(&mut self) -> Result<TomlValue, String> {
        self.skip_ws_and_comments();
        let byte = self
            .peek()
            .ok_or_else(|| format!("line {}: unexpected end of file", self.line))?;
        match byte {
            b'"' => self.parse_basic_string().map(TomlValue::Str),
            b'\'' => self.parse_literal_string().map(TomlValue::Str),
            b'[' => self.parse_array().map(TomlValue::Array),
            b'{' => self.parse_inline_table().map(TomlValue::Table),
            b'0'..=b'9' | b'-' => self.parse_int().map(TomlValue::Int),
            b't' | b'f' => self.parse_bool().map(TomlValue::Bool),
            other => Err(format!(
                "line {}: unexpected token '{}'",
                self.line, other as char
            )),
        }
    }

    fn parse_key(&mut self) -> Result<String, String> {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(format!("line {}: expected identifier key", self.line));
        }
        Ok(std::str::from_utf8(&self.src[start..self.pos])
            .unwrap_or_default()
            .to_string())
    }

    fn parse_basic_string(&mut self) -> Result<String, String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(byte) = self.peek() {
            self.pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self
                        .peek()
                        .ok_or_else(|| format!("line {}: incomplete escape", self.line))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        other => {
                            return Err(format!(
                                "line {}: unsupported escape '\\{}'",
                                self.line, other as char
                            ));
                        }
                    }
                }
                b'\n' => {
                    return Err(format!(
                        "line {}: newline inside single-line string",
                        self.line
                    ));
                }
                _ => {
                    let start = self.pos - 1;
                    while self.pos < self.src.len()
                        && (self.src[self.pos] & 0b1100_0000) == 0b1000_0000
                    {
                        self.pos += 1;
                    }
                    let chunk = std::str::from_utf8(&self.src[start..self.pos])
                        .map_err(|err| format!("line {}: invalid UTF-8: {err}", self.line))?;
                    out.push_str(chunk);
                }
            }
        }
        Err(format!("line {}: unterminated string literal", self.line))
    }

    fn parse_literal_string(&mut self) -> Result<String, String> {
        self.expect_byte(b'\'')?;
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if byte == b'\'' {
                let text = std::str::from_utf8(&self.src[start..self.pos])
                    .map_err(|err| format!("line {}: invalid UTF-8: {err}", self.line))?
                    .to_string();
                self.pos += 1;
                return Ok(text);
            }
            if byte == b'\n' {
                return Err(format!("line {}: newline inside literal string", self.line));
            }
            self.pos += 1;
        }
        Err(format!("line {}: unterminated literal string", self.line))
    }

    fn parse_int(&mut self) -> Result<i64, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(byte) = self.peek() {
            if byte.is_ascii_digit() || byte == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        let raw = std::str::from_utf8(&self.src[start..self.pos])
            .unwrap_or_default()
            .replace('_', "");
        raw.parse::<i64>()
            .map_err(|err| format!("line {}: invalid integer '{raw}': {err}", self.line))
    }

    fn parse_bool(&mut self) -> Result<bool, String> {
        if self.src[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(true)
        } else if self.src[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(format!("line {}: invalid boolean token", self.line))
        }
    }

    fn parse_array(&mut self) -> Result<Vec<TomlValue>, String> {
        self.expect_byte(b'[')?;
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(items);
            }
            items.push(self.parse_value()?);
            self.skip_ws_and_comments();
            if self.peek() == Some(b',') {
                self.pos += 1;
            } else if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(items);
            } else {
                return Err(format!("line {}: expected ',' or ']' in array", self.line));
            }
        }
    }

    fn parse_inline_table(&mut self) -> Result<BTreeMap<String, TomlValue>, String> {
        self.expect_byte(b'{')?;
        let mut map = BTreeMap::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(map);
            }
            let key = self.parse_key()?;
            self.skip_inline_ws();
            self.expect_byte(b'=')?;
            self.skip_inline_ws();
            let value = self.parse_value()?;
            map.insert(key, value);
            self.skip_ws_and_comments();
            if self.peek() == Some(b',') {
                self.pos += 1;
            } else if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(map);
            } else {
                return Err(format!(
                    "line {}: expected ',' or '}}' in inline table",
                    self.line
                ));
            }
        }
    }

    fn skip_inline_ws(&mut self) {
        while let Some(byte) = self.peek() {
            if byte == b' ' || byte == b'\t' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_ws_and_comments(&mut self) {
        while let Some(byte) = self.peek() {
            match byte {
                b' ' | b'\t' | b'\r' => self.pos += 1,
                b'\n' => {
                    self.pos += 1;
                    self.line += 1;
                }
                b'#' => {
                    while let Some(ch) = self.peek() {
                        self.pos += 1;
                        if ch == b'\n' {
                            self.line += 1;
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), String> {
        match self.peek() {
            Some(byte) if byte == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(format!(
                "line {}: expected '{}'",
                self.line, expected as char
            )),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn eof(&self) -> bool {
        self.pos >= self.src.len()
    }
}

fn require_str(
    table: &BTreeMap<String, TomlValue>,
    key: &str,
    ctx: &str,
) -> Result<String, String> {
    table
        .get(key)
        .and_then(TomlValue::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("{POLICY_REL_PATH}: missing string '{key}' in {ctx}"))
}

fn optional_str_array(
    table: &BTreeMap<String, TomlValue>,
    key: &str,
) -> Result<Vec<String>, String> {
    let Some(val) = table.get(key) else {
        return Ok(Vec::new());
    };
    let items = val
        .as_array()
        .ok_or_else(|| format!("{POLICY_REL_PATH}: '{key}' must be an array"))?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("{POLICY_REL_PATH}: '{key}' must contain strings"))
        })
        .collect()
}

pub fn parse_policy(content: &str) -> Result<Policy, String> {
    let sections = TomlParser::new(content).parse_document()?;
    let root_section = sections
        .get("")
        .ok_or_else(|| format!("{POLICY_REL_PATH}: missing root table"))?;
    let naming_section = sections
        .get("naming")
        .ok_or_else(|| format!("{POLICY_REL_PATH}: requires a [naming] table"))?;
    let docs_section = sections
        .get("docs")
        .ok_or_else(|| format!("{POLICY_REL_PATH}: requires a [docs] table"))?;

    let frozen_entries = root_section
        .get("frozen_paths")
        .and_then(TomlValue::as_array)
        .ok_or_else(|| format!("{POLICY_REL_PATH}: requires frozen_paths array"))?;
    let mut frozen_paths = Vec::with_capacity(frozen_entries.len());
    for item in frozen_entries {
        let tbl = item
            .as_table()
            .ok_or_else(|| format!("{POLICY_REL_PATH}: frozen_paths entry must be a table"))?;
        frozen_paths.push(FrozenPath {
            path: require_str(tbl, "path", "frozen_paths")?,
            reason: require_str(tbl, "reason", "frozen_paths")?,
        });
    }

    let mut identifier_exceptions = Vec::new();
    if let Some(items) = naming_section
        .get("identifier_exceptions")
        .and_then(TomlValue::as_array)
    {
        for item in items {
            let tbl = item.as_table().ok_or_else(|| {
                format!("{POLICY_REL_PATH}: identifier_exceptions entry must be a table")
            })?;
            identifier_exceptions.push(IdentifierException {
                path: require_str(tbl, "path", "identifier_exceptions")?,
                identifier: require_str(tbl, "identifier", "identifier_exceptions")?,
                reason: require_str(tbl, "reason", "identifier_exceptions")?,
            });
        }
    }

    let mut markdown_exceptions = Vec::new();
    if let Some(items) = naming_section
        .get("markdown_exceptions")
        .and_then(TomlValue::as_array)
    {
        for item in items {
            let tbl = item.as_table().ok_or_else(|| {
                format!("{POLICY_REL_PATH}: markdown_exceptions entry must be a table")
            })?;
            markdown_exceptions.push(MarkdownException {
                path: require_str(tbl, "path", "markdown_exceptions")?,
                text: require_str(tbl, "text", "markdown_exceptions")?,
                reason: require_str(tbl, "reason", "markdown_exceptions")?,
            });
        }
    }

    let maintained_globs = optional_str_array(docs_section, "maintained_globs")?;

    let mut bilingual_pairs = Vec::new();
    if let Some(items) = docs_section
        .get("bilingual_pairs")
        .and_then(TomlValue::as_array)
    {
        for item in items {
            let tbl = item.as_table().ok_or_else(|| {
                format!("{POLICY_REL_PATH}: bilingual_pairs entry must be a table")
            })?;
            bilingual_pairs.push(BilingualPair {
                en: require_str(tbl, "en", "bilingual_pairs")?,
                vi: require_str(tbl, "vi", "bilingual_pairs")?,
            });
        }
    }

    let mut forbidden_patterns = Vec::new();
    if let Some(items) = docs_section
        .get("forbidden_patterns")
        .and_then(TomlValue::as_array)
    {
        for item in items {
            let tbl = item.as_table().ok_or_else(|| {
                format!("{POLICY_REL_PATH}: forbidden_patterns entry must be a table")
            })?;
            let kind_str = require_str(tbl, "kind", "forbidden_patterns")?;
            let kind = match kind_str.as_str() {
                "substring" => PatternKind::Substring,
                "substring_ci" => PatternKind::SubstringCi,
                "pr_reference" => PatternKind::PrReference,
                other => {
                    return Err(format!(
                        "{POLICY_REL_PATH}: unsupported forbidden pattern kind '{other}'"
                    ));
                }
            };
            let needle = tbl
                .get("needle")
                .and_then(TomlValue::as_str)
                .unwrap_or("")
                .to_string();
            forbidden_patterns.push(ForbiddenPattern {
                id: require_str(tbl, "id", "forbidden_patterns")?,
                kind,
                needle,
                message: require_str(tbl, "message", "forbidden_patterns")?,
                include_globs: optional_str_array(tbl, "include_globs")?,
                exclude_globs: optional_str_array(tbl, "exclude_globs")?,
            });
        }
    }

    let mut pattern_exceptions = Vec::new();
    if let Some(items) = docs_section
        .get("pattern_exceptions")
        .and_then(TomlValue::as_array)
    {
        for item in items {
            let tbl = item.as_table().ok_or_else(|| {
                format!("{POLICY_REL_PATH}: pattern_exceptions entry must be a table")
            })?;
            pattern_exceptions.push(PatternException {
                path: require_str(tbl, "path", "pattern_exceptions")?,
                pattern_id: require_str(tbl, "pattern_id", "pattern_exceptions")?,
                reason: require_str(tbl, "reason", "pattern_exceptions")?,
            });
        }
    }

    let mut scope_exceptions = Vec::new();
    if let Some(items) = docs_section
        .get("scope_exceptions")
        .and_then(TomlValue::as_array)
    {
        for item in items {
            let tbl = item.as_table().ok_or_else(|| {
                format!("{POLICY_REL_PATH}: scope_exceptions entry must be a table")
            })?;
            scope_exceptions.push(ScopeException {
                path: require_str(tbl, "path", "scope_exceptions")?,
                check: require_str(tbl, "check", "scope_exceptions")?,
                reason: require_str(tbl, "reason", "scope_exceptions")?,
            });
        }
    }

    let readme_overview_scope = if let Some(scope_tbl) = sections.get("docs.readme_overview_scope")
    {
        Some(ReadmeOverviewScope {
            path_globs: optional_str_array(scope_tbl, "path_globs")?,
            exclude_globs: optional_str_array(scope_tbl, "exclude_globs")?,
            usage_boundary_headings: optional_str_array(scope_tbl, "usage_boundary_headings")?,
            disallowed_overview_fence_langs: optional_str_array(
                scope_tbl,
                "disallowed_overview_fence_langs",
            )?,
            max_overview_inline_code_tokens: scope_tbl
                .get("max_overview_inline_code_tokens")
                .and_then(TomlValue::as_usize)
                .unwrap_or(6),
            max_overview_internal_identifiers: scope_tbl
                .get("max_overview_internal_identifiers")
                .and_then(TomlValue::as_usize)
                .unwrap_or(4),
            min_overview_field_list_run: scope_tbl
                .get("min_overview_field_list_run")
                .and_then(TomlValue::as_usize)
                .unwrap_or(4),
            max_body_schema_block_lines: scope_tbl
                .get("max_body_schema_block_lines")
                .and_then(TomlValue::as_usize)
                .unwrap_or(25),
            min_body_field_list_run: scope_tbl
                .get("min_body_field_list_run")
                .and_then(TomlValue::as_usize)
                .unwrap_or(8),
        })
    } else {
        None
    };

    Ok(Policy {
        frozen_paths,
        naming: NamingPolicy {
            identifier_exceptions,
            markdown_exceptions,
        },
        docs: DocsPolicy {
            maintained_globs,
            bilingual_pairs,
            forbidden_patterns,
            pattern_exceptions,
            scope_exceptions,
            readme_overview_scope,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_double_star_and_single_star() {
        assert!(glob_matches("docs/**/*.md", "docs/architecture.md"));
        assert!(glob_matches("docs/**/*.md", "docs/vi/contracts/ssh.md"));
        assert!(!glob_matches("docs/**/*.md", "README.md"));
        assert!(glob_matches("skills/**/*.md", "skills/feature-pr/SKILL.md"));
        assert!(glob_matches("*", "anything/file.rs"));
    }

    #[test]
    fn parse_minimal_policy_succeeds() {
        let raw = r#"
frozen_paths = [
  { path = "fixtures/**", reason = "Frozen test data." },
]

[naming]
identifier_exceptions = [
  { path = "*", identifier = "ssh2", reason = "Protocol standard name." },
]
markdown_exceptions = []

[docs]
maintained_globs = ["README.md", "docs/**/*.md"]
bilingual_pairs = [{ en = "README.md", vi = "README.vi.md" }]
forbidden_patterns = [
  { id = "pr_ref", kind = "pr_reference", message = "No PR numbers." },
]
pattern_exceptions = []
scope_exceptions = []
"#;
        let parsed = parse_policy(raw).expect("policy should parse");
        assert_eq!(parsed.frozen_paths.len(), 1);
        assert_eq!(parsed.naming.identifier_exceptions[0].identifier, "ssh2");
        assert_eq!(parsed.docs.bilingual_pairs.len(), 1);
        assert_eq!(
            parsed.docs.forbidden_patterns[0].kind,
            PatternKind::PrReference
        );
    }
}
