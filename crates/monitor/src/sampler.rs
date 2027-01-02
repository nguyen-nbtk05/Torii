//! Counter-delta CPU and network rate calculation, history ring buffer, and monitor controller loop.

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use domain::model::{
    CpuUsage, GpuStatus, MemoryUsage, MonitorHistoryPoint, MonitorPhase, MonitorSample,
    MonitorSettings, NetworkInterfaceRate, RemoteOsKind, SystemSummary,
};
use domain::traits::{BoxFuture, CancellationSignal, CommandRunner};
use domain::{DomainError, DomainResult};
use tokio::sync::{Notify, mpsc};

use crate::parsers::sections::split_sections;
use crate::parsers::{CpuCounters, RawCoreSample};
use crate::probes::{core_probe_script, gpu_probe_script};

/// Maximum combined stdout+stderr bytes captured per probe channel (1 MiB).
pub const MAX_PROBE_OUTPUT_BYTES: usize = 1_048_576;

/// Default number of retained history samples (about four minutes at 2s).
pub const DEFAULT_HISTORY_CAPACITY: usize = 120;

fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Probe timeout rule: `max(10s, interval * 2)`.
pub fn probe_timeout_for_interval(interval_secs: u16) -> Duration {
    Duration::from_secs(u64::from(interval_secs))
        .saturating_mul(2)
        .max(Duration::from_secs(10))
}

/// Cloneable cancellation handle implementing domain [`CancellationSignal`]
/// without depending on `tokio-util` in this crate.
#[derive(Clone)]
pub struct CancellationHandle {
    state: Arc<CancellationState>,
}

impl Default for CancellationHandle {
    fn default() -> Self {
        Self {
            state: Arc::new(CancellationState {
                cancelled: AtomicBool::new(false),
                notify: Notify::new(),
                parent: None,
            }),
        }
    }
}

struct CancellationState {
    cancelled: AtomicBool,
    notify: Notify,
    parent: Option<CancellationHandle>,
}

impl CancellationHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.state.cancelled.store(true, Ordering::Release);
        self.state.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        if self.state.cancelled.load(Ordering::Acquire) {
            return true;
        }
        self.state
            .parent
            .as_ref()
            .is_some_and(CancellationHandle::is_cancelled)
    }

    /// Create a child handle cancelled whenever this handle is cancelled.
    pub fn child(&self) -> Self {
        Self {
            state: Arc::new(CancellationState {
                cancelled: AtomicBool::new(false),
                notify: Notify::new(),
                parent: Some(self.clone()),
            }),
        }
    }
}

impl CancellationSignal for CancellationHandle {
    fn is_cancelled(&self) -> bool {
        CancellationHandle::is_cancelled(self)
    }

    fn cancelled(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            loop {
                let notified = self.state.notify.notified();
                tokio::pin!(notified);
                if notified.as_mut().enable() || self.is_cancelled() {
                    return;
                }
                if let Some(parent) = &self.state.parent {
                    tokio::select! {
                        _ = &mut notified => {}
                        _ = parent.cancelled() => {}
                    }
                } else {
                    notified.await;
                }
                if self.is_cancelled() {
                    return;
                }
            }
        })
    }
}

/// Result of one sampler round.
#[derive(Debug, Clone, PartialEq)]
pub enum SamplerRound {
    /// First valid round: counter baselines recorded, no synthetic rates emitted.
    Baseline,
    /// Subsequent round with delta-computed CPU and network rates.
    Status(Box<MonitorSample>),
    /// Host cannot run the POSIX probe (for example Windows OpenSSH); stop retrying.
    Unavailable(String),
}

struct PreviousCounters {
    cpu: CpuCounters,
    per_core: BTreeMap<usize, CpuCounters>,
    net: BTreeMap<String, (u64, u64)>,
    uptime_secs: Option<f64>,
    sampled_at: Instant,
}

/// Stateful sampler driving core and GPU probes through a [`CommandRunner`].
pub struct MonitorSampler {
    runner: Arc<dyn CommandRunner>,
    probe_timeout: Duration,
    previous: Option<PreviousCounters>,
    hostname: String,
    os_release: String,
    known_os_kind: Option<RemoteOsKind>,
    gpu_probes_enabled: bool,
    latest_gpu: GpuStatus,
    gpu_receiver: Option<mpsc::Receiver<GpuStatus>>,
    gpu_cancel: CancellationHandle,
}

impl Drop for MonitorSampler {
    fn drop(&mut self) {
        self.gpu_cancel.cancel();
    }
}

