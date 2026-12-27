//! Pure parsers for Linux `/proc`, `df -kP`, `ps` (GNU and BusyBox) output.

use std::collections::BTreeMap;

use domain::model::{DiskMount, MemoryUsage, RemoteOsKind, TopProcess, TopProcesses};

use super::{
    CpuCounters, CpuRaw, NetRaw, RawCoreSample, parse_f32_token, parse_i64_token, parse_u64_token,
    sections::split_sections,
};

const PSEUDO_FILESYSTEMS: [&str; 9] = [
    "tmpfs", "devtmpfs", "squashfs", "proc", "sysfs", "none", "udev", "shm", "devfs",
];

/// Parse `/proc/stat` `cpu` aggregate and per-core lines into jiffy counters.
pub fn parse_cpu_stat(text: &str) -> CpuRaw {
    let mut raw = CpuRaw::default();
    for line in text.lines() {
        let mut tokens = line.split_whitespace();
        let Some(name) = tokens.next() else {
            continue;
        };
        let is_valid_cpu = name == "cpu"
            || name
                .strip_prefix("cpu")
                .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
        if !is_valid_cpu {
            continue;
        }
        let values: Vec<u64> = tokens.take(8).filter_map(parse_u64_token).collect();
        if values.len() < 4 {
            continue;
        }
        let mut padded = values;
        padded.resize(8, 0);
        let counters = CpuCounters {
            user: padded[0],
            nice: padded[1],
            system: padded[2],
            idle: padded[3],
            iowait: padded[4],
            irq: padded[5],
            softirq: padded[6],
            steal: padded[7],
        };
        if name == "cpu" {
            raw.aggregate_present = true;
            raw.aggregate = counters;
        } else if let Some(index) = name
            .strip_prefix("cpu")
            .and_then(|rest| rest.parse::<usize>().ok())
        {
            raw.per_core.push((index, counters));
        }
    }
    raw
}

/// Parse `/proc/meminfo`, preferring `MemAvailable` when present and sane.
pub fn parse_meminfo(text: &str) -> MemoryUsage {
    let mut fields: BTreeMap<String, u64> = BTreeMap::new();
    for line in text.lines() {
        let mut tokens = line.split_whitespace();
        let (Some(name), Some(value)) = (tokens.next(), tokens.next()) else {
            continue;
        };
        if let Some(parsed) = parse_u64_token(value) {
            fields.insert(name.trim_end_matches(':').to_string(), parsed);
        }
    }
    let total = fields.get("MemTotal").copied().unwrap_or(0);
    let fallback_available = fields
        .get("MemFree")
        .copied()
        .unwrap_or(0)
        .saturating_add(fields.get("Buffers").copied().unwrap_or(0))
        .saturating_add(fields.get("Cached").copied().unwrap_or(0));
    let available = match fields.get("MemAvailable").copied() {
        Some(value) if total == 0 || value <= total => value,
        _ => fallback_available.min(total),
    };
    let swap_total = fields.get("SwapTotal").copied().unwrap_or(0);
    let swap_free = fields.get("SwapFree").copied().unwrap_or(0);
    MemoryUsage {
        total_kib: total,
        used_kib: total.saturating_sub(available),
        available_kib: available,
        cached_kib: fields.get("Cached").copied().unwrap_or(0),
        buffers_kib: fields.get("Buffers").copied().unwrap_or(0),
        swap_total_kib: swap_total,
        swap_used_kib: swap_total.saturating_sub(swap_free),
    }
}

