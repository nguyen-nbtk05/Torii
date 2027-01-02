//! Agentless server monitor domain models shared by probes, sampler, and desktop UI.

use serde::{Deserialize, Serialize};

/// Operating system family detected on the remote host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteOsKind {
    Linux,
    Darwin,
    Windows,
    #[default]
    Unknown,
}

/// Lifecycle phase of a monitor pane for one pooled SSH connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MonitorPhase {
    Connecting,
    Connected,
    Checking { since_ms: i64 },
    Unavailable { reason: String },
    Failed { message: String },
    Paused,
    Closed,
}

/// Static and slowly-changing system identity plus load averages.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystemSummary {
    pub hostname: String,
    pub os_release: String,
    pub kernel_name: String,
    pub uptime_secs: u64,
    pub load_one_min: f32,
    pub load_five_min: f32,
    pub load_fifteen_min: f32,
    pub running_procs: u32,
    pub total_procs: u32,
}

/// Per-core CPU utilization percentages clamped to `0.0..=100.0`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreUsage {
    pub core_index: usize,
    pub total_percent: f32,
    pub user_percent: f32,
    pub system_percent: f32,
    pub iowait_percent: f32,
    pub nice_percent: f32,
}

/// Aggregate CPU utilization computed from counter deltas between rounds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CpuUsage {
    pub total_percent: f32,
    pub user_percent: f32,
    pub system_percent: f32,
    pub iowait_percent: f32,
    pub nice_percent: f32,
    pub per_core: Vec<CoreUsage>,
}

/// Memory and swap totals in kibibytes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryUsage {
    pub total_kib: u64,
    pub used_kib: u64,
    pub available_kib: u64,
    pub cached_kib: u64,
    pub buffers_kib: u64,
    pub swap_total_kib: u64,
    pub swap_used_kib: u64,
}

/// One mounted filesystem row from `df -kP` after pseudo-filesystem filtering.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiskMount {
    pub filesystem: String,
    pub mount_point: String,
    pub total_kib: u64,
    pub used_kib: u64,
    pub available_kib: u64,
    pub used_percent: f32,
}

/// Network throughput rate for one interface, excluding loopback from totals.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkInterfaceRate {
    pub interface: String,
    pub rx_bytes_per_sec: f64,
    pub tx_bytes_per_sec: f64,
}

/// One top-process row; absent platform columns stay `None`, never fabricated zeroes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopProcess {
    pub pid: u32,
    pub user: String,
    pub command: String,
    pub cpu_percent: Option<f32>,
    pub memory_percent: Option<f32>,
    pub resident_kib: Option<u64>,
}

/// Top processes sorted independently by CPU and by resident memory.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopProcesses {
    pub by_cpu: Vec<TopProcess>,
    pub by_memory: Vec<TopProcess>,
}

/// One NVIDIA GPU device row from `nvidia-smi` CSV output.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuMetric {
    pub uuid: String,
    pub name: String,
    pub memory_total_mib: Option<u64>,
    pub memory_used_mib: Option<u64>,
    pub gpu_utilization_percent: Option<f32>,
    pub memory_utilization_percent: Option<f32>,
    pub temperature_celsius: Option<u32>,
    pub fan_speed_percent: Option<u32>,
}

/// GPU probe outcome; absence is explicit rather than misleading zeroes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GpuStatus {
    Probing,
    Available {
        driver_version: String,
        devices: Vec<GpuMetric>,
    },
    #[default]
    Unavailable,
    Error {
        message: String,
    },
}

/// Reported charging state for a host battery supply.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryState {
    Charging,
    Discharging,
    Full,
    NotCharging,
    #[default]
    Unknown,
}

/// Telemetry snapshot for one host system battery supply (Linux `power_supply` or macOS `pmset`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatteryMetric {
    pub name: String,
    pub percent: f32,
    pub state: BatteryState,
    #[serde(default)]
    pub power_watts: Option<f32>,
    #[serde(default)]
    pub health_percent: Option<f32>,
    #[serde(default)]
    pub cycle_count: Option<u32>,
    #[serde(default)]
    pub time_remaining_mins: Option<u32>,
}

/// One valid sampling round published by the monitor sampler.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorSample {
    pub sampled_at_ms: i64,
    pub os_kind: RemoteOsKind,
    pub system: SystemSummary,
    pub cpu: CpuUsage,
    pub memory: MemoryUsage,
    pub disks: Vec<DiskMount>,
    pub network: Vec<NetworkInterfaceRate>,
    pub processes: TopProcesses,
    #[serde(default)]
    pub batteries: Vec<BatteryMetric>,
    pub gpu: GpuStatus,
}

/// One retained history point for chart rendering; only valid rounds are recorded.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorHistoryPoint {
    pub sampled_at_ms: i64,
    pub cpu_percent: f32,
    pub memory_percent: f32,
    pub network_rx_bytes_per_sec: f64,
    pub network_tx_bytes_per_sec: f64,
    pub gpu_utilization_percents: Vec<Option<f32>>,
}
