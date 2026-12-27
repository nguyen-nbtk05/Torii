//! Agentless server monitor dashboard with native GPU charts.
//!
//! Charts use explicit unique element ids and disable appear-animation replay
//! so live two-second ticks never flicker.

use domain::model::{GpuStatus, MonitorHistoryPoint, MonitorPhase, MonitorSample};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::chart::{AreaChart, LineChart};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Context, ElementId, IntoElement, ParentElement, Render, Styled, Window, div,
    px, relative, rems, rgb,
};
use monitor::{MonitorControllerHandle, MonitorEvent};

use crate::app::i18n::I18n;
use crate::app::workspace::PaneId;

/// Pure state behind the monitor dashboard.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorViewState {
    pub phase: MonitorPhase,
    pub sample: Option<MonitorSample>,
    pub history: Vec<MonitorHistoryPoint>,
    pub sort_by_memory: bool,
    pub interval_secs: u16,
    pub paused: bool,
}

impl Default for MonitorViewState {
    fn default() -> Self {
        Self {
            phase: MonitorPhase::Connecting,
            sample: None,
            history: Vec::new(),
            sort_by_memory: false,
            interval_secs: 2,
            paused: false,
        }
    }
}

impl MonitorViewState {
    pub fn apply_event(&mut self, event: MonitorEvent) {
        self.paused = matches!(event.phase, MonitorPhase::Paused);
        self.phase = event.phase;
        if event.sample.is_some() {
            self.sample = event.sample;
        }
        self.history = event.history;
    }
}

/// Format a bytes-per-second rate using binary units.
pub fn format_rate(bytes_per_sec: f64) -> String {
    let units = ["B/s", "KiB/s", "MiB/s", "GiB/s"];
    let mut value = bytes_per_sec.max(0.0);
    let mut unit_index = 0usize;
    while value >= 1024.0 && unit_index < units.len() - 1 {
        value /= 1024.0;
        unit_index += 1;
    }
    if unit_index == 0 {
        format!("{value:.0} {}", units[unit_index])
    } else {
        format!("{value:.1} {}", units[unit_index])
    }
}

/// Format a kibibyte quantity using binary units.
pub fn format_kib(kibibytes: u64) -> String {
    let units = ["KiB", "MiB", "GiB", "TiB"];
    let mut value = kibibytes as f64;
    let mut unit_index = 0usize;
    while value >= 1024.0 && unit_index < units.len() - 1 {
        value /= 1024.0;
        unit_index += 1;
    }
    if unit_index == 0 {
        format!("{value:.0} {}", units[unit_index])
    } else {
        format!("{value:.1} {}", units[unit_index])
    }
}

/// Format a percentage value with one decimal place.
pub fn format_percent(percent: f32) -> String {
    format!("{:.1}%", percent.clamp(0.0, 100.0))
}

