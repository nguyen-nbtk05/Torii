//! Check maintained paths, Rust source identifiers, and Markdown docs
//! for temporary work codes or revision suffixes.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::policy::{IdentifierException, MarkdownException, NamingPolicy, glob_matches};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Violation {
    pub path: String,
    pub line: usize,
    pub identifier: String,
    pub rule: String,
}

impl Violation {
    pub fn render(&self) -> String {
        format!(
            "{}:{}: '{}': {}",
            self.path, self.line, self.identifier, self.rule
        )
    }
}

/// Well-known technical standard, primitive, and protocol names whose digits
/// represent real domain meaning rather than temporary revision suffixes.
fn is_standard_technical_token(lower: &str) -> bool {
    const EXACT: &[&str] = &[
        "i8",
        "i16",
        "i32",
        "i64",
        "i128",
        "u8",
        "u16",
        "u32",
        "u64",
        "u128",
        "f32",
        "f64",
        "utf8",
        "utf16",
        "utf16le",
        "utf32",
        "ipv4",
        "ipv6",
        "ssh2",
        "socks5",
        "ed25519",
        "x25519",
        "base32",
        "base64",
        "uuid4",
        "uuid7",
        "sqlite3",
        "x11",
        "x509",
        "asn1",
        "pkcs1",
        "pkcs8",
        "crc32",
        "md5",
        "aes128",
        "aes256",
        "argon2",
        "argon2id",
        "chacha20poly1305",
        "xchacha20",
        "xchacha20poly1305",
        "flate2",
        "tls12",
        "tls13",
        "h264",
        "h265",
        "vp8",
        "vp9",
        "av1",
        "sftp3",
        "sftp4",
        "sftp6",
        "http1",
        "http2",
        "http3",
        "s3",
        "sigv4",
        "bgra8",
        "bgra32",
        "rgba8",
        "rgba32",
        "win32",
        "win64",
        "aarch64",
        "x86_64",
        "arm64",
        "amd64",
        "ctrl",
        "f1",
        "f2",
        "f3",
        "f4",
        "f5",
        "f6",
        "f7",
        "f8",
        "f9",
        "f10",
        "f11",
        "f12",
    ];
    if EXACT.contains(&lower) {
        return true;
    }
    // Check underscore-separated segments for well-known technical tokens.
    let segments: Vec<&str> = lower.split('_').filter(|s| !s.is_empty()).collect();
    !segments.is_empty()
        && segments
            .iter()
            .all(|seg| !segment_has_disallowed_marker(seg))
}

fn segment_has_disallowed_marker(seg: &str) -> bool {
    if is_standard_segment(seg) {
        return false;
    }
    has_identifier_marker(seg) || seg.ends_with(|ch: char| ch.is_ascii_digit())
}

fn is_standard_segment(seg: &str) -> bool {
    const ALLOWED_SEGMENTS: &[&str] = &[
        "i8",
        "i16",
        "i32",
        "i64",
        "i128",
        "u8",
        "u16",
        "u32",
        "u64",
        "u128",
        "f32",
        "f64",
        "utf8",
        "utf16",
        "utf16le",
        "utf32",
        "ipv4",
        "ipv6",
        "ssh2",
        "socks5",
        "ed25519",
        "x25519",
        "base32",
        "base64",
        "uuid4",
        "uuid7",
        "sqlite3",
        "x11",
        "x509",
        "asn1",
        "pkcs1",
        "pkcs8",
        "crc32",
        "md5",
        "sha1",
        "sha2",
        "sha256",
        "sha384",
        "sha512",
        "aes128",
        "aes256",
        "argon2",
        "argon2id",
        "chacha20",
        "chacha20poly1305",
        "xchacha20",
        "xchacha20poly1305",
        "poly1305",
        "flate2",
        "tls12",
        "tls13",
        "http1",
        "http2",
        "http3",
        "s3",
        "sigv4",
        "bgra8",
        "bgra32",
        "rgba8",
        "rgba32",
        "h264",
        "h265",
        "vp8",
        "vp9",
        "av1",
        "win32",
        "win64",
        "x86",
        "arm64",
        "amd64",
        "aarch64",
        "iso8601",
        "rfc",
        "osc52",
        "ansi",
        "vt100",
        "xterm256",
        "e2ee",
    ];
    if ALLOWED_SEGMENTS.contains(&seg) {
        return true;
    }
    if let Some(rest) = seg.strip_prefix("rfc")
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    if let Some(rest) = seg.strip_prefix("sha")
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    if let Some(rest) = seg.strip_prefix("cve")
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    if let Some(rest) = seg.strip_prefix("com").or_else(|| seg.strip_prefix("lpt"))
        && rest.len() == 1
        && matches!(rest.as_bytes()[0], b'1'..=b'9')
    {
        return true;
    }
    false
}

