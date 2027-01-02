//! Stateless parsers for Linux /proc, BusyBox, macOS (Darwin), and nvidia-smi output.

pub mod darwin;
pub mod linux;
pub mod nvidia;
pub mod sections;

use domain::model::{BatteryMetric, DiskMount, MemoryUsage, RemoteOsKind, TopProcesses};

/// Aggregate and per-core CPU jiffy counters parsed from `/proc/stat`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuCounters {
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
}

impl CpuCounters {
    /// Total jiffies across all fields.
    pub fn total(&self) -> u64 {
        self.user
            .saturating_add(self.nice)
            .saturating_add(self.system)
            .saturating_add(self.idle)
            .saturating_add(self.iowait)
            .saturating_add(self.irq)
            .saturating_add(self.softirq)
            .saturating_add(self.steal)
    }
}

/// Direct CPU percentages (macOS `top`), used instead of counter deltas.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DirectCpu {
    pub total_percent: f32,
    pub user_percent: f32,
    pub system_percent: f32,
}

/// Raw CPU payload before counter-delta conversion by the sampler.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CpuRaw {
    pub aggregate_present: bool,
    pub aggregate: CpuCounters,
    pub per_core: Vec<(usize, CpuCounters)>,
    pub direct: Option<DirectCpu>,
}

impl CpuRaw {
    /// Return whether a valid CPU measurement was parsed from the probe.
    pub fn is_present(&self) -> bool {
        self.aggregate_present || self.direct.is_some()
    }
}

/// One raw network counter pair before rate conversion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetRaw {
    pub interface: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

/// Platform-independent raw core sample produced by a stateless parser.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawCoreSample {
    pub os_kind: RemoteOsKind,
    pub hostname: Option<String>,
    pub os_release: Option<String>,
    pub uptime_secs: Option<f64>,
    pub load_one_min: f32,
    pub load_five_min: f32,
    pub load_fifteen_min: f32,
    pub running_procs: u32,
    pub total_procs: u32,
    pub cpu: CpuRaw,
    pub memory: MemoryUsage,
    pub disks: Vec<DiskMount>,
    pub net: Vec<NetRaw>,
    pub processes: TopProcesses,
    pub batteries: Vec<BatteryMetric>,
}

/// Parse a helper float token without panicking on malformed input.
pub(crate) fn parse_f32_token(token: &str) -> Option<f32> {
    token.parse::<f32>().ok().filter(|value| value.is_finite())
}

/// Parse a helper unsigned token without panicking on malformed input.
pub(crate) fn parse_u64_token(token: &str) -> Option<u64> {
    token.parse::<u64>().ok()
}

/// Parse a helper signed token without panicking on malformed input.
pub(crate) fn parse_i64_token(token: &str) -> Option<i64> {
    token.parse::<i64>().ok()
}
