//! Cross-platform local shell discovery without spawning child processes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use domain::model::{LocalPtyConfig, LocalShellKind, LocalShellProfile};

/// Outcome of shell discovery, including a structured `fallback_override`
/// whenever a configured custom shell is missing or not executable on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellDiscovery {
    pub profiles: Vec<LocalShellProfile>,
    pub fallback_override: Option<String>,
}

/// Default environment injected into every local PTY session.
pub fn default_pty_env() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("TERM".to_string(), "xterm-256color".to_string()),
        ("COLORTERM".to_string(), "truecolor".to_string()),
        ("TERM_PROGRAM".to_string(), "Torii".to_string()),
        (
            "TERM_PROGRAM_VERSION".to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
        ),
    ])
}

/// Merge `vars` into a `:`-delimited `WSLENV` string without duplicating entries
/// (ignoring `/p`, `/l`, `/u`, `/w` flags during comparison) while preserving existing order.
fn merge_wslenv(existing: Option<&str>, vars: &[&str]) -> String {
    let mut entries: Vec<String> = existing
        .unwrap_or_default()
        .split(':')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    for var in vars {
        let already_present = entries.iter().any(|entry| {
            entry
                .split('/')
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case(var))
        });
        if !already_present {
            entries.push((*var).to_string());
        }
    }
    entries.join(":")
}

fn is_wsl_profile(profile: &LocalShellProfile) -> bool {
    if profile.kind == LocalShellKind::Wsl {
        return true;
    }
    Path::new(&profile.program)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("wsl"))
}

fn local_pty_config_with_wslenv(
    profile: &LocalShellProfile,
    cols: u16,
    rows: u16,
    existing_wslenv: Option<&str>,
) -> LocalPtyConfig {
    let mut env = default_pty_env();
    if is_wsl_profile(profile) {
        env.insert(
            "WSLENV".to_string(),
            merge_wslenv(existing_wslenv, &["TERM_PROGRAM", "TERM_PROGRAM_VERSION"]),
        );
    }
    LocalPtyConfig {
        program: profile.program.clone(),
        args: profile.args.clone(),
        cols,
        rows,
        working_dir: None,
        env,
    }
}

/// Build a spawn configuration from a discovered shell profile.
pub fn local_pty_config_from_profile(
    profile: &LocalShellProfile,
    cols: u16,
    rows: u16,
) -> LocalPtyConfig {
    let existing_wslenv = std::env::var("WSLENV").ok();
    local_pty_config_with_wslenv(profile, cols, rows, existing_wslenv.as_deref())
}

#[cfg(any(windows, test))]
fn has_windows_executable_extension(path: &Path, pathext: Option<&str>) -> bool {
    let Some(ext) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    let pathext_str = pathext.filter(|value| !value.trim().is_empty());
    match pathext_str {
        Some(raw) => raw.split(';').any(|entry| {
            let candidate = entry.trim().trim_start_matches('.');
            !candidate.is_empty() && candidate.eq_ignore_ascii_case(ext)
        }),
        None => ["exe", "cmd", "bat", "com"]
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(ext)),
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
    }
    #[cfg(windows)]
    {
        let pathext = std::env::var("PATHEXT").ok();
        has_windows_executable_extension(path, pathext.as_deref())
    }
    #[cfg(not(any(unix, windows)))]
    {
        true
    }
}

fn join_for_platform(dir: &Path, leaf: &str, is_windows: bool) -> PathBuf {
    if is_windows == cfg!(windows) {
        return dir.join(leaf);
    }
    let sep = if is_windows { '\\' } else { '/' };
    let raw = dir.to_string_lossy();
    if raw.ends_with('/') || raw.ends_with('\\') {
        PathBuf::from(format!("{raw}{leaf}"))
    } else {
        PathBuf::from(format!("{raw}{sep}{leaf}"))
    }
}

