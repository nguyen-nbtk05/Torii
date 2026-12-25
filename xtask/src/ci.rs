//! CI helpers: required PR check aggregation and JUnit XML test summaries.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const REQUIRED_JOBS: &[&str] = &["code-quality", "linux-tests", "windows-tests"];

pub fn pr_checks_succeeded(results: &BTreeMap<String, String>) -> bool {
    let expected: BTreeSet<&str> = REQUIRED_JOBS.iter().copied().collect();
    let actual: BTreeSet<&str> = results.keys().map(String::as_str).collect();
    actual == expected && results.values().all(|status| status == "success")
}

pub fn run_verify_pr_checks() -> ExitCode {
    let mut results = BTreeMap::new();
    for &job in REQUIRED_JOBS {
        let env_key = format!("{}_RESULT", job.replace('-', "_").to_ascii_uppercase());
        let value = env::var(&env_key).unwrap_or_default();
        println!(
            "{job}: {}",
            if value.is_empty() { "missing" } else { &value }
        );
        results.insert(job.to_string(), value);
    }

    if !pr_checks_succeeded(&results) {
        println!("PR checks require every job to succeed.");
        return ExitCode::FAILURE;
    }

    println!("All required jobs succeeded.");
    ExitCode::SUCCESS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CaseStatus {
    Passed = 0,
    Skipped = 1,
    Failed = 2,
}

#[derive(Debug, Default)]
struct ParsedSuite {
    time_seconds: f64,
    cases: Vec<ParsedCase>,
}

#[derive(Debug)]
struct ParsedCase {
    classname: String,
    name: String,
    time_seconds: Option<f64>,
    status: CaseStatus,
    skip_reason: Option<String>,
}

pub fn run_summarize_tests(paths: &[PathBuf]) -> Result<(), String> {
    let summary = summarize_reports(paths)?;
    if let Ok(destination) = env::var("GITHUB_STEP_SUMMARY")
        && !destination.is_empty()
    {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&destination)
            .map_err(|err| format!("cannot write GITHUB_STEP_SUMMARY '{destination}': {err}"))?;
        file.write_all(summary.as_bytes())
            .map_err(|err| format!("failed writing GITHUB_STEP_SUMMARY: {err}"))?;
    } else {
        print!("{summary}");
    }
    Ok(())
}

fn code_cell(text: &str) -> String {
    let single_line = text.lines().map(str::trim).collect::<Vec<_>>().join(" ");
    let escaped = single_line
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('|', "&#124;")
        .replace('`', "&#96;");
    format!("<code>{escaped}</code>")
}

pub fn summarize_reports(paths: &[PathBuf]) -> Result<String, String> {
    let mut rows = vec![
        "## Test results".to_string(),
        String::new(),
        "| Suite | Passed | Failed | Skipped | Suite time (s) |".to_string(),
        "| --- | ---: | ---: | ---: | ---: |".to_string(),
    ];
    let mut timings: Vec<(f64, String, String)> = Vec::new();
    let mut skip_reasons: BTreeMap<(String, String), usize> = BTreeMap::new();

    for path in paths {
        let suite_label = title_case_stem(path);
        let xml = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(_) => {
                rows.push(format!(
                    "| {suite_label} (report unavailable) | - | - | - | - |"
                ));
                continue;
            }
        };

        let suites = parse_junit_xml(&xml)?;
        if suites.is_empty() {
            return Err(format!("no test suites in '{}'", path.display()));
        }

        let mut classifications: BTreeMap<(String, String), CaseStatus> = BTreeMap::new();
        let mut reasons_by_case: BTreeMap<(String, String), String> = BTreeMap::new();
        let mut durations: BTreeMap<(String, String), f64> = BTreeMap::new();
        let mut total_suite_time = 0.0f64;

        for suite in suites {
            total_suite_time += suite.time_seconds;
            for case in suite.cases {
                let key = (case.classname.clone(), case.name.clone());
                if case.status == CaseStatus::Skipped {
                    reasons_by_case.entry(key.clone()).or_insert_with(|| {
                        case.skip_reason
                            .unwrap_or_else(|| "Reason unavailable".to_string())
                    });
                } else if let Some(seconds) = case.time_seconds {
                    *durations.entry(key.clone()).or_insert(0.0) += seconds;
                }

                classifications
                    .entry(key)
                    .and_modify(|existing| {
                        if case.status > *existing {
                            *existing = case.status;
                        }
                    })
                    .or_insert(case.status);
            }
        }

        let passed = classifications
            .values()
            .filter(|&&s| s == CaseStatus::Passed)
            .count();
        let failed = classifications
            .values()
            .filter(|&&s| s == CaseStatus::Failed)
            .count();
        let skipped = classifications
            .values()
            .filter(|&&s| s == CaseStatus::Skipped)
            .count();

        for (key, status) in &classifications {
            if *status == CaseStatus::Skipped {
                let reason = reasons_by_case
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| "Reason unavailable".to_string());
                *skip_reasons
                    .entry((suite_label.clone(), reason))
                    .or_insert(0) += 1;
            }
        }

        rows.push(format!(
            "| {suite_label} | {passed} | {failed} | {skipped} | {total_suite_time:.2} |"
        ));

        for ((classname, name), seconds) in durations {
            let label = if classname.is_empty() {
                name
            } else {
                format!("{classname}::{name}")
            };
            timings.push((seconds, suite_label.clone(), label));
        }
    }

    if !timings.is_empty() {
        rows.push(String::new());
        rows.push("### Slowest test cases".to_string());
        rows.push(String::new());
        rows.push("| Suite | Test case | Total (s) |".to_string());
        rows.push("| --- | --- | ---: |".to_string());
        timings.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        for (seconds, suite_label, label) in timings.into_iter().take(20) {
            rows.push(format!(
                "| {suite_label} | {} | {seconds:.3} |",
                code_cell(&label)
            ));
        }
    }

    if !skip_reasons.is_empty() {
        rows.push(String::new());
        rows.push("### Skip reasons".to_string());
        rows.push(String::new());
        rows.push("| Suite | Reason | Cases |".to_string());
        rows.push("| --- | --- | ---: |".to_string());
        for ((suite_label, reason), count) in skip_reasons {
            rows.push(format!(
                "| {suite_label} | {} | {count} |",
                code_cell(&reason)
            ));
        }
    }

    rows.push(String::new());
    Ok(rows.join("\n"))
}