/// Parse the first field of `/proc/uptime` (seconds since boot).
pub fn parse_uptime(text: &str) -> Option<f64> {
    text.split_whitespace()
        .next()
        .and_then(|token| token.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
}

/// Parse `/proc/loadavg`: three loads plus `running/total` process counts.
pub fn parse_loadavg(text: &str) -> (f32, f32, f32, u32, u32) {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let load = |index: usize| {
        tokens
            .get(index)
            .and_then(|token| parse_f32_token(token))
            .unwrap_or(0.0)
    };
    let (mut running, mut total) = (0u32, 0u32);
    if let Some(pair) = tokens.get(3) {
        let mut parts = pair.split('/');
        if let (Some(first), Some(second)) = (parts.next(), parts.next()) {
            running = first.parse::<u32>().unwrap_or(0);
            total = second.parse::<u32>().unwrap_or(0);
        }
    }
    (load(0), load(1), load(2), running, total)
}

fn unescape_proc_mount_path(raw: &str) -> String {
    raw.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

/// Map unescaped Linux mount points to their kernel filesystem type from `/proc/mounts`.
pub fn parse_proc_mounts(text: &str) -> BTreeMap<String, String> {
    let mut types = BTreeMap::new();
    for line in text.lines() {
        let mut tokens = line.split_whitespace();
        let (Some(_source), Some(target), Some(fstype)) =
            (tokens.next(), tokens.next(), tokens.next())
        else {
            continue;
        };
        types.insert(unescape_proc_mount_path(target), fstype.to_string());
    }
    types
}

/// Parse `df -kP` output, skipping pseudo-filesystems and non-root overlays.
///
/// The `/` root mount is preserved even when its filesystem is `overlay`
/// (typical inside containers), and mount points containing spaces survive.
pub fn parse_df_kp(text: &str) -> Vec<DiskMount> {
    parse_df_kp_with_mounts(text, None)
}

/// Parse `df -kP` output using `/proc/mounts` filesystem types when available
/// so device-backed pseudo mounts (for example `/dev/loop0` SquashFS snaps)
/// are filtered by actual filesystem type rather than source name alone.
pub fn parse_df_kp_with_mounts(df_text: &str, mounts_text: Option<&str>) -> Vec<DiskMount> {
    let mount_types = mounts_text.map(parse_proc_mounts).unwrap_or_default();
    let mut disks = Vec::new();
    for line in df_text.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 6 || tokens[0] == "Filesystem" {
            continue;
        }
        let filesystem = tokens[0].to_string();
        let mount_point = tokens[5..].join(" ");
        let is_root = mount_point == "/";
        let fs_type = mount_types
            .get(&mount_point)
            .map(String::as_str)
            .unwrap_or(filesystem.as_str());
        if (PSEUDO_FILESYSTEMS.contains(&fs_type)
            || PSEUDO_FILESYSTEMS.contains(&filesystem.as_str()))
            && !is_root
        {
            continue;
        }
        if (fs_type == "overlay" || filesystem == "overlay") && !is_root {
            continue;
        }
        let (Some(total_kib), Some(used_kib), Some(available_kib)) = (
            parse_u64_token(tokens[1]),
            parse_u64_token(tokens[2]),
            parse_i64_token(tokens[3]).map(|value| value.max(0) as u64),
        ) else {
            continue;
        };
        let used_percent =
            parse_f32_token(tokens[4].trim_end_matches('%')).unwrap_or(if total_kib > 0 {
                (used_kib as f32 * 100.0) / total_kib as f32
            } else {
                0.0
            });
        disks.push(DiskMount {
            filesystem,
            mount_point,
            total_kib,
            used_kib,
            available_kib,
            used_percent: used_percent.clamp(0.0, 100.0),
        });
    }
    disks
}

/// Parse `/proc/net/dev` cumulative byte counters per interface.
pub fn parse_net_dev(text: &str) -> Vec<NetRaw> {
    let mut interfaces = Vec::new();
    for line in text.lines() {
        let Some((name, counters)) = line.split_once(':') else {
            continue;
        };
        let interface = name.trim().to_string();
        if interface.is_empty() || interface.contains(char::is_whitespace) {
            continue;
        }
        let tokens: Vec<&str> = counters.split_whitespace().collect();
        // `/proc/net/dev` lists 8 receive fields (`bytes` at index 0) followed
        // by transmit `bytes` at index 8.
        let (Some(rx), Some(tx)) = (
            tokens.first().and_then(|t| parse_u64_token(t)),
            tokens.get(8).and_then(|t| parse_u64_token(t)),
        ) else {
            continue;
        };
        interfaces.push(NetRaw {
            interface,
            rx_bytes: rx,
            tx_bytes: tx,
        });
    }
    interfaces
}

fn unquote_os_release_value(raw: &str) -> Option<String> {
    let value = raw.trim();
    let unquoted = if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    };
    let trimmed = unquoted.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Extract `PRETTY_NAME` (or `NAME` + `VERSION` fallback) from `/etc/os-release`.
pub fn parse_os_release(text: &str) -> Option<String> {
    let mut pretty = None;
    let mut name = None;
    let mut version = None;
    let mut version_id = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("PRETTY_NAME=") {
            pretty = unquote_os_release_value(value);
        } else if let Some(value) = trimmed.strip_prefix("NAME=") {
            name = unquote_os_release_value(value);
        } else if let Some(value) = trimmed.strip_prefix("VERSION=") {
            version = unquote_os_release_value(value);
        } else if let Some(value) = trimmed.strip_prefix("VERSION_ID=") {
            version_id = unquote_os_release_value(value);
        }
    }
    if pretty.is_some() {
        return pretty;
    }
    match (name, version.or(version_id)) {
        (Some(name), Some(ver)) => Some(format!("{name} {ver}")),
        (Some(name), None) => Some(name),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PsFormat {
    Unknown,
    Gnu,
    BusyBoxFourCol,
    BusyBoxFiveCol,
}

/// Parse GNU (`%CPU/%MEM/RSS` columns) or BusyBox (`PID USER TIME COMMAND` /
/// `PID USER VSZ STAT COMMAND`) `ps`.
///
/// Missing BusyBox columns stay `None`; this parser never fabricates `0.0`.
pub fn parse_ps(text: &str) -> Vec<TopProcess> {
    let mut processes = Vec::new();
    let mut format = PsFormat::Unknown;
    for line in text.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        if tokens[0] == "PID" {
            format = if tokens.contains(&"%CPU") {
                PsFormat::Gnu
            } else if tokens.contains(&"STAT") && tokens.len() >= 5 {
                PsFormat::BusyBoxFiveCol
            } else {
                PsFormat::BusyBoxFourCol
            };
            continue;
        }
        let Some(pid) = tokens[0].parse::<u32>().ok() else {
            continue;
        };
        match format {
            PsFormat::Gnu => {
                if tokens.len() < 6 {
                    continue;
                }
                processes.push(TopProcess {
                    pid,
                    user: tokens[1].to_string(),
                    command: tokens[5..].join(" "),
                    cpu_percent: parse_f32_token(tokens[2]),
                    memory_percent: parse_f32_token(tokens[3]),
                    resident_kib: parse_u64_token(tokens[4]),
                });
            }
            PsFormat::BusyBoxFiveCol => {
                if tokens.len() < 5 {
                    continue;
                }
                processes.push(TopProcess {
                    pid,
                    user: tokens[1].to_string(),
                    command: tokens[4..].join(" "),
                    cpu_percent: None,
                    memory_percent: None,
                    resident_kib: None,
                });
            }
            PsFormat::BusyBoxFourCol => {
                if tokens.len() < 4 {
                    continue;
                }
                processes.push(TopProcess {
                    pid,
                    user: tokens[1].to_string(),
                    command: tokens[3..].join(" "),
                    cpu_percent: None,
                    memory_percent: None,
                    resident_kib: None,
                });
            }
            PsFormat::Unknown => {
                if tokens.len() >= 6
                    && let (Some(cpu), Some(mem), Some(rss)) = (
                        parse_f32_token(tokens[2]),
                        parse_f32_token(tokens[3]),
                        parse_u64_token(tokens[4]),
                    )
                {
                    processes.push(TopProcess {
                        pid,
                        user: tokens[1].to_string(),
                        command: tokens[5..].join(" "),
                        cpu_percent: Some(cpu),
                        memory_percent: Some(mem),
                        resident_kib: Some(rss),
                    });
                } else if tokens.len() >= 4 {
                    processes.push(TopProcess {
                        pid,
                        user: tokens[1].to_string(),
                        command: tokens[3..].join(" "),
                        cpu_percent: None,
                        memory_percent: None,
                        resident_kib: None,
                    });
                }
            }
        }
    }
    processes
}

/// Build top-process lists (at most ten each) sorted by CPU and by memory.
pub fn top_processes(cpu_text: &str, mem_text: &str) -> TopProcesses {
    let mut by_cpu = parse_ps(cpu_text);
    by_cpu.sort_by(|first, second| {
        second
            .cpu_percent
            .unwrap_or(f32::NEG_INFINITY)
            .partial_cmp(&first.cpu_percent.unwrap_or(f32::NEG_INFINITY))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    by_cpu.truncate(10);

    let mut by_memory = parse_ps(mem_text);
    by_memory.sort_by(|first, second| {
        let first_key = (
            first.memory_percent.unwrap_or(f32::NEG_INFINITY),
            first.resident_kib.unwrap_or(0),
        );
        let second_key = (
            second.memory_percent.unwrap_or(f32::NEG_INFINITY),
            second.resident_kib.unwrap_or(0),
        );
        second_key
            .0
            .partial_cmp(&first_key.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| second_key.1.cmp(&first_key.1))
    });
    by_memory.truncate(10);

    TopProcesses { by_cpu, by_memory }
}

/// Parse a complete Linux core probe payload into a raw sample.
pub fn parse_core(text: &str) -> RawCoreSample {
    let sections = split_sections(text);
    parse_core_sections(&sections)
}

/// Parse already-split Linux probe sections into a raw sample.
pub fn parse_core_sections(sections: &BTreeMap<String, String>) -> RawCoreSample {
    let section = |name: &str| sections.get(name).map(String::as_str).unwrap_or("");
    let (load_one_min, load_five_min, load_fifteen_min, running_procs, total_procs) =
        parse_loadavg(section("loadavg"));
    RawCoreSample {
        os_kind: RemoteOsKind::Linux,
        hostname: nonempty(section("hostname")),
        os_release: parse_os_release(section("os-release")).or_else(|| {
            let text = section("os-release");
            if text.contains('=') {
                None
            } else {
                nonempty(text)
            }
        }),
        uptime_secs: parse_uptime(section("uptime")),
        load_one_min,
        load_five_min,
        load_fifteen_min,
        running_procs,
        total_procs,
        cpu: parse_cpu_stat(section("cpu")),
        memory: parse_meminfo(section("mem")),
        disks: parse_df_kp_with_mounts(
            section("disks"),
            sections.get("mounts").map(String::as_str),
        ),
        net: parse_net_dev(section("net")),
        processes: top_processes(section("procs-cpu"), section("procs-mem")),
    }
}

fn nonempty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.lines().next().unwrap_or(trimmed).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CPU_STAT: &str =
        "cpu  100 0 100 800 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0\n";

    #[test]
    fn parses_proc_stat_meminfo_uptime_and_loadavg() {
        let cpu = parse_cpu_stat(CPU_STAT);
        assert_eq!(cpu.aggregate.user, 100);
        assert_eq!(cpu.aggregate.total(), 1000);
        assert_eq!(cpu.per_core.len(), 2);

        let mem = parse_meminfo(
            "MemTotal:       1000 kB\nMemFree:         100 kB\nMemAvailable:    400 kB\nBuffers:          50 kB\nCached:          150 kB\nSwapTotal:       200 kB\nSwapFree:         50 kB\n",
        );
        assert_eq!(mem.total_kib, 1000);
        assert_eq!(mem.available_kib, 400);
        assert_eq!(mem.used_kib, 600);
        assert_eq!(mem.swap_used_kib, 150);

        let fallback = parse_meminfo(
            "MemTotal:       1000 kB\nMemFree:         100 kB\nBuffers:          50 kB\nCached:          150 kB\nSwapTotal:         0 kB\nSwapFree:          0 kB\n",
        );
        assert_eq!(fallback.available_kib, 300);
        assert_eq!(fallback.used_kib, 700);

        assert_eq!(parse_uptime("123.45 678.90"), Some(123.45));
        assert_eq!(
            parse_loadavg("0.10 0.20 0.30 2/123 999"),
            (0.10, 0.20, 0.30, 2, 123)
        );
        assert_eq!(
            parse_os_release("NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04 LTS\"\n").as_deref(),
            Some("Ubuntu 24.04 LTS")
        );
        assert_eq!(
            parse_os_release("NAME=\"Alpine Linux\"\nVERSION_ID=3.20\n").as_deref(),
            Some("Alpine Linux 3.20")
        );
        let malformed_cpu =
            parse_cpu_stat("cpu_foo 1 2 3 4\ncpu 10 20 30 40\ncpu0 5 5\ncpu2 10 0 10 80\n");
        assert_eq!(malformed_cpu.per_core.len(), 1);
        assert_eq!(malformed_cpu.per_core[0].0, 2);
        let overflow_mem = parse_meminfo(&format!(
            "MemTotal: {} kB\nMemFree: {} kB\nBuffers: 100 kB\nCached: 100 kB\n",
            u64::MAX,
            u64::MAX - 10
        ));
        assert_eq!(overflow_mem.available_kib, u64::MAX);
    }

    #[test]
    fn df_skips_pseudo_and_non_root_overlay_but_keeps_root_and_spaces() {
        let text = "Filesystem     1K-blocks    Used Available Use% Mounted on\n\
            overlay          1000000  500000    500000  50% /\n\
            tmpfs             100000   10000     90000  10% /run\n\
            udev              100000       0    100000   0% /dev\n\
            shm                65536       0     65536   0% /dev/shm\n\
            overlay           2000000 1000000   1000000  50% /var/lib/docker\n\
            /dev/loop0         65536   65536         0 100% /snap/core/1\n\
            /dev/sda1       3000000 2550000    450000  85% /data volume\n\
            /dev/sdb1       1000000  970000    -20000 100% /tight\n\
            proc                 0       0         0    - /proc\n";
        let mounts = "overlay / overlay rw 0 0\n\
            /dev/loop0 /snap/core/1 squashfs ro 0 0\n\
            /dev/sda1 /data\\040volume ext4 rw 0 0\n\
            /dev/sdb1 /tight ext4 rw 0 0\n";
        let disks = parse_df_kp_with_mounts(text, Some(mounts));
        assert_eq!(disks.len(), 3);
        assert_eq!(disks[0].mount_point, "/");
        assert_eq!(disks[0].filesystem, "overlay");
        assert_eq!(disks[1].mount_point, "/data volume");
        assert_eq!(disks[1].used_percent, 85.0);
        assert_eq!(disks[2].mount_point, "/tight");
        assert_eq!(disks[2].available_kib, 0);
        assert_eq!(disks[2].used_percent, 100.0);
    }

    #[test]
    fn net_dev_and_ps_parsers_handle_gnu_and_busybox() {
        let net = parse_net_dev(
            "Inter-|   Receive                                                |  Transmit\n\
             face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n\
              lo: 1000 10 0 0 0 0 0 0 2000 20 0 0 0 0 0 0\n\
            eth0: 6000 60 0 0 0 0 0 0 3000 30 0 0 0 0 0 0\n",
        );
        assert_eq!(net.len(), 2);
        assert_eq!(net[1].interface, "eth0");
        assert_eq!(net[1].rx_bytes, 6000);
        assert_eq!(net[1].tx_bytes, 3000);

        let gnu = parse_ps(
            "PID USER     %CPU %MEM    RSS COMMAND\n    1 root      1.5  0.5  2048 /sbin/init arg\n",
        );
        assert_eq!(gnu[0].cpu_percent, Some(1.5));
        assert_eq!(gnu[0].resident_kib, Some(2048));
        assert_eq!(gnu[0].command, "/sbin/init arg");

        let busybox = parse_ps("PID USER     TIME   COMMAND\n    1 root     0:00 init\n");
        assert_eq!(busybox[0].command, "init");
        assert_eq!(busybox[0].cpu_percent, None);
        assert_eq!(busybox[0].memory_percent, None);
        assert_eq!(busybox[0].resident_kib, None);

        let busybox_vsz = parse_ps(
            "PID USER       VSZ STAT COMMAND\n    1 1000      1234 S    /bin/sh -i\n   42 65534     2048 S    sleep 30\n",
        );
        assert_eq!(busybox_vsz.len(), 2);
        assert_eq!(busybox_vsz[0].user, "1000");
        assert_eq!(busybox_vsz[0].command, "/bin/sh -i");
        assert_eq!(busybox_vsz[1].user, "65534");
        assert_eq!(busybox_vsz[1].command, "sleep 30");

        let malformed = parse_ps("nonsense line here\n\nPID USER TIME COMMAND\nx y z\n");
        assert!(malformed.is_empty());
    }
}