fn find_on_path_with<F: Fn(&Path) -> bool>(
    program: &str,
    path_var: Option<&str>,
    pathext: Option<&str>,
    is_windows: bool,
    probe: &F,
) -> Option<PathBuf> {
    let path_var = path_var?;
    let extensions: Vec<String> = if is_windows && Path::new(program).extension().is_none() {
        pathext
            .filter(|value| !value.trim().is_empty())
            .map(|raw| {
                raw.split(';')
                    .map(|entry| entry.trim().trim_start_matches('.').to_ascii_lowercase())
                    .filter(|entry| !entry.is_empty())
                    .collect()
            })
            .filter(|list: &Vec<String>| !list.is_empty())
            .unwrap_or_else(|| {
                vec![
                    "exe".to_string(),
                    "cmd".to_string(),
                    "bat".to_string(),
                    "com".to_string(),
                ]
            })
    } else {
        Vec::new()
    };

    let entries: Vec<PathBuf> = if is_windows == cfg!(windows) {
        std::env::split_paths(path_var).collect()
    } else {
        let separator = if is_windows { ';' } else { ':' };
        path_var
            .split(separator)
            .filter(|segment| !segment.is_empty())
            .map(PathBuf::from)
            .collect()
    };

    for entry in entries {
        let candidate = join_for_platform(&entry, program, is_windows);
        if probe(&candidate) {
            return Some(candidate);
        }
        for ext in &extensions {
            let with_ext = join_for_platform(&entry, &format!("{program}.{ext}"), is_windows);
            if probe(&with_ext) {
                return Some(with_ext);
            }
        }
    }
    None
}

fn resolve_custom_program<F: Fn(&Path) -> bool>(
    trimmed: &str,
    path_var: Option<&str>,
    pathext: Option<&str>,
    is_windows: bool,
    probe: &F,
) -> Option<PathBuf> {
    let path = Path::new(trimmed);
    let has_path_separator = trimmed.contains('/') || trimmed.contains('\\') || path.is_absolute();
    if has_path_separator {
        if probe(path) {
            return Some(path.to_path_buf());
        }
        if is_windows && path.extension().is_none() {
            let raw_exts = pathext.unwrap_or(".EXE;.CMD;.BAT;.COM");
            for ext in raw_exts
                .split(';')
                .map(|entry| entry.trim().trim_start_matches('.').to_ascii_lowercase())
                .filter(|entry| !entry.is_empty())
            {
                let candidate = PathBuf::from(format!("{trimmed}.{ext}"));
                if probe(&candidate) {
                    return Some(candidate);
                }
            }
        }
        return None;
    }
    find_on_path_with(trimmed, path_var, pathext, is_windows, probe).or_else(|| {
        // Allow probing a bare local file if it exists directly in cwd.
        probe(path).then(|| path.to_path_buf())
    })
}

fn canonicalize_path(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

fn dedup_profiles<C: Fn(&Path) -> Option<PathBuf>>(
    profiles: Vec<LocalShellProfile>,
    canonicalize: &C,
) -> Vec<LocalShellProfile> {
    let mut seen: Vec<String> = Vec::new();
    let mut unique = Vec::new();
    for profile in profiles {
        let key = canonicalize(Path::new(&profile.program))
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| profile.program.clone());
        let key = if cfg!(windows) {
            key.to_lowercase()
        } else {
            key
        };
        if !seen.contains(&key) {
            seen.push(key);
            unique.push(profile);
        }
    }
    unique
}

fn custom_profile(display_name: &str, resolved: &Path) -> LocalShellProfile {
    LocalShellProfile {
        kind: LocalShellKind::Custom,
        display_name: display_name.to_string(),
        program: resolved.display().to_string(),
        args: Vec::new(),
    }
}

/// Apply a syntactically valid custom override as the preferred profile, or
/// record `fallback_override` when it is missing/not executable.
fn apply_custom_override<F: Fn(&Path) -> bool, C: Fn(&Path) -> Option<PathBuf>>(
    raw_override: Option<&str>,
    defaults: Vec<LocalShellProfile>,
    path_var: Option<&str>,
    pathext: Option<&str>,
    is_windows: bool,
    probe: &F,
    canonicalize: &C,
) -> ShellDiscovery {
    let Some(raw) = raw_override else {
        return ShellDiscovery {
            profiles: dedup_profiles(defaults, canonicalize),
            fallback_override: None,
        };
    };
    let trimmed = raw.trim();
    let syntactically_valid = !trimmed.is_empty() && !raw.as_bytes().contains(&0);
    if syntactically_valid
        && let Some(resolved) =
            resolve_custom_program(trimmed, path_var, pathext, is_windows, probe)
    {
        let mut profiles = vec![custom_profile(trimmed, &resolved)];
        profiles.extend(defaults);
        ShellDiscovery {
            profiles: dedup_profiles(profiles, canonicalize),
            fallback_override: None,
        }
    } else {
        ShellDiscovery {
            profiles: dedup_profiles(defaults, canonicalize),
            fallback_override: Some(raw.to_string()),
        }
    }
}