fn title_case_stem(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().replace('-', " "))
        .unwrap_or_else(|| "Suite".to_string());
    stem.split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency JUnit XML parser
// ---------------------------------------------------------------------------

fn parse_junit_xml(xml: &str) -> Result<Vec<ParsedSuite>, String> {
    let mut suites = Vec::new();
    let mut current_suite: Option<ParsedSuite> = None;
    let mut current_suite_name = String::new();
    let mut current_case: Option<ParsedCase> = None;
    let mut in_skipped_text = false;
    let mut skipped_buf = String::new();

    let mut pos = 0usize;
    let bytes = xml.as_bytes();
    while pos < bytes.len() {
        let Some(rel_lt) = xml[pos..].find('<') else {
            break;
        };
        if in_skipped_text {
            skipped_buf.push_str(&xml[pos..pos + rel_lt]);
        }
        let tag_start = pos + rel_lt;

        // Skip XML comments <!-- ... --> and CDATA <![CDATA[ ... ]]>
        if xml[tag_start..].starts_with("<!--") {
            let end = xml[tag_start + 4..]
                .find("-->")
                .map(|i| tag_start + 4 + i + 3)
                .unwrap_or(bytes.len());
            pos = end;
            continue;
        }
        if xml[tag_start..].starts_with("<![CDATA[") {
            let end = xml[tag_start + 9..]
                .find("]]>")
                .map(|i| tag_start + 9 + i + 3)
                .unwrap_or(bytes.len());
            pos = end;
            continue;
        }
        if xml[tag_start..].starts_with("<?") {
            let end = xml[tag_start + 2..]
                .find("?>")
                .map(|i| tag_start + 2 + i + 2)
                .unwrap_or(bytes.len());
            pos = end;
            continue;
        }

        let Some(rel_gt) = find_tag_close(&xml[tag_start..]) else {
            return Err("malformed XML: unterminated tag".to_string());
        };
        let raw_tag = &xml[tag_start + 1..tag_start + rel_gt];
        pos = tag_start + rel_gt + 1;

        let trimmed = raw_tag.trim();
        if let Some(closing) = trimmed.strip_prefix('/') {
            let tag_name = closing.trim();
            match tag_name {
                "skipped" => {
                    in_skipped_text = false;
                    if let Some(case) = current_case.as_mut()
                        && case.skip_reason.is_none()
                    {
                        let text = unescape_xml(skipped_buf.trim());
                        if !text.is_empty() {
                            case.skip_reason = Some(text);
                        }
                    }
                    skipped_buf.clear();
                }
                "testcase" => {
                    if let (Some(suite), Some(case)) = (current_suite.as_mut(), current_case.take())
                    {
                        suite.cases.push(case);
                    }
                }
                "testsuite" => {
                    if let Some(suite) = current_suite.take() {
                        suites.push(suite);
                    }
                }
                _ => {}
            }
            continue;
        }

        let self_closing = trimmed.ends_with('/');
        let inner = if self_closing {
            trimmed[..trimmed.len() - 1].trim()
        } else {
            trimmed
        };
        let (tag_name, attrs) = parse_tag_and_attrs(inner);

        match tag_name {
            "testsuite" => {
                let time_seconds = attrs
                    .get("time")
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .unwrap_or(0.0);
                current_suite_name = attrs.get("name").cloned().unwrap_or_default();
                let suite = ParsedSuite {
                    time_seconds,
                    cases: Vec::new(),
                };
                if self_closing {
                    suites.push(suite);
                } else {
                    current_suite = Some(suite);
                }
            }
            "testcase" => {
                let classname = attrs
                    .get("classname")
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| current_suite_name.clone());
                let name = attrs.get("name").cloned().unwrap_or_default();
                let time_seconds = match attrs.get("time") {
                    Some(raw) => {
                        let parsed = raw
                            .parse::<f64>()
                            .map_err(|_| format!("invalid test duration for {name}"))?;
                        if !parsed.is_finite() || parsed < 0.0 {
                            return Err(format!("invalid test duration for {name}"));
                        }
                        Some(parsed)
                    }
                    None => None,
                };
                let case = ParsedCase {
                    classname,
                    name,
                    time_seconds,
                    status: CaseStatus::Passed,
                    skip_reason: None,
                };
                if self_closing {
                    if let Some(suite) = current_suite.as_mut() {
                        suite.cases.push(case);
                    }
                } else {
                    current_case = Some(case);
                }
            }
            "failure" | "error" => {
                if let Some(case) = current_case.as_mut() {
                    case.status = CaseStatus::Failed;
                }
            }
            "skipped" => {
                if let Some(case) = current_case.as_mut() {
                    if case.status < CaseStatus::Skipped {
                        case.status = CaseStatus::Skipped;
                    }
                    if let Some(msg) = attrs.get("message").filter(|m| !m.trim().is_empty()) {
                        case.skip_reason = Some(msg.clone());
                    }
                    if !self_closing {
                        in_skipped_text = true;
                        skipped_buf.clear();
                    }
                }
            }
            _ => {}
        }
    }

    Ok(suites)
}