/// Extract the final CamelCase word (lowercased) from an underscore-free segment.
/// For example, `DynamicSocks5` yields `"socks5"`, while `Client2` yields `"client2"`.
fn trailing_camel_word(segment: &str) -> (usize, String) {
    let bytes = segment.as_bytes();
    let mut start = 0;
    for idx in 1..bytes.len() {
        if bytes[idx - 1].is_ascii_lowercase() && bytes[idx].is_ascii_uppercase() {
            start = idx;
        }
    }
    (start, segment[start..].to_ascii_lowercase())
}

/// Check whether the CamelCase prefix before a trailing technical segment
/// (such as `Stage4Parser` before `Ipv6` in `Stage4ParserIpv6`) contains a
/// revision/work marker when split on lowercase-to-uppercase or digit-to-uppercase
/// boundaries.
fn camel_prefix_has_marker(prefix: &str) -> bool {
    if prefix.is_empty() {
        return false;
    }
    let bytes = prefix.as_bytes();
    let mut start = 0;
    for idx in 1..bytes.len() {
        let prev = bytes[idx - 1];
        let curr = bytes[idx];
        if (prev.is_ascii_lowercase() || prev.is_ascii_digit()) && curr.is_ascii_uppercase() {
            let part = prefix[start..idx].to_ascii_lowercase();
            if !is_standard_segment(&part) && is_single_marker_token(&part) {
                return true;
            }
            start = idx;
        }
    }
    let tail = prefix[start..].to_ascii_lowercase();
    !is_standard_segment(&tail) && is_single_marker_token(&tail)
}

/// Detect temporary revision/work markers like `v1`, `r2`, `rev3`, `cp1`, `d01`,
/// `q03`, `stage4`, `format_2`, `schema2`, `revision_3`, `version2`.
fn has_identifier_marker(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    let bytes = lower.as_bytes();

    // Check explicit word prefixes: `format_?N`, `schema_?N`, `revision_?N`, `version_?N`.
    for prefix in ["format", "schema", "revision", "version"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let digits = rest.strip_prefix('_').unwrap_or(rest);
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }

    // Check short marker prefixes (`rev`, `stage`, `cp`, `v`, `r`, `d`, `c`, `q`)
    // followed by a non-zero number (optionally zero-padded).
    for prefix in ["stage", "rev", "cp", "v", "r", "d", "c", "q"] {
        if let Some(rest) = lower.strip_prefix(prefix)
            && is_positive_digits(rest)
        {
            return true;
        }
    }

    // Also inspect camelCase boundaries inside a single segment (e.g., `ClientV2`, `SessionRev3`).
    let orig_bytes = segment.as_bytes();
    let mut start = 0;
    for idx in 1..orig_bytes.len() {
        let prev = orig_bytes[idx - 1];
        let curr = orig_bytes[idx];
        if prev.is_ascii_lowercase() && curr.is_ascii_uppercase() {
            let part = &lower[start..idx];
            if !is_standard_segment(part) && is_single_marker_token(part) {
                return true;
            }
            start = idx;
        }
    }
    if start > 0 {
        let tail = &lower[start..];
        if !is_standard_segment(tail) && is_single_marker_token(tail) {
            return true;
        }
    }

    // Catch trailing `v1`/`rev2`/`cp1`/`stage3` directly attached in lowercase if preceded by underscore.
    let _ = bytes;
    false
}

