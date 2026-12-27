//! Cross-platform local shell discovery without spawning child processes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use domain::model::{LocalPtyConfig, LocalShellKind, LocalShellProfile};

/// Outcome of shell discovery, including an actionable fallback notice when a
/// configured custom shell is missing or not executable on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellDiscovery {
    pub profiles: Vec<LocalShellProfile>,
    pub fallback_notice: Option<String>,
}

/// Default environment injected into every local PTY session.
pub fn default_pty_env() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("TERM".to_string(), "xterm-256color".to_string()),
        ("COLORTERM".to_string(), "truecolor".to_string()),
    ])
}

/// Build a spawn configuration from a discovered shell profile.
pub fn local_pty_config_from_profile(
    profile: &LocalShellProfile,
    cols: u16,
    rows: u16,
) -> LocalPtyConfig {
    LocalPtyConfig {
        program: profile.program.clone(),
        args: profile.args.clone(),
        cols,
        rows,
        working_dir: None,
        env: default_pty_env(),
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
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_on_path_with<F: Fn(&Path) -> bool>(
    program: &str,
    path_var: Option<&str>,
    probe: &F,
) -> Option<PathBuf> {
    let path_var = path_var?;
    for entry in std::env::split_paths(path_var) {
        let candidate = entry.join(program);
        if probe(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn dedup_profiles(profiles: Vec<LocalShellProfile>) -> Vec<LocalShellProfile> {
    let mut seen: Vec<String> = Vec::new();
    let mut unique = Vec::new();
    for profile in profiles {
        let key = std::fs::canonicalize(&profile.program)
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| profile.program.clone());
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

fn custom_profile(raw: &str) -> LocalShellProfile {
    LocalShellProfile {
        kind: LocalShellKind::Custom,
        display_name: raw.to_string(),
        program: raw.to_string(),
        args: Vec::new(),
    }
}

/// Apply a syntactically valid custom override as the preferred profile, or
/// produce a structured fallback notice when it is missing/not executable.
fn apply_custom_override<F: Fn(&Path) -> bool>(
    raw_override: Option<&str>,
    defaults: Vec<LocalShellProfile>,
    probe: &F,
) -> ShellDiscovery {
    let Some(raw) = raw_override else {
        return ShellDiscovery {
            profiles: dedup_profiles(defaults),
            fallback_notice: None,
        };
    };
    let trimmed = raw.trim();
    let syntactically_valid = !trimmed.is_empty() && !raw.as_bytes().contains(&0);
    if syntactically_valid && probe(&Path::new(trimmed)) {
        let mut profiles = vec![custom_profile(trimmed)];
        profiles.extend(defaults);
        ShellDiscovery {
            profiles: dedup_profiles(profiles),
            fallback_notice: None,
        }
    } else {
        ShellDiscovery {
            profiles: dedup_profiles(defaults),
            fallback_notice: Some(format!(
                "Configured local shell \"{raw}\" is not available on this host; using the system default shell instead."
            )),
        }
    }
}

#[cfg(windows)]
fn windows_defaults<F: Fn(&Path) -> bool>(
    probe: &F,
    path_var: Option<&str>,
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
        probe: &F,
    ) {
        if let Some(found) = find_on_path_with(program, path_var, probe) {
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
        probe,
    );
    push_found(
        &mut profiles,
        LocalShellKind::WindowsPowerShell,
        "Windows PowerShell",
        "powershell.exe",
        path_var,
        probe,
    );
    push_found(
        &mut profiles,
        LocalShellKind::Cmd,
        "Command Prompt",
        "cmd.exe",
        path_var,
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

fn discover_with<F: Fn(&Path) -> bool>(
    custom_override: Option<&str>,
    probe: &F,
    shell_env: Option<String>,
    path_var: Option<String>,
) -> ShellDiscovery {
    #[cfg(windows)]
    let defaults = {
        let program_files = std::env::var("ProgramFiles").ok();
        let program_files_x86 = std::env::var("ProgramFiles(x86)").ok();
        windows_defaults(
            probe,
            path_var.as_deref(),
            program_files.as_deref(),
            program_files_x86.as_deref(),
        )
    };
    #[cfg(not(windows))]
    let defaults = unix_defaults(probe, shell_env.as_deref());
    #[cfg(windows)]
    let _ = &shell_env;
    #[cfg(not(windows))]
    let _ = &path_var;
    apply_custom_override(custom_override, defaults, probe)
}

/// Discover installed local shells in platform priority order.
///
/// A valid `custom_override` that exists and is executable becomes the first
/// profile; a missing override falls back to OS defaults with a notice in
/// [`discover_local_shells_detailed`].
pub fn discover_local_shells(custom_override: Option<&str>) -> Vec<LocalShellProfile> {
    discover_local_shells_detailed(custom_override).profiles
}

/// Discover installed local shells together with any fallback notice.
pub fn discover_local_shells_detailed(custom_override: Option<&str>) -> ShellDiscovery {
    let shell_env = std::env::var("SHELL").ok();
    let path_var = std::env::var("PATH").ok();
    discover_with(custom_override, &is_executable_file, shell_env, path_var)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            &probe,
        );
        assert_eq!(discovery.profiles[0].kind, LocalShellKind::Custom);
        assert_eq!(discovery.profiles[0].program, "/opt/my-shell");
        assert!(discovery.fallback_notice.is_none());
    }

    #[test]
    fn missing_custom_override_falls_back_with_notice() {
        let probe = |_: &Path| false;
        let discovery = apply_custom_override(
            Some("/does/not/exist"),
            vec![LocalShellProfile {
                kind: LocalShellKind::Cmd,
                display_name: "Command Prompt".into(),
                program: "cmd.exe".into(),
                args: Vec::new(),
            }],
            &probe,
        );
        assert_eq!(discovery.profiles.len(), 1);
        assert_eq!(discovery.profiles[0].kind, LocalShellKind::Cmd);
        let notice = discovery.fallback_notice.expect("fallback notice");
        assert!(notice.contains("/does/not/exist"));
    }

    #[test]
    fn default_env_injects_term_and_colorterm() {
        let env = default_pty_env();
        assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
        assert_eq!(env.get("COLORTERM").map(String::as_str), Some("truecolor"));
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
        let discovery = discover_with(None, &probe, None, Some(r"C:\fake\bin".to_string()));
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
        let discovery = discover_with(None, &probe, Some("/bin/zsh".into()), None);
        let programs: Vec<&str> = discovery
            .profiles
            .iter()
            .map(|profile| profile.program.as_str())
            .collect();
        assert_eq!(programs, vec!["/bin/zsh", "/bin/bash", "/bin/sh"]);
    }

    #[test]
    fn real_discovery_finds_at_least_one_shell() {
        let discovery = discover_local_shells_detailed(None);
        assert!(
            !discovery.profiles.is_empty(),
            "expected at least one discovered shell"
        );
    }
}
