//! Agentless server monitor dashboard with native GPU charts aligned to `DESIGN.md`.
//!
//! Cards use `r=16px` `surface` containers, uppercase `CapsLabel` headers, one `26px`
//! `metric_xl` figure per card, two-series charts with `15%` peak headroom and zero
//! appear-animation replay, thresholded `CoreTile` 8/16 grids (`75%`/`90%`) with WCAG AA
//! contrast selection above `70%`, and fixed-width right-aligned process columns.

use std::cell::Cell;
use std::rc::Rc;

use domain::model::{BatteryState, GpuStatus, MonitorHistoryPoint, MonitorPhase, MonitorSample};
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::chart::{AreaChart, LineChart};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, Context, ElementId, Hsla, IntoElement, ParentElement, Render,
    SpringAnimation, Styled, Window, div, px, relative,
};
use monitor::{MonitorControllerHandle, MonitorEvent};

use crate::app::i18n::I18n;
use crate::app::workspace::PaneId;
use crate::components::ActionCallback;
use crate::components::privacy::{PrivacyRedactionLevel, render_redactable_text};
use crate::components::ui::ui_button;
use crate::theme::motion::spring_meter;
use crate::theme::{
    CONTROL_HEIGHT_PX, FONT_AXIS_PX, FONT_BODY_PX, FONT_HELP_PX, FONT_LABEL_PX, FONT_METRIC_MD_PX,
    FONT_METRIC_XL_PX, FONT_TITLE_PX, MONITOR_WIDE_BREAKPOINT_PX, RADIUS_CARD, RADIUS_MICRO,
    RADIUS_PILL, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_TIGHT, SPACE_XL, SPACE_XS,
    SPACE_XXS, UiPalette,
};

const COLLAPSED_CORE_LIMIT: usize = 16;
const CORE_HIGH_FILL_THRESHOLD_PCT: f64 = 70.0;
const CHART_HEADROOM_FACTOR: f64 = 1.15;
const MONITOR_PROCESS_META_BREAKPOINT_PX: f32 = 600.0;

/// Three-tier responsive layout bracket governing Monitor's User/PID detail and 2-column grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorLayoutTier {
    /// `< 600px`: single column, compact process rows.
    Compact,
    /// `600px..760px`: single column with process `user · pid` metadata visible.
    Medium,
    /// `>= 760px`: two-column dashboard with process `user · pid` metadata visible.
    Wide,
}

impl MonitorLayoutTier {
    /// Classify a pane width into its responsive layout tier.
    pub fn from_width(pane_width_px: f32) -> Self {
        if pane_width_px >= MONITOR_WIDE_BREAKPOINT_PX {
            Self::Wide
        } else if pane_width_px >= MONITOR_PROCESS_META_BREAKPOINT_PX {
            Self::Medium
        } else {
            Self::Compact
        }
    }

    pub fn is_wide(self) -> bool {
        self == Self::Wide
    }

    pub fn shows_process_meta(self) -> bool {
        self != Self::Compact
    }
}

/// Deterministic `CoreTile` column count (`8` for `<= 16` cores, `16` for `> 16` cores).
pub fn core_tile_columns(core_count: usize) -> usize {
    if core_count > 16 { 16 } else { 8 }
}

/// Select WCAG AA contrasting label ink for a `CoreTile` at utilization `percent`.
///
/// Above `70%` fill, the label sits over the solid threshold bar and delegates directly
/// to [`UiPalette::ink_on_fill`] so Light and Dark `accent`, `warning`, and `danger` fills
/// all achieve `>= 4.5:1` contrast.
pub fn core_tile_label_ink(palette: UiPalette, percent: f64) -> Hsla {
    if percent > CORE_HIGH_FILL_THRESHOLD_PCT {
        let fill = palette.threshold_color(percent);
        palette.ink_on_fill(fill)
    } else {
        palette.ink_primary
    }
}

/// Compute chart Y-axis upper bound adding `15%` headroom above the series peak.
pub fn compute_chart_headroom_max(values: &[f64]) -> f64 {
    let peak = values
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(0.0_f64, f64::max);
    if peak <= 0.0 {
        1.0
    } else {
        peak * CHART_HEADROOM_FACTOR
    }
}

/// Pure state behind the monitor dashboard.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorViewState {
    pub phase: MonitorPhase,
    pub sample: Option<MonitorSample>,
    pub history: Vec<MonitorHistoryPoint>,
    pub sort_by_memory: bool,
    pub interval_secs: u16,
    pub paused: bool,
    pub user_paused: bool,
    pub per_core_expanded: bool,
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
            user_paused: false,
            per_core_expanded: false,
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

/// Format a percentage value with one decimal place, clamped to `0.0..=100.0`.
pub fn format_percent(percent: f32) -> String {
    format!("{:.1}%", percent.clamp(0.0, 100.0))
}

/// Format a per-process CPU percentage without clamping above `100.0%` on multi-core hosts.
pub fn format_unclamped_percent(percent: f32) -> String {
    format!("{:.1}%", percent.max(0.0))
}

/// Build the sorted preset list for monitor intervals, keeping custom valid values visible.
pub fn monitor_interval_presets(selected_secs: u16) -> Vec<u16> {
    let mut presets = vec![1u16, 2, 5, 10];
    let clamped = selected_secs.clamp(1, 60);
    if !presets.contains(&clamped) {
        presets.push(clamped);
        presets.sort_unstable();
    }
    presets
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

/// Format an estimated battery duration compactly (`2h 05m`, `45m`, ...).
pub fn format_battery_duration(total_mins: u32) -> String {
    let hours = total_mins / 60;
    let mins = total_mins % 60;
    if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else {
        format!("{mins}m")
    }
}

/// Select the semantic bar/status color for a battery supply (inverted vs CPU/RAM thresholds).
pub fn battery_level_color(percent: f32, state: BatteryState, palette: UiPalette) -> Hsla {
    if matches!(state, BatteryState::Charging | BatteryState::Full) {
        return palette.success;
    }
    let clamped = percent.clamp(0.0, 100.0);
    if clamped <= 15.0 {
        palette.danger
    } else if clamped <= 30.0 {
        palette.warning
    } else {
        palette.success
    }
}

fn battery_state_locale_key(state: BatteryState) -> &'static str {
    match state {
        BatteryState::Charging => "battery_charging",
        BatteryState::Discharging => "battery_discharging",
        BatteryState::Full => "battery_full",
        BatteryState::NotCharging => "battery_not_charging",
        BatteryState::Unknown => "battery_unknown",
    }
}