fn find_tag_close(slice: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, &byte) in slice.as_bytes().iter().enumerate() {
        match quote {
            Some(q) if byte == q => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return Some(idx),
            None => {}
        }
    }
    None
}

fn parse_tag_and_attrs(inner: &str) -> (&str, BTreeMap<String, String>) {
    let mut attrs = BTreeMap::new();
    let tag_end = inner
        .find(|c: char| c.is_ascii_whitespace())
        .unwrap_or(inner.len());
    let tag_name = &inner[..tag_end];
    let mut rest = inner[tag_end..].trim_start();

    while !rest.is_empty() {
        let Some(eq_idx) = rest.find('=') else {
            break;
        };
        let key = rest[..eq_idx].trim();
        rest = rest[eq_idx + 1..].trim_start();
        let Some(quote) = rest.chars().next().filter(|&c| c == '"' || c == '\'') else {
            break;
        };
        rest = &rest[1..];
        let Some(end_q) = rest.find(quote) else {
            break;
        };
        let val = unescape_xml(&rest[..end_q]);
        attrs.insert(key.to_string(), val);
        rest = rest[end_q + 1..].trim_start();
    }

    (tag_name, attrs)
}

fn unescape_xml(input: &str) -> String {
    input
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_pr_checks_requires_all_three_success() {
        let mut results = BTreeMap::new();
        results.insert("code-quality".to_string(), "success".to_string());
        results.insert("linux-tests".to_string(), "success".to_string());
        results.insert("windows-tests".to_string(), "success".to_string());
        assert!(pr_checks_succeeded(&results));

        results.insert("windows-tests".to_string(), "skipped".to_string());
        assert!(!pr_checks_succeeded(&results));
    }

    #[test]
    fn junit_parser_counts_passed_failed_and_skipped() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites>
  <testsuite name="rust" tests="3" time="1.50">
    <testcase classname="ssh" name="connects" time="0.50" />
    <testcase classname="ssh" name="times_out" time="0.75"><failure message="boom"/></testcase>
    <testcase classname="ssh" name="docker_live" time="0.00"><skipped message="no docker"/></testcase>
  </testsuite>
</testsuites>"#;
        let suites = parse_junit_xml(xml).expect("valid junit xml");
        assert_eq!(suites.len(), 1);
        assert_eq!(suites[0].cases.len(), 3);
        assert_eq!(suites[0].cases[0].status, CaseStatus::Passed);
        assert_eq!(suites[0].cases[1].status, CaseStatus::Failed);
        assert_eq!(suites[0].cases[2].status, CaseStatus::Skipped);
        assert_eq!(suites[0].cases[2].skip_reason.as_deref(), Some("no docker"));
    }
}