/// Format an uptime duration compactly (`3d 4h`, `5m`, ...).
pub fn format_uptime(total_secs: u64) -> String {
    let days = total_secs / 86_400;
    let hours = (total_secs % 86_400) / 3_600;
    let minutes = (total_secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ChartPoint {
    index: usize,
    cpu: f64,
    memory: f64,
    rx: f64,
    tx: f64,
}

fn chart_points(history: &[MonitorHistoryPoint]) -> Vec<ChartPoint> {
    history
        .iter()
        .enumerate()
        .map(|(index, point)| ChartPoint {
            index,
            cpu: f64::from(point.cpu_percent),
            memory: f64::from(point.memory_percent),
            rx: point.network_rx_bytes_per_sec,
            tx: point.network_tx_bytes_per_sec,
        })
        .collect()
}

/// GPUI entity hosting one monitor pane.
pub struct MonitorView {
    state: MonitorViewState,
    i18n: I18n,
    handle: Option<MonitorControllerHandle>,
    pane_id: PaneId,
}

impl MonitorView {
    pub fn new(pane_id: PaneId, i18n: I18n, interval_secs: u16) -> Self {
        Self {
            state: MonitorViewState {
                phase: MonitorPhase::Connecting,
                interval_secs,
                ..MonitorViewState::default()
            },
            i18n,
            handle: None,
            pane_id,
        }
    }

    pub fn set_handle(&mut self, handle: MonitorControllerHandle) {
        self.handle = Some(handle);
    }

    pub fn set_locale(&mut self, i18n: I18n, cx: &mut Context<Self>) {
        self.i18n = i18n;
        cx.notify();
    }

    pub fn apply_event(&mut self, event: MonitorEvent, cx: &mut Context<Self>) {
        self.state.apply_event(event);
        cx.notify();
    }

    fn phase_label(&self) -> String {
        match &self.state.phase {
            MonitorPhase::Connecting => self.i18n.text("monitor", "status_connecting").to_string(),
            MonitorPhase::Connected => self.i18n.text("monitor", "status_connected").to_string(),
            MonitorPhase::Checking { .. } => {
                self.i18n.text("monitor", "status_checking").to_string()
            }
            MonitorPhase::Paused => self.i18n.text("monitor", "status_paused").to_string(),
            MonitorPhase::Unavailable { .. } => {
                self.i18n.text("monitor", "status_unavailable").to_string()
            }
            MonitorPhase::Failed { .. } => self.i18n.text("monitor", "status_failed").to_string(),
            MonitorPhase::Closed => self.i18n.text("monitor", "status_paused").to_string(),
        }
    }
}

fn progress_bar(fraction: f32, danger: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .w_full()
        .h(px(6.0))
        .rounded(px(3.0))
        .bg(theme.muted)
        .child(
            div()
                .h_full()
                .w(relative(fraction.clamp(0.0, 1.0)))
                .rounded(px(3.0))
                .bg(if danger { theme.danger } else { theme.primary }),
        )
        .into_any_element()
}

fn labeled_row(label: String, value: String, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .justify_between()
        .gap(rems(0.5))
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(div().text_xs().text_color(theme.foreground).child(value))
        .into_any_element()
}

fn section_card(title: String, body: AnyElement, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0))
        .p(rems(0.75))
        .gap(rems(0.5))
        .rounded(px(8.0))
        .bg(theme.muted)
        .border(px(1.0))
        .border_color(theme.border)
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(title),
        )
        .child(body)
        .into_any_element()
}