fn is_single_marker_token(lower: &str) -> bool {
    for prefix in ["format", "schema", "revision", "version"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let digits = rest.strip_prefix('_').unwrap_or(rest);
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    for prefix in ["stage", "rev", "cp", "v", "r", "d", "c", "q"] {
        if let Some(rest) = lower.strip_prefix(prefix)
            && is_positive_digits(rest)
        {
            return true;
        }
    }
    false
}

fn is_positive_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) && text.bytes().any(|b| b != b'0')
}

pub fn candidate_reason(identifier: &str) -> Option<&'static str> {
    let lower = identifier.to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    // Preserve standard HTTP status & exit code suffixes (e.g., `returns_http_404`, `exits_1`).
    if let Some(rest) = lower.rsplit("_http_").next()
        && lower.contains("_http_")
        && rest.len() == 3
        && matches!(rest.as_bytes()[0], b'1'..=b'5')
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    if (lower.contains("_exit_") || lower.contains("_exits_"))
        && lower
            .rsplit('_')
            .next()
            .is_some_and(|tail| !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    if is_standard_technical_token(&lower) {
        return None;
    }

    // Split by `_` and check each segment (preserving original casing for CamelCase).
    for segment in identifier.split('_').filter(|s| !s.is_empty()) {
        let seg_lower = segment.to_ascii_lowercase();
        if is_standard_segment(&seg_lower) {
            continue;
        }
        if has_identifier_marker(segment) {
            return Some("use a semantic name; keep contract revisions in explicit data");
        }
    }

    if identifier.ends_with(|ch: char| ch.is_ascii_digit()) {
        // Allow trailing standard segment in snake_case or CamelCase
        // (e.g., `parse_ipv6`, `encode_base64`, `DynamicSocks5`), while still
        // rejecting embedded revision markers in the CamelCase prefix (e.g., `Stage4ParserIpv6`).
        let last_raw = identifier.rsplit('_').next().unwrap_or(identifier);
        let last_seg = last_raw.to_ascii_lowercase();
        if is_standard_segment(&last_seg) {
            return None;
        }
        let (tail_start, last_camel) = trailing_camel_word(last_raw);
        if is_standard_segment(&last_camel) {
            if camel_prefix_has_marker(&last_raw[..tail_start]) {
                return Some("use a semantic name; keep contract revisions in explicit data");
            }
            return None;
        }
        return Some("replace an arbitrary numeric suffix with the component's role");
    }

    None
}

fn is_identifier_exempt(path: &str, identifier: &str, exceptions: &[IdentifierException]) -> bool {
    exceptions
        .iter()
        .any(|item| glob_matches(&item.path, path) && item.identifier == identifier)
}

fn is_markdown_exempt(path: &str, text: &str, exceptions: &[MarkdownException]) -> bool {
    exceptions
        .iter()
        .any(|item| item.path == path && item.text == text)
}