impl MonitorSampler {
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            runner,
            probe_timeout: Duration::from_secs(10),
            previous: None,
            hostname: String::new(),
            os_release: String::new(),
            known_os_kind: None,
            gpu_probes_enabled: true,
            latest_gpu: GpuStatus::Probing,
            gpu_receiver: None,
            gpu_cancel: CancellationHandle::new(),
        }
    }

    /// Update the per-channel probe timeout (callers use `max(10s, interval * 2)`).
    pub fn set_probe_timeout(&mut self, timeout: Duration) {
        self.probe_timeout = timeout;
    }

    pub fn gpu_probes_enabled(&self) -> bool {
        self.gpu_probes_enabled
    }

    pub fn latest_gpu(&self) -> &GpuStatus {
        &self.latest_gpu
    }

    /// Clear cached static metadata and counter baselines and re-enable GPU probes.
    ///
    /// Call after an SSH reconnect so a fresh connection re-detects the host.
    pub fn reset_connection(&mut self) {
        self.previous = None;
        self.hostname.clear();
        self.os_release.clear();
        self.known_os_kind = None;
        self.gpu_cancel.cancel();
        self.gpu_probes_enabled = true;
        self.latest_gpu = GpuStatus::Probing;
        self.gpu_receiver = None;
        self.gpu_cancel = CancellationHandle::new();
    }

    fn disable_gpu_probes(&mut self) {
        self.gpu_probes_enabled = false;
        self.gpu_cancel.cancel();
        self.gpu_receiver = None;
        self.latest_gpu = GpuStatus::Unavailable;
    }

    fn poll_gpu(&mut self) {
        let Some(receiver) = self.gpu_receiver.as_mut() else {
            return;
        };
        match receiver.try_recv() {
            Ok(status) => {
                if matches!(status, GpuStatus::Unavailable) {
                    self.gpu_probes_enabled = false;
                }
                self.latest_gpu = status;
                self.gpu_receiver = None;
            }
            Err(mpsc::error::TryRecvError::Empty) => {}
            Err(mpsc::error::TryRecvError::Disconnected) => {
                self.gpu_receiver = None;
                if matches!(self.latest_gpu, GpuStatus::Probing) {
                    self.latest_gpu = GpuStatus::Error {
                        message: "GPU probe task ended without a result".into(),
                    };
                }
            }
        }
    }

    fn maybe_spawn_gpu_probe(&mut self) {
        if !self.gpu_probes_enabled || self.gpu_receiver.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel(1);
        self.gpu_receiver = Some(rx);
        let runner = self.runner.clone();
        let cancel = self.gpu_cancel.child();
        let timeout = self.probe_timeout;
        tokio::spawn(async move {
            let status = match runner
                .run_command(
                    &gpu_probe_script(),
                    timeout,
                    MAX_PROBE_OUTPUT_BYTES,
                    &cancel,
                )
                .await
            {
                Ok(output) if output.truncated => GpuStatus::Error {
                    message: "GPU probe output exceeded 1 MiB limit".into(),
                },
                Ok(output) => crate::parsers::nvidia::parse_gpu_output(
                    &String::from_utf8_lossy(&output.stdout),
                    &String::from_utf8_lossy(&output.stderr),
                ),
                Err(error) => GpuStatus::Error {
                    message: error.to_string(),
                },
            };
            drop(tx.send(status).await);
        });
    }

    /// Run one sampling round. Never waits for the GPU probe to finish.
    pub async fn sample_once(
        &mut self,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<SamplerRound> {
        cancel.check()?;
        self.poll_gpu();
        if self.known_os_kind == Some(RemoteOsKind::Linux) {
            self.maybe_spawn_gpu_probe();
        }

        let include_static = self.hostname.is_empty() || self.os_release.is_empty();
        let output = self
            .runner
            .run_command(
                &core_probe_script(include_static),
                self.probe_timeout,
                MAX_PROBE_OUTPUT_BYTES,
                cancel,
            )
            .await?;
        if output.truncated {
            return Err(DomainError::MonitorUnavailable(
                "core monitor probe output exceeded 1 MiB limit".into(),
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let sections = split_sections(&text);
        let platform = sections
            .get("platform")
            .map(|value| value.trim().to_string())
            .unwrap_or_default();
        let os_kind = match platform.as_str() {
            "Linux" => RemoteOsKind::Linux,
            "Darwin" => RemoteOsKind::Darwin,
            _ => {
                if self.runner.is_alive() {
                    self.disable_gpu_probes();
                    let reason = if platform.is_empty() {
                        "remote host returned no POSIX probe output"
                    } else {
                        "remote host platform is not supported by the POSIX probe"
                    };
                    return Ok(SamplerRound::Unavailable(reason.into()));
                }
                return Err(DomainError::Transport(
                    "SSH session disconnected during monitor probe".into(),
                ));
            }
        };

        let raw = match os_kind {
            RemoteOsKind::Linux => crate::parsers::linux::parse_core_sections(&sections),
            RemoteOsKind::Darwin => crate::parsers::darwin::parse_core_sections(&sections),
            _ => RawCoreSample::default(),
        };
        if !raw.cpu.is_present() || raw.memory.total_kib == 0 {
            return Err(DomainError::MonitorUnavailable(
                "missing required CPU or memory readings in core probe output".into(),
            ));
        }
        self.known_os_kind = Some(os_kind);
        if let Some(hostname) = &raw.hostname {
            self.hostname = hostname.clone();
        }
        if let Some(os_release) = &raw.os_release {
            self.os_release = os_release.clone();
        }
        if os_kind == RemoteOsKind::Darwin {
            self.disable_gpu_probes();
        } else {
            self.maybe_spawn_gpu_probe();
        }
        self.poll_gpu();

        let current = PreviousCounters {
            cpu: raw.cpu.aggregate.clone(),
            per_core: raw.cpu.per_core.iter().cloned().collect(),
            net: raw
                .net
                .iter()
                .map(|entry| (entry.interface.clone(), (entry.rx_bytes, entry.tx_bytes)))
                .collect(),
            uptime_secs: raw.uptime_secs,
            sampled_at: Instant::now(),
        };

        let Some(previous) = self.previous.take() else {
            self.previous = Some(current);
            return Ok(SamplerRound::Baseline);
        };

        let elapsed_secs = match (os_kind, previous.uptime_secs, current.uptime_secs) {
            (RemoteOsKind::Linux, Some(prev_uptime), Some(cur_uptime))
                if cur_uptime > prev_uptime =>
            {
                cur_uptime - prev_uptime
            }
            _ => previous.sampled_at.elapsed().as_secs_f64(),
        };

        let cpu = compute_cpu_usage(&previous, &current, raw.cpu_direct());
        let network = compute_network_rates(&previous, &current, elapsed_secs);
        self.previous = Some(current);

        Ok(SamplerRound::Status(Box::new(MonitorSample {
            sampled_at_ms: current_epoch_ms(),
            os_kind,
            system: SystemSummary {
                hostname: self.hostname.clone(),
                os_release: self.os_release.clone(),
                kernel_name: platform,
                uptime_secs: raw.uptime_secs.map(|value| value as u64).unwrap_or(0),
                load_one_min: raw.load_one_min,
                load_five_min: raw.load_five_min,
                load_fifteen_min: raw.load_fifteen_min,
                running_procs: raw.running_procs,
                total_procs: raw.total_procs,
            },
            cpu,
            memory: raw.memory,
            disks: raw.disks,
            network,
            processes: raw.processes,
            batteries: raw.batteries,
            gpu: self.latest_gpu.clone(),
        })))
    }
}

impl RawCoreSample {
    fn cpu_direct(&self) -> Option<crate::parsers::DirectCpu> {
        self.cpu.direct
    }
}

fn percent_of_delta(component_delta: u64, total_delta: u64) -> f32 {
    if total_delta == 0 {
        0.0
    } else {
        ((component_delta as f64 * 100.0) / total_delta as f64).clamp(0.0, 100.0) as f32
    }
}

fn delta_counters(previous: &CpuCounters, current: &CpuCounters) -> CpuUsage {
    let user_delta = current.user.saturating_sub(previous.user);
    let nice_delta = current.nice.saturating_sub(previous.nice);
    let system_delta = current.system.saturating_sub(previous.system);
    let idle_delta = current.idle.saturating_sub(previous.idle);
    let iowait_delta = current.iowait.saturating_sub(previous.iowait);
    let irq_delta = current.irq.saturating_sub(previous.irq);
    let softirq_delta = current.softirq.saturating_sub(previous.softirq);
    let steal_delta = current.steal.saturating_sub(previous.steal);
    let total_delta = user_delta
        .saturating_add(nice_delta)
        .saturating_add(system_delta)
        .saturating_add(idle_delta)
        .saturating_add(iowait_delta)
        .saturating_add(irq_delta)
        .saturating_add(softirq_delta)
        .saturating_add(steal_delta);
    let idle_and_iowait = idle_delta.saturating_add(iowait_delta);
    let busy_delta = total_delta.saturating_sub(idle_and_iowait);
    CpuUsage {
        total_percent: percent_of_delta(busy_delta, total_delta),
        user_percent: percent_of_delta(user_delta, total_delta),
        system_percent: percent_of_delta(system_delta, total_delta),
        iowait_percent: percent_of_delta(iowait_delta, total_delta),
        nice_percent: percent_of_delta(nice_delta, total_delta),
        per_core: Vec::new(),
    }
}

fn compute_cpu_usage(
    previous: &PreviousCounters,
    current: &PreviousCounters,
    direct: Option<crate::parsers::DirectCpu>,
) -> CpuUsage {
    if let Some(direct) = direct {
        return CpuUsage {
            total_percent: direct.total_percent,
            user_percent: direct.user_percent,
            system_percent: direct.system_percent,
            iowait_percent: 0.0,
            nice_percent: 0.0,
            per_core: Vec::new(),
        };
    }
    let mut usage = delta_counters(&previous.cpu, &current.cpu);
    usage.per_core = current
        .per_core
        .iter()
        .filter_map(|(&index, cur)| {
            previous.per_core.get(&index).map(|prev| {
                let core = delta_counters(prev, cur);
                domain::model::CoreUsage {
                    core_index: index,
                    total_percent: core.total_percent,
                    user_percent: core.user_percent,
                    system_percent: core.system_percent,
                    iowait_percent: core.iowait_percent,
                    nice_percent: core.nice_percent,
                }
            })
        })
        .collect();
    usage
}

fn compute_network_rates(
    previous: &PreviousCounters,
    current: &PreviousCounters,
    elapsed_secs: f64,
) -> Vec<NetworkInterfaceRate> {
    let mut rates = Vec::new();
    for (interface, (rx, tx)) in &current.net {
        if matches!(interface.as_str(), "lo" | "lo0") {
            continue;
        }
        let (prev_rx, prev_tx) = previous.net.get(interface).copied().unwrap_or((*rx, *tx));
        let rate = |now: u64, before: u64| -> f64 {
            if elapsed_secs > 0.0 {
                now.saturating_sub(before) as f64 / elapsed_secs
            } else {
                0.0
            }
        };
        rates.push(NetworkInterfaceRate {
            interface: interface.clone(),
            rx_bytes_per_sec: rate(*rx, prev_rx),
            tx_bytes_per_sec: rate(*tx, prev_tx),
        });
    }
    rates
}

/// Bounded retained history of valid samples; failures never append zeroes.
#[derive(Debug, Clone)]
pub struct MonitorRingBuffer {
    capacity: usize,
    points: VecDeque<MonitorHistoryPoint>,
}

impl MonitorRingBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.clamp(10, 600),
            points: VecDeque::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub fn clear(&mut self) {
        self.points.clear();
    }

    /// Append one valid sample, evicting the oldest point beyond capacity.
    pub fn push(&mut self, sample: &MonitorSample) {
        let memory_percent = memory_percent(&sample.memory);
        let gpu_utilization_percents = match &sample.gpu {
            GpuStatus::Available { devices, .. } => devices
                .iter()
                .map(|device| device.gpu_utilization_percent)
                .collect(),
            _ => Vec::new(),
        };
        self.points.push_back(MonitorHistoryPoint {
            sampled_at_ms: sample.sampled_at_ms,
            cpu_percent: sample.cpu.total_percent.clamp(0.0, 100.0),
            memory_percent,
            network_rx_bytes_per_sec: sample
                .network
                .iter()
                .map(|entry| entry.rx_bytes_per_sec)
                .sum(),
            network_tx_bytes_per_sec: sample
                .network
                .iter()
                .map(|entry| entry.tx_bytes_per_sec)
                .sum(),
            gpu_utilization_percents,
        });
        while self.points.len() > self.capacity {
            self.points.pop_front();
        }
    }

    pub fn points(&self) -> Vec<MonitorHistoryPoint> {
        self.points.iter().cloned().collect()
    }
}

impl Default for MonitorRingBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_HISTORY_CAPACITY)
    }
}

