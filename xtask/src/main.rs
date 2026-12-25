//! Repository automation, quality checks, and CI utilities for Torii.

mod ci;
mod docs;
mod naming;
mod policy;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("xtask error: {message}");
            ExitCode::from(2)
        }
    }
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    let Some(command) = args.first().map(String::as_str) else {
        print_usage();
        return Ok(ExitCode::from(2));
    };

    match command {
        "quality" => run_quality(&args[1..]),
        "ci" => run_ci(&args[1..]),
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!(
            "unknown command '{other}' (expected 'quality' or 'ci')"
        )),
    }
}

fn print_usage() {
    println!(
        "Usage:\n\
         \x20 cargo xtask quality [all|naming|docs] [--root <PATH>]\n\
         \x20 cargo xtask ci verify-pr-checks\n\
         \x20 cargo xtask ci summarize-tests <JUNIT_XML>..."
    );
}

fn run_quality(args: &[String]) -> Result<ExitCode, String> {
    let mut check_kind = "all";
    let mut root: Option<PathBuf> = None;
    let mut idx = 0;

    while idx < args.len() {
        match args[idx].as_str() {
            "all" | "naming" | "docs" => {
                check_kind = args[idx].as_str();
                idx += 1;
            }
            "--root" => {
                let value = args
                    .get(idx + 1)
                    .ok_or_else(|| "--root requires a path argument".to_string())?;
                root = Some(PathBuf::from(value));
                idx += 2;
            }
            "-h" | "--help" => {
                print_usage();
                return Ok(ExitCode::SUCCESS);
            }
            other => {
                return Err(format!("unknown quality argument '{other}'"));
            }
        }
    }

    let root = match root {
        Some(path) => path
            .canonicalize()
            .map_err(|err| format!("cannot resolve root '{}': {err}", path.display()))?,
        None => policy::workspace_root()?,
    };

    let loaded_policy = policy::read_policy(&root)?;
    let files = policy::maintained_files(&root, &loaded_policy.frozen_paths);

    let mut failed = false;

    if check_kind == "all" || check_kind == "naming" {
        let violations = naming::scan_project(&root, &files, &loaded_policy.naming);
        for violation in &violations {
            println!("{}", violation.render());
        }
        if violations.is_empty() {
            println!("Naming check passed.");
        } else {
            eprintln!("Naming check failed: {} issue(s).", violations.len());
            failed = true;
        }
    }

    if check_kind == "all" || check_kind == "docs" {
        let violations = docs::scan_documentation(&root, &files, &loaded_policy.docs);
        for violation in &violations {
            println!("{}", violation.render());
        }
        if violations.is_empty() {
            println!("Documentation check passed.");
        } else {
            eprintln!("Documentation check failed: {} issue(s).", violations.len());
            failed = true;
        }
    }

    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn run_ci(args: &[String]) -> Result<ExitCode, String> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        return Err(
            "missing ci subcommand (expected 'verify-pr-checks' or 'summarize-tests')".to_string(),
        );
    };

    match subcommand {
        "verify-pr-checks" => Ok(ci::run_verify_pr_checks()),
        "summarize-tests" => {
            if args.len() < 2 {
                return Err(
                    "summarize-tests requires at least one JUnit XML report path".to_string(),
                );
            }
            let paths: Vec<PathBuf> = args[1..].iter().map(PathBuf::from).collect();
            ci::run_summarize_tests(&paths)?;
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!("unknown ci subcommand '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crate::policy;

    const LIBRARY_CRATES: &[&str] = &[
        "domain", "storage", "sync", "ssh", "terminal", "editor", "monitor", "remote",
    ];
    const WORKSPACE_CRATES: &[&str] = &[
        "desktop", "domain", "storage", "sync", "ssh", "terminal", "editor", "monitor", "remote",
        "xtask",
    ];

    fn extract_declared_dependencies(manifest: &str) -> Vec<String> {
        let mut in_deps = false;
        let mut deps = Vec::new();
        for raw_line in manifest.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                in_deps = matches!(
                    line,
                    "[dependencies]" | "[dev-dependencies]" | "[build-dependencies]"
                );
                continue;
            }
            if in_deps && let Some((lhs, _)) = line.split_once('=') {
                let key = lhs.trim();
                let dep_name = key.split('.').next().unwrap_or(key).trim();
                if !dep_name.is_empty() {
                    deps.push(dep_name.to_string());
                }
            }
        }
        deps
    }

    fn read_manifest(root: &Path, rel: &str) -> String {
        fs::read_to_string(root.join(rel))
            .unwrap_or_else(|err| panic!("expected manifest '{rel}' to exist: {err}"))
    }

    #[test]
    fn workspace_crate_boundaries_follow_architecture_rules() {
        let root = policy::workspace_root().expect("workspace root");

        // `crates/domain` must remain a pure leaf crate with zero workspace dependencies.
        let domain_manifest = read_manifest(&root, "crates/domain/Cargo.toml");
        assert!(
            domain_manifest.contains("publish = false"),
            "crates/domain must set publish = false"
        );
        let domain_deps = extract_declared_dependencies(&domain_manifest);
        for dep in &domain_deps {
            assert!(
                !WORKSPACE_CRATES.contains(&dep.as_str()),
                "crates/domain must not depend on workspace crate '{dep}'"
            );
        }

        // Sibling crates under `crates/` may depend only on `domain` among workspace crates.
        for &crate_name in LIBRARY_CRATES {
            assert!(
                !crate_name.contains("torii") && !crate_name.contains("pakuru"),
                "workspace crate directory '{crate_name}' must stay brand-agnostic"
            );
            if crate_name == "domain" {
                continue;
            }
            let manifest_path = format!("crates/{crate_name}/Cargo.toml");
            let manifest = read_manifest(&root, &manifest_path);
            assert!(
                manifest.contains("publish = false"),
                "{manifest_path} must set publish = false"
            );
            let deps = extract_declared_dependencies(&manifest);
            assert!(
                deps.iter().any(|d| d == "domain"),
                "{manifest_path} should depend on crates/domain"
            );
            for dep in &deps {
                if WORKSPACE_CRATES.contains(&dep.as_str()) {
                    assert_eq!(
                        dep, "domain",
                        "{manifest_path} must not depend on sibling or app crate '{dep}'"
                    );
                }
            }
        }

        // `apps/desktop` exists as the composition root and sets publish = false.
        let desktop_manifest = read_manifest(&root, "apps/desktop/Cargo.toml");
        assert!(
            desktop_manifest.contains("publish = false"),
            "apps/desktop must set publish = false"
        );
    }
}