fn battery_status_badge(label: &str, color: Hsla, palette: UiPalette) -> AnyElement {
    h_flex()
        .gap(px(SPACE_TIGHT))
        .items_center()
        .child(
            div()
                .w(px(7.0))
                .h(px(7.0))
                .rounded(px(RADIUS_PILL))
                .bg(color),
        )
        .child(
            div()
                .text_size(px(FONT_HELP_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(label.to_string()),
        )
        .into_any_element()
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
    privacy_redaction: PrivacyRedactionLevel,
    handle: Option<MonitorControllerHandle>,
    workspace_id: u64,
    pane_id: PaneId,
    last_pane_width: Rc<Cell<f32>>,
    on_retry: ActionCallback,
}

impl MonitorView {
    pub fn new(
        workspace_id: u64,
        pane_id: PaneId,
        i18n: I18n,
        interval_secs: u16,
        on_retry: ActionCallback,
    ) -> Self {
        Self {
            state: MonitorViewState {
                phase: MonitorPhase::Connecting,
                interval_secs,
                ..MonitorViewState::default()
            },
            i18n,
            privacy_redaction: PrivacyRedactionLevel::Off,
            handle: None,
            workspace_id,
            pane_id,
            last_pane_width: Rc::new(Cell::new(0.0)),
            on_retry,
        }
    }

    pub fn set_handle(&mut self, handle: MonitorControllerHandle) {
        handle.set_interval(self.state.interval_secs);
        if self.state.user_paused {
            handle.pause();
        }
        self.handle = Some(handle);
    }

    pub fn clear_handle(&mut self) {
        self.handle = None;
    }

    pub fn is_user_paused(&self) -> bool {
        self.state.user_paused
    }

    pub fn reset_for_retry(&mut self, cx: &mut Context<Self>) {
        self.state.user_paused = false;
        self.state.paused = false;
        self.state.phase = MonitorPhase::Connecting;
        cx.notify();
    }

    pub fn set_locale(&mut self, i18n: I18n, cx: &mut Context<Self>) {
        self.i18n = i18n;
        cx.notify();
    }

    pub fn set_privacy_redaction(&mut self, level: PrivacyRedactionLevel, cx: &mut Context<Self>) {
        if self.privacy_redaction != level {
            self.privacy_redaction = level;
            cx.notify();
        }
    }

    pub fn set_interval(&mut self, interval_secs: u16, cx: &mut Context<Self>) {
        let clamped = interval_secs.clamp(1, 60);
        if self.state.interval_secs != clamped {
            self.state.interval_secs = clamped;
            if let Some(handle) = &self.handle {
                handle.set_interval(clamped);
            }
            cx.notify();
        }
    }

    pub fn phase(&self) -> &MonitorPhase {
        &self.state.phase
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

fn usage_bar(id: String, percent: f64, color: Hsla, palette: UiPalette) -> AnyElement {
    let fraction = (percent / 100.0).clamp(0.0, 1.0) as f32;
    div()
        .w_full()
        .h(px(6.0))
        .rounded(px(RADIUS_PILL))
        .bg(palette.surface_sunken)
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .rounded(px(RADIUS_PILL))
                .bg(color)
                .with_spring(
                    ElementId::Name(id.into()),
                    SpringAnimation::new(spring_meter())
                        .to(fraction)
                        .with_epsilon(0.002),
                    |el, value| el.w(relative(value.clamp(0.0, 1.0))),
                ),
        )
        .into_any_element()
}

fn metric_xl(value: String, unit: Option<String>, palette: UiPalette) -> AnyElement {
    let mut row = h_flex()
        .w_full()
        .min_w(px(0.0))
        .flex_wrap()
        .items_end()
        .gap(px(SPACE_SM))
        .child(
            div()
                .font_family("JetBrains Mono")
                .text_size(px(FONT_METRIC_XL_PX))
                .line_height(relative(1.0))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(palette.ink_primary)
                .child(value),
        );
    if let Some(u) = unit {
        row = row.child(
            div()
                .pb(px(SPACE_XXS))
                .text_size(px(FONT_TITLE_PX))
                .line_height(relative(1.0))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(u),
        );
    }
    row.into_any_element()
}

fn sub_metric(label: &str, value: String, palette: UiPalette) -> AnyElement {
    v_flex()
        .gap(px(SPACE_XXS))
        .child(
            div()
                .text_size(px(FONT_LABEL_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_tertiary)
                .child(label.to_uppercase()),
        )
        .child(
            div()
                .font_family("JetBrains Mono")
                .text_size(px(FONT_METRIC_MD_PX))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(palette.ink_primary)
                .child(value),
        )
        .into_any_element()
}

fn monitor_card(
    title: &str,
    trailing: Option<AnyElement>,
    body: AnyElement,
    palette: UiPalette,
) -> AnyElement {
    let mut head = h_flex()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(22.0))
        .items_center()
        .justify_between()
        .gap(px(SPACE_SM))
        .child(
            div()
                .text_size(px(FONT_LABEL_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(palette.ink_secondary)
                .child(title.to_uppercase()),
        );
    if let Some(el) = trailing {
        head = head.child(el);
    }
    v_flex()
        .w_full()
        .min_w(px(0.0))
        .p(px(SPACE_LG))
        .gap(px(SPACE_MD))
        .rounded(px(RADIUS_CARD))
        .bg(palette.surface)
        .border(px(1.0))
        .border_color(palette.hairline)
        .shadow(palette.card_shadow())
        .child(head)
        .child(body)
        .into_any_element()
}

fn compact_gpu_meter_row(
    id: String,
    label: &str,
    percent: f64,
    bar_color: Hsla,
    palette: UiPalette,
) -> AnyElement {
    let pct = percent.clamp(0.0, 100.0);
    let fraction = (pct / 100.0) as f32;
    h_flex()
        .w_full()
        .gap(px(SPACE_SM))
        .items_center()
        .child(
            div()
                .w(px(88.0))
                .flex_none()
                .font_family("JetBrains Mono")
                .text_size(px(FONT_HELP_PX))
                .text_color(bar_color)
                .child(format!("{label}: {pct:5.1}%")),
        )
        .child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .h(px(7.0))
                .rounded(px(RADIUS_PILL))
                .bg(palette.surface_sunken)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .rounded(px(RADIUS_PILL))
                        .bg(bar_color)
                        .with_spring(
                            ElementId::Name(id.into()),
                            SpringAnimation::new(spring_meter())
                                .to(fraction)
                                .with_epsilon(0.002),
                            |el, value| el.w(relative(value.clamp(0.0, 1.0))),
                        ),
                ),
        )
        .into_any_element()
}

fn legend_dot(color: Hsla, label: String, palette: UiPalette) -> AnyElement {
    h_flex()
        .gap(px(5.0))
        .items_center()
        .child(
            div()
                .w(px(8.0))
                .h(px(8.0))
                .rounded(px(RADIUS_MICRO))
                .bg(color),
        )
        .child(
            div()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_secondary)
                .child(label),
        )
        .into_any_element()
}

impl Render for MonitorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        let i18n = &self.i18n;
        let state = self.state.clone();
        let workspace_id = self.workspace_id;
        let pane_id = self.pane_id;
        let id_prefix = format!("monitor-{workspace_id}-{pane_id}");
        let measured_width = self.last_pane_width.get();
        let effective_width = if measured_width > 0.0 {
            measured_width
        } else {
            f32::from(window.viewport_size().width)
        };
        let layout_tier = MonitorLayoutTier::from_width(effective_width);
        let wide = layout_tier.is_wide();
        let show_user_pid = layout_tier.shows_process_meta();

        // Compact `28px` monitor toolbar: interval presets, pause/resume, retry, live status pill.
        let mut toolbar = h_flex()
            .w_full()
            .gap(px(SPACE_XS + 2.0))
            .items_center()
            .flex_wrap()
            .child(
                div()
                    .text_size(px(FONT_LABEL_PX))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(palette.ink_secondary)
                    .child(i18n.text("monitor", "interval").to_uppercase()),
            );
        for interval in monitor_interval_presets(state.interval_secs) {
            let active = state.interval_secs == interval;
            let btn = ui_button(gpui_kit::ElementId::Name(
                format!("{id_prefix}-interval-{interval}").into(),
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
        let is_paused_effective =
            state.paused || state.user_paused || matches!(state.phase, MonitorPhase::Paused);
        let pause_label = if is_paused_effective {
            i18n.text("monitor", "resume").to_string()
        } else {
            i18n.text("monitor", "pause").to_string()
        };
        let retry_cb = self.on_retry.clone();
        let phase_dot_color = match &state.phase {
            MonitorPhase::Connected => palette.success,
            MonitorPhase::Connecting | MonitorPhase::Checking { .. } => palette.warning,
            MonitorPhase::Failed { .. } | MonitorPhase::Unavailable { .. } => palette.danger,
            MonitorPhase::Paused | MonitorPhase::Closed => palette.ink_tertiary,
        };
        toolbar = toolbar
            .child(
                ui_button(gpui_kit::ElementId::Name(
                    format!("{id_prefix}-pause").into(),
                ))
                .ghost()
                .label(pause_label)
                .on_click(cx.listener(|view, _event, _window, cx| {
                    let currently_paused = view.state.paused
                        || view.state.user_paused
                        || matches!(view.state.phase, MonitorPhase::Paused);
                    let next_paused = !currently_paused;
                    view.state.user_paused = next_paused;
                    if let Some(handle) = &view.handle {
                        if next_paused {
                            handle.pause();
                        } else {
                            handle.resume();
                        }
                    } else {
                        view.state.paused = next_paused;
                    }
                    cx.notify();
                })),
            )
            .child(
                ui_button(gpui_kit::ElementId::Name(
                    format!("{id_prefix}-retry").into(),
                ))
                .ghost()
                .label(i18n.text("monitor", "retry").to_string())
                .on_click(move |_event, window, cx| retry_cb(window, cx)),
            )
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0)),
            )
            .child(
                h_flex()
                    .h(px(CONTROL_HEIGHT_PX))
                    .px(px(10.0))
                    .gap(px(6.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.pill)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .child(
                        div()
                            .w(px(7.0))
                            .h(px(7.0))
                            .rounded(px(RADIUS_PILL))
                            .bg(phase_dot_color),
                    )
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(palette.ink_primary)
                            .child(self.phase_label()),
                    ),
            );

        let points = chart_points(&state.history);
        let mut left_cards: Vec<AnyElement> = Vec::new();
        let mut right_cards: Vec<AnyElement> = Vec::new();

        // 1. Left: System & Load card (`one XL figure` = 1m load + `20px` gap to `15px` SubMetricRow).
        {
            let mut body = v_flex().gap(px(SPACE_XL));
            if let Some(sample) = &state.sample {
                body = body
                    .child(metric_xl(
                        format!("{:.2}", sample.system.load_one_min),
                        Some(format!(
                            "5m {:.2} · 15m {:.2}",
                            sample.system.load_five_min, sample.system.load_fifteen_min
                        )),
                        palette,
                    ))
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap(px(SPACE_XL))
                            .child(
                                v_flex()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(FONT_LABEL_PX))
                                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                                            .text_color(palette.ink_tertiary)
                                            .child(i18n.text("monitor", "host").to_uppercase()),
                                    )
                                    .child(render_redactable_text(
                                        &sample.system.hostname,
                                        self.privacy_redaction.hides_addresses(),
                                        FONT_METRIC_MD_PX,
                                        palette.ink_primary,
                                        true,
                                        palette,
                                    )),
                            )
                            .child(sub_metric(
                                i18n.text("monitor", "uptime"),
                                format_uptime(sample.system.uptime_secs),
                                palette,
                            ))
                            .when(sample.system.total_procs > 0, |row| {
                                row.child(sub_metric(
                                    i18n.text("monitor", "processes"),
                                    format!(
                                        "{}/{}",
                                        sample.system.running_procs, sample.system.total_procs
                                    ),
                                    palette,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_secondary)
                            .child(format!(
                                "{} · {}",
                                sample.system.os_release, sample.system.kernel_name
                            )),
                    );
            } else {
                body = body.child(
                    div()
                        .text_size(px(FONT_BODY_PX))
                        .text_color(palette.ink_tertiary)
                        .child("—"),
                );
            }
            left_cards.push(monitor_card(
                i18n.text("monitor", "system"),
                None,
                body.into_any_element(),
                palette,
            ));
        }

        // 2. Left: Processor card (`metric_xl` total + AreaChart + CoreTile 8/16 grid).
        {
            let mut body = v_flex().gap(px(SPACE_MD));
            let mut trailing_toggle: Option<AnyElement> = None;
            if let Some(sample) = &state.sample {
                let total_cores = sample.cpu.per_core.len();
                if total_cores > COLLAPSED_CORE_LIMIT {
                    let count_text = total_cores.to_string();
                    let toggle_label = if state.per_core_expanded {
                        i18n.text("monitor", "collapse_cores").to_string()
                    } else {
                        i18n.format("monitor", "show_all_cores", &[("count", &count_text)])
                    };
                    trailing_toggle = Some(
                        ui_button(ElementId::Name(format!("{id_prefix}-toggle-cores").into()))
                            .ghost()
                            .label(toggle_label)
                            .on_click(cx.listener(|view, _event, _window, cx| {
                                view.state.per_core_expanded = !view.state.per_core_expanded;
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }

                body = body.child(metric_xl(
                    format_percent(sample.cpu.total_percent),
                    Some(format!(
                        "user {:.0}% · sys {:.0}% · iowait {:.0}%",
                        sample.cpu.user_percent,
                        sample.cpu.system_percent,
                        sample.cpu.iowait_percent
                    )),
                    palette,
                ));
            }
            if !points.is_empty() {
                body = body.child(
                    div().w_full().h(px(110.0)).child(
                        AreaChart::new(points.clone())
                            .id(ElementId::Name(format!("{id_prefix}-cpu").into()))
                            .x(|point: &ChartPoint| point.index.to_string())
                            .y(|point: &ChartPoint| point.cpu)
                            .stroke(palette.accent)
                            .fill(palette.accent_fill)
                            .name(i18n.text("monitor", "cpu"))
                            .y_domain(0.0, 100.0)
                            .y_axis(true)
                            .y_tick_format(|value| format!("{value:.0}%"))
                            .tooltip_value(|_point, _series, value| format!("{value:.1}%").into())
                            .x_axis(false)
                            .appear(false),
                    ),
                );
            }
            if let Some(sample) = &state.sample
                && !sample.cpu.per_core.is_empty()
            {
                let total_cores = sample.cpu.per_core.len();
                let limit = if state.per_core_expanded {
                    total_cores
                } else {
                    COLLAPSED_CORE_LIMIT.min(total_cores)
                };
                let cols = core_tile_columns(limit);
                let visible_cores = &sample.cpu.per_core[..limit];

                let mut grid = v_flex().w_full().gap(px(SPACE_XS));
                for chunk in visible_cores.chunks(cols) {
                    let mut row = h_flex().w_full().gap(px(SPACE_XS));
                    for core in chunk {
                        let pct = f64::from(core.total_percent).clamp(0.0, 100.0);
                        let fill_color = palette.threshold_color(pct);
                        let label_ink = core_tile_label_ink(palette, pct);
                        let fill_fraction = (pct / 100.0) as f32;
                        row = row.child(
                            div()
                                .relative()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .h(px(34.0))
                                .rounded(px(RADIUS_SM))
                                .bg(palette.surface_sunken)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .absolute()
                                        .bottom(px(0.0))
                                        .left(px(0.0))
                                        .w_full()
                                        .bg(fill_color)
                                        .with_spring(
                                            ElementId::Name(
                                                format!(
                                                    "{id_prefix}-core-fill-{}",
                                                    core.core_index
                                                )
                                                .into(),
                                            ),
                                            SpringAnimation::new(spring_meter())
                                                .to(fill_fraction)
                                                .with_epsilon(0.002),
                                            |el, value| el.h(relative(value.clamp(0.0, 1.0))),
                                        ),
                                )
                                .child(
                                    v_flex()
                                        .relative()
                                        .size_full()
                                        .items_center()
                                        .justify_center()
                                        .font_family("JetBrains Mono")
                                        .child(
                                            div()
                                                .text_size(px(FONT_AXIS_PX))
                                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                .text_color(label_ink)
                                                .child(format!("{:.0}%", pct)),
                                        ),
                                ),
                        );
                    }
                    for _ in chunk.len()..cols {
                        row = row.child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .h(px(34.0)),
                        );
                    }
                    grid = grid.child(row);
                }
                body = body.child(
                    v_flex()
                        .gap(px(SPACE_XS))
                        .pt(px(SPACE_XS))
                        .child(
                            div()
                                .text_size(px(FONT_LABEL_PX))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(palette.ink_tertiary)
                                .child(i18n.text("monitor", "per_core").to_uppercase()),
                        )
                        .child(grid),
                );
            }
            left_cards.push(monitor_card(
                i18n.text("monitor", "cpu"),
                trailing_toggle,
                body.into_any_element(),
                palette,
            ));
        }

        // 3. Left: Memory card (`metric_xl` + SplitBar + AreaChart + `20px` gap to SubMetricRow).
        {
            let mut body = v_flex().gap(px(SPACE_MD));
            if let Some(sample) = &state.sample {
                let mem = &sample.memory;
                let used_pct = if mem.total_kib > 0 {
                    (mem.used_kib as f64 / mem.total_kib as f64) * 100.0
                } else {
                    0.0
                };
                let cache_kib = mem.cached_kib.saturating_add(mem.buffers_kib);
                let cache_pct = if mem.total_kib > 0 {
                    ((cache_kib as f64 / mem.total_kib as f64) * 100.0).min(100.0 - used_pct)
                } else {
                    0.0
                };
                let used_color = palette.threshold_color(used_pct);

                let (used_frac, cache_frac) = clamp_memory_bar_fractions(used_pct, cache_pct);

                body = body
                    .child(metric_xl(
                        format_kib(mem.used_kib),
                        Some(format!(
                            "/ {} ({})",
                            format_kib(mem.total_kib),
                            format_percent(used_pct as f32)
                        )),
                        palette,
                    ))
                    // 14px SplitBar (Used / Cache / Free track) with critically-damped springs.
                    // `cache` allows flex-shrink so opposite-direction spring retargeting never
                    // pushes the combined used+cache width past 100% of the track.
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(14.0))
                            .rounded(px(RADIUS_SM))
                            .bg(palette.surface_sunken)
                            .overflow_hidden()
                            .child(
                                div().h_full().flex_none().bg(used_color).with_spring(
                                    ElementId::Name(format!("{id_prefix}-mem-used-bar").into()),
                                    SpringAnimation::new(spring_meter())
                                        .to(used_frac)
                                        .with_epsilon(0.002),
                                    |el, value| el.w(relative(value.clamp(0.0, 1.0))),
                                ),
                            )
                            .child(
                                div()
                                    .h_full()
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .bg(palette.series_secondary)
                                    .with_spring(
                                        ElementId::Name(
                                            format!("{id_prefix}-mem-cache-bar").into(),
                                        ),
                                        SpringAnimation::new(spring_meter())
                                            .to(cache_frac)
                                            .with_epsilon(0.002),
                                        |el, value| el.w(relative(value.clamp(0.0, 1.0))),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(SPACE_MD))
                            .child(legend_dot(
                                used_color,
                                i18n.text("monitor", "used").to_string(),
                                palette,
                            ))
                            .child(legend_dot(
                                palette.series_secondary,
                                i18n.text("monitor", "cache").to_string(),
                                palette,
                            )),
                    );
            }
            if !points.is_empty() {
                body = body.child(
                    div().w_full().h(px(100.0)).child(
                        AreaChart::new(points.clone())
                            .id(ElementId::Name(format!("{id_prefix}-memory").into()))
                            .x(|point: &ChartPoint| point.index.to_string())
                            .y(|point: &ChartPoint| point.memory)
                            .stroke(palette.accent)
                            .fill(palette.accent_fill)
                            .name(i18n.text("monitor", "memory"))
                            .y_domain(0.0, 100.0)
                            .y_axis(true)
                            .y_tick_format(|value| format!("{value:.0}%"))
                            .tooltip_value(|_point, _series, value| format!("{value:.1}%").into())
                            .x_axis(false)
                            .appear(false),
                    ),
                );
            }
            if let Some(sample) = &state.sample {
                let mem = &sample.memory;
                let mut sub =
                    h_flex()
                        .w_full()
                        .pt(px(SPACE_XS))
                        .gap(px(SPACE_XL))
                        .child(sub_metric(
                            i18n.text("monitor", "available"),
                            format_kib(mem.available_kib),
                            palette,
                        ));
                if mem.swap_total_kib > 0 {
                    let swap_pct = (mem.swap_used_kib as f64 / mem.swap_total_kib as f64) * 100.0;
                    sub = sub.child(sub_metric(
                        i18n.text("monitor", "swap"),
                        format!(
                            "{} / {}",
                            format_kib(mem.swap_used_kib),
                            format_kib(mem.swap_total_kib)
                        ),
                        palette,
                    ));
                    body = body.child(sub).child(usage_bar(
                        format!("{id_prefix}-swap-bar"),
                        swap_pct,
                        palette.threshold_color(swap_pct),
                        palette,
                    ));
                } else {
                    body = body.child(sub);
                }
            }
            left_cards.push(monitor_card(
                i18n.text("monitor", "memory"),
                None,
                body.into_any_element(),
                palette,
            ));
        }

        // 4. Left: Disks card with `75%` warning / `90%` danger threshold bars.
        {
            let mut body = v_flex().gap(px(SPACE_MD));
            if let Some(sample) = &state.sample {
                for disk in &sample.disks {
                    let pct = f64::from(disk.used_percent);
                    let bar_color = palette.threshold_color(pct);
                    body = body.child(
                        v_flex()
                            .gap(px(SPACE_XS))
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_w(px(0.0))
                                    .justify_between()
                                    .items_center()
                                    .gap(px(SPACE_SM))
                                    .child(
                                        div()
                                            .flex_grow(1.0)
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .truncate()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(FONT_BODY_PX))
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(palette.ink_primary)
                                            .child(disk.mount_point.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .whitespace_nowrap()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(FONT_HELP_PX))
                                            .text_color(if pct >= 75.0 {
                                                bar_color
                                            } else {
                                                palette.ink_secondary
                                            })
                                            .child(format!(
                                                "{} / {} ({})",
                                                format_kib(disk.used_kib),
                                                format_kib(disk.total_kib),
                                                format_percent(disk.used_percent)
                                            )),
                                    ),
                            )
                            .child(usage_bar(
                                format!("{id_prefix}-disk-bar-{}", disk.mount_point),
                                pct,
                                bar_color,
                                palette,
                            )),
                    );
                }
            }
            left_cards.push(monitor_card(
                i18n.text("monitor", "disks"),
                None,
                body.into_any_element(),
                palette,
            ));
        }

        // 4b. Right: Optional Battery card (rendered only when the remote host reports a battery).
        if let Some(sample) = &state.sample
            && !sample.batteries.is_empty()
        {
            let multi_battery = sample.batteries.len() > 1;
            let header_trailing = if !multi_battery {
                sample.batteries.first().map(|bat| {
                    let color = battery_level_color(bat.percent, bat.state, palette);
                    let label = i18n.text("monitor", battery_state_locale_key(bat.state));
                    battery_status_badge(label, color, palette)
                })
            } else {
                None
            };

            let mut body = v_flex().gap(px(SPACE_MD));
            for (index, bat) in sample.batteries.iter().enumerate() {
                if index > 0 {
                    body = body.child(div().w_full().h(px(1.0)).bg(palette.hairline));
                }
                let pct = bat.percent.clamp(0.0, 100.0);
                let bar_color = battery_level_color(pct, bat.state, palette);
                let state_label = i18n.text("monitor", battery_state_locale_key(bat.state));
                let time_unit = bat
                    .time_remaining_mins
                    .filter(|mins| *mins > 0)
                    .map(|mins| {
                        let formatted = format_battery_duration(mins);
                        let key = if bat.state == BatteryState::Charging {
                            "battery_time_to_full"
                        } else {
                            "battery_time_left"
                        };
                        i18n.format("monitor", key, &[("time", &formatted)])
                    });

                let mut bat_box = v_flex().gap(px(SPACE_SM));
                if multi_battery {
                    bat_box = bat_box.child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap(px(SPACE_SM))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(FONT_HELP_PX))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(palette.ink_primary)
                                    .child(bat.name.clone()),
                            )
                            .child(battery_status_badge(state_label, bar_color, palette)),
                    );
                }
                bat_box = bat_box
                    .child(metric_xl(format!("{pct:.0}%"), time_unit, palette))
                    .child(usage_bar(
                        format!("{id_prefix}-battery-bar-{}", bat.name),
                        f64::from(pct),
                        bar_color,
                        palette,
                    ));

                let mut sub_row = h_flex()
                    .w_full()
                    .flex_wrap()
                    .pt(px(SPACE_XXS))
                    .gap(px(SPACE_XL));
                let mut has_sub_metrics = false;
                if let Some(watts) = bat.power_watts.filter(|w| w.is_finite() && *w > 0.0) {
                    sub_row = sub_row.child(sub_metric(
                        i18n.text("monitor", "battery_power"),
                        format!("{watts:.1} W"),
                        palette,
                    ));
                    has_sub_metrics = true;
                }
                if let Some(health) = bat.health_percent.filter(|h| h.is_finite() && *h > 0.0) {
                    sub_row = sub_row.child(sub_metric(
                        i18n.text("monitor", "battery_health"),
                        format!("{:.0}%", health.clamp(0.0, 100.0)),
                        palette,
                    ));
                    has_sub_metrics = true;
                }
                if let Some(cycles) = bat.cycle_count.filter(|c| *c > 0) {
                    sub_row = sub_row.child(sub_metric(
                        i18n.text("monitor", "battery_cycles"),
                        cycles.to_string(),
                        palette,
                    ));
                    has_sub_metrics = true;
                }
                if has_sub_metrics {
                    bat_box = bat_box.child(sub_row);
                }
                body = body.child(bat_box);
            }

            right_cards.push(monitor_card(
                i18n.text("monitor", "battery"),
                header_trailing,
                body.into_any_element(),
                palette,
            ));
        }

        // 5. Right: Network card (two-series `accent` TX + `series_secondary` RX + `15%` peak headroom).
        {
            let mut body = v_flex().gap(px(SPACE_MD));
            let rx_color = palette.series_secondary;
            let tx_color = palette.accent;
            let net_values: Vec<f64> = points.iter().flat_map(|p| [p.rx, p.tx]).collect();
            let peak_bps = net_values
                .iter()
                .copied()
                .filter(|v| v.is_finite() && *v > 0.0)
                .fold(0.0_f64, f64::max);
            let headroom_max = compute_chart_headroom_max(&net_values);

            let peak_hint = Some(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(FONT_AXIS_PX))
                    .text_color(palette.ink_tertiary)
                    .child(format!(
                        "{} {}",
                        i18n.text("monitor", "peak_label"),
                        format_rate(peak_bps)
                    ))
                    .into_any_element(),
            );

            if let Some(sample) = &state.sample {
                let total_rx: f64 = sample
                    .network
                    .iter()
                    .map(|n| n.rx_bytes_per_sec.max(0.0))
                    .sum();
                let total_tx: f64 = sample
                    .network
                    .iter()
                    .map(|n| n.tx_bytes_per_sec.max(0.0))
                    .sum();
                body = body.child(metric_xl(
                    format!("↓ {}", format_rate(total_rx)),
                    Some(format!("↑ {}", format_rate(total_tx))),
                    palette,
                ));
            }

            if !points.is_empty() {
                body = body.child(
                    div().w_full().h(px(116.0)).child(
                        AreaChart::new(points.clone())
                            .id(ElementId::Name(format!("{id_prefix}-network").into()))
                            .x(|point: &ChartPoint| point.index.to_string())
                            .y(|point: &ChartPoint| point.rx)
                            .stroke(rx_color)
                            .fill(palette.series_secondary_fill)
                            .name(i18n.text("monitor", "rx"))
                            .y(|point: &ChartPoint| point.tx)
                            .stroke(tx_color)
                            .fill(palette.accent_fill)
                            .name(i18n.text("monitor", "tx"))
                            .y_domain(0.0, headroom_max)
                            .y_axis(true)
                            .y_tick_format(format_rate)
                            .tooltip_value(|_point, _series, value| format_rate(value).into())
                            .x_axis(false)
                            .appear(false),
                    ),
                );
            }
            body = body.child(
                h_flex()
                    .gap(px(SPACE_MD))
                    .child(legend_dot(
                        rx_color,
                        i18n.text("monitor", "rx").to_string(),
                        palette,
                    ))
                    .child(legend_dot(
                        tx_color,
                        i18n.text("monitor", "tx").to_string(),
                        palette,
                    )),
            );
            if let Some(sample) = &state.sample {
                for entry in &sample.network {
                    body = body.child(
                        h_flex()
                            .w_full()
                            .min_w(px(0.0))
                            .gap(px(SPACE_SM))
                            .justify_between()
                            .items_center()
                            .py(px(2.0))
                            .border_t(px(1.0))
                            .border_color(palette.hairline)
                            .child(
                                div()
                                    .flex_grow(1.0)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_primary)
                                    .child(entry.interface.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(FONT_HELP_PX))
                                    .text_color(palette.ink_secondary)
                                    .child(format!(
                                        "↓ {}  ↑ {}",
                                        format_rate(entry.rx_bytes_per_sec),
                                        format_rate(entry.tx_bytes_per_sec)
                                    )),
                            ),
                    );
                }
            }
            right_cards.push(monitor_card(
                i18n.text("monitor", "network"),
                peak_hint,
                body.into_any_element(),
                palette,
            ));
        }

        // 6. Right: Top Processes card (fixed right-aligned CPU 52px / Memory 72px columns).
        {
            let sort_controls = h_flex()
                .gap(px(SPACE_XS))
                .child(
                    ui_button(gpui_kit::ElementId::Name(
                        format!("{id_prefix}-procs-cpu").into(),
                    ))
                    .label(i18n.text("monitor", "by_cpu"))
                    .when(!state.sort_by_memory, ButtonVariants::primary)
                    .when(state.sort_by_memory, ButtonVariants::ghost)
                    .on_click(cx.listener(|view, _event, _window, cx| {
                        view.state.sort_by_memory = false;
                        cx.notify();
                    })),
                )
                .child(
                    ui_button(gpui_kit::ElementId::Name(
                        format!("{id_prefix}-procs-memory").into(),
                    ))
                    .label(i18n.text("monitor", "by_memory"))
                    .when(state.sort_by_memory, ButtonVariants::primary)
                    .when(!state.sort_by_memory, ButtonVariants::ghost)
                    .on_click(cx.listener(|view, _event, _window, cx| {
                        view.state.sort_by_memory = true;
                        cx.notify();
                    })),
                )
                .into_any_element();

            let mut body = v_flex().w_full().min_w(px(0.0)).gap(px(2.0));
            if let Some(sample) = &state.sample {
                body = body.child(
                    h_flex()
                        .w_full()
                        .min_w(px(0.0))
                        .pb(px(6.0))
                        .gap(px(SPACE_SM))
                        .items_center()
                        .border_b(px(1.0))
                        .border_color(palette.hairline)
                        .child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .flex_basis(relative(0.0))
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .text_size(px(FONT_LABEL_PX))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(palette.ink_tertiary)
                                .child(i18n.text("monitor", "command").to_uppercase()),
                        )
                        .child(
                            div()
                                .w(px(52.0))
                                .flex_none()
                                .flex()
                                .justify_end()
                                .text_size(px(FONT_LABEL_PX))
                                .font_weight(if !state.sort_by_memory {
                                    gpui_kit::FontWeight::BOLD
                                } else {
                                    gpui_kit::FontWeight::MEDIUM
                                })
                                .text_color(if !state.sort_by_memory {
                                    palette.ink_primary
                                } else {
                                    palette.ink_tertiary
                                })
                                .child(i18n.text("monitor", "cpu").to_uppercase()),
                        )
                        .child(
                            div()
                                .w(px(72.0))
                                .flex_none()
                                .flex()
                                .justify_end()
                                .text_size(px(FONT_LABEL_PX))
                                .font_weight(if state.sort_by_memory {
                                    gpui_kit::FontWeight::BOLD
                                } else {
                                    gpui_kit::FontWeight::MEDIUM
                                })
                                .text_color(if state.sort_by_memory {
                                    palette.ink_primary
                                } else {
                                    palette.ink_tertiary
                                })
                                .child(i18n.text("monitor", "memory").to_uppercase()),
                        ),
                );
                let processes = if state.sort_by_memory {
                    &sample.processes.by_memory
                } else {
                    &sample.processes.by_cpu
                };
                for process in processes {
                    let cpu_text = process
                        .cpu_percent
                        .map(format_unclamped_percent)
                        .unwrap_or_else(|| "—".to_string());
                    let mem_text = process
                        .resident_kib
                        .map(format_kib)
                        .or_else(|| process.memory_percent.map(format_percent))
                        .unwrap_or_else(|| "—".to_string());
                    body = body.child(
                        h_flex()
                            .w_full()
                            .min_w(px(0.0))
                            .min_h(px(30.0))
                            .py(px(4.0))
                            .gap(px(SPACE_SM))
                            .items_center()
                            .border_b(px(1.0))
                            .border_color(palette.hairline)
                            .child(
                                v_flex()
                                    .flex_grow(1.0)
                                    .flex_shrink(1.0)
                                    .flex_basis(relative(0.0))
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(FONT_HELP_PX))
                                            .text_color(palette.ink_primary)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .truncate()
                                            .child(process.command.clone()),
                                    )
                                    .when(show_user_pid, |col| {
                                        col.child(
                                            div()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(FONT_AXIS_PX))
                                                .text_color(palette.ink_secondary)
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .truncate()
                                                .child(format!(
                                                    "{} · {}",
                                                    process.user, process.pid
                                                )),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .w(px(52.0))
                                    .flex_none()
                                    .flex()
                                    .justify_end()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(FONT_HELP_PX))
                                    .font_weight(if !state.sort_by_memory {
                                        gpui_kit::FontWeight::SEMIBOLD
                                    } else {
                                        gpui_kit::FontWeight::NORMAL
                                    })
                                    .text_color(if !state.sort_by_memory {
                                        palette.ink_primary
                                    } else {
                                        palette.ink_secondary
                                    })
                                    .child(cpu_text),
                            )
                            .child(
                                div()
                                    .w(px(72.0))
                                    .flex_none()
                                    .flex()
                                    .justify_end()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(FONT_HELP_PX))
                                    .font_weight(if state.sort_by_memory {
                                        gpui_kit::FontWeight::SEMIBOLD
                                    } else {
                                        gpui_kit::FontWeight::NORMAL
                                    })
                                    .text_color(if state.sort_by_memory {
                                        palette.ink_primary
                                    } else {
                                        palette.ink_secondary
                                    })
                                    .child(mem_text),
                            ),
                    );
                }
            }
            right_cards.push(monitor_card(
                i18n.text("monitor", "top_processes"),
                Some(sort_controls),
                body.into_any_element(),
                palette,
            ));
        }

        // 7. Right: NVIDIA GPU card (GPU `accent` + VRAM `series_secondary` thresholded bars + explicit status).
        {
            let mut body = v_flex().gap(px(SPACE_MD));
            let mut driver_badge: Option<AnyElement> = None;
            match state.sample.as_ref().map(|sample| &sample.gpu) {
                None => {
                    body = body.child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_tertiary)
                            .child(i18n.text("monitor", "gpu_waiting").to_string()),
                    );
                }
                Some(GpuStatus::Probing) => {
                    body = body.child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_tertiary)
                            .child(i18n.text("monitor", "gpu_probing").to_string()),
                    );
                }
                Some(GpuStatus::Available {
                    driver_version,
                    devices,
                }) => {
                    driver_badge = Some(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(FONT_AXIS_PX))
                            .text_color(palette.ink_tertiary)
                            .child(format!(
                                "{} {driver_version}",
                                i18n.text("monitor", "driver")
                            ))
                            .into_any_element(),
                    );
                    let multi_gpu = devices.len() > 1;
                    for (device_index, device) in devices.iter().enumerate() {
                        if multi_gpu && device_index > 0 {
                            body = body.child(div().w_full().h(px(1.0)).bg(palette.hairline));
                        }
                        if multi_gpu {
                            let mut compact = v_flex().w_full().gap(px(5.0)).child(
                                div()
                                    .text_size(px(FONT_TITLE_PX))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(palette.ink_primary)
                                    .child(format!("→ {}", device.name)),
                            );
                            if let Some(util) = device.gpu_utilization_percent {
                                let util_f = f64::from(util);
                                compact = compact.child(compact_gpu_meter_row(
                                    format!("{id_prefix}-gpu-compact-util-{device_index}"),
                                    "GPU",
                                    util_f,
                                    palette.threshold_color(util_f),
                                    palette,
                                ));
                            }
                            if let (Some(used), Some(total)) =
                                (device.memory_used_mib, device.memory_total_mib)
                            {
                                let vram_pct = if total > 0 {
                                    (used as f64 / total as f64) * 100.0
                                } else {
                                    0.0
                                };
                                let vram_color = if vram_pct >= 75.0 {
                                    palette.threshold_color(vram_pct)
                                } else {
                                    palette.series_secondary
                                };
                                compact = compact.child(compact_gpu_meter_row(
                                    format!("{id_prefix}-gpu-compact-vram-{device_index}"),
                                    "VRAM",
                                    vram_pct,
                                    vram_color,
                                    palette,
                                ));
                            }
                            let mut meta_parts: Vec<String> = Vec::new();
                            if let Some(temp) = device.temperature_celsius {
                                meta_parts.push(format!("{temp}°C"));
                            }
                            if let Some(fan) = device.fan_speed_percent {
                                meta_parts.push(format!("{}: {fan}%", i18n.text("monitor", "fan")));
                            }
                            if let (Some(used), Some(total)) =
                                (device.memory_used_mib, device.memory_total_mib)
                            {
                                meta_parts.push(format!("{used} / {total} MiB"));
                            }
                            if !meta_parts.is_empty() {
                                compact = compact.child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(FONT_AXIS_PX))
                                        .text_color(palette.ink_tertiary)
                                        .child(meta_parts.join("  ·  ")),
                                );
                            }
                            body = body.child(compact);
                            continue;
                        }
                        let mut dev_box = v_flex().gap(px(SPACE_SM)).child(
                            div()
                                .text_size(px(FONT_TITLE_PX))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(palette.ink_primary)
                                .child(device.name.clone()),
                        );
                        if let Some(util) = device.gpu_utilization_percent {
                            let util_f = f64::from(util);
                            dev_box = dev_box
                                .child(metric_xl(
                                    format_percent(util),
                                    device.temperature_celsius.map(|t| format!("{t}°C")),
                                    palette,
                                ))
                                .child(usage_bar(
                                    format!("{id_prefix}-gpu-util-{device_index}"),
                                    util_f,
                                    palette.threshold_color(util_f),
                                    palette,
                                ));
                        }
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
                            dev_box = dev_box.child(
                                div().w_full().h(px(90.0)).child(
                                    LineChart::new(gpu_points)
                                        .id(ElementId::Name(
                                            format!("{id_prefix}-gpu-{device_index}").into(),
                                        ))
                                        .x(|point: &(usize, f64)| point.0.to_string())
                                        .y(|point: &(usize, f64)| point.1)
                                        .name(i18n.text("monitor", "gpu"))
                                        .y_domain(0.0, 100.0)
                                        .y_axis(true)
                                        .y_tick_format(|value| format!("{value:.0}%"))
                                        .tooltip_value(|_point, value| {
                                            format!("{value:.1}%").into()
                                        })
                                        .x_axis(false)
                                        .appear(false),
                                ),
                            );
                        }
                        if let (Some(used), Some(total)) =
                            (device.memory_used_mib, device.memory_total_mib)
                        {
                            let vram_pct = if total > 0 {
                                (used as f64 / total as f64) * 100.0
                            } else {
                                0.0
                            };
                            let vram_color = if vram_pct >= 75.0 {
                                palette.threshold_color(vram_pct)
                            } else {
                                palette.series_secondary
                            };
                            dev_box = dev_box
                                .child(
                                    h_flex()
                                        .w_full()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(FONT_HELP_PX))
                                                .text_color(palette.ink_secondary)
                                                .child(i18n.text("monitor", "vram").to_string()),
                                        )
                                        .child(
                                            div()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(FONT_HELP_PX))
                                                .text_color(palette.ink_primary)
                                                .child(format!("{used} MiB / {total} MiB")),
                                        ),
                                )
                                .child(usage_bar(
                                    format!("{id_prefix}-gpu-vram-{device_index}"),
                                    vram_pct,
                                    vram_color,
                                    palette,
                                ));
                        }
                        if let Some(fan) = device.fan_speed_percent {
                            dev_box = dev_box.child(sub_metric(
                                i18n.text("monitor", "fan"),
                                format!("{fan}%"),
                                palette,
                            ));
                        }
                        body = body.child(dev_box);
                    }
                }
                Some(GpuStatus::Error { message }) => {
                    body = body.child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.danger)
                            .child(i18n.format(
                                "monitor",
                                "failed_message",
                                &[("message", message)],
                            )),
                    );
                }
                Some(GpuStatus::Unavailable) => {
                    body = body.child(
                        div()
                            .text_size(px(FONT_HELP_PX))
                            .text_color(palette.ink_tertiary)
                            .child(i18n.text("monitor", "no_gpu").to_string()),
                    );
                }
            }
            right_cards.push(monitor_card(
                i18n.text("monitor", "gpu"),
                driver_badge,
                body.into_any_element(),
                palette,
            ));
        }

        let mut dashboard = v_flex()
            .w_full()
            .min_w(px(0.0))
            .p(px(SPACE_LG))
            .gap(px(SPACE_LG))
            .bg(palette.window)
            .child(toolbar);
        if wide {
            let mut left = v_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .min_w(px(0.0))
                .gap(px(SPACE_LG));
            for card in left_cards {
                left = left.child(card);
            }
            let mut right = v_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .min_w(px(0.0))
                .gap(px(SPACE_LG));
            for card in right_cards {
                right = right.child(card);
            }
            dashboard = dashboard.child(
                h_flex()
                    .w_full()
                    .min_w(px(0.0))
                    .gap(px(SPACE_LG))
                    .items_start()
                    .child(left)
                    .child(right),
            );
        } else {
            let mut column = v_flex().w_full().min_w(px(0.0)).gap(px(SPACE_LG));
            for card in left_cards.into_iter().chain(right_cards) {
                column = column.child(card);
            }
            dashboard = dashboard.child(column);
        }

        let width_cell = self.last_pane_width.clone();
        let view_weak = cx.entity().downgrade();
        v_flex()
            .size_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .bg(palette.window)
            .on_children_prepainted(move |children_bounds, window, _cx| {
                if let Some(bounds) = children_bounds.first() {
                    let measured = f32::from(bounds.size.width);
                    if measured > 0.0 {
                        width_cell.set(measured);
                        if MonitorLayoutTier::from_width(measured) != layout_tier {
                            let weak = view_weak.clone();
                            window.on_next_frame(move |_window, cx| {
                                drop(weak.update(cx, |_view, view_cx| view_cx.notify()));
                            });
                        }
                    }
                }
            })
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .w_full()
                    .min_w(px(0.0))
                    .child(dashboard)
                    .overflow_y_scrollbar(),
            )
            .into_any_element()
    }
}

