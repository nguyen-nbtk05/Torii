//! Pure parsers for macOS (Darwin) `vm_stat`, `sysctl`, `df`, `netstat`, and BSD `ps`.

use std::collections::BTreeMap;

use domain::model::{MemoryUsage, RemoteOsKind};

use super::linux::{parse_core_sections as _linux_sections, parse_df_kp, top_processes};
use super::{DirectCpu, RawCoreSample, parse_f32_token, parse_u64_token, sections::split_sections};

/// Parse the dynamic page size from a `vm_stat` header line.
///
/// Returns `4096` on Intel and `16384` on Apple Silicon hosts.
pub fn parse_vm_stat_page_size(text: &str) -> u64 {
    for line in text.lines() {
        if let Some(position) = line.find("page size of") {
            let rest = &line[position + "page size of".len()..];
            let number: String = rest
                .trim_start()
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect();
            if let Some(size) = parse_u64_token(&number) {
                if size > 0 {
                    return size;
                }
            }
        }
    }
    4096
}

fn parse_vm_size_token(token: &str) -> Option<u64> {
    // Handles values such as "2048.00M", "1.50G", or plain kibibytes "512".
    let mut digits = String::new();
    let mut unit = 'K';
    for ch in token.trim().chars() {
        if ch.is_ascii_digit() || ch == '.' {
            digits.push(ch);
        } else if ch.is_ascii_alphabetic() {
            unit = ch;
            break;
        }
    }
    let value: f64 = digits.parse().ok()?;
    let kibibytes = match unit.to_ascii_uppercase() {
        'G' => value * 1024.0 * 1024.0,
        'M' => value * 1024.0,
        _ => value,
    };
    Some(kibibytes as u64)
}

/// Parse the Darwin `mem` section (`vm_stat` + `hw.memsize` + `vm.swapusage`).
pub fn parse_darwin_memory(text: &str) -> MemoryUsage {
    let page_size = parse_vm_stat_page_size(text);
    let mut pages: BTreeMap<String, u64> = BTreeMap::new();
    let mut total_kib = 0u64;
    let mut swap_total_kib = 0u64;
    let mut swap_used_kib = 0u64;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Pages ") {
            let mut parts = rest.split(':');
            if let (Some(name), Some(value)) = (parts.next(), parts.next()) {
                let value = value.trim().trim_end_matches('.');
                if let Some(count) = parse_u64_token(value) {
                    pages.insert(name.trim().to_string(), count);
                }
            }
            continue;
        }
        if trimmed.starts_with("total =") {
            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            // total = <v> used = <v> free = <v> (encrypted = ...)
            for (index, token) in tokens.iter().enumerate() {
                match *token {
                    "total" => {
                        if let Some(value) =
                            tokens.get(index + 2).and_then(|t| parse_vm_size_token(t))
                        {
                            swap_total_kib = value;
                        }
                    }
                    "used" => {
                        if let Some(value) =
                            tokens.get(index + 2).and_then(|t| parse_vm_size_token(t))
                        {
                            swap_used_kib = value;
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }
        if !trimmed.is_empty()
            && trimmed.chars().all(|ch| ch.is_ascii_digit())
            && trimmed.len() >= 6
        {
            // `sysctl -n hw.memsize` prints a bare byte count.
            total_kib = parse_u64_token(trimmed).unwrap_or(0) / 1024;
            continue;
        }
    }
    let page_kib = |name: &str| -> u64 { pages.get(name).copied().unwrap_or(0) * page_size / 1024 };
    let free_kib = page_kib("free");
    let inactive_kib = page_kib("inactive");
    let speculative_kib = page_kib("speculative");
    let available_kib = free_kib + inactive_kib + speculative_kib;
    MemoryUsage {
        total_kib,
        used_kib: total_kib.saturating_sub(available_kib),
        available_kib: available_kib.min(total_kib),
        cached_kib: inactive_kib,
        buffers_kib: 0,
        swap_total_kib,
        swap_used_kib,
    }
}

/// Parse Darwin uptime: `kern.boottime` plus the current epoch line.
pub fn parse_darwin_uptime(text: &str) -> Option<f64> {
    let mut boot_secs: Option<u64> = None;
    let mut now_secs: Option<u64> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(position) = trimmed.find("sec =") {
            let rest = &trimmed[position + "sec =".len()..];
            let number: String = rest
                .trim_start()
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect();
            boot_secs = parse_u64_token(&number);
            continue;
        }
        if trimmed.len() >= 9 && trimmed.chars().all(|ch| ch.is_ascii_digit()) {
            now_secs = parse_u64_token(trimmed);
        }
    }
    match (boot_secs, now_secs) {
        (Some(boot), Some(now)) => Some(now.saturating_sub(boot) as f64),
        _ => None,
    }
}

/// Parse `sysctl -n vm.loadavg` output such as `{ 1.23 1.45 1.67 }`.
pub fn parse_darwin_loadavg(text: &str) -> (f32, f32, f32) {
    let numbers: Vec<f32> = text
        .split_whitespace()
        .filter_map(|token| parse_f32_token(token.trim_matches(|ch| ch == '{' || ch == '}')))
        .collect();
    (
        numbers.first().copied().unwrap_or(0.0),
        numbers.get(1).copied().unwrap_or(0.0),
        numbers.get(2).copied().unwrap_or(0.0),
    )
}

/// Parse the macOS `top` CPU usage line into direct percentages.
pub fn parse_darwin_cpu(text: &str) -> Option<DirectCpu> {
    for line in text.lines() {
        if !line.contains("CPU usage:") {
            continue;
        }
        let mut user = None;
        let mut system = None;
        let mut idle = None;
        for segment in line.split(',') {
            let segment = segment.trim();
            let numeric = segment
                .split_whitespace()
                .find_map(|token| parse_f32_token(token.trim_end_matches('%')));
            if segment.ends_with("user") {
                user = numeric;
            } else if segment.ends_with("sys") {
                system = numeric;
            } else if segment.ends_with("idle") {
                idle = numeric;
            }
        }
        if let Some(idle_value) = idle {
            let user_value = user.unwrap_or(0.0);
            let system_value = system.unwrap_or(0.0);
            let total = (100.0 - idle_value).clamp(0.0, 100.0);
            return Some(DirectCpu {
                total_percent: total,
                user_percent: user_value.clamp(0.0, 100.0),
                system_percent: system_value.clamp(0.0, 100.0),
            });
        }
    }
    None
}

/// Parse macOS `sw_vers` output into an OS release label.
pub fn parse_sw_vers(text: &str) -> Option<String> {
    let (mut name, mut version) = (None::<String>, None::<String>);
    for line in text.lines() {
        if let Some(value) = line.split_once(':').map(|(_, rest)| rest.trim()) {
            if line.starts_with("ProductName:") {
                name = Some(value.to_string());
            } else if line.starts_with("ProductVersion:") {
                version = Some(value.to_string());
            }
        }
    }
    match (name, version) {
        (Some(name), Some(version)) => Some(format!("{name} {version}")),
        (Some(name), None) => Some(name),
        _ => text
            .trim()
            .lines()
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string),
    }
}