fn memory_percent(memory: &MemoryUsage) -> f32 {
    if memory.total_kib == 0 {
        0.0
    } else {
        ((memory.used_kib as f64 * 100.0) / memory.total_kib as f64).clamp(0.0, 100.0) as f32
    }
}

/// Commands accepted by a running [`MonitorController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorCommand {
    Pause,
    Resume,
    Retry,
    SetInterval(u16),
    ResetConnection,
}

/// One event published by a running [`MonitorController`].
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorEvent {
    pub phase: MonitorPhase,
    pub sample: Option<MonitorSample>,
    pub history: Vec<MonitorHistoryPoint>,
}

/// Control handle for a running monitor controller loop.
#[derive(Clone)]
pub struct MonitorControllerHandle {
    commands: mpsc::UnboundedSender<MonitorCommand>,
    cancel: CancellationHandle,
    runner: Arc<dyn CommandRunner>,
}

impl MonitorControllerHandle {
    pub fn pause(&self) {
        self.send(MonitorCommand::Pause);
    }

    pub fn resume(&self) {
        self.send(MonitorCommand::Resume);
    }

    pub fn retry(&self) {
        self.send(MonitorCommand::Retry);
    }

    pub fn set_interval(&self, interval_secs: u16) {
        self.send(MonitorCommand::SetInterval(interval_secs.clamp(1, 60)));
    }

    pub fn reset_connection(&self) {
        self.send(MonitorCommand::ResetConnection);
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Return whether the controller loop and its underlying SSH transport are alive.
    pub fn is_alive(&self) -> bool {
        !self.commands.is_closed() && !self.cancel.is_cancelled() && self.runner.is_alive()
    }

    fn send(&self, command: MonitorCommand) {
        let _send_result = self.commands.send(command);
    }
}

/// Sampling loop publisher: interval, pause/resume, retry, timeout phases,
/// and linear backoff on repeated transient errors.
pub struct MonitorController {
    sampler: MonitorSampler,
    runner: Arc<dyn CommandRunner>,
    ring: MonitorRingBuffer,
    interval_secs: u16,
    paused: bool,
    command_rx: mpsc::UnboundedReceiver<MonitorCommand>,
    cancel: CancellationHandle,
}

impl MonitorController {
    /// Create a controller plus its control handle.
    pub fn new(
        runner: Arc<dyn CommandRunner>,
        settings: &MonitorSettings,
    ) -> (Self, MonitorControllerHandle) {
        let (commands_tx, command_rx) = mpsc::unbounded_channel();
        let cancel = CancellationHandle::new();
        let handle = MonitorControllerHandle {
            commands: commands_tx,
            cancel: cancel.clone(),
            runner: runner.clone(),
        };
        let interval_secs = settings.interval_secs.clamp(1, 60);
        let mut sampler = MonitorSampler::new(runner.clone());
        sampler.set_probe_timeout(probe_timeout_for_interval(interval_secs));
        (
            Self {
                sampler,
                runner,
                ring: MonitorRingBuffer::new(settings.history_capacity),
                interval_secs,
                paused: false,
                command_rx,
                cancel,
            },
            handle,
        )
    }