/// Clamp `(used_pct, cache_pct)` into `[0.0, 1.0]` bar fractions such that `used + cache <= 1.0`.
pub fn clamp_memory_bar_fractions(used_pct: f64, cache_pct: f64) -> (f32, f32) {
    let used = (used_pct / 100.0).clamp(0.0, 1.0) as f32;
    let remaining = (1.0 - used).max(0.0);
    let cache = ((cache_pct / 100.0).clamp(0.0, 1.0) as f32).min(remaining);
    (used, cache)
}

#[cfg(test)]
mod tests {
    use domain::model::MonitorHistoryPoint;
    use monitor::MonitorEvent;

    use super::*;
    use crate::theme::contrast_ratio;

    fn event(phase: MonitorPhase) -> MonitorEvent {
        MonitorEvent {
            phase,
            sample: None,
            history: Vec::new(),
        }
    }

    #[test]
    fn wide_layout_breakpoint_follows_pane_width() {
        assert_eq!(
            MonitorLayoutTier::from_width(599.0),
            MonitorLayoutTier::Compact
        );
        assert!(!MonitorLayoutTier::from_width(599.0).shows_process_meta());
        assert_eq!(
            MonitorLayoutTier::from_width(600.0),
            MonitorLayoutTier::Medium
        );
        assert!(MonitorLayoutTier::from_width(600.0).shows_process_meta());
        assert!(!MonitorLayoutTier::from_width(620.0).is_wide());
        assert!(!MonitorLayoutTier::from_width(759.9).is_wide());
        assert_eq!(
            MonitorLayoutTier::from_width(760.0),
            MonitorLayoutTier::Wide
        );
        assert!(MonitorLayoutTier::from_width(760.0).is_wide());
        assert!(MonitorLayoutTier::from_width(1024.0).is_wide());
    }

