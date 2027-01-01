//! Pure OpenSSH-style Quick Connect input parser and prefix suggestion engine shared by Home
//! and Command Palette.

use std::collections::VecDeque;

use domain::model::ServerProfile;

use crate::components::privacy::PrivacyRedactionLevel;

/// Parsed SSH Quick Connect target extracted from a command or endpoint string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedQuickConnect {
    pub username: Option<String>,
    pub host: String,
    pub port: u16,
    pub port_explicit: bool,
    pub raw: String,
}

/// Parse user-typed SSH Quick Connect strings into `(username, host, port)`.
///
/// Supported forms:
/// - `ssh user@host -p 2222` / `ssh -p 2222 user@host` / `ssh -p2222 user@host`
/// - `ssh -l user -p 2222 host` / `ssh host`
/// - `user@host:2222` / `user@[::1]:2222` / `[::1]:2222`
/// - `host:2222` / `user@host` / `host`
pub fn parse_quick_connect_input(input: &str) -> Option<ParsedQuickConnect> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }

    let mut idx = 0usize;
    if tokens[0].eq_ignore_ascii_case("ssh") {
        idx = 1;
        if idx >= tokens.len() {
            return None;
        }
    }

    let mut flag_port: Option<u16> = None;
    let mut flag_user: Option<String> = None;
    let mut target: Option<&str> = None;

    while idx < tokens.len() {
        let tok = tokens[idx];
        if tok == "-p" {
            let next = *tokens.get(idx + 1)?;
            flag_port = Some(parse_port(next)?);
            idx += 2;
        } else if let Some(inline_port) = tok.strip_prefix("-p")
            && !inline_port.is_empty()
        {
            flag_port = Some(parse_port(inline_port)?);
            idx += 1;
        } else if tok == "-l" {
            let next = *tokens.get(idx + 1)?;
            if next.is_empty() || next.starts_with('-') {
                return None;
            }
            flag_user = Some(next.to_string());
            idx += 2;
        } else if let Some(inline_user) = tok.strip_prefix("-l")
            && !inline_user.is_empty()
        {
            flag_user = Some(inline_user.to_string());
            idx += 1;
        } else if tok.starts_with('-') {
            // Reject unsupported or incomplete flags cleanly rather than misparsing as host.
            return None;
        } else {
            if target.is_some() {
                return None;
            }
            target = Some(tok);
            idx += 1;
        }
    }

    let target_str = target?;
    let (target_user, host_port) = match target_str.rsplit_once('@') {
        Some((u, hp)) => {
            if u.is_empty() || hp.is_empty() {
                return None;
            }
            (Some(u.to_string()), hp)
        }
        None => (None, target_str),
    };

    let (host, target_port) = parse_host_and_optional_port(host_port)?;
    let (port, port_explicit) = match (flag_port, target_port) {
        (Some(p), None) => (p, true),
        (None, Some(p)) => (p, true),
        (Some(a), Some(b)) if a == b => (a, true),
        (Some(_), Some(_)) => return None,
        (None, None) => (22, false),
    };

    let username = target_user.or(flag_user);

    Some(ParsedQuickConnect {
        username,
        host,
        port,
        port_explicit,
        raw: trimmed.to_string(),
    })
}

/// Return whether `input` looks like an explicit SSH endpoint or command suitable for
/// surfacing a Quick Connect fallback row in Command Palette.
pub fn looks_like_quick_connect_query(input: &str) -> bool {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("ssh ") || trimmed.contains('@') || trimmed.starts_with('[') {
        return parse_quick_connect_input(trimmed).is_some();
    }
    if trimmed.contains(':') || trimmed.contains('.') {
        return parse_quick_connect_input(trimmed).is_some();
    }
    false
}

/// Suggest a full Quick Connect command when the user types a partial prefix (`"ssh r"` →
/// `"ssh root@192.168.5.1 -p 233"`), prioritizing recent Quick Connect history before saved
/// server profiles.
pub fn suggest_quick_connect(
    query: &str,
    recent: &VecDeque<String>,
    servers: &[ServerProfile],
) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.len() < 2 {
        return None;
    }
    let needle = trimmed.to_ascii_lowercase();

    for cmd in recent {
        let candidate = cmd.trim();
        let lower = candidate.to_ascii_lowercase();
        if lower.starts_with(&needle) && lower != needle {
            return Some(candidate.to_string());
        }
    }

    for server in servers {
        let candidate = format_server_ssh_command(server);
        let lower = candidate.to_ascii_lowercase();
        let name_lower = server.name.to_ascii_lowercase();
        let without_ssh = lower.strip_prefix("ssh ").unwrap_or(&lower);
        if (lower.starts_with(&needle)
            || without_ssh.starts_with(&needle)
            || name_lower.starts_with(&needle))
            && lower != needle
        {
            return Some(candidate);
        }
    }

    None
}