/// Parse `netstat -ibn` rows, deduplicating `<Link#...>` interface rows.
///
/// `netstat -ibn` reports packet (not byte) counters on macOS; those
/// cumulative counters feed the same delta-rate pipeline as Linux bytes.
pub fn parse_netstat_ibn(text: &str) -> Vec<super::NetRaw> {
    let mut seen: Vec<String> = Vec::new();
    let mut interfaces = Vec::new();
    for line in text.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 7 || tokens[0] == "Name" {
            continue;
        }
        let interface = tokens[0].to_string();
        if tokens.iter().any(|t| t.contains("<Link#")) {
            continue;
        }
        if seen.contains(&interface) {
            continue;
        }
        let (Some(rx), Some(tx)) = (parse_u64_token(tokens[4]), parse_u64_token(tokens[6])) else {
            continue;
        };
        seen.push(interface.clone());
        interfaces.push(super::NetRaw {
            interface,
            rx_bytes: rx,
            tx_bytes: tx,
        });
    }
    interfaces
}

/// Parse a complete macOS core probe payload into a raw sample.
pub fn parse_core(text: &str) -> RawCoreSample {
    let sections = split_sections(text);
    parse_core_sections(&sections)
}

/// Parse already-split Darwin probe sections into a raw sample.
pub fn parse_core_sections(sections: &BTreeMap<String, String>) -> RawCoreSample {
    let section = |name: &str| sections.get(name).map(String::as_str).unwrap_or("");
    let (load_one_min, load_five_min, load_fifteen_min) = parse_darwin_loadavg(section("loadavg"));
    let mut raw = _linux_sections(sections);
    // The Linux parser only supplied placeholders for Darwin-specific
    // sections; overwrite them with Darwin semantics.
    raw.os_kind = RemoteOsKind::Darwin;
    raw.os_release = parse_sw_vers(section("os-release")).or_else(|| {
        section("os-release")
            .trim()
            .lines()
            .next()
            .map(str::to_string)
    });
    raw.hostname = section("hostname")
        .trim()
        .lines()
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string);
    raw.uptime_secs = parse_darwin_uptime(section("uptime"));
    raw.load_one_min = load_one_min;
    raw.load_five_min = load_five_min;
    raw.load_fifteen_min = load_fifteen_min;
    raw.running_procs = 0;
    raw.total_procs = 0;
    raw.cpu = super::CpuRaw {
        aggregate: Default::default(),
        per_core: Vec::new(),
        direct: parse_darwin_cpu(section("cpu")),
    };
    raw.memory = parse_darwin_memory(section("mem"));
    raw.disks = parse_df_kp(section("disks"));
    raw.net = parse_netstat_ibn(section("net"));
    raw.processes = top_processes(section("procs-cpu"), section("procs-mem"));
    raw
}