    /// Return the cancellation handle owned by this controller.
    pub fn cancellation_handle(&self) -> CancellationHandle {
        self.cancel.clone()
    }

    fn handle_command(
        &mut self,
        command: MonitorCommand,
        failures: &mut u32,
        unavailable_reason: &mut Option<String>,
        delay: &mut Duration,
    ) -> bool {
        match command {
            MonitorCommand::Pause => {
                self.paused = true;
                true
            }
            MonitorCommand::Resume => {
                self.paused = false;
                *delay = Duration::ZERO;
                true
            }
            MonitorCommand::Retry => {
                self.paused = false;
                *failures = 0;
                *unavailable_reason = None;
                *delay = Duration::ZERO;
                self.sampler.reset_connection();
                true
            }
            MonitorCommand::SetInterval(interval_secs) => {
                self.interval_secs = interval_secs.clamp(1, 60);
                self.sampler
                    .set_probe_timeout(probe_timeout_for_interval(self.interval_secs));
                *delay = (*delay).min(Duration::from_secs(u64::from(self.interval_secs)));
                false
            }
            MonitorCommand::ResetConnection => {
                *failures = 0;
                *unavailable_reason = None;
                *delay = Duration::ZERO;
                self.sampler.reset_connection();
                true
            }
        }
    }

    async fn emit(
        &self,
        events: &mpsc::UnboundedSender<MonitorEvent>,
        phase: MonitorPhase,
        sample: Option<MonitorSample>,
    ) -> bool {
        events
            .send(MonitorEvent {
                phase,
                sample,
                history: self.ring.points(),
            })
            .is_ok()
    }