fn format_server_ssh_command(server: &ServerProfile) -> String {
    let target = match &server.username {
        Some(user) if !user.is_empty() => format!("{user}@{}", server.host),
        _ => server.host.clone(),
    };
    format!("ssh {target} -p {}", server.port)
}

/// Deterministically compute responsive card grid columns from container width (`DESIGN.md`).
pub fn compute_grid_columns(container_width_px: f32, min_card_width_px: f32, gap_px: f32) -> usize {
    if min_card_width_px <= 0.0 || container_width_px <= min_card_width_px {
        return 1;
    }
    let cols = ((container_width_px + gap_px) / (min_card_width_px + gap_px)).floor() as usize;
    cols.max(1)
}

/// Parse an optional port field shared by both Quick Connect command tokens and the expanded form.
///
/// Only an empty input defaults to port `22`; `0`, values above `65535`, or non-numeric strings
/// are rejected explicitly rather than silently falling back to `22`.
pub fn parse_optional_port(raw: &str) -> Result<u16, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(22);
    }
    parse_port(trimmed).ok_or("invalid_port")
}

/// Resolve the effective SSH port for a parsed Quick Connect command, honoring an explicit
/// command port first and falling back to the validated drawer port when the command omits one.
pub fn resolve_quick_connect_port(
    parsed: &ParsedQuickConnect,
    form_port_raw: Option<&str>,
) -> Result<u16, &'static str> {
    if parsed.port_explicit {
        return Ok(parsed.port);
    }
    match form_port_raw {
        Some(raw) => parse_optional_port(raw),
        None => Ok(parsed.port),
    }
}

/// Resolve the effective SSH username deterministically for a Quick Connect request.
pub fn resolve_effective_username(
    parsed_user: Option<&str>,
    form_user: Option<&str>,
    env_user: Option<&str>,
) -> String {
    parsed_user
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .or_else(|| form_user.map(str::trim).filter(|u| !u.is_empty()))
        .or_else(|| env_user.map(str::trim).filter(|u| !u.is_empty()))
        .unwrap_or("root")
        .to_string()
}

/// Redact a Quick Connect suggestion when Privacy Redaction hides addresses so saved server IPs
/// or recent hostnames never leak beyond the prefix the user already typed.
pub fn format_redacted_suggestion(
    typed_query: &str,
    suggestion: &str,
    redaction: PrivacyRedactionLevel,
) -> String {
    if !redaction.hides_addresses() {
        return suggestion.to_string();
    }
    let trimmed = typed_query.trim();
    let lower_query = trimmed.to_ascii_lowercase();
    let lower_suggestion = suggestion.to_ascii_lowercase();
    if !trimmed.is_empty() && lower_suggestion.starts_with(&lower_query) {
        format!("{trimmed}••••••")
    } else {
        "ssh ••••••".to_string()
    }
}

fn parse_port(raw: &str) -> Option<u16> {
    let port: u16 = raw.parse().ok()?;
    (port > 0).then_some(port)
}

fn parse_host_and_optional_port(host_port: &str) -> Option<(String, Option<u16>)> {
    if host_port.is_empty() {
        return None;
    }

    if let Some(rest) = host_port.strip_prefix('[') {
        let (ipv6, after) = rest.split_once(']')?;
        if !is_valid_host_token(ipv6, true) {
            return None;
        }
        if after.is_empty() {
            return Some((ipv6.to_string(), None));
        }
        let port_str = after.strip_prefix(':')?;
        return Some((ipv6.to_string(), Some(parse_port(port_str)?)));
    }

    let colon_count = host_port.bytes().filter(|&b| b == b':').count();
    if colon_count == 1 {
        let (host, port_str) = host_port.split_once(':')?;
        if !is_valid_host_token(host, false) {
            return None;
        }
        return Some((host.to_string(), Some(parse_port(port_str)?)));
    }

    // Bare IPv6 address (multiple colons, no port) or hostname / IPv4 without port.
    let allow_colon = colon_count > 1;
    if !is_valid_host_token(host_port, allow_colon) {
        return None;
    }
    Some((host_port.to_string(), None))
}