#[cfg(test)]
mod tests {
    use super::*;

    const VM_STAT_INTEL: &str = "Mach Virtual Memory Statistics: (page size of 4096 bytes)\n\
        Pages free:                               10000.\n\
        Pages active:                            50000.\n\
        Pages inactive:                          20000.\n\
        Pages speculative:                        5000.\n\
        Pages wired down:                         10000.\n";
    const VM_STAT_SILICON: &str = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
        Pages free:                               10000.\n\
        Pages active:                            50000.\n\
        Pages inactive:                          20000.\n\
        Pages speculative:                        5000.\n\
        Pages wired down:                         10000.\n";

    #[test]
    fn vm_stat_page_size_drives_memory_totals() {
        assert_eq!(parse_vm_stat_page_size(VM_STAT_INTEL), 4096);
        assert_eq!(parse_vm_stat_page_size(VM_STAT_SILICON), 16384);
        // 16 GiB host: Intel free+inactive+speculative = 35000 pages * 4 KiB.
        let intel_text = format!(
            "{VM_STAT_INTEL}17179869184\ntotal = 2048.00M  used = 512.00M  free = 1536.00M  (encrypted = 0.00M)\n"
        );
        let intel = parse_darwin_memory(&intel_text);
        assert_eq!(intel.total_kib, 16_777_216);
        assert_eq!(intel.available_kib, 140_000);
        assert_eq!(intel.swap_total_kib, 2_097_152);
        assert_eq!(intel.swap_used_kib, 524_288);
        // Same page counts on Apple Silicon scale by the 16 KiB page size.
        let silicon_text = format!("{VM_STAT_SILICON}17179869184\n");
        let silicon = parse_darwin_memory(&silicon_text);
        assert_eq!(silicon.available_kib, 560_000);
    }

    #[test]
    fn darwin_uptime_loadavg_cpu_and_sw_vers_parse() {
        let uptime = parse_darwin_uptime("{ sec = 1700000000, usec = 123 } \n1700003600\n");
        assert_eq!(uptime, Some(3600.0));
        assert_eq!(
            parse_darwin_loadavg("{ 1.23 1.45 1.67 }"),
            (1.23, 1.45, 1.67)
        );
        let cpu = parse_darwin_cpu("CPU usage: 12.34% user, 8.10% sys, 79.56% idle\n");
        let cpu = cpu.expect("cpu line");
        assert!((cpu.total_percent - 20.44).abs() < 0.01);
        assert_eq!(
            parse_sw_vers(
                "ProductName:\t\tmacOS\nProductVersion:\t\t14.5\nBuildVersion:\t\t23F79\n"
            )
            .as_deref(),
            Some("macOS 14.5")
        );
    }

    #[test]
    fn netstat_link_rows_are_deduplicated() {
        let text = "Name  Mtu Network       Address            Ipkts Ierrs     Opkts Oerrs Coll\n\
            lo0   16384 <Link#1>    lo0                  111     0       222     0     0\n\
            lo0   16384 127.0.0.1   127.0.0.1            111     0       222     0     0\n\
            en0   1500  <Link#2>    en0                  333     0       444     0     0\n\
            en0   1500  192.168.1.0/24 192.168.1.5        333     0       444     0     0\n";
        let net = parse_netstat_ibn(text);
        assert_eq!(net.len(), 2);
        assert_eq!(net[1].interface, "en0");
        assert_eq!(net[1].rx_bytes, 333);
        assert_eq!(net[1].tx_bytes, 444);
    }
}