    /// Wait `delay`, processing commands and cancellation promptly.
    /// Returns `true` when the loop should continue, `false` to exit.
    async fn wait_delay(
        &mut self,
        delay: &mut Duration,
        failures: &mut u32,
        unavailable_reason: &mut Option<String>,
    ) -> bool {
        let started_at = tokio::time::Instant::now();
        let mut deadline = started_at + *delay;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return true;
            }
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return false,
                command = self.command_rx.recv() => match command {
                    Some(MonitorCommand::SetInterval(interval_secs)) => {
                        self.handle_command(
                            MonitorCommand::SetInterval(interval_secs),
                            failures,
                            unavailable_reason,
                            delay,
                        );
                        deadline = deadline.min(started_at + Duration::from_secs(u64::from(self.interval_secs)));
                    }
                    Some(command) => {
                        if self.handle_command(command, failures, unavailable_reason, delay) {
                            return true;
                        }
                    }
                    None => return false,
                },
                _ = tokio::time::sleep_until(deadline) => return true,
            }
        }
    }

    /// Run the sampling loop until cancelled or the event consumer closes.
    pub async fn run(mut self, events: mpsc::UnboundedSender<MonitorEvent>) {
        if !self.emit(&events, MonitorPhase::Connecting, None).await {
            return;
        }
        let mut failures: u32 = 0;
        let mut has_last_sample = false;
        let mut delay = Duration::ZERO;
        let mut unavailable_reason: Option<String> = None;

        while !self.cancel.is_cancelled() {
            if self.paused {
                if !self.emit(&events, MonitorPhase::Paused, None).await {
                    return;
                }
                let resumed = loop {
                    tokio::select! {
                        biased;
                        _ = self.cancel.cancelled() => break false,
                        _ = events.closed() => break false,
                        command = self.command_rx.recv() => match command {
                            Some(command) => {
                                self.handle_command(
                                    command,
                                    &mut failures,
                                    &mut unavailable_reason,
                                    &mut delay,
                                );
                                if !self.paused {
                                    break true;
                                }
                            }
                            None => break false,
                        },
                    }
                };
                if !resumed {
                    break;
                }
                let resume_phase = if has_last_sample {
                    MonitorPhase::Connected
                } else {
                    MonitorPhase::Connecting
                };
                if !self.emit(&events, resume_phase, None).await {
                    return;
                }
                continue;
            }

            if let Some(reason) = &unavailable_reason {
                if !self
                    .emit(
                        &events,
                        MonitorPhase::Unavailable {
                            reason: reason.clone(),
                        },
                        None,
                    )
                    .await
                {
                    return;
                }
                let retrying = loop {
                    tokio::select! {
                        biased;
                        _ = self.cancel.cancelled() => break false,
                        _ = events.closed() => break false,
                        command = self.command_rx.recv() => match command {
                            Some(command) => {
                                self.handle_command(
                                    command,
                                    &mut failures,
                                    &mut unavailable_reason,
                                    &mut delay,
                                );
                                if unavailable_reason.is_none() || self.paused {
                                    break true;
                                }
                            }
                            None => break false,
                        },
                    }
                };
                if !retrying {
                    break;
                }
                if !self.paused {
                    let retry_phase = if has_last_sample {
                        MonitorPhase::Connected
                    } else {
                        MonitorPhase::Connecting
                    };
                    if !self.emit(&events, retry_phase, None).await {
                        return;
                    }
                }
                continue;
            }

            if !delay.is_zero() {
                if !self
                    .wait_delay(&mut delay, &mut failures, &mut unavailable_reason)
                    .await
                {
                    break;
                }
                if self.paused || unavailable_reason.is_some() {
                    continue;
                }
            }
            if self.cancel.is_cancelled() || events.is_closed() {
                break;
            }

            let probe_cancel = self.cancel.child();
            let mut deferred_commands: Vec<MonitorCommand> = Vec::new();
            let mut aborted_by_command = false;
            let round_result = {
                let sample_fut = self.sampler.sample_once(&probe_cancel);
                tokio::pin!(sample_fut);
                loop {
                    tokio::select! {
                        biased;
                        _ = self.cancel.cancelled() => {
                            probe_cancel.cancel();
                            let _cancelled = sample_fut.await;
                            break Err(DomainError::Cancelled);
                        }
                        _ = events.closed() => {
                            probe_cancel.cancel();
                            let _closed = sample_fut.await;
                            return;
                        }
                        command = self.command_rx.recv() => match command {
                            Some(command) => {
                                deferred_commands.push(command);
                                if matches!(
                                    command,
                                    MonitorCommand::Pause
                                        | MonitorCommand::Retry
                                        | MonitorCommand::ResetConnection
                                ) {
                                    aborted_by_command = true;
                                    probe_cancel.cancel();
                                }
                            }
                            None => {
                                probe_cancel.cancel();
                                let _closed = sample_fut.await;
                                return;
                            }
                        },
                        result = &mut sample_fut => break result,
                    }
                }
            };
            for command in deferred_commands {
                self.handle_command(command, &mut failures, &mut unavailable_reason, &mut delay);
            }
            if self.cancel.is_cancelled() {
                break;
            }
            if events.is_closed() {
                return;
            }
            if aborted_by_command || self.paused || unavailable_reason.is_some() {
                continue;
            }
            if matches!(round_result, Err(DomainError::Cancelled)) {
                break;
            }
            match round_result {
                Ok(SamplerRound::Baseline) => {
                    failures = 0;
                    if !self.emit(&events, MonitorPhase::Connected, None).await {
                        return;
                    }
                    delay = Duration::from_secs(1);
                }
                Ok(SamplerRound::Status(sample)) => {
                    failures = 0;
                    has_last_sample = true;
                    self.ring.push(&sample);
                    if !self
                        .emit(&events, MonitorPhase::Connected, Some(*sample))
                        .await
                    {
                        return;
                    }
                    delay = Duration::from_secs(u64::from(self.interval_secs));
                }
                Ok(SamplerRound::Unavailable(reason)) => {
                    unavailable_reason = Some(reason);
                    delay = Duration::ZERO;
                }
                Err(error) => {
                    failures = failures.saturating_add(1);
                    let alive = self.runner.is_alive();
                    if failures == 1
                        && alive
                        && has_last_sample
                        && matches!(error, DomainError::Timeout(_))
                    {
                        if !self
                            .emit(
                                &events,
                                MonitorPhase::Checking {
                                    since_ms: current_epoch_ms(),
                                },
                                None,
                            )
                            .await
                        {
                            return;
                        }
                        delay = Duration::from_secs(u64::from(self.interval_secs));
                    } else if failures == 1 && alive && !has_last_sample {
                        if !self
                            .emit(
                                &events,
                                MonitorPhase::Failed {
                                    message: error.to_string(),
                                },
                                None,
                            )
                            .await
                        {
                            return;
                        }
                        delay = Duration::from_secs(5);
                    } else {
                        if !self
                            .emit(
                                &events,
                                MonitorPhase::Failed {
                                    message: error.to_string(),
                                },
                                None,
                            )
                            .await
                        {
                            return;
                        }
                        let backoff_secs = (5u64).saturating_mul(u64::from(failures)).min(30);
                        delay = Duration::from_secs(backoff_secs);
                    }
                }
            }
        }

        let _closed_emitted = self.emit(&events, MonitorPhase::Closed, None).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use domain::traits::CommandOutput;

    use super::*;

    #[derive(Default)]
    struct FakeRunner {
        alive: AtomicBool,
        core_responses: tokio::sync::Mutex<VecDeque<DomainResult<CommandOutput>>>,
        core_delay: std::sync::Mutex<Duration>,
        gpu_output: tokio::sync::Mutex<CommandOutput>,
        gpu_delay: std::sync::Mutex<Duration>,
        gpu_calls: AtomicUsize,
        core_calls: AtomicUsize,
    }

    impl FakeRunner {
        fn new(responses: Vec<DomainResult<CommandOutput>>) -> Arc<Self> {
            Arc::new(Self {
                alive: AtomicBool::new(true),
                core_responses: tokio::sync::Mutex::new(responses.into()),
                core_delay: std::sync::Mutex::new(Duration::ZERO),
                gpu_output: tokio::sync::Mutex::new(CommandOutput {
                    stdout: b"===TORII_NO_GPU===\n".to_vec(),
                    stderr: Vec::new(),
                    exit_code: Some(0),
                    truncated: false,
                }),
                gpu_delay: std::sync::Mutex::new(Duration::ZERO),
                gpu_calls: AtomicUsize::new(0),
                core_calls: AtomicUsize::new(0),
            })
        }
    }

    impl CommandRunner for FakeRunner {
        fn run_command<'a>(
            &'a self,
            command: &'a str,
            _timeout: Duration,
            _max_output_bytes: usize,
            cancel: &'a dyn CancellationSignal,
        ) -> BoxFuture<'a, DomainResult<CommandOutput>> {
            Box::pin(async move {
                if command.contains("nvidia-smi") {
                    self.gpu_calls.fetch_add(1, Ordering::AcqRel);
                    let delay = *self.gpu_delay.lock().unwrap_or_else(|e| e.into_inner());
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    let output = self.gpu_output.lock().await.clone();
                    Ok(output)
                } else {
                    self.core_calls.fetch_add(1, Ordering::AcqRel);
                    let delay = *self.core_delay.lock().unwrap_or_else(|e| e.into_inner());
                    if !delay.is_zero() {
                        let deadline = tokio::time::Instant::now() + delay;
                        while tokio::time::Instant::now() < deadline {
                            if cancel.is_cancelled() {
                                return Err(DomainError::Cancelled);
                            }
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    }
                    self.core_responses
                        .lock()
                        .await
                        .pop_front()
                        .unwrap_or_else(|| Err(DomainError::Timeout("no scripted response".into())))
                }
            })
        }

        fn is_alive(&self) -> bool {
            self.alive.load(Ordering::Acquire)
        }
    }

    fn core_output_with_tx(cpu_line: &str, uptime: u64, eth_rx: u64, eth_tx: u64) -> CommandOutput {
        let text = format!(
            "===TORII_SECTION:platform===\nLinux\n===TORII_SECTION:hostname===\ntesthost\n===TORII_SECTION:os-release===\nPRETTY_NAME=\"Ubuntu 24.04\"\n===TORII_SECTION:uptime===\n{uptime} 100.0\n===TORII_SECTION:cpu===\n{cpu_line}\ncpu0 50 0 50 400 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0\n===TORII_SECTION:mem===\nMemTotal:       1000 kB\nMemAvailable:    400 kB\nMemFree:         100 kB\nBuffers:          50 kB\nCached:          150 kB\nSwapTotal:       200 kB\nSwapFree:         50 kB\n===TORII_SECTION:loadavg===\n0.10 0.20 0.30 2/123 999\n===TORII_SECTION:disks===\nFilesystem 1K-blocks Used Available Use% Mounted on\noverlay 1000000 500000 500000 50% /\n===TORII_SECTION:net===\n              lo: 1000 0 0 0 0 0 0 0 1000 0 0 0 0 0 0 0\n            uplink: {eth_rx} 0 0 0 0 0 0 0 {eth_tx} 0 0 0 0 0 0 0\n===TORII_SECTION:procs-cpu===\nPID USER %CPU %MEM RSS COMMAND\n1 root 1.0 0.5 2048 init\n===TORII_SECTION:procs-mem===\nPID USER %CPU %MEM RSS COMMAND\n1 root 1.0 0.5 2048 init\n"
        );
        CommandOutput {
            stdout: text.into_bytes(),
            stderr: Vec::new(),
            exit_code: Some(0),
            truncated: false,
        }
    }

    fn core_output(cpu_line: &str, uptime: u64, eth_rx: u64) -> CommandOutput {
        core_output_with_tx(cpu_line, uptime, eth_rx, 3000)
    }

    fn never_cancel() -> CancellationHandle {
        CancellationHandle::new()
    }

    #[tokio::test]
    async fn baseline_then_status_delta_math_and_counter_reset_clamp() {
        let runner = FakeRunner::new(vec![
            Ok(core_output_with_tx(
                "cpu 100 0 100 800 0 0 0 0",
                100,
                6_000,
                3_000,
            )),
            Ok(core_output_with_tx(
                "cpu 200 0 200 800 0 0 0 0",
                160,
                12_000,
                9_000,
            )),
            Ok(core_output_with_tx(
                "cpu 200 0 200 800 100 0 0 0",
                220,
                12_000,
                9_000,
            )),
            Ok(core_output_with_tx(
                "cpu 10 0 10 10 0 0 0 0",
                280,
                12_000,
                9_000,
            )),
        ]);
        let mut sampler = MonitorSampler::new(runner);
        let cancel = never_cancel();
        assert!(matches!(
            sampler.sample_once(&cancel).await.expect("baseline round"),
            SamplerRound::Baseline
        ));
        let status = sampler.sample_once(&cancel).await.expect("status round");
        let SamplerRound::Status(sample) = status else {
            panic!("expected Status");
        };
        assert_eq!(sample.system.hostname, "testhost");
        assert_eq!(sample.cpu.user_percent, 50.0);
        assert_eq!(sample.cpu.system_percent, 50.0);
        assert_eq!(sample.cpu.total_percent, 100.0);
        assert_eq!(sample.memory.used_kib, 600);
        let uplink = sample
            .network
            .iter()
            .find(|entry| entry.interface == "uplink")
            .expect("uplink rate");
        assert_eq!(uplink.rx_bytes_per_sec, 100.0);
        assert_eq!(uplink.tx_bytes_per_sec, 100.0);

        // Pure iowait delta increases iowait_percent without counting as busy CPU.
        let iowait_round = sampler.sample_once(&cancel).await.expect("iowait round");
        let SamplerRound::Status(iowait_sample) = iowait_round else {
            panic!("expected Status on iowait round");
        };
        assert_eq!(iowait_sample.cpu.iowait_percent, 100.0);
        assert_eq!(iowait_sample.cpu.total_percent, 0.0);

        let reset = sampler.sample_once(&cancel).await.expect("reset round");
        let SamplerRound::Status(sample) = reset else {
            panic!("expected Status after reset");
        };
        assert_eq!(sample.cpu.total_percent, 0.0);
        assert!((0.0..=100.0).contains(&sample.cpu.user_percent));
    }

    #[tokio::test]
    async fn darwin_disables_gpu_and_excludes_lo0_using_instant_elapsed() {
        let darwin_output = |rx: u64, tx: u64, now_epoch: u64| {
            CommandOutput {
            stdout: format!(
                "===TORII_SECTION:platform===\nDarwin\n===TORII_SECTION:hostname===\nmacmini\n\
                 ===TORII_SECTION:os-release===\nProductName: macOS\nProductVersion: 14.5\n\
                 ===TORII_SECTION:uptime===\n{{ sec = 1700000000, usec = 0 }}\n{now_epoch}\n\
                 ===TORII_SECTION:cpu===\nCPU usage: 10.0% user, 5.0% sys, 85.0% idle\n\
                 ===TORII_SECTION:mem===\nMach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free: 1000.\n17179869184\n\
                 ===TORII_SECTION:loadavg===\n{{ 1.00 1.00 1.00 }}\n===TORII_SECTION:disks===\nFilesystem 1K-blocks Used Available Use% Mounted on\n/dev/disk3s1 1000 500 500 50% /\n\
                 ===TORII_SECTION:net===\nName Mtu Network Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll\n\
                 lo0 16384 <Link#1> 10 0 {rx} 10 0 {tx} 0\n\
                 en0 1500 <Link#6> a8:20:66:01:02:03 10 0 {rx} 10 0 {tx} 0\n\
                 ===TORII_SECTION:procs-cpu===\nPID USER %CPU %MEM RSS COMMAND\n1 root 1.0 0.5 2048 launchd\n\
                 ===TORII_SECTION:procs-mem===\nPID USER %CPU %MEM RSS COMMAND\n1 root 1.0 0.5 2048 launchd\n"
            )
            .into_bytes(),
            stderr: Vec::new(),
            exit_code: Some(0),
            truncated: false,
        }
        };
        let runner = FakeRunner::new(vec![
            Ok(darwin_output(1_000, 2_000, 1_700_000_100)),
            // Same second epoch (now_epoch unchanged): Instant fallback must still compute non-zero rates.
            Ok(darwin_output(5_000, 8_000, 1_700_000_100)),
        ]);
        let calls = runner.clone();
        let mut sampler = MonitorSampler::new(runner);
        let cancel = never_cancel();
        assert!(matches!(
            sampler.sample_once(&cancel).await.expect("baseline"),
            SamplerRound::Baseline
        ));
        tokio::time::sleep(Duration::from_millis(20)).await;
        let SamplerRound::Status(sample) = sampler.sample_once(&cancel).await.expect("status")
        else {
            panic!("expected Status");
        };
        assert_eq!(calls.gpu_calls.load(Ordering::Acquire), 0);
        assert!(!sampler.gpu_probes_enabled());
        assert_eq!(sample.gpu, GpuStatus::Unavailable);
        assert!(sample.network.iter().all(|entry| entry.interface != "lo0"));
        let primary_iface = sample
            .network
            .iter()
            .find(|entry| entry.interface == "en0")
            .expect("en0 rate");
        assert!(primary_iface.rx_bytes_per_sec > 0.0);
        assert!(primary_iface.tx_bytes_per_sec > 0.0);
    }

    #[tokio::test]
    async fn gpu_disabled_after_sentinel_and_reenabled_on_reset() {
        let good = || Ok(core_output("cpu 100 0 100 800 0 0 0 0", 100, 6_000));
        let runner = FakeRunner::new(vec![good(), good(), good(), good(), good(), good()]);
        let calls = runner.clone();
        let mut sampler = MonitorSampler::new(runner);
        let cancel = never_cancel();
        for _ in 0..5 {
            let _ = sampler.sample_once(&cancel).await.expect("round");
            if matches!(sampler.latest_gpu(), GpuStatus::Unavailable) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(sampler.latest_gpu(), &GpuStatus::Unavailable);
        assert!(!sampler.gpu_probes_enabled());
        let settled_calls = calls.gpu_calls.load(Ordering::Acquire);
        let _ = sampler.sample_once(&cancel).await.expect("extra round");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(calls.gpu_calls.load(Ordering::Acquire), settled_calls);

        sampler.reset_connection();
        assert!(sampler.gpu_probes_enabled());
        let _ = sampler
            .sample_once(&cancel)
            .await
            .expect("post-reset round");
        let _ = sampler
            .sample_once(&cancel)
            .await
            .expect("post-reset round 2");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(calls.gpu_calls.load(Ordering::Acquire) > settled_calls);
    }

    #[tokio::test]
    async fn hung_gpu_probe_does_not_block_core_rounds() {
        let runner = FakeRunner::new(vec![
            Ok(core_output("cpu 100 0 100 800 0 0 0 0", 100, 6_000)),
            Ok(core_output("cpu 200 0 200 800 0 0 0 0", 160, 12_000)),
            Ok(core_output("cpu 300 0 300 800 0 0 0 0", 220, 18_000)),
        ]);
        *runner.gpu_delay.lock().unwrap_or_else(|e| e.into_inner()) = Duration::from_millis(400);
        let calls = runner.clone();
        let mut sampler = MonitorSampler::new(runner);
        let cancel = never_cancel();
        let _ = sampler.sample_once(&cancel).await.expect("baseline");
        // Allow the spawned GPU probe task to begin running its 400ms delay before measuring core rounds.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let started = Instant::now();
        let round = sampler.sample_once(&cancel).await.expect("status");
        assert!(matches!(round, SamplerRound::Status(_)));
        let round_two = sampler.sample_once(&cancel).await.expect("status 2");
        assert!(matches!(round_two, SamplerRound::Status(_)));
        assert!(
            started.elapsed() < Duration::from_millis(300),
            "core rounds blocked on hung GPU probe: {:?}",
            started.elapsed()
        );
        assert!(matches!(sampler.latest_gpu(), GpuStatus::Probing));
        assert_eq!(calls.gpu_calls.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn non_posix_empty_output_is_unavailable_while_alive() {
        let runner = FakeRunner::new(vec![Ok(CommandOutput::default())]);
        let mut sampler = MonitorSampler::new(runner);
        let cancel = never_cancel();
        let round = sampler.sample_once(&cancel).await.expect("round");
        assert!(matches!(round, SamplerRound::Unavailable(_)));
    }

    #[test]
    fn ring_buffer_evicts_at_default_and_custom_capacity() {
        let mut buffer = MonitorRingBuffer::default();
        assert_eq!(buffer.capacity(), 120);
        for index in 0..130 {
            let sample = MonitorSample {
                sampled_at_ms: index,
                ..MonitorSample::default()
            };
            buffer.push(&sample);
        }
        assert_eq!(buffer.len(), 120);
        assert_eq!(buffer.points().first().map(|p| p.sampled_at_ms), Some(10));

        let mut small = MonitorRingBuffer::new(10);
        for index in 0..15 {
            let sample = MonitorSample {
                sampled_at_ms: index,
                ..MonitorSample::default()
            };
            small.push(&sample);
        }
        assert_eq!(small.len(), 10);
        assert_eq!(small.points().first().map(|p| p.sampled_at_ms), Some(5));
    }

    #[tokio::test]
    async fn controller_single_timeout_enters_checking_then_recovers() {
        let runner = FakeRunner::new(vec![
            Ok(core_output("cpu 100 0 100 800 0 0 0 0", 100, 6_000)),
            Ok(core_output("cpu 200 0 200 800 0 0 0 0", 160, 12_000)),
            Err(DomainError::Timeout("probe timed out".into())),
            Ok(core_output("cpu 300 0 300 800 0 0 0 0", 220, 18_000)),
        ]);
        let settings = MonitorSettings {
            interval_secs: 1,
            history_capacity: 120,
        };
        let (controller, handle) = MonitorController::new(runner, &settings);
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(controller.run(events_tx));

        let mut saw_checking = false;
        let mut saw_recovery = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !(saw_checking && saw_recovery) {
            let Some(event) = tokio::time::timeout(Duration::from_secs(3), events_rx.recv())
                .await
                .ok()
                .flatten()
            else {
                break;
            };
            match event.phase {
                MonitorPhase::Checking { .. } => saw_checking = true,
                MonitorPhase::Connected if event.sample.is_some() && saw_checking => {
                    saw_recovery = true;
                }
                _ => {}
            }
        }
        assert!(saw_checking, "expected Checking phase");
        assert!(saw_recovery, "expected Connected recovery after Checking");
        handle.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }

    #[tokio::test]
    async fn controller_repeated_failures_enter_failed_and_cancel_promptly() {
        let runner = FakeRunner::new(vec![
            Err(DomainError::Timeout("probe timed out".into())),
            Err(DomainError::Timeout("probe timed out".into())),
            Err(DomainError::Timeout("probe timed out".into())),
        ]);
        let settings = MonitorSettings {
            interval_secs: 1,
            history_capacity: 120,
        };
        let (controller, handle) = MonitorController::new(runner, &settings);
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(controller.run(events_tx));

        let mut saw_failed = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !saw_failed {
            match tokio::time::timeout(Duration::from_secs(2), events_rx.recv()).await {
                Ok(Some(event)) => {
                    if matches!(event.phase, MonitorPhase::Failed { .. }) {
                        saw_failed = true;
                    }
                }
                _ => break,
            }
        }
        assert!(saw_failed, "expected Failed phase");
        handle.cancel();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("controller task must finish after cancellation")
            .expect("controller task must not panic");
    }

    #[tokio::test]
    async fn controller_pause_resume_and_interval_update() {
        let good = || Ok(core_output("cpu 100 0 100 800 0 0 0 0", 100, 6_000));
        let runner = FakeRunner::new(vec![good(), good(), good(), good(), good(), good()]);
        let settings = MonitorSettings {
            interval_secs: 1,
            history_capacity: 120,
        };
        let (controller, handle) = MonitorController::new(runner, &settings);
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(controller.run(events_tx));

        // Consume Connecting + Baseline Connected events.
        for _ in 0..2 {
            let event = tokio::time::timeout(Duration::from_secs(3), events_rx.recv())
                .await
                .expect("event within timeout")
                .expect("event present");
            let _ = event;
        }
        handle.pause();
        handle.set_interval(2);
        tokio::time::sleep(Duration::from_millis(1400)).await;
        let mut sampled_during_pause = false;
        while let Ok(event) = events_rx.try_recv() {
            if event.sample.is_some() {
                sampled_during_pause = true;
            }
            if matches!(event.phase, MonitorPhase::Paused) {
                break;
            }
        }
        assert!(!sampled_during_pause, "no sample may publish while paused");

        let resumed_at = Instant::now();
        handle.resume();
        let mut saw_sample = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !saw_sample {
            if let Ok(Some(event)) =
                tokio::time::timeout(Duration::from_secs(2), events_rx.recv()).await
                && event.sample.is_some()
            {
                saw_sample = true;
            }
        }
        assert!(saw_sample, "expected sample after resume");
        assert!(
            resumed_at.elapsed() < Duration::from_millis(800),
            "resume should sample immediately without sleeping old delay"
        );
        handle.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }

    #[tokio::test]
    async fn controller_non_timeout_error_enters_failed_and_retry_clears_paused_unavailable() {
        let runner = FakeRunner::new(vec![
            Ok(core_output("cpu 100 0 100 800 0 0 0 0", 100, 6_000)),
            Ok(core_output("cpu 200 0 200 800 0 0 0 0", 160, 12_000)),
            Err(DomainError::Transport("link error".into())),
            Ok(CommandOutput::default()),
            Ok(core_output("cpu 300 0 300 800 0 0 0 0", 220, 18_000)),
        ]);
        let settings = MonitorSettings {
            interval_secs: 1,
            history_capacity: 120,
        };
        let (controller, handle) = MonitorController::new(runner, &settings);
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(controller.run(events_tx));

        let mut saw_failed_without_checking = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let Some(event) = tokio::time::timeout(Duration::from_secs(2), events_rx.recv())
                .await
                .ok()
                .flatten()
            else {
                break;
            };
            assert!(
                !matches!(event.phase, MonitorPhase::Checking { .. }),
                "non-timeout error must not enter Checking"
            );
            if matches!(event.phase, MonitorPhase::Failed { .. }) {
                saw_failed_without_checking = true;
                break;
            }
        }
        assert!(saw_failed_without_checking);

        // Retry resets failure counter and pulls the next scripted Unavailable round.
        handle.retry();
        let mut saw_unavailable = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let Some(event) = tokio::time::timeout(Duration::from_secs(2), events_rx.recv())
                .await
                .ok()
                .flatten()
            else {
                break;
            };
            if matches!(event.phase, MonitorPhase::Unavailable { .. }) {
                saw_unavailable = true;
                break;
            }
        }
        assert!(saw_unavailable);

        // Pause while Unavailable, then Retry must clear BOTH paused and unavailable.
        handle.pause();
        handle.retry();
        let mut recovered = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let Some(event) = tokio::time::timeout(Duration::from_secs(2), events_rx.recv())
                .await
                .ok()
                .flatten()
            else {
                break;
            };
            if matches!(event.phase, MonitorPhase::Connected) {
                recovered = true;
                break;
            }
        }
        assert!(recovered);

        handle.cancel();
        let mut saw_closed = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let Some(event) = tokio::time::timeout(Duration::from_millis(500), events_rx.recv())
                .await
                .ok()
                .flatten()
            else {
                break;
            };
            if matches!(event.phase, MonitorPhase::Closed) {
                saw_closed = true;
                break;
            }
        }
        assert!(saw_closed);
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }

    #[tokio::test]
    async fn rejects_truncated_and_incomplete_linux_outputs_without_overwriting_baseline() {
        let baseline = core_output("cpu 100 0 100 800 0 0 0 0", 100, 6_000);
        let mut truncated = core_output("cpu 200 0 200 800 0 0 0 0", 160, 12_000);
        truncated.truncated = true;
        let missing_cpu = Ok(CommandOutput {
            stdout: b"===TORII_SECTION:platform===\nLinux\n===TORII_SECTION:mem===\nMemTotal: 1000 kB\nMemAvailable: 500 kB\n".to_vec(),
            stderr: Vec::new(),
            exit_code: Some(0),
            truncated: false,
        });
        let missing_mem = Ok(CommandOutput {
            stdout: b"===TORII_SECTION:platform===\nLinux\n===TORII_SECTION:cpu===\ncpu 200 0 200 800 0 0 0 0\n".to_vec(),
            stderr: Vec::new(),
            exit_code: Some(0),
            truncated: false,
        });
        let healthy_after = core_output("cpu 200 0 200 800 0 0 0 0", 160, 12_000);
        let runner = FakeRunner::new(vec![
            Ok(baseline),
            Ok(truncated),
            missing_cpu,
            missing_mem,
            Ok(healthy_after),
        ]);
        *runner.gpu_output.lock().await = CommandOutput {
            stdout: b"0, GPU-0, NVIDIA GeForce, 550.0, 2000, 8000, 50, 60, 40\n".to_vec(),
            stderr: Vec::new(),
            exit_code: Some(0),
            truncated: true,
        };
        let mut sampler = MonitorSampler::new(runner);
        let cancel = never_cancel();
        assert!(matches!(
            sampler.sample_once(&cancel).await.expect("baseline"),
            SamplerRound::Baseline
        ));
        tokio::time::sleep(Duration::from_millis(20)).await;

        assert!(sampler.sample_once(&cancel).await.is_err());
        assert!(sampler.sample_once(&cancel).await.is_err());
        assert!(sampler.sample_once(&cancel).await.is_err());

        let SamplerRound::Status(sample) =
            sampler.sample_once(&cancel).await.expect("healthy after")
        else {
            panic!("expected Status using preserved baseline");
        };
        assert!((sample.network[0].rx_bytes_per_sec - 100.0).abs() < 1.0);
        assert!(matches!(sample.gpu, GpuStatus::Error { .. }));
    }

    #[tokio::test]
    async fn pause_during_unavailable_and_during_active_probe_takes_effect_promptly() {
        let runner = FakeRunner::new(vec![
            Ok(CommandOutput::default()),
            Ok(core_output("cpu 100 0 100 800 0 0 0 0", 100, 6_000)),
        ]);
        let settings = MonitorSettings {
            interval_secs: 1,
            history_capacity: 120,
        };
        let (controller, handle) = MonitorController::new(runner.clone(), &settings);
        let (events_tx, mut events_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(controller.run(events_tx));

        let mut saw_unavailable = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(event)) =
                tokio::time::timeout(Duration::from_millis(500), events_rx.recv()).await
                && matches!(event.phase, MonitorPhase::Unavailable { .. })
            {
                saw_unavailable = true;
                break;
            }
        }
        assert!(saw_unavailable);

        // Pausing while Unavailable must immediately emit MonitorPhase::Paused.
        handle.pause();
        let mut saw_paused = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(event)) =
                tokio::time::timeout(Duration::from_millis(500), events_rx.recv()).await
                && matches!(event.phase, MonitorPhase::Paused)
            {
                saw_paused = true;
                break;
            }
        }
        assert!(saw_paused, "expected Paused immediately from Unavailable");

        // Slow next core probe when retrying, then interrupt with Pause mid-probe.
        *runner.core_delay.lock().unwrap_or_else(|e| e.into_inner()) = Duration::from_millis(600);
        let started = Instant::now();
        handle.retry();
        tokio::time::sleep(Duration::from_millis(25)).await;
        handle.pause();

        let mut saw_paused_again = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(event)) =
                tokio::time::timeout(Duration::from_millis(500), events_rx.recv()).await
                && matches!(event.phase, MonitorPhase::Paused)
            {
                saw_paused_again = true;
                break;
            }
        }
        assert!(saw_paused_again);
        assert!(started.elapsed() < Duration::from_millis(400));

        // Dropping event receiver while Paused must end controller task promptly.
        drop(events_rx);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("paused controller exits when event consumer closes")
            .expect("controller task join clean");
    }
}