fn is_valid_host_token(host: &str, allow_colon: bool) -> bool {
    if host.is_empty() || host.starts_with('-') || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    host.chars().all(|ch| {
        ch.is_ascii_alphanumeric()
            || ch == '.'
            || ch == '-'
            || ch == '_'
            || (allow_colon && ch == ':')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openssh_commands_and_flags() {
        let a = parse_quick_connect_input("ssh ops@prod.example.com -p 2222").unwrap();
        assert_eq!(a.username.as_deref(), Some("ops"));
        assert_eq!(a.host, "prod.example.com");
        assert_eq!(a.port, 2222);

        let b = parse_quick_connect_input("ssh -p 2200 root@10.0.0.5").unwrap();
        assert_eq!(b.username.as_deref(), Some("root"));
        assert_eq!(b.host, "10.0.0.5");
        assert_eq!(b.port, 2200);

        let c = parse_quick_connect_input("SSH -p2222 -l admin bastion.internal").unwrap();
        assert_eq!(c.username.as_deref(), Some("admin"));
        assert_eq!(c.host, "bastion.internal");
        assert_eq!(c.port, 2222);

        let d = parse_quick_connect_input("ssh db-primary").unwrap();
        assert_eq!(d.username, None);
        assert_eq!(d.host, "db-primary");
        assert_eq!(d.port, 22);
    }

    #[test]
    fn parses_shorthand_ipv4_and_bracketed_ipv6() {
        let ipv4 = parse_quick_connect_input("deploy@192.168.1.20:2222").unwrap();
        assert_eq!(ipv4.username.as_deref(), Some("deploy"));
        assert_eq!(ipv4.host, "192.168.1.20");
        assert_eq!(ipv4.port, 2222);

        let ipv6 = parse_quick_connect_input("root@[::1]:2222").unwrap();
        assert_eq!(ipv6.username.as_deref(), Some("root"));
        assert_eq!(ipv6.host, "::1");
        assert_eq!(ipv6.port, 2222);

        let bare_ipv6 = parse_quick_connect_input("[2001:db8::1]").unwrap();
        assert_eq!(bare_ipv6.username, None);
        assert_eq!(bare_ipv6.host, "2001:db8::1");
        assert_eq!(bare_ipv6.port, 22);

        let bare_host = parse_quick_connect_input("edge.torii.dev").unwrap();
        assert_eq!(bare_host.username, None);
        assert_eq!(bare_host.host, "edge.torii.dev");
        assert_eq!(bare_host.port, 22);
    }

    #[test]
    fn rejects_empty_invalid_ports_and_malformed_inputs() {
        assert!(parse_quick_connect_input("").is_none());
        assert!(parse_quick_connect_input("   ").is_none());
        assert!(parse_quick_connect_input("ssh").is_none());
        assert!(parse_quick_connect_input("ssh user@host -p 0").is_none());
        assert!(parse_quick_connect_input("ssh user@host -p 70000").is_none());
        assert!(parse_quick_connect_input("ssh user@host -p").is_none());
        assert!(parse_quick_connect_input("user@host:0").is_none());
        assert!(parse_quick_connect_input("user@host:99999").is_none());
        assert!(parse_quick_connect_input("@host").is_none());
        assert!(parse_quick_connect_input("user@").is_none());
        assert!(parse_quick_connect_input("ssh user@host:2222 -p 2200").is_none());
        assert!(parse_quick_connect_input("user@host\nrm -rf /").is_none());
    }

    #[test]
    fn detects_quick_connect_queries_without_false_positives_on_words() {
        assert!(looks_like_quick_connect_query("ssh ops@10.0.0.1 -p 2222"));
        assert!(looks_like_quick_connect_query("root@db.local"));
        assert!(looks_like_quick_connect_query("10.0.0.5"));
        assert!(looks_like_quick_connect_query("prod:2222"));
        assert!(looks_like_quick_connect_query("[::1]:2222"));
        assert!(!looks_like_quick_connect_query("settings"));
        assert!(!looks_like_quick_connect_query("sync"));
        assert!(!looks_like_quick_connect_query(""));
    }

    #[test]
    fn computes_deterministic_server_card_grid_columns() {
        assert_eq!(compute_grid_columns(500.0, 290.0, 12.0), 1);
        assert_eq!(compute_grid_columns(600.0, 290.0, 12.0), 2);
        assert_eq!(compute_grid_columns(940.0, 290.0, 12.0), 3);
        assert_eq!(compute_grid_columns(1600.0, 290.0, 12.0), 5);
        // Default 1040px window - 196px sidebar - 40px page margins = 804px -> exact 3 columns.
        assert_eq!(
            compute_grid_columns(
                1040.0 - crate::theme::SIDEBAR_DEFAULT_PX - 2.0 * crate::theme::PAGE_PADDING_X_PX,
                crate::theme::SERVER_CARD_MIN_WIDTH_PX,
                crate::theme::SERVER_CARD_GAP_PX,
            ),
            3
        );
    }

    #[test]
    fn suggests_recent_commands_and_saved_servers_from_partial_prefixes() {
        use domain::model::{KeepalivePolicy, ServerId, TransportKind};

        let mut recent = VecDeque::new();
        recent.push_back("ssh root@192.168.5.1 -p 233".to_string());

        let servers = vec![ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "prod-api".into(),
            host: "203.0.113.10".into(),
            port: 2222,
            username: Some("deploy".into()),
            identity_id: None,
            auth_method: None,
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        }];

        assert_eq!(suggest_quick_connect("s", &recent, &servers), None);
        assert_eq!(
            suggest_quick_connect("ssh r", &recent, &servers).as_deref(),
            Some("ssh root@192.168.5.1 -p 233")
        );
        assert_eq!(
            suggest_quick_connect("ssh root@192.168.5.1 -p 233", &recent, &servers),
            None
        );
        assert_eq!(
            suggest_quick_connect("prod", &recent, &servers).as_deref(),
            Some("ssh deploy@203.0.113.10 -p 2222")
        );
        assert_eq!(
            suggest_quick_connect("deploy@", &recent, &servers).as_deref(),
            Some("ssh deploy@203.0.113.10 -p 2222")
        );
    }

    #[test]
    fn optional_port_validation_defaults_only_blank_and_rejects_invalid_values() {
        assert_eq!(parse_optional_port(""), Ok(22));
        assert_eq!(parse_optional_port("   "), Ok(22));
        assert_eq!(parse_optional_port("22"), Ok(22));
        assert_eq!(parse_optional_port("2222"), Ok(2222));
        assert_eq!(parse_optional_port("65535"), Ok(65535));
        assert!(parse_optional_port("0").is_err());
        assert!(parse_optional_port("65536").is_err());
        assert!(parse_optional_port("abc").is_err());
        assert!(parse_optional_port("-22").is_err());
    }

    #[test]
    fn redacted_quick_connect_suggestions_never_leak_saved_addresses() {
        let full = "ssh deploy@203.0.113.10 -p 2222";
        assert_eq!(
            format_redacted_suggestion("ssh dep", full, PrivacyRedactionLevel::Off),
            full
        );
        let prefix_masked =
            format_redacted_suggestion("ssh dep", full, PrivacyRedactionLevel::HideAddresses);
        assert!(prefix_masked.starts_with("ssh dep"));
        assert!(!prefix_masked.contains("203.0.113.10"));
        assert!(!prefix_masked.contains("2222"));

        let alias_masked =
            format_redacted_suggestion("prod", full, PrivacyRedactionLevel::HideNamesAndAddresses);
        assert!(!alias_masked.contains("203.0.113.10"));
        assert!(!alias_masked.contains("deploy"));
    }

    #[test]
    fn effective_username_isolates_form_when_omitted() {
        assert_eq!(
            resolve_effective_username(Some("ops"), Some("homeuser"), Some("envuser")),
            "ops"
        );
        assert_eq!(
            resolve_effective_username(None, Some("homeuser"), Some("envuser")),
            "homeuser"
        );
        // Isolated callers pass None for form_user so Home's draft never bleeds across.
        assert_eq!(
            resolve_effective_username(None, None, Some("envuser")),
            "envuser"
        );
        assert_eq!(resolve_effective_username(None, None, None), "root");
    }

    #[test]
    fn quick_connect_port_honors_drawer_port_when_command_omits_port() {
        let omitted = parse_quick_connect_input("ssh ops@10.0.0.5").expect("omitted port");
        assert!(!omitted.port_explicit);
        assert_eq!(resolve_quick_connect_port(&omitted, Some("2222")), Ok(2222));
        assert_eq!(resolve_quick_connect_port(&omitted, Some("")), Ok(22));
        assert!(resolve_quick_connect_port(&omitted, Some("0")).is_err());
        assert_eq!(resolve_quick_connect_port(&omitted, None), Ok(22));

        let explicit =
            parse_quick_connect_input("ssh ops@10.0.0.5 -p 2200").expect("explicit port");
        assert!(explicit.port_explicit);
        assert_eq!(
            resolve_quick_connect_port(&explicit, Some("2222")),
            Ok(2200)
        );
        assert_eq!(resolve_quick_connect_port(&explicit, Some("bad")), Ok(2200));

        // Saved-server suggestions keep an explicit `-p 22` so drawer overrides never hijack them.
        let default_port_server = ServerProfile {
            id: domain::model::ServerId::generate(),
            folder_id: None,
            name: "edge-22".into(),
            host: "198.51.100.22".into(),
            port: 22,
            username: Some("ops".into()),
            identity_id: None,
            auth_method: None,
            secret_ref: None,
            passphrase_ref: None,
            transport: domain::model::TransportKind::DirectTcp,
            keepalive: domain::model::KeepalivePolicy::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let suggested = suggest_quick_connect("edge", &VecDeque::new(), &[default_port_server])
            .expect("saved server suggestion");
        assert_eq!(suggested, "ssh ops@198.51.100.22 -p 22");
        let parsed_suggested = parse_quick_connect_input(&suggested).expect("parsed suggestion");
        assert!(parsed_suggested.port_explicit);
        assert_eq!(
            resolve_quick_connect_port(&parsed_suggested, Some("2222")),
            Ok(22)
        );
    }
}