/// Lex Rust source code and return `(line_number, identifier)` pairs outside comments,
/// string literals, raw strings, byte strings, char literals, and lifetimes.
pub fn extract_rust_identifiers(source: &str) -> Vec<(usize, String)> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut line = 1usize;
    let mut identifiers = Vec::new();

    while i < len {
        let b = bytes[i];

        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }

        // Line comment: // ...
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Nested block comment: /* ... */
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        // Raw string / raw byte / raw C string: r"...", r#"..."#, br#"..."#, cr#"..."#
        if let Some((next_i, added_lines)) = try_skip_raw_string(bytes, i) {
            i = next_i;
            line += added_lines;
            continue;
        }

        // Normal string / byte string / C string: "...", b"...", c"..."
        if b == b'"' || ((b == b'b' || b == b'c') && i + 1 < len && bytes[i + 1] == b'"') {
            if b != b'"' {
                i += 1;
            }
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(len);
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    if bytes[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
            continue;
        }

        // Byte literal b'...' or char literal 'a' / '\n' or lifetime 'a
        if b == b'\'' || (b == b'b' && i + 1 < len && bytes[i + 1] == b'\'') {
            if b == b'b' {
                i += 1;
            }
            i += 1;
            if i < len && bytes[i] == b'\\' {
                i += 1;
                while i < len && bytes[i] != b'\'' && bytes[i] != b'\n' {
                    i += 1;
                }
                if i < len && bytes[i] == b'\'' {
                    i += 1;
                }
            } else if i + 1 < len && bytes[i + 1] == b'\'' {
                i += 2;
            } else {
                // Lifetime token like `'a` or `'static`: skip identifier after quote.
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            continue;
        }

        // Numeric literals (`0b1010_0101`, `0xFF_u8`, `0o755`, `1_000usize`, `1.5e-3f64`)
        if b.is_ascii_digit() {
            i += 1;
            while i < len {
                let c = bytes[i];
                let is_exp_sign = (c == b'+' || c == b'-')
                    && matches!(bytes.get(i.saturating_sub(1)), Some(b'e' | b'E'));
                if c.is_ascii_alphanumeric() || c == b'_' || is_exp_sign {
                    i += 1;
                } else {
                    break;
                }
            }
            continue;
        }

        // Rust identifier (including raw identifiers r#ident)
        if b == b'r'
            && i + 2 < len
            && bytes[i + 1] == b'#'
            && (bytes[i + 2].is_ascii_alphabetic() || bytes[i + 2] == b'_')
        {
            i += 2;
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if let Ok(ident) = std::str::from_utf8(&bytes[start..i]) {
                identifiers.push((line, ident.to_string()));
            }
            continue;
        }

        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if let Ok(ident) = std::str::from_utf8(&bytes[start..i]) {
                identifiers.push((line, ident.to_string()));
            }
            continue;
        }

        i += 1;
    }

    identifiers
}

fn try_skip_raw_string(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let len = bytes.len();
    let mut pos = start;
    if (bytes[pos] == b'b' || bytes[pos] == b'c') && pos + 1 < len && bytes[pos + 1] == b'r' {
        pos += 1;
    }
    if bytes[pos] != b'r' {
        return None;
    }
    pos += 1;
    let mut hashes = 0usize;
    while pos < len && bytes[pos] == b'#' {
        hashes += 1;
        pos += 1;
    }
    if pos >= len || bytes[pos] != b'"' {
        return None;
    }
    pos += 1;
    let mut added_lines = 0usize;
    while pos < len {
        if bytes[pos] == b'\n' {
            added_lines += 1;
            pos += 1;
            continue;
        }
        if bytes[pos] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && pos + 1 + matched < len && bytes[pos + 1 + matched] == b'#' {
                matched += 1;
            }
            if matched == hashes {
                return Some((pos + 1 + hashes, added_lines));
            }
        }
        pos += 1;
    }
    Some((len, added_lines))
}

pub fn rust_violations(source: &str, path: &str, policy: &NamingPolicy) -> Vec<Violation> {
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    for (line, ident) in extract_rust_identifiers(source) {
        if !seen.insert((line, ident.clone())) {
            continue;
        }
        if let Some(reason) = candidate_reason(&ident)
            && !is_identifier_exempt(path, &ident, &policy.identifier_exceptions)
        {
            found.push(Violation {
                path: path.to_string(),
                line,
                identifier: ident,
                rule: reason.to_string(),
            });
        }
    }
    found.sort();
    found
}

