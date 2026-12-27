//! Pure parser for `nvidia-smi --format=csv,noheader,nounits` output.

use domain::model::{GpuMetric, GpuStatus};

use crate::probes::nvidia::NO_GPU_SENTINEL;

fn parse_optional_u64(token: &str) -> Option<u64> {
    let token = token.trim();
    if token.is_empty() || token.starts_with('[') {
        return None;
    }
    token.parse::<u64>().ok()
}

fn parse_optional_f32(token: &str) -> Option<f32> {
    let token = token.trim();
    if token.is_empty() || token.starts_with('[') {
        return None;
    }
    token.parse::<f32>().ok().filter(|value| value.is_finite())
}

/// Parse one `nvidia-smi` probe payload.
///
/// The `===TORII_NO_GPU===` sentinel maps to [`GpuStatus::Unavailable`];
/// non-empty failure text without parseable rows maps to
/// [`GpuStatus::Error`] so failures never masquerade as healthy zeroes.
/// `[N/A]` / `[Not Supported]` temperature and fan fields become `None`.
pub fn parse_gpu_output(stdout: &str, stderr: &str) -> GpuStatus {
    if stdout.lines().any(|line| line.trim() == NO_GPU_SENTINEL) {
        return GpuStatus::Unavailable;
    }
    let mut devices: Vec<GpuMetric> = Vec::new();
    let mut driver_version = String::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() || line == NO_GPU_SENTINEL {
            continue;
        }
        let columns: Vec<&str> = line.split(',').map(str::trim).collect();
        if columns.len() < 9 {
            continue;
        }
        // Split from both ends so a GPU model name containing commas never shifts trailing metrics.
        let metric_start = columns.len() - 6;
        if driver_version.is_empty() {
            driver_version = columns[0].to_string();
        }
        devices.push(GpuMetric {
            uuid: columns[1].to_string(),
            name: columns[2..metric_start].join(", "),
            memory_total_mib: parse_optional_u64(columns[metric_start]),
            memory_used_mib: parse_optional_u64(columns[metric_start + 1]),
            gpu_utilization_percent: parse_optional_f32(columns[metric_start + 2]),
            memory_utilization_percent: parse_optional_f32(columns[metric_start + 3]),
            temperature_celsius: parse_optional_u64(columns[metric_start + 4])
                .map(|v| v.min(u64::from(u32::MAX)) as u32),
            fan_speed_percent: parse_optional_u64(columns[metric_start + 5])
                .map(|v| v.min(u64::from(u32::MAX)) as u32),
        });
    }
    if devices.is_empty() {
        let message = {
            let combined = format!("{}\n{}", stdout.trim(), stderr.trim());
            let combined = combined.trim().to_string();
            if combined.is_empty() {
                "nvidia-smi probe returned no GPU rows".to_string()
            } else {
                combined
                    .lines()
                    .next()
                    .unwrap_or("nvidia-smi probe failed")
                    .to_string()
            }
        };
        return GpuStatus::Error { message };
    }
    GpuStatus::Available {
        driver_version,
        devices,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_gpu_row() {
        let output = "550.90, GPU-uuid-1, NVIDIA GeForce RTX 4070, 12282, 3000, 42, 10, 55, 30\n";
        match parse_gpu_output(output, "") {
            GpuStatus::Available {
                driver_version,
                devices,
            } => {
                assert_eq!(driver_version, "550.90");
                assert_eq!(devices.len(), 1);
                assert_eq!(devices[0].memory_total_mib, Some(12282));
                assert_eq!(devices[0].gpu_utilization_percent, Some(42.0));
                assert_eq!(devices[0].temperature_celsius, Some(55));
            }
            other => panic!("expected Available, got {other:?}"),
        }
    }

    #[test]
    fn datacenter_not_available_fields_become_none() {
        let output =
            "535.104.05, GPU-uuid-2, NVIDIA A100-PCIE-40GB, 40960, 1024, 0, 0, [N/A], [N/A]\n";
        match parse_gpu_output(output, "") {
            GpuStatus::Available { devices, .. } => {
                assert_eq!(devices[0].temperature_celsius, None);
                assert_eq!(devices[0].fan_speed_percent, None);
            }
            other => panic!("expected Available, got {other:?}"),
        }
    }

    #[test]
    fn gpu_name_with_comma_keeps_trailing_metrics_aligned() {
        let output = "550.90, GPU-uuid-3, NVIDIA H100, 80GB SXM, 81559, 10240, 75, 40, 62, [N/A]\n";
        match parse_gpu_output(output, "") {
            GpuStatus::Available { devices, .. } => {
                assert_eq!(devices[0].name, "NVIDIA H100, 80GB SXM");
                assert_eq!(devices[0].memory_total_mib, Some(81559));
                assert_eq!(devices[0].memory_used_mib, Some(10240));
                assert_eq!(devices[0].gpu_utilization_percent, Some(75.0));
                assert_eq!(devices[0].temperature_celsius, Some(62));
                assert_eq!(devices[0].fan_speed_percent, None);
            }
            other => panic!("expected Available, got {other:?}"),
        }
    }

    #[test]
    fn sentinel_and_failure_text_are_distinct() {
        assert_eq!(
            parse_gpu_output("===TORII_NO_GPU===\n", ""),
            GpuStatus::Unavailable
        );
        match parse_gpu_output("", "nvidia-smi: driver/library mismatch\n") {
            GpuStatus::Error { message } => {
                assert!(message.contains("driver/library mismatch"));
            }
            other => panic!("expected Error, got {other:?}"),
        }
        assert!(matches!(
            parse_gpu_output("garbage line\n", ""),
            GpuStatus::Error { .. }
        ));
    }
}