#[cfg(windows)]
fn windows_defaults<F: Fn(&Path) -> bool>(
    probe: &F,
    path_var: Option<&str>,
    pathext: Option<&str>,
    program_files: Option<&str>,
    program_files_x86: Option<&str>,
) -> Vec<LocalShellProfile> {
    let mut profiles = Vec::new();
    fn push_found<F: Fn(&Path) -> bool>(
        profiles: &mut Vec<LocalShellProfile>,
        kind: LocalShellKind,
        display_name: &str,
        program: &str,
        path_var: Option<&str>,
        pathext: Option<&str>,
        probe: &F,
    ) {
        if let Some(found) = find_on_path_with(program, path_var, pathext, true, probe) {
            profiles.push(LocalShellProfile {
                kind,
                display_name: display_name.to_string(),
                program: found.display().to_string(),
                args: Vec::new(),
            });
        }
    }
    push_found(
        &mut profiles,
        LocalShellKind::PowerShellCore,
        "PowerShell Core",
        "pwsh.exe",
        path_var,
        pathext,
        probe,
    );
    push_found(
        &mut profiles,
        LocalShellKind::WindowsPowerShell,
        "Windows PowerShell",
        "powershell.exe",
        path_var,
        pathext,
        probe,
    );
    push_found(
        &mut profiles,
        LocalShellKind::Cmd,
        "Command Prompt",
        "cmd.exe",
        path_var,
        pathext,
        probe,
    );
    for root in [program_files, program_files_x86].into_iter().flatten() {
        let git_bash = Path::new(root).join("Git").join("bin").join("bash.exe");
        if probe(&git_bash) {
            profiles.push(LocalShellProfile {
                kind: LocalShellKind::GitBash,
                display_name: "Git Bash".to_string(),
                program: git_bash.display().to_string(),
                args: Vec::new(),
            });
            break;
        }
    }
    push_found(
        &mut profiles,
        LocalShellKind::Wsl,
        "WSL",
        "wsl.exe",
        path_var,
        pathext,
        probe,
    );
    if profiles.is_empty() {
        profiles.push(LocalShellProfile {
            kind: LocalShellKind::Cmd,
            display_name: "Command Prompt".to_string(),
            program: "cmd.exe".to_string(),
            args: Vec::new(),
        });
    }
    profiles
}

#[cfg(not(windows))]
fn kind_for_unix_path(path: &Path) -> (LocalShellKind, String) {
    let name = path
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let kind = match name.as_str() {
        "bash" => LocalShellKind::Bash,
        "zsh" => LocalShellKind::Zsh,
        "fish" => LocalShellKind::Fish,
        "sh" | "dash" | "ash" => LocalShellKind::Sh,
        _ => LocalShellKind::Custom,
    };
    (kind, name)
}

#[cfg(not(windows))]
fn unix_defaults<F: Fn(&Path) -> bool>(
    probe: &F,
    shell_env: Option<&str>,
) -> Vec<LocalShellProfile> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(shell) = shell_env.map(str::trim).filter(|value| !value.is_empty()) {
        let path = Path::new(shell);
        if probe(path) {
            candidates.push(path.to_path_buf());
        }
    }
    for fallback in ["/bin/bash", "/bin/zsh", "/bin/sh"] {
        let path = PathBuf::from(fallback);
        if probe(&path) {
            candidates.push(path);
        }
    }
    candidates
        .into_iter()
        .map(|path| {
            let (kind, display_name) = kind_for_unix_path(&path);
            LocalShellProfile {
                kind,
                display_name,
                program: path.display().to_string(),
                args: Vec::new(),
            }
        })
        .collect()
}

fn discover_with<F: Fn(&Path) -> bool, C: Fn(&Path) -> Option<PathBuf>>(
    custom_override: Option<&str>,
    probe: &F,
    canonicalize: &C,
    #[cfg_attr(windows, allow(unused_variables))] shell_env: Option<String>,
    path_var: Option<String>,
    pathext: Option<String>,
) -> ShellDiscovery {
    #[cfg(windows)]
    let defaults = {
        let program_files = std::env::var("ProgramFiles").ok();
        let program_files_x86 = std::env::var("ProgramFiles(x86)").ok();
        windows_defaults(
            probe,
            path_var.as_deref(),
            pathext.as_deref(),
            program_files.as_deref(),
            program_files_x86.as_deref(),
        )
    };
    #[cfg(not(windows))]
    let defaults = unix_defaults(probe, shell_env.as_deref());
    apply_custom_override(
        custom_override,
        defaults,
        path_var.as_deref(),
        pathext.as_deref(),
        cfg!(windows),
        probe,
        canonicalize,
    )
}