    #[test]
    fn core_tile_columns_uses_8_up_to_16_and_16_above() {
        assert_eq!(core_tile_columns(4), 8);
        assert_eq!(core_tile_columns(8), 8);
        assert_eq!(core_tile_columns(16), 8);
        assert_eq!(core_tile_columns(17), 16);
        assert_eq!(core_tile_columns(32), 16);
    }

    #[test]
    fn core_tile_high_fill_ink_meets_wcag_aa_contrast_across_themes_and_thresholds() {
        for palette in [UiPalette::light(), UiPalette::dark()] {
            // Below or at 70% keeps normal primary ink over sunken well.
            assert_eq!(core_tile_label_ink(palette, 45.0), palette.ink_primary);
            assert_eq!(core_tile_label_ink(palette, 70.0), palette.ink_primary);

            // Above 70% selects WCAG AA contrasting ink for accent, warning (>=75%), and danger (>=90%).
            for pct in [71.0, 75.0, 82.0, 90.0, 98.0] {
                let fill = palette.threshold_color(pct);
                let ink = core_tile_label_ink(palette, pct);
                let ratio = contrast_ratio(ink, fill);
                assert!(
                    ratio >= 4.5,
                    "expected >= 4.5:1 contrast for pct={pct} dark={} got {ratio:.2}",
                    palette.is_dark
                );
            }
        }
    }

