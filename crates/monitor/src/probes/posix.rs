//! Single-invocation POSIX core probe script (`LC_ALL=C`, no remote `sleep`).

/// Wrap an inner POSIX `sh` script (which must contain no single quotes) in
/// the canonical `/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '...'` invocation.
fn wrap_sh_script(inner: &str) -> String {
    format!("/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '{inner}'")
}

fn section_script(name: &str) -> String {
    format!("printf \"%s\\n\" \"===TORII_SECTION:{name}===\"\n")
}

/// Build the core OS probe command.
///
/// Sections are emitted in a fixed order: `platform`, optionally `hostname`
/// and `os-release` (only when `include_static` is true), then `uptime`,
/// `cpu`, `mem`, `loadavg`, `disks`, `net`, `procs-cpu`, `procs-mem`.
pub fn core_probe_script(include_static: bool) -> String {
    let mut script = String::new();
    script.push_str("OS=$(uname -s 2>/dev/null)\n");
    script.push_str(&section_script("platform"));
    script.push_str("printf \"%s\\n\" \"$OS\"\n");
    if include_static {
        script.push_str(&section_script("hostname"));
        script.push_str("hostname 2>/dev/null\n");
        script.push_str(&section_script("os-release"));
        script.push_str(
            "if [ \"$OS\" = \"Linux\" ]; then cat /etc/os-release 2>/dev/null; \
             elif [ \"$OS\" = \"Darwin\" ]; then sw_vers 2>/dev/null; fi\n",
        );
    }
    script.push_str(&section_script("uptime"));
    script.push_str(
        "if [ \"$OS\" = \"Linux\" ]; then cat /proc/uptime 2>/dev/null; \
         elif [ \"$OS\" = \"Darwin\" ]; then sysctl -n kern.boottime 2>/dev/null; date +%s; fi\n",
    );
    script.push_str(&section_script("cpu"));
    script.push_str(
        "if [ \"$OS\" = \"Linux\" ]; then grep \"^cpu\" /proc/stat 2>/dev/null; \
         elif [ \"$OS\" = \"Darwin\" ]; then top -l 1 -n 0 2>/dev/null | grep \"CPU usage\"; fi\n",
    );
    script.push_str(&section_script("mem"));
    script.push_str(
        "if [ \"$OS\" = \"Linux\" ]; then cat /proc/meminfo 2>/dev/null; \
         elif [ \"$OS\" = \"Darwin\" ]; then vm_stat 2>/dev/null; sysctl -n hw.memsize 2>/dev/null; \
         sysctl -n vm.swapusage 2>/dev/null; fi\n",
    );
    script.push_str(&section_script("loadavg"));
    script.push_str(
        "if [ \"$OS\" = \"Linux\" ]; then cat /proc/loadavg 2>/dev/null; \
         elif [ \"$OS\" = \"Darwin\" ]; then sysctl -n vm.loadavg 2>/dev/null; fi\n",
    );
    script.push_str(&section_script("disks"));
    script.push_str("df -kP 2>/dev/null\n");
    script.push_str(&section_script("net"));
    script.push_str(
        "if [ \"$OS\" = \"Linux\" ]; then cat /proc/net/dev 2>/dev/null; \
         elif [ \"$OS\" = \"Darwin\" ]; then netstat -ibn 2>/dev/null; fi\n",
    );
    script.push_str(&section_script("procs-cpu"));
    script.push_str(
        "if [ \"$OS\" = \"Linux\" ]; then \
         { ps -eo pid,user,%cpu,%mem,rss,args --sort=-%cpu 2>/dev/null || ps 2>/dev/null; } | head -n 16; \
         elif [ \"$OS\" = \"Darwin\" ]; then ps -eo pid,user,%cpu,%mem,rss,args 2>/dev/null | head -n 61; fi\n",
    );
    script.push_str(&section_script("procs-mem"));
    script.push_str(
        "if [ \"$OS\" = \"Linux\" ]; then \
         { ps -eo pid,user,%cpu,%mem,rss,args --sort=-%mem 2>/dev/null || ps 2>/dev/null; } | head -n 16; \
         elif [ \"$OS\" = \"Darwin\" ]; then ps -eo pid,user,%cpu,%mem,rss,args 2>/dev/null | head -n 61; fi\n",
    );
    wrap_sh_script(script.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_probe_script_shape_and_static_sections() {
        let with_static = core_probe_script(true);
        assert!(with_static.starts_with("/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '"));
        assert!(with_static.ends_with('\''));
        assert!(!with_static.to_lowercase().contains("sleep"));
        for marker in [
            "platform",
            "hostname",
            "os-release",
            "uptime",
            "cpu",
            "mem",
            "loadavg",
            "disks",
            "net",
            "procs-cpu",
            "procs-mem",
        ] {
            assert!(
                with_static.contains(&format!("===TORII_SECTION:{marker}===")),
                "missing marker {marker}"
            );
        }
        let without_static = core_probe_script(false);
        assert!(without_static.starts_with("/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '"));
        assert!(!without_static.contains("TORII_SECTION:hostname"));
        assert!(!without_static.contains("TORII_SECTION:os-release"));
        assert!(without_static.contains("TORII_SECTION:platform"));
        assert!(!without_static.to_lowercase().contains("sleep"));
    }
}