/// Discover installed local shells in platform priority order.
///
/// A valid `custom_override` that exists and is executable (including bare
/// command names resolved on `PATH`) becomes the first profile; a missing
/// override falls back to OS defaults with `fallback_override` set in
/// [`discover_local_shells_detailed`].
pub fn discover_local_shells(custom_override: Option<&str>) -> Vec<LocalShellProfile> {
    discover_local_shells_detailed(custom_override).profiles
}

/// Discover installed local shells together with any fallback override notice.
pub fn discover_local_shells_detailed(custom_override: Option<&str>) -> ShellDiscovery {
    let shell_env = std::env::var("SHELL").ok();
    let path_var = std::env::var("PATH").ok();
    let pathext = std::env::var("PATHEXT").ok();
    discover_with(
        custom_override,
        &is_executable_file,
        &canonicalize_path,
        shell_env,
        path_var,
        pathext,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity_canonicalize(path: &Path) -> Option<PathBuf> {
        Some(path.to_path_buf())
    }

    #[test]
    fn custom_override_takes_precedence_when_executable() {
        let probe = |path: &Path| path.display().to_string().contains("my-shell");
        let discovery = apply_custom_override(
            Some("/opt/my-shell"),
            vec![LocalShellProfile {
                kind: LocalShellKind::Sh,
                display_name: "sh".into(),
                program: "/bin/sh".into(),
                args: Vec::new(),
            }],
            None,
            None,
            false,
            &probe,
            &identity_canonicalize,
        );
        assert_eq!(discovery.profiles[0].kind, LocalShellKind::Custom);
        assert_eq!(discovery.profiles[0].program, "/opt/my-shell");
        assert!(discovery.fallback_override.is_none());
    }

    #[test]
    fn bare_custom_override_resolves_on_path_and_pathext() {
        let probe = |path: &Path| {
            path == Path::new(r"C:\shells\pwsh.exe") || path == Path::new("/usr/local/bin/zsh")
        };
        let win = apply_custom_override(
            Some("pwsh"),
            Vec::new(),
            Some(r"C:\shells"),
            Some(".EXE;.CMD"),
            true,
            &probe,
            &identity_canonicalize,
        );
        assert_eq!(win.profiles.len(), 1);
        assert_eq!(win.profiles[0].program, r"C:\shells\pwsh.exe");
        assert!(win.fallback_override.is_none());

        let unix = apply_custom_override(
            Some("zsh"),
            Vec::new(),
            Some("/bin:/usr/local/bin"),
            None,
            false,
            &probe,
            &identity_canonicalize,
        );
        assert_eq!(unix.profiles.len(), 1);
        assert_eq!(unix.profiles[0].program, "/usr/local/bin/zsh");
        assert!(unix.fallback_override.is_none());
    }

    #[test]
    fn missing_custom_override_falls_back_with_structured_override() {
        let probe = |_: &Path| false;
        let discovery = apply_custom_override(
            Some("/does/not/exist"),
            vec![LocalShellProfile {
                kind: LocalShellKind::Cmd,
                display_name: "Command Prompt".into(),
                program: "cmd.exe".into(),
                args: Vec::new(),
            }],
            None,
            None,
            false,
            &probe,
            &identity_canonicalize,
        );
        assert_eq!(discovery.profiles.len(), 1);
        assert_eq!(discovery.profiles[0].kind, LocalShellKind::Cmd);
        assert_eq!(
            discovery.fallback_override.as_deref(),
            Some("/does/not/exist")
        );
    }

    #[test]
    fn windows_executable_extension_filter_rejects_non_executables() {
        assert!(!has_windows_executable_extension(
            Path::new(r"C:\Windows\win.ini"),
            Some(".COM;.EXE;.BAT;.CMD")
        ));
        assert!(!has_windows_executable_extension(
            Path::new(r"C:\Windows\readme"),
            Some(".COM;.EXE;.BAT;.CMD")
        ));
        assert!(has_windows_executable_extension(
            Path::new(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            Some(".COM;.EXE;.BAT;.CMD")
        ));
    }

    #[test]
    fn default_env_injects_term_and_colorterm() {
        let env = default_pty_env();
        assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
        assert_eq!(env.get("COLORTERM").map(String::as_str), Some("truecolor"));
        assert_eq!(env.get("TERM_PROGRAM").map(String::as_str), Some("Torii"));
        assert_eq!(
            env.get("TERM_PROGRAM_VERSION").map(String::as_str),
            Some(env!("CARGO_PKG_VERSION"))
        );
        let profile = LocalShellProfile {
            kind: LocalShellKind::Custom,
            display_name: "sh".into(),
            program: "/bin/sh".into(),
            args: vec!["-i".to_string()],
        };
        let config = local_pty_config_from_profile(&profile, 120, 40);
        assert_eq!(
            config.env.get("TERM").map(String::as_str),
            Some("xterm-256color")
        );
        assert_eq!(config.cols, 120);
    }

    #[cfg(windows)]
    #[test]
    fn windows_priority_order_pwsh_then_powershell_then_cmd() {
        let probe = |path: &Path| {
            let name = path
                .file_name()
                .map(|v| v.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            name == "pwsh.exe" || name == "powershell.exe" || name == "cmd.exe"
        };
        let discovery = discover_with(
            None,
            &probe,
            &identity_canonicalize,
            None,
            Some(r"C:\fake\bin".to_string()),
            None,
        );
        let kinds: Vec<LocalShellKind> = discovery
            .profiles
            .iter()
            .map(|profile| profile.kind)
            .collect();
        assert_eq!(
            kinds,
            vec![
                LocalShellKind::PowerShellCore,
                LocalShellKind::WindowsPowerShell,
                LocalShellKind::Cmd
            ]
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_priority_shell_env_then_bash_zsh_sh_deduplicated() {
        let probe = |path: &Path| {
            matches!(
                path.display().to_string().as_str(),
                "/bin/bash" | "/bin/zsh" | "/bin/sh"
            )
        };
        let discovery = discover_with(
            None,
            &probe,
            &identity_canonicalize,
            Some("/bin/zsh".into()),
            None,
            None,
        );
        let programs: Vec<&str> = discovery
            .profiles
            .iter()
            .map(|profile| profile.program.as_str())
            .collect();
        assert_eq!(programs, vec!["/bin/zsh", "/bin/bash", "/bin/sh"]);
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_dedup_collapses_symlink_aliases_to_first_entry() {
        let probe = |path: &Path| {
            matches!(
                path.display().to_string().as_str(),
                "/usr/bin/bash" | "/bin/bash" | "/bin/sh"
            )
        };
        let canonicalize = |path: &Path| match path.display().to_string().as_str() {
            "/usr/bin/bash" | "/bin/bash" | "/bin/sh" => Some(PathBuf::from("/usr/bin/bash")),
            other => Some(PathBuf::from(other)),
        };
        let discovery = discover_with(
            None,
            &probe,
            &canonicalize,
            Some("/usr/bin/bash".into()),
            None,
            None,
        );
        let programs: Vec<&str> = discovery
            .profiles
            .iter()
            .map(|profile| profile.program.as_str())
            .collect();
        assert_eq!(programs, vec!["/usr/bin/bash"]);
    }

    #[test]
    fn real_discovery_finds_at_least_one_shell() {
        let discovery = discover_local_shells_detailed(None);
        assert!(
            !discovery.profiles.is_empty(),
            "expected at least one discovered shell"
        );
    }

    #[test]
    fn wsl_profile_forwards_term_program_vars_via_wslenv() {
        let wsl = LocalShellProfile {
            kind: LocalShellKind::Wsl,
            display_name: "WSL".to_string(),
            program: "wsl.exe".to_string(),
            args: Vec::new(),
        };
        let fresh = local_pty_config_with_wslenv(&wsl, 80, 24, None);
        assert_eq!(
            fresh.env.get("WSLENV").map(String::as_str),
            Some("TERM_PROGRAM:TERM_PROGRAM_VERSION")
        );

        let preserved =
            local_pty_config_with_wslenv(&wsl, 80, 24, Some("WT_SESSION:TERM_PROGRAM/u"));
        assert_eq!(
            preserved.env.get("WSLENV").map(String::as_str),
            Some("WT_SESSION:TERM_PROGRAM/u:TERM_PROGRAM_VERSION")
        );

        let pwsh = LocalShellProfile {
            kind: LocalShellKind::PowerShellCore,
            display_name: "PowerShell Core".to_string(),
            program: "pwsh.exe".to_string(),
            args: Vec::new(),
        };
        let non_wsl = local_pty_config_with_wslenv(&pwsh, 80, 24, Some("WT_SESSION"));
        assert!(!non_wsl.env.contains_key("WSLENV"));
    }
}