pub fn markdown_violations(source: &str, path: &str, policy: &NamingPolicy) -> Vec<Violation> {
    let mut found = Vec::new();
    let mut in_fence = false;
    let mut fence_char = ' ';
    let mut fence_len = 0usize;

    for (idx, line) in source.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line.trim_start();
        if let Some((ch, count, rest)) = parse_fence_line(trimmed) {
            if !in_fence {
                in_fence = true;
                fence_char = ch;
                fence_len = count;
                continue;
            } else if ch == fence_char && count >= fence_len && rest.trim().is_empty() {
                in_fence = false;
                continue;
            }
        }
        if in_fence {
            continue;
        }

        // Check Markdown headings for revision/work codes.
        if let Some(title) = strip_heading_prefix(trimmed) {
            for token in tokenize_words(title) {
                if is_heading_revision_marker(token)
                    && !is_markdown_exempt(path, token, &policy.markdown_exceptions)
                {
                    found.push(Violation {
                        path: path.to_string(),
                        line: line_no,
                        identifier: token.to_string(),
                        rule: "revision or work code in a maintained heading".to_string(),
                    });
                }
            }
        }

        // Check prose outside inline code and URLs for temporary work markers.
        let prose = strip_inline_code_and_urls(line);
        for token in tokenize_prose_markers(&prose) {
            if is_css_hex_color(token) {
                continue;
            }
            let normalized = token.trim_start_matches('#').trim_end_matches('.');
            if is_work_text_marker(normalized)
                && !is_markdown_exempt(path, normalized, &policy.markdown_exceptions)
            {
                found.push(Violation {
                    path: path.to_string(),
                    line: line_no,
                    identifier: normalized.to_string(),
                    rule: "temporary work identifier in maintained documentation".to_string(),
                });
            }
        }

        // Check single-identifier inline code spans (e.g., `crawler2`, `SessionV1`).
        for code in extract_inline_code_spans(line) {
            if !is_single_code_identifier(code) || is_hex_hash(code) {
                continue;
            }
            if let Some(reason) = candidate_reason(code)
                && !is_markdown_exempt(path, code, &policy.markdown_exceptions)
            {
                found.push(Violation {
                    path: path.to_string(),
                    line: line_no,
                    identifier: code.to_string(),
                    rule: format!(
                        "versioned code identifier in maintained documentation: {reason}"
                    ),
                });
            }
        }
    }

    found.sort();
    found
}

fn parse_fence_line(trimmed: &str) -> Option<(char, usize, &str)> {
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

fn strip_heading_prefix(trimmed: &str) -> Option<&str> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
        Some(trimmed[hashes + 1..].trim())
    } else {
        None
    }
}

fn tokenize_words(text: &str) -> Vec<&str> {
    text.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '.')
        .filter(|tok| !tok.is_empty())
        .collect()
}

fn is_heading_revision_marker(token: &str) -> bool {
    // Allow dotted semantic versions like `v2.0` or `0.1.0`.
    if token.contains('.') {
        return false;
    }
    let lower = token.to_ascii_lowercase();
    if is_standard_technical_token(&lower) {
        return false;
    }
    is_single_marker_token(&lower)
}

fn strip_inline_code_and_urls(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_code = false;
    for ch in line.chars() {
        if ch == '`' {
            in_code = !in_code;
            out.push(' ');
        } else if !in_code {
            out.push(ch);
        }
    }
    // Remove http:// and https:// URLs.
    let mut cleaned = String::with_capacity(out.len());
    for word in out.split_whitespace() {
        if word.contains("http://") || word.contains("https://") {
            continue;
        }
        cleaned.push_str(word);
        cleaned.push(' ');
    }
    cleaned
}

fn tokenize_prose_markers(prose: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;

    for (idx, ch) in prose.char_indices() {
        if ch == '#' {
            if let Some(s) = start.replace(idx)
                && s < idx
            {
                tokens.push(&prose[s..idx]);
            }
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.' {
            if start.is_none() {
                start = Some(idx);
            }
        } else if let Some(s) = start.take()
            && s < idx
        {
            tokens.push(&prose[s..idx]);
        }
    }
    if let Some(s) = start
        && s < prose.len()
    {
        tokens.push(&prose[s..]);
    }
    tokens
}

