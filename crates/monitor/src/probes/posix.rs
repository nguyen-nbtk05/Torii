//! Single-invocation POSIX core probe script (`LC_ALL=C`, no remote `sleep`).

/// Wrap an inner POSIX `sh` script (which must contain no single quotes or
/// literal newlines so `csh`/`tcsh` login shells execute cleanly) in the
/// canonical `/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '...'` invocation.
fn wrap_sh_script(inner: &str) -> String {
    format!("/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '{inner}'")
}

fn push_section_header(parts: &mut Vec<String>, name: &str) {
    parts.push(format!("printf \"%s\\n\" \"===TORII_SECTION:{name}===\""));
}

/// Build the core OS probe command as a single physical line.
///
/// Sections are emitted in a fixed order: `platform`, optionally `hostname`
/// and `os-release` (only when `include_static` is true), then `uptime`,
/// `cpu`, `mem`, `loadavg`, `disks`, `mounts`, `net`, `procs-cpu`, `procs-mem`,
/// and `battery`.
pub fn core_probe_script(include_static: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push("OS=$(uname -s 2>/dev/null)".to_string());
    push_section_header(&mut parts, "platform");
    parts.push("printf \"%s\\n\" \"$OS\"".to_string());
    if include_static {
        push_section_header(&mut parts, "hostname");
        parts.push("hostname 2>/dev/null || uname -n 2>/dev/null".to_string());
        push_section_header(&mut parts, "os-release");
        parts.push(
            "if [ \"$OS\" = \"Linux\" ]; then cat /etc/os-release 2>/dev/null; \
             elif [ \"$OS\" = \"Darwin\" ]; then sw_vers 2>/dev/null; fi"
                .to_string(),
        );
    }
    push_section_header(&mut parts, "uptime");
    parts.push(
        "if [ \"$OS\" = \"Linux\" ]; then cat /proc/uptime 2>/dev/null; \
         elif [ \"$OS\" = \"Darwin\" ]; then sysctl -n kern.boottime 2>/dev/null; date +%s; fi"
            .to_string(),
    );
    push_section_header(&mut parts, "cpu");
    parts.push(
        "if [ \"$OS\" = \"Linux\" ]; then grep \"^cpu\" /proc/stat 2>/dev/null; \
         elif [ \"$OS\" = \"Darwin\" ]; then top -l 2 -n 0 -s 0 2>/dev/null | grep \"CPU usage\" | tail -n 1; fi"
            .to_string(),
    );
    push_section_header(&mut parts, "mem");
    parts.push(
        "if [ \"$OS\" = \"Linux\" ]; then cat /proc/meminfo 2>/dev/null; \
         elif [ \"$OS\" = \"Darwin\" ]; then vm_stat 2>/dev/null; sysctl -n hw.memsize 2>/dev/null; \
         sysctl -n vm.swapusage 2>/dev/null; fi"
            .to_string(),
    );
    push_section_header(&mut parts, "loadavg");
    parts.push(
        "if [ \"$OS\" = \"Linux\" ]; then cat /proc/loadavg 2>/dev/null; \
         elif [ \"$OS\" = \"Darwin\" ]; then sysctl -n vm.loadavg 2>/dev/null; fi"
            .to_string(),
    );
    push_section_header(&mut parts, "disks");
    parts.push("df -kP 2>/dev/null".to_string());
    push_section_header(&mut parts, "mounts");
    parts.push("if [ \"$OS\" = \"Linux\" ]; then cat /proc/mounts 2>/dev/null; fi".to_string());
    push_section_header(&mut parts, "net");
    parts.push(
        "if [ \"$OS\" = \"Linux\" ]; then cat /proc/net/dev 2>/dev/null; \
         elif [ \"$OS\" = \"Darwin\" ]; then netstat -ibn 2>/dev/null; fi"
            .to_string(),
    );
    push_section_header(&mut parts, "procs-cpu");
    parts.push(
        "if [ \"$OS\" = \"Linux\" ]; then \
         { ps -eo pid,user,%cpu,%mem,rss,args --sort=-%cpu 2>/dev/null || ps 2>/dev/null; } | head -n 16; \
         elif [ \"$OS\" = \"Darwin\" ]; then ps -Aero pid,user,%cpu,%mem,rss,args 2>/dev/null | head -n 16; fi"
            .to_string(),
    );
    push_section_header(&mut parts, "procs-mem");
    parts.push(
        "if [ \"$OS\" = \"Linux\" ]; then \
         { ps -eo pid,user,%cpu,%mem,rss,args --sort=-%mem 2>/dev/null || ps 2>/dev/null; } | head -n 16; \
         elif [ \"$OS\" = \"Darwin\" ]; then ps -Aemo pid,user,%cpu,%mem,rss,args 2>/dev/null | head -n 16; fi"
            .to_string(),
    );
    push_section_header(&mut parts, "battery");
    parts.push(
        "if [ \"$OS\" = \"Linux\" ]; then \
         for b in /sys/class/power_supply/*; do \
           [ -d \"$b\" ] || continue; \
           t=$(cat \"$b/type\" 2>/dev/null); \
           [ \"$t\" = \"Battery\" ] || continue; \
           p=$(cat \"$b/present\" 2>/dev/null); \
           [ \"$p\" = \"0\" ] && continue; \
           printf \"===BAT===\\n\"; \
           printf \"name=%s\\n\" \"${b##*/}\"; \
           for k in scope status capacity power_now current_now voltage_now energy_now energy_full energy_full_design charge_now charge_full charge_full_design cycle_count; do \
             [ -r \"$b/$k\" ] && printf \"%s=%s\\n\" \"$k\" \"$(cat \"$b/$k\" 2>/dev/null)\"; \
           done; \
         done; \
         elif [ \"$OS\" = \"Darwin\" ]; then pmset -g batt 2>/dev/null; fi"
            .to_string(),
    );
    wrap_sh_script(&parts.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_probe_script_shape_and_static_sections() {
        let with_static = core_probe_script(true);
        assert!(with_static.starts_with("/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '"));
        assert!(with_static.ends_with('\''));
        assert!(!with_static.contains('\n'));
        assert!(!with_static.contains('\r'));
        assert!(!with_static.to_lowercase().contains("sleep"));
        assert!(with_static.contains("uname -n"));
        assert!(with_static.contains("ps -Aero"));
        assert!(with_static.contains("ps -Aemo"));
        for marker in [
            "platform",
            "hostname",
            "os-release",
            "uptime",
            "cpu",
            "mem",
            "loadavg",
            "disks",
            "mounts",
            "net",
            "procs-cpu",
            "procs-mem",
            "battery",
        ] {
            assert!(
                with_static.contains(&format!("===TORII_SECTION:{marker}===")),
                "missing marker {marker}"
            );
        }
        let without_static = core_probe_script(false);
        assert!(without_static.starts_with("/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '"));
        assert!(!without_static.contains('\n'));
        assert!(!without_static.contains('\r'));
        assert!(!without_static.contains("TORII_SECTION:hostname"));
        assert!(!without_static.contains("TORII_SECTION:os-release"));
        assert!(without_static.contains("TORII_SECTION:platform"));
        assert!(!without_static.to_lowercase().contains("sleep"));
    }
}