    #[test]
    fn chart_peak_headroom_adds_15_percent_and_guards_zero() {
        assert_eq!(compute_chart_headroom_max(&[]), 1.0);
        assert_eq!(compute_chart_headroom_max(&[0.0, -5.0, f64::NAN]), 1.0);
        let max_val = compute_chart_headroom_max(&[10.0, 100.0, 42.0]);
        assert!((max_val - 115.0).abs() < 1e-6);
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
        assert_eq!(format_unclamped_percent(250.4), "250.4%");
        assert_eq!(monitor_interval_presets(2), vec![1, 2, 5, 10]);
        assert_eq!(monitor_interval_presets(30), vec![1, 2, 5, 10, 30]);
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

    #[test]
    fn memory_bar_fractions_clamp_used_and_bound_cache_to_remaining_track() {
        let (used, cache) = clamp_memory_bar_fractions(45.0, 30.0);
        assert!((used - 0.45).abs() < 1e-6);
        assert!((cache - 0.30).abs() < 1e-6);
        assert!(used + cache <= 1.0);

        // If reported used + cache exceeds 100%, cache is bounded to remaining track width.
        let (used_hi, cache_hi) = clamp_memory_bar_fractions(85.0, 40.0);
        assert!((used_hi - 0.85).abs() < 1e-6);
        assert!((cache_hi - 0.15).abs() < 1e-6);
        assert!((used_hi + cache_hi - 1.0).abs() < 1e-6);

        // Negative / out-of-range inputs are safely clamped.
        assert_eq!(clamp_memory_bar_fractions(-10.0, 150.0), (0.0, 1.0));
        assert_eq!(clamp_memory_bar_fractions(120.0, 20.0), (1.0, 0.0));
    }

    #[test]
    fn battery_helpers_format_duration_and_apply_inverted_thresholds() {
        assert_eq!(format_battery_duration(45), "45m");
        assert_eq!(format_battery_duration(60), "1h 00m");
        assert_eq!(format_battery_duration(125), "2h 05m");

        for palette in [UiPalette::light(), UiPalette::dark()] {
            // Charging and Full always render green even at low charge levels.
            assert_eq!(
                battery_level_color(10.0, BatteryState::Charging, palette),
                palette.success
            );
            assert_eq!(
                battery_level_color(100.0, BatteryState::Full, palette),
                palette.success
            );
            // Discharging / NotCharging use inverted low-battery thresholds.
            assert_eq!(
                battery_level_color(12.0, BatteryState::Discharging, palette),
                palette.danger
            );
            assert_eq!(
                battery_level_color(15.0, BatteryState::Discharging, palette),
                palette.danger
            );
            assert_eq!(
                battery_level_color(25.0, BatteryState::Discharging, palette),
                palette.warning
            );
            assert_eq!(
                battery_level_color(30.0, BatteryState::Discharging, palette),
                palette.warning
            );
            assert_eq!(
                battery_level_color(60.0, BatteryState::NotCharging, palette),
                palette.success
            );
            assert_eq!(
                battery_level_color(85.0, BatteryState::Discharging, palette),
                palette.success
            );
        }
    }
}