fn is_css_hex_color(token: &str) -> bool {
    let Some(hex) = token.trim_end_matches('.').strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Detect temporary work tracking tags in prose: `V1`, `V01`, `R2`, `D01`, `C02`,
/// `Q03`, `G1`, `CP1`, `Stage4`, `Rev3`, `v01`, etc. (excluding dotted versions like `v2.0`).
fn is_work_text_marker(token: &str) -> bool {
    if token.contains('.') || token.contains('-') || token.contains('_') {
        return false;
    }
    for prefix in ["CP", "Stage", "Rev"] {
        if let Some(rest) = token.strip_prefix(prefix)
            && is_positive_digits(rest)
        {
            return true;
        }
    }
    for prefix in ["V", "R", "D", "C", "Q", "G"] {
        if let Some(rest) = token.strip_prefix(prefix)
            && is_positive_digits(rest)
        {
            return true;
        }
    }
    for prefix in ["v", "r", "d", "c", "q", "g"] {
        if let Some(rest) = token.strip_prefix(prefix)
            && rest.starts_with('0')
            && is_positive_digits(rest)
        {
            return true;
        }
    }
    false
}

fn extract_inline_code_spans(line: &str) -> Vec<&str> {
    let mut spans = Vec::new();
    let mut start = None;
    for (idx, ch) in line.char_indices() {
        if ch == '`' {
            match start {
                None => start = Some(idx + 1),
                Some(s) => {
                    spans.push(&line[s..idx]);
                    start = None;
                }
            }
        }
    }
    spans
}

fn is_single_code_identifier(code: &str) -> bool {
    let mut chars = code.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() && first != '_' {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn is_hex_hash(code: &str) -> bool {
    (7..=64).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn scan_project(root: &Path, files: &[String], policy: &NamingPolicy) -> Vec<Violation> {
    let mut violations = Vec::new();

    for relative in files {
        let full_path = root.join(relative);
        for component in Path::new(relative).components() {
            let name = component.as_os_str().to_string_lossy();
            let stem = Path::new(name.as_ref())
                .file_stem()
                .map(|s| s.to_string_lossy())
                .unwrap_or_else(|| name.clone());
            if let Some(reason) = candidate_reason(&stem)
                && !is_identifier_exempt(relative, &name, &policy.identifier_exceptions)
                && !is_identifier_exempt(relative, &stem, &policy.identifier_exceptions)
            {
                violations.push(Violation {
                    path: relative.clone(),
                    line: 1,
                    identifier: name.into_owned(),
                    rule: format!("version/work marker in maintained path: {reason}"),
                });
            }
        }

        if relative.ends_with(".rs") {
            match fs::read_to_string(&full_path) {
                Ok(source) => violations.extend(rust_violations(&source, relative, policy)),
                Err(err) => violations.push(Violation {
                    path: relative.clone(),
                    line: 1,
                    identifier: "io_error".to_string(),
                    rule: format!("cannot read Rust source for naming review: {err}"),
                }),
            }
        } else if relative.ends_with(".md") || relative.ends_with(".markdown") {
            match fs::read_to_string(&full_path) {
                Ok(source) => violations.extend(markdown_violations(&source, relative, policy)),
                Err(err) => violations.push(Violation {
                    path: relative.clone(),
                    line: 1,
                    identifier: "io_error".to_string(),
                    rule: format!("cannot read Markdown for naming review: {err}"),
                }),
            }
        }
    }

    violations.sort();
    violations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_temporary_revision_and_counter_names() {
        assert!(candidate_reason("session_v2").is_some());
        assert!(candidate_reason("ClientRev3").is_some());
        assert!(candidate_reason("crawler2").is_some());
        assert!(candidate_reason("stage4_runner").is_some());
    }

    #[test]
    fn allows_standard_protocol_and_crypto_names() {
        assert_eq!(candidate_reason("parse_ipv6"), None);
        assert_eq!(candidate_reason("ssh2_transport"), None);
        assert_eq!(candidate_reason("socks5_proxy"), None);
        assert_eq!(candidate_reason("DynamicSocks5"), None);
        assert_eq!(candidate_reason("ParseIpv6"), None);
        assert_eq!(candidate_reason("V8Engine"), None);
        assert_eq!(candidate_reason("COM1"), None);
        assert_eq!(candidate_reason("LPT9"), None);
        assert_eq!(candidate_reason("sha256_digest"), None);
        assert_eq!(candidate_reason("ed25519_key"), None);
        assert_eq!(candidate_reason("rfc4253_banner"), None);
        assert_eq!(candidate_reason("returns_http_404"), None);
        assert_eq!(candidate_reason("S3"), None);
        assert_eq!(candidate_reason("s3"), None);
        assert_eq!(candidate_reason("SigV4"), None);
        assert_eq!(candidate_reason("aws_sigv4_sign"), None);
        assert_eq!(candidate_reason("Bgra8"), None);
        assert_eq!(candidate_reason("BgrA32"), None);
        assert_eq!(candidate_reason("Argon2id"), None);
        assert_eq!(candidate_reason("XChaCha20"), None);
        assert_eq!(candidate_reason("chacha20poly1305"), None);
        assert_eq!(candidate_reason("XChaCha20Poly1305"), None);
        assert_eq!(candidate_reason("flate2"), None);
        assert_eq!(candidate_reason("encode_utf16le"), None);
        assert!(candidate_reason("Stage4ParserIpv6").is_some());
        assert!(candidate_reason("DynamicProxy2").is_some());
        assert!(candidate_reason("Client2").is_some());
    }

    #[test]
    fn rust_lexer_ignores_strings_and_comments() {
        let src = r##"
// session_v2 inside comment must be ignored
/* nested /* crawler2 */ block comment */
const TEXT: &str = "Stage4 V1 CP1";
const RAW: &str = r#"V2 "rev3""#;
const MASK: u8 = 0b1100_0000;
const HEX: u32 = 0xdead_beef_u32;
const OCT: u16 = 0o755;
const NUM: f64 = 1.5e-3f64;
fn connect_ssh2<'a>(input: &'a str) -> &'a str { input }
fn bad_helper_v2() {}
"##;
        let violations = rust_violations(src, "crates/demo/src/lib.rs", &NamingPolicy::default());
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].identifier, "bad_helper_v2");
    }

    #[test]
    fn markdown_flags_work_markers_outside_fences() {
        let doc = "# Overview\n\nImplemented in CP1 with `client2`.\n\n```rust\nlet v2 = 1;\n```\n";
        let violations = markdown_violations(doc, "docs/sample.md", &NamingPolicy::default());
        assert_eq!(violations.len(), 2);
        assert!(violations.iter().any(|v| v.identifier == "CP1"));
        assert!(violations.iter().any(|v| v.identifier == "client2"));
    }

    #[test]
    fn markdown_ignores_css_hex_colors_but_keeps_short_work_markers() {
        let doc = "danger-light: \"#D93025\"\nalpha: \"#C01234FF\"\nUses #D93025.\nRef #D01 and #CP1 here.\nSee [checkpoint](PLAN.md#CP1) and CP1#CP2.\n";
        let violations = markdown_violations(doc, "DESIGN.md", &NamingPolicy::default());
        assert_eq!(violations.len(), 5);
        assert_eq!(
            violations.iter().filter(|v| v.identifier == "D01").count(),
            1
        );
        assert_eq!(
            violations.iter().filter(|v| v.identifier == "CP1").count(),
            3
        );
        assert_eq!(
            violations.iter().filter(|v| v.identifier == "CP2").count(),
            1
        );
    }
}