impl Render for MonitorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let i18n = &self.i18n;
        let state = self.state.clone();
        let pane_id = self.pane_id;
        let wide = window.viewport_size().width >= px(760.0);

        // Toolbar: interval presets, pause/resume, retry.
        let mut toolbar = h_flex()
            .w_full()
            .gap(rems(0.25))
            .items_center()
            .flex_wrap()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(i18n.text("monitor", "interval").to_string()),
            );
        for interval in [1u16, 2, 5, 10] {
            let active = state.interval_secs == interval;
            let btn = Button::new(gpui_kit::ElementId::Name(
                format!("monitor-{pane_id}-interval-{interval}").into(),
            ))
            .label(format!("{interval}s"))
            .when(active, ButtonVariants::primary)
            .when(!active, ButtonVariants::ghost);
            toolbar = toolbar.child(btn.on_click(cx.listener(move |view, _event, _window, cx| {
                view.state.interval_secs = interval;
                if let Some(handle) = &view.handle {
                    handle.set_interval(interval);
                }
                cx.notify();
            })));
        }
        let pause_label = if state.paused || matches!(state.phase, MonitorPhase::Paused) {
            i18n.text("monitor", "resume").to_string()
        } else {
            i18n.text("monitor", "pause").to_string()
        };
        toolbar = toolbar
            .child(
                Button::new(gpui_kit::ElementId::Name(
                    format!("monitor-{pane_id}-pause").into(),
                ))
                .ghost()
                .label(pause_label)
                .on_click(cx.listener(|view, _event, _window, cx| {
                    if let Some(handle) = &view.handle {
                        if view.state.paused {
                            handle.resume();
                        } else {
                            handle.pause();
                        }
                    }
                    cx.notify();
                })),
            )
            .child(
                Button::new(gpui_kit::ElementId::Name(
                    format!("monitor-{pane_id}-retry").into(),
                ))
                .ghost()
                .label(i18n.text("monitor", "retry").to_string())
                .on_click(cx.listener(|view, _event, _window, cx| {
                    if let Some(handle) = &view.handle {
                        handle.retry();
                    }
                    cx.notify();
                })),
            )
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0)),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(self.phase_label()),
            );

        let points = chart_points(&state.history);
        let mut cards: Vec<AnyElement> = Vec::new();

        // System header card.
        {
            let mut body = v_flex().gap(rems(0.25));
            if let Some(sample) = &state.sample {
                body = body
                    .child(labeled_row(
                        i18n.text("monitor", "host").to_string(),
                        sample.system.hostname.clone(),
                        cx,
                    ))
                    .child(labeled_row(
                        i18n.text("monitor", "os").to_string(),
                        sample.system.os_release.clone(),
                        cx,
                    ))
                    .child(labeled_row(
                        i18n.text("monitor", "kernel").to_string(),
                        sample.system.kernel_name.clone(),
                        cx,
                    ))
                    .child(labeled_row(
                        i18n.text("monitor", "uptime").to_string(),
                        format_uptime(sample.system.uptime_secs),
                        cx,
                    ))
                    .child(labeled_row(
                        i18n.text("monitor", "load").to_string(),
                        format!(
                            "{:.2} {:.2} {:.2}",
                            sample.system.load_one_min,
                            sample.system.load_five_min,
                            sample.system.load_fifteen_min
                        ),
                        cx,
                    ));
            }
            cards.push(section_card(
                i18n.text("monitor", "system").to_string(),
                body.into_any_element(),
                cx,
            ));
        }

        // CPU card with chart and per-core bars.
        {
            let mut body = v_flex().gap(rems(0.5));
            if !points.is_empty() {
                let chart: AnyElement = div()
                    .w_full()
                    .h(px(110.0))
                    .child(
                        AreaChart::new(points.clone())
                            .id(ElementId::Name(format!("monitor-{pane_id}-cpu").into()))
                            .x(|point: &ChartPoint| point.index.to_string())
                            .y(|point: &ChartPoint| point.cpu)
                            .y_domain(0.0, 100.0)
                            .x_axis(false)
                            .appear(false),
                    )
                    .into_any_element();
                body = body.child(chart);
            }
            if let Some(sample) = &state.sample {
                body = body.child(labeled_row(
                    i18n.text("monitor", "cpu").to_string(),
                    format_percent(sample.cpu.total_percent),
                    cx,
                ));
                if !sample.cpu.per_core.is_empty() {
                    body = body.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(i18n.text("monitor", "per_core").to_string()),
                    );
                    for core in &sample.cpu.per_core {
                        body = body
                            .child(labeled_row(
                                format!("CPU{}", core.core_index),
                                format_percent(core.total_percent),
                                cx,
                            ))
                            .child(progress_bar(core.total_percent / 100.0, false, cx));
                    }
                }
            }
            cards.push(section_card(
                i18n.text("monitor", "cpu").to_string(),
                body.into_any_element(),
                cx,
            ));
        }

        // Memory card.
        {
            let mut body = v_flex().gap(rems(0.5));
            if !points.is_empty() {
                let chart: AnyElement = div()
                    .w_full()
                    .h(px(110.0))
                    .child(
                        AreaChart::new(points.clone())
                            .id(ElementId::Name(format!("monitor-{pane_id}-memory").into()))
                            .x(|point: &ChartPoint| point.index.to_string())
                            .y(|point: &ChartPoint| point.memory)
                            .y_domain(0.0, 100.0)
                            .x_axis(false)
                            .appear(false),
                    )
                    .into_any_element();
                body = body.child(chart);
            }
            if let Some(sample) = &state.sample {
                let memory = &sample.memory;
                let memory_fraction = if memory.total_kib > 0 {
                    memory.used_kib as f32 / memory.total_kib as f32
                } else {
                    0.0
                };
                body = body
                    .child(labeled_row(
                        i18n.text("monitor", "memory").to_string(),
                        format!(
                            "{} / {}",
                            format_kib(memory.used_kib),
                            format_kib(memory.total_kib)
                        ),
                        cx,
                    ))
                    .child(progress_bar(memory_fraction, memory_fraction >= 0.85, cx))
                    .child(labeled_row(
                        i18n.text("monitor", "available").to_string(),
                        format_kib(memory.available_kib),
                        cx,
                    ));
                if memory.swap_total_kib > 0 {
                    let swap_fraction = memory.swap_used_kib as f32 / memory.swap_total_kib as f32;
                    body = body
                        .child(labeled_row(
                            i18n.text("monitor", "swap").to_string(),
                            format!(
                                "{} / {}",
                                format_kib(memory.swap_used_kib),
                                format_kib(memory.swap_total_kib)
                            ),
                            cx,
                        ))
                        .child(progress_bar(swap_fraction, swap_fraction >= 0.85, cx));
                }
            }
            cards.push(section_card(
                i18n.text("monitor", "memory").to_string(),
                body.into_any_element(),
                cx,
            ));
        }

        // Network card.
        {
            let mut body = v_flex().gap(rems(0.5));
            if !points.is_empty() {
                let chart: AnyElement = div()
                    .w_full()
                    .h(px(110.0))
                    .child(
                        AreaChart::new(points.clone())
                            .id(ElementId::Name(format!("monitor-{pane_id}-network").into()))
                            .x(|point: &ChartPoint| point.index.to_string())
                            .y(|point: &ChartPoint| point.rx)
                            .y(|point: &ChartPoint| point.tx)
                            .name(i18n.text("monitor", "rx"))
                            .name(i18n.text("monitor", "tx"))
                            .x_axis(false)
                            .appear(false),
                    )
                    .into_any_element();
                body = body.child(chart);
            }
            if let Some(sample) = &state.sample {
                for entry in &sample.network {
                    body = body.child(labeled_row(
                        entry.interface.clone(),
                        format!(
                            "{} {} · {} {}",
                            i18n.text("monitor", "rx"),
                            format_rate(entry.rx_bytes_per_sec),
                            i18n.text("monitor", "tx"),
                            format_rate(entry.tx_bytes_per_sec)
                        ),
                        cx,
                    ));
                }
            }
            cards.push(section_card(
                i18n.text("monitor", "network").to_string(),
                body.into_any_element(),
                cx,
            ));
        }

        // Disks card.
        {
            let mut body = v_flex().gap(rems(0.5));
            if let Some(sample) = &state.sample {
                for disk in &sample.disks {
                    let danger = disk.used_percent >= 85.0;
                    body = body
                        .child(labeled_row(
                            format!("{} ({})", disk.mount_point, disk.filesystem),
                            format!(
                                "{} / {} ({})",
                                format_kib(disk.used_kib),
                                format_kib(disk.total_kib),
                                format_percent(disk.used_percent)
                            ),
                            cx,
                        ))
                        .child(progress_bar(disk.used_percent / 100.0, danger, cx));
                }
            }
            cards.push(section_card(
                i18n.text("monitor", "disks").to_string(),
                body.into_any_element(),
                cx,
            ));
        }

        // Top processes card (read-only; sort toggle only).
        {
            let mut body = v_flex().gap(rems(0.25));
            let by_cpu_label = i18n.text("monitor", "by_cpu").to_string();
            let by_memory_label = i18n.text("monitor", "by_memory").to_string();
            let sort_row = h_flex()
                .gap(rems(0.25))
                .child(
                    Button::new(gpui_kit::ElementId::Name(
                        format!("monitor-{pane_id}-procs-cpu").into(),
                    ))
                    .label(by_cpu_label)
                    .when(!state.sort_by_memory, ButtonVariants::primary)
                    .when(state.sort_by_memory, ButtonVariants::ghost)
                    .on_click(cx.listener(|view, _event, _window, cx| {
                        view.state.sort_by_memory = false;
                        cx.notify();
                    })),
                )
                .child(
                    Button::new(gpui_kit::ElementId::Name(
                        format!("monitor-{pane_id}-procs-memory").into(),
                    ))
                    .label(by_memory_label)
                    .when(state.sort_by_memory, ButtonVariants::primary)
                    .when(!state.sort_by_memory, ButtonVariants::ghost)
                    .on_click(cx.listener(|view, _event, _window, cx| {
                        view.state.sort_by_memory = true;
                        cx.notify();
                    })),
                );
            body = body.child(sort_row);
            if let Some(sample) = &state.sample {
                let processes = if state.sort_by_memory {
                    &sample.processes.by_memory
                } else {
                    &sample.processes.by_cpu
                };
                for process in processes {
                    let cpu_text = process
                        .cpu_percent
                        .map(format_percent)
                        .unwrap_or_else(|| "—".to_string());
                    let mem_text = process
                        .memory_percent
                        .map(format_percent)
                        .unwrap_or_else(|| "—".to_string());
                    body = body.child(
                        h_flex()
                            .w_full()
                            .gap(rems(0.5))
                            .items_center()
                            .child(
                                div()
                                    .w(px(56.0))
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(process.pid.to_string()),
                            )
                            .child(
                                div()
                                    .w(px(90.0))
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(process.user.clone()),
                            )
                            .child(
                                div()
                                    .flex_grow(1.0)
                                    .flex_shrink(1.0)
                                    .flex_basis(relative(0.0))
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .child(process.command.clone()),
                            )
                            .child(div().w(px(56.0)).text_xs().child(cpu_text))
                            .child(div().w(px(56.0)).text_xs().child(mem_text)),
                    );
                }
            }
            cards.push(section_card(
                i18n.text("monitor", "top_processes").to_string(),
                body.into_any_element(),
                cx,
            ));
        }

        // GPU card.
        {
            let mut body = v_flex().gap(rems(0.5));
            match state.sample.as_ref().map(|sample| &sample.gpu) {
                Some(GpuStatus::Available {
                    driver_version,
                    devices,
                }) => {
                    body = body.child(labeled_row(
                        i18n.text("monitor", "driver").to_string(),
                        driver_version.clone(),
                        cx,
                    ));
                    for (device_index, device) in devices.iter().enumerate() {
                        body = body.child(
                            div()
                                .text_xs()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(device.name.clone()),
                        );
                        let gpu_points: Vec<(usize, f64)> = state
                            .history
                            .iter()
                            .enumerate()
                            .filter_map(|(index, point)| {
                                point
                                    .gpu_utilization_percents
                                    .get(device_index)
                                    .copied()
                                    .flatten()
                                    .map(|value| (index, f64::from(value)))
                            })
                            .collect();
                        if !gpu_points.is_empty() {
                            let chart: AnyElement = div()
                                .w_full()
                                .h(px(90.0))
                                .child(
                                    LineChart::new(gpu_points)
                                        .id(ElementId::Name(
                                            format!("monitor-{pane_id}-gpu-{device_index}").into(),
                                        ))
                                        .x(|point: &(usize, f64)| point.0.to_string())
                                        .y(|point: &(usize, f64)| point.1)
                                        .y_domain(0.0, 100.0)
                                        .x_axis(false)
                                        .appear(false),
                                )
                                .into_any_element();
                            body = body.child(chart);
                        }
                        if let (Some(used), Some(total)) =
                            (device.memory_used_mib, device.memory_total_mib)
                        {
                            body = body.child(labeled_row(
                                i18n.text("monitor", "vram").to_string(),
                                format!("{used} MiB / {total} MiB"),
                                cx,
                            ));
                        }
                        if let Some(temperature) = device.temperature_celsius {
                            body = body.child(labeled_row(
                                i18n.text("monitor", "temperature").to_string(),
                                format!("{temperature}°C"),
                                cx,
                            ));
                        }
                        if let Some(fan) = device.fan_speed_percent {
                            body = body.child(labeled_row(
                                i18n.text("monitor", "fan").to_string(),
                                format!("{fan}%"),
                                cx,
                            ));
                        }
                    }
                }
                Some(GpuStatus::Error { message }) => {
                    body =
                        body.child(div().text_xs().text_color(rgb(0xD42F1A)).child(i18n.format(
                            "monitor",
                            "failed_message",
                            &[("message", message)],
                        )));
                }
                _ => {
                    body = body.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(i18n.text("monitor", "no_gpu").to_string()),
                    );
                }
            }
            cards.push(section_card(
                i18n.text("monitor", "gpu").to_string(),
                body.into_any_element(),
                cx,
            ));
        }

        let mut banner: Option<AnyElement> = None;
        match &state.phase {
            MonitorPhase::Unavailable { .. } => {
                banner = Some(
                    div()
                        .w_full()
                        .p(rems(0.5))
                        .rounded(px(6.0))
                        .bg(rgb(0xE5B567))
                        .text_xs()
                        .text_color(rgb(0x1F1A12))
                        .child(i18n.text("monitor", "unavailable_message").to_string())
                        .into_any_element(),
                );
            }
            MonitorPhase::Failed { message } => {
                banner = Some(
                    div()
                        .w_full()
                        .p(rems(0.5))
                        .rounded(px(6.0))
                        .bg(rgb(0xC23320))
                        .text_xs()
                        .text_color(rgb(0xFFFFFF))
                        .child(i18n.format("monitor", "failed_message", &[("message", message)]))
                        .into_any_element(),
                );
            }
            MonitorPhase::Checking { .. } => {
                banner = Some(
                    div()
                        .w_full()
                        .p(rems(0.5))
                        .rounded(px(6.0))
                        .bg(theme.muted)
                        .border(px(1.0))
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(i18n.text("monitor", "status_checking").to_string())
                        .into_any_element(),
                );
            }
            _ => {}
        }

        let mut dashboard = v_flex()
            .size_full()
            .p(rems(0.75))
            .gap(rems(0.75))
            .child(toolbar);
        if let Some(banner) = banner {
            dashboard = dashboard.child(banner);
        }
        if wide {
            let mut left = v_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .gap(rems(0.75));
            let mut right = v_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .gap(rems(0.75));
            for (index, card) in cards.into_iter().enumerate() {
                if index % 2 == 0 {
                    left = left.child(card);
                } else {
                    right = right.child(card);
                }
            }
            dashboard = dashboard.child(
                h_flex()
                    .w_full()
                    .gap(rems(0.75))
                    .items_start()
                    .child(left)
                    .child(right),
            );
        } else {
            let mut column = v_flex().w_full().gap(rems(0.75));
            for card in cards {
                column = column.child(card);
            }
            dashboard = dashboard.child(column);
        }
        dashboard.overflow_y_scrollbar().into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use domain::model::MonitorHistoryPoint;
    use monitor::MonitorEvent;

    use super::*;

    fn event(phase: MonitorPhase) -> MonitorEvent {
        MonitorEvent {
            phase,
            sample: None,
            history: Vec::new(),
        }
    }

    #[test]
    fn state_transitions_cover_all_phases() {
        let mut state = MonitorViewState {
            phase: MonitorPhase::Connecting,
            ..MonitorViewState::default()
        };
        state.apply_event(event(MonitorPhase::Connected));
        assert_eq!(state.phase, MonitorPhase::Connected);
        state.apply_event(event(MonitorPhase::Checking { since_ms: 42 }));
        assert!(matches!(state.phase, MonitorPhase::Checking { .. }));
        state.apply_event(event(MonitorPhase::Paused));
        assert!(state.paused);
        state.apply_event(event(MonitorPhase::Unavailable {
            reason: "no posix".into(),
        }));
        assert!(matches!(state.phase, MonitorPhase::Unavailable { .. }));
        state.apply_event(event(MonitorPhase::Failed {
            message: "boom".into(),
        }));
        assert!(matches!(state.phase, MonitorPhase::Failed { .. }));
    }

    #[test]
    fn formatting_helpers_use_binary_units() {
        assert_eq!(format_rate(0.0), "0 B/s");
        assert_eq!(format_rate(512.0), "512 B/s");
        assert_eq!(format_rate(1536.0), "1.5 KiB/s");
        assert_eq!(format_rate(2.0 * 1024.0 * 1024.0), "2.0 MiB/s");
        assert_eq!(format_kib(512), "512 KiB");
        assert_eq!(format_kib(2048), "2.0 MiB");
        assert_eq!(format_percent(42.04), "42.0%");
        assert_eq!(format_percent(150.0), "100.0%");
        assert_eq!(format_uptime(45 * 60), "45m");
        assert_eq!(format_uptime(26 * 3600), "1d 2h");
    }

    #[test]
    fn chart_points_map_history_in_order() {
        let history = vec![
            MonitorHistoryPoint {
                sampled_at_ms: 1,
                cpu_percent: 10.0,
                memory_percent: 20.0,
                network_rx_bytes_per_sec: 100.0,
                network_tx_bytes_per_sec: 50.0,
                gpu_utilization_percents: Vec::new(),
            },
            MonitorHistoryPoint {
                sampled_at_ms: 2,
                cpu_percent: 30.0,
                memory_percent: 40.0,
                network_rx_bytes_per_sec: 200.0,
                network_tx_bytes_per_sec: 60.0,
                gpu_utilization_percents: Vec::new(),
            },
        ];
        let points = chart_points(&history);
        assert_eq!(points.len(), 2);
        assert_eq!(points[1].cpu, 30.0);
        assert_eq!(points[1].rx, 200.0);
    }
}
