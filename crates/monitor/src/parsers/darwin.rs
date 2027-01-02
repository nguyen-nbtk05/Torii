//! Pure parsers for macOS (Darwin) `vm_stat`, `sysctl`, `df`, `netstat`, and BSD `ps`.

use std::collections::BTreeMap;

use domain::model::{BatteryMetric, BatteryState, MemoryUsage, RemoteOsKind};

use super::linux::{parse_df_kp, top_processes};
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
            if let Some(size) = parse_u64_token(&number)
                && size > 0
            {
                return size;
            }
        }
    }
    4096
}

fn parse_vm_size_token(token: &str) -> Option<u64> {
    // Handles values such as "2048.00M", "1.50G", "1.00T", "512.00B", or "512K".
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
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let kibibytes = match unit.to_ascii_uppercase() {
        'T' => value * 1024.0 * 1024.0 * 1024.0,
        'G' => value * 1024.0 * 1024.0,
        'M' => value * 1024.0,
        'K' => value,
        'B' => value / 1024.0,
        _ => value,
    };
    Some(kibibytes.clamp(0.0, u64::MAX as f64) as u64)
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
    let page_kib = |name: &str| -> u64 {
        let count = pages.get(name).copied().unwrap_or(0);
        let bytes = u128::from(count).saturating_mul(u128::from(page_size));
        (bytes / 1024).min(u128::from(u64::MAX)) as u64
    };
    let free_kib = page_kib("free");
    let inactive_kib = page_kib("inactive");
    let speculative_kib = page_kib("speculative");
    let available_kib = free_kib
        .saturating_add(inactive_kib)
        .saturating_add(speculative_kib);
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

/// Parse `netstat -ibn` `<Link#...>` interface rows, reading `Ibytes` and `Obytes`.
///
/// macOS emits an 11-column `<Link#...>` row when `Address` is present and a
/// 10-column row when `Address` is empty (`lo0`, `utun0`); indexing from the
/// trailing `Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll` columns handles both.
pub fn parse_netstat_ibn(text: &str) -> Vec<super::NetRaw> {
    let mut seen: Vec<String> = Vec::new();
    let mut interfaces = Vec::new();
    for line in text.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 10 || tokens[0] == "Name" {
            continue;
        }
        if !tokens.get(2).is_some_and(|t| t.starts_with("<Link#")) {
            continue;
        }
        let interface = tokens[0].to_string();
        if seen.contains(&interface) {
            continue;
        }
        let len = tokens.len();
        let (Some(rx), Some(tx)) = (
            parse_u64_token(tokens[len - 5]),
            parse_u64_token(tokens[len - 2]),
        ) else {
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

/// Parse macOS `pmset -g batt` output into host battery entries.
///
/// Desktop Macs without a battery emit no `-InternalBattery` rows and return an empty vector.
pub fn parse_darwin_batteries(text: &str) -> Vec<BatteryMetric> {
    let mut batteries = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix('-') else {
            continue;
        };
        let Some((name_part, detail_part)) = rest.split_once('\t').or_else(|| {
            let pct_idx = rest.find('%')?;
            let start = rest[..pct_idx].rfind(' ')?;
            Some((&rest[..start], &rest[start..]))
        }) else {
            continue;
        };
        let name = name_part
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let segments: Vec<&str> = detail_part.split(';').map(str::trim).collect();
        let Some(percent) = segments
            .first()
            .and_then(|seg| seg.strip_suffix('%'))
            .and_then(|num| parse_f32_token(num.trim()))
            .map(|p| p.clamp(0.0, 100.0))
        else {
            continue;
        };

        let lower_detail = detail_part.to_ascii_lowercase();
        let state = if lower_detail.contains("discharging") {
            BatteryState::Discharging
        } else if lower_detail.contains("not charging") {
            BatteryState::NotCharging
        } else if lower_detail.contains("charged") {
            BatteryState::Full
        } else if lower_detail.contains("charging") || lower_detail.contains("finishing charge") {
            BatteryState::Charging
        } else {
            BatteryState::Unknown
        };

        let time_remaining_mins = segments.iter().find_map(|seg| {
            let token = seg.split_whitespace().next()?;
            let (hours, mins) = token.split_once(':')?;
            let h = hours.parse::<u32>().ok()?;
            let m = mins.parse::<u32>().ok()?;
            let total = h.saturating_mul(60).saturating_add(m);
            (total > 0 && total <= 6000).then_some(total)
        });

        batteries.push(BatteryMetric {
            name,
            percent,
            state,
            power_watts: None,
            health_percent: None,
            cycle_count: None,
            time_remaining_mins: match state {
                BatteryState::Charging | BatteryState::Discharging => time_remaining_mins,
                _ => None,
            },
        });
    }
    batteries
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
    RawCoreSample {
        os_kind: RemoteOsKind::Darwin,
        os_release: parse_sw_vers(section("os-release")).or_else(|| {
            section("os-release")
                .trim()
                .lines()
                .next()
                .map(str::to_string)
        }),
        hostname: section("hostname")
            .trim()
            .lines()
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string),
        uptime_secs: parse_darwin_uptime(section("uptime")),
        load_one_min,
        load_five_min,
        load_fifteen_min,
        running_procs: 0,
        total_procs: 0,
        cpu: super::CpuRaw {
            aggregate_present: false,
            aggregate: Default::default(),
            per_core: Vec::new(),
            direct: parse_darwin_cpu(section("cpu")),
        },
        memory: parse_darwin_memory(section("mem")),
        disks: parse_df_kp(section("disks")),
        net: parse_netstat_ibn(section("net")),
        processes: top_processes(section("procs-cpu"), section("procs-mem")),
        batteries: parse_darwin_batteries(section("battery")),
    }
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
        let text = "Name       Mtu   Network       Address            Ipkts Ierrs     Ibytes    Opkts Oerrs     Obytes  Coll\n\
            lo0        16384 <Link#1>                         1000     0     500000     1000     0     500000     0\n\
            lo0        16384 127.0.0.1     127.0.0.1          1000     0     500000     1000     0     500000     0\n\
            en0        1500  <Link#6>      a8:20:66:01:02:03  2000     0    9876543     1500     0    1234567     0\n\
            en0        1500  <Link#6>      a8:20:66:01:02:03  9999     0    9999999     9999     0    9999999     0\n\
            en0        1500  192.168.1.0/24 192.168.1.5       2000     0    9876543     1500     0    1234567     0\n\
            utun0      1380  <Link#12>                         100     0      20000       50     0      10000     0\n";
        let net = parse_netstat_ibn(text);
        assert_eq!(net.len(), 3);
        assert_eq!(net[0].interface, "lo0");
        assert_eq!(net[0].rx_bytes, 500_000);
        assert_eq!(net[0].tx_bytes, 500_000);
        assert_eq!(net[1].interface, "en0");
        assert_eq!(net[1].rx_bytes, 9_876_543);
        assert_eq!(net[1].tx_bytes, 1_234_567);
        assert_eq!(net[2].interface, "utun0");
        assert_eq!(net[2].rx_bytes, 20_000);
        assert_eq!(net[2].tx_bytes, 10_000);
    }

    #[test]
    fn vm_size_tokens_and_page_overflow_are_safe() {
        assert_eq!(parse_vm_size_token("512.00B"), Some(0));
        assert_eq!(parse_vm_size_token("2048.00B"), Some(2));
        assert_eq!(parse_vm_size_token("1.00T"), Some(1_073_741_824));
        let huge = format!(
            "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free: {}.\n",
            u64::MAX
        );
        let parsed = parse_darwin_memory(&huge);
        assert_eq!(parsed.available_kib, 0);
    }

    #[test]
    fn parses_darwin_pmset_batteries_and_handles_desktop_macs() {
        let discharging = "Now drawing from 'Battery Power'\n \
            -InternalBattery-0 (id=12345678)\t82%; discharging; 4:15 remaining present: true\n";
        let list = parse_darwin_batteries(discharging);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "InternalBattery-0");
        assert_eq!(list[0].percent, 82.0);
        assert_eq!(list[0].state, BatteryState::Discharging);
        assert_eq!(list[0].time_remaining_mins, Some(255));

        let full = "Now drawing from 'AC Power'\n \
            -InternalBattery-0 (id=12345678)\t100%; charged; 0:00 remaining present: true\n";
        let list_full = parse_darwin_batteries(full);
        assert_eq!(list_full[0].state, BatteryState::Full);
        assert_eq!(list_full[0].time_remaining_mins, None);

        let charging = "Now drawing from 'AC Power'\n \
            -InternalBattery-0 (id=12345678)\t64%; charging; 0:42 remaining present: true\n";
        let list_chg = parse_darwin_batteries(charging);
        assert_eq!(list_chg[0].state, BatteryState::Charging);
        assert_eq!(list_chg[0].time_remaining_mins, Some(42));

        let mac_mini = "Now drawing from 'AC Power'\n";
        assert!(parse_darwin_batteries(mac_mini).is_empty());
    }
}
