//! Custom GPU-rendered terminal view with Vietnamese/Unicode IME composition,
//! mouse selection, copy/paste protection, scrollback wheel, and dynamic PTY resize.

use std::ops::Range;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::{
    App, Bounds, ClipboardItem, Context, Element, ElementId, ElementInputHandler,
    EntityInputHandler, FocusHandle, Focusable, Font, FontFallbacks, FontStyle, FontWeight,
    GlobalElementId, Hsla, InspectorElementId, InteractiveElement, IntoElement, KeyDownEvent,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, Render, ScrollDelta, ScrollEvent, SharedString, Size, Style, Styled, Task, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, Window, fill, point, px, size,
};
use terminal::{
    RgbColor, SearchQuery, TerminalCursorShape, TerminalEngine, TerminalFrameSnapshot, TerminalKey,
    TerminalKeyEvent,
};
use tokio::sync::mpsc;

use crate::app::state::TerminalInputCommand;
use crate::theme::fonts::{is_nerd_font_family, is_nerd_font_symbol_char};
use crate::theme::{SYMBOLS_NERD_FONT_FAMILY, UiPalette, rgb_u8_to_hsla};

/// Callback invoked when the user pastes clipboard text that requires guard checking.
pub type PasteHandler = Arc<dyn Fn(String, &mut Window, &mut App) + 'static>;

/// Callback invoked when `Ctrl+Shift+F` toggles the scrollback search bar.
pub type ToggleSearchHandler = Arc<dyn Fn(&mut Window, &mut App) + 'static>;

/// Debounce interval for coalescing transient terminal PTY resize events while the sidebar
/// glides via spring or while the user drags a window/sidebar edge.
pub const TERMINAL_RESIZE_DEBOUNCE_MS: u64 = 90;

/// Resize decision produced during [`TerminalCanvasElement::prepaint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeAction {
    /// Grid matches active engine dimensions (or identical debounced resize is already armed).
    None,
    /// First layout pass of a newly mounted terminal: apply immediately before painting.
    ApplyImmediately { cols: u16, rows: u16 },
    /// Transient resize after initial mount: coalesce and apply once bounds settle.
    ScheduleDebounced { cols: u16, rows: u16 },
    /// Bounds reverted to the active engine grid before the debounce timer elapsed.
    CancelPending,
}

fn send_current_dimensions_on_channel(
    dims: (u16, u16),
    input_tx: &mpsc::UnboundedSender<TerminalInputCommand>,
) -> bool {
    let (cols, rows) = dims;
    if cols == 0 || rows == 0 {
        return false;
    }
    input_tx
        .send(TerminalInputCommand::Resize { cols, rows })
        .is_ok()
}

/// Decide how to handle a measured `(cols, rows)` grid against active engine dimensions.
pub fn plan_terminal_resize(
    initial_resize_applied: bool,
    current: (u16, u16),
    measured: (u16, u16),
    pending: Option<(u16, u16)>,
) -> ResizeAction {
    if measured == current {
        if pending.is_some() {
            ResizeAction::CancelPending
        } else {
            ResizeAction::None
        }
    } else if !initial_resize_applied {
        ResizeAction::ApplyImmediately {
            cols: measured.0,
            rows: measured.1,
        }
    } else if pending == Some(measured) {
        ResizeAction::None
    } else {
        ResizeAction::ScheduleDebounced {
            cols: measured.0,
            rows: measured.1,
        }
    }
}

#[derive(Default)]
struct ResizeTracker {
    initial_applied: bool,
    pending: Option<(u16, u16)>,
}

/// Interactive GPUI entity rendering one terminal tab on the GPU.
pub struct TerminalView {
    pub tab_id: u64,
    engine: Arc<Mutex<TerminalEngine>>,
    input_tx: mpsc::UnboundedSender<TerminalInputCommand>,
    resize_tracker: Arc<Mutex<ResizeTracker>>,
    resize_tx: mpsc::UnboundedSender<Option<(u16, u16)>>,
    _resize_listener_task: Task<()>,
    pending_resize_task: Option<Task<()>>,
    font_family: SharedString,
    font_fallbacks: Option<FontFallbacks>,
    font_size: f32,
    focus_handle: FocusHandle,
    marked_text: Option<String>,
    last_bounds: Option<Bounds<Pixels>>,
    last_cell_size: Size<Pixels>,
    last_grid_dims: (usize, usize),
    last_cursor_cell: Option<(usize, usize)>,
    selecting: bool,
    selection_anchor: Option<(usize, usize)>,
    on_paste: PasteHandler,
    on_toggle_search: ToggleSearchHandler,
    active_search_match: Option<terminal::SearchMatch>,
    scrolled_up_template: String,
}

const CANVAS_PADDING_PX: f32 = 8.0;

impl TerminalView {
    /// Construct a new GPU terminal view bound to `engine` and `input_tx`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tab_id: u64,
        engine: Arc<Mutex<TerminalEngine>>,
        input_tx: mpsc::UnboundedSender<TerminalInputCommand>,
        font_family: String,
        font_fallbacks: Option<FontFallbacks>,
        font_size: f32,
        scrolled_up_template: String,
        on_paste: PasteHandler,
        on_toggle_search: ToggleSearchHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let (resize_tx, mut resize_rx) = mpsc::unbounded_channel::<Option<(u16, u16)>>();
        let resize_listener_task = cx.spawn(async move |this, cx| {
            while let Some(request) = resize_rx.recv().await {
                if this
                    .update(cx, |view, cx| match request {
                        Some((cols, rows)) => view.schedule_debounced_resize(cols, rows, cx),
                        None => view.pending_resize_task = None,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            tab_id,
            engine,
            input_tx,
            resize_tracker: Arc::new(Mutex::new(ResizeTracker::default())),
            resize_tx,
            _resize_listener_task: resize_listener_task,
            pending_resize_task: None,
            font_family: SharedString::from(font_family),
            font_fallbacks,
            font_size,
            focus_handle: cx.focus_handle(),
            marked_text: None,
            last_bounds: None,
            last_cell_size: size(px(8.0), px(18.0)),
            last_grid_dims: (100, 30),
            last_cursor_cell: None,
            selecting: false,
            selection_anchor: None,
            on_paste,
            on_toggle_search,
            active_search_match: None,
            scrolled_up_template,
        }
    }

    fn schedule_debounced_resize(&mut self, cols: u16, rows: u16, cx: &mut Context<Self>) {
        self.pending_resize_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(TERMINAL_RESIZE_DEBOUNCE_MS))
                .await;
            drop(this.update(cx, |view, cx| {
                view.commit_debounced_resize(cols, rows, cx);
            }));
        }));
    }

    fn commit_debounced_resize(&mut self, cols: u16, rows: u16, cx: &mut Context<Self>) {
        self.pending_resize_task = None;
        let should_apply = self
            .resize_tracker
            .lock()
            .map(|mut tracker| {
                if tracker.pending == Some((cols, rows)) {
                    tracker.pending = None;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if !should_apply {
            return;
        }
        let resized = self
            .engine
            .lock()
            .map(|mut guard| {
                if guard.dimensions() != (cols, rows) {
                    guard.resize(cols, rows);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if resized {
            drop(
                self.input_tx
                    .send(TerminalInputCommand::Resize { cols, rows }),
            );
            cx.notify();
        }
    }

    /// Replace the outgoing input/resize channel after reconnecting an existing terminal tab.
    pub fn set_input_tx(
        &mut self,
        input_tx: mpsc::UnboundedSender<TerminalInputCommand>,
        cx: &mut Context<Self>,
    ) {
        self.input_tx = input_tx;
        if let Ok(mut tracker) = self.resize_tracker.lock() {
            tracker.initial_applied = false;
            tracker.pending = None;
        }
        if let Ok(engine) = self.engine.lock() {
            send_current_dimensions_on_channel(engine.dimensions(), &self.input_tx);
        }
        cx.notify();
    }

    /// Update the localized template shown when scrolled above the bottom of history.
    pub fn set_scrolled_up_template(&mut self, template: String, cx: &mut Context<Self>) {
        self.scrolled_up_template = template;
        cx.notify();
    }

    /// Focus this terminal view so keyboard and IME input go directly to the shell.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus_handle, cx);
    }

    /// Highlight and scroll to the requested scrollback search match.
    pub fn focus_search_match(
        &mut self,
        target: Option<terminal::SearchMatch>,
        cx: &mut Context<Self>,
    ) {
        self.active_search_match = target.clone();
        if let Some(matched) = target
            && let Ok(mut guard) = self.engine.lock()
        {
            guard.scroll_to_bottom();
            if matched.line < 0 {
                let (_, rows) = guard.dimensions();
                guard.scroll_display((-matched.line).saturating_add((rows / 2) as i32));
            }
        }
        cx.notify();
    }

    /// Update terminal font family, Nerd Font / monospace fallback stack, and point size live
    /// without dropping the active SSH or local shell session.
    pub fn update_font(
        &mut self,
        font_family: String,
        font_fallbacks: Option<FontFallbacks>,
        font_size: f32,
        cx: &mut Context<Self>,
    ) {
        self.font_family = SharedString::from(font_family);
        self.font_fallbacks = font_fallbacks;
        self.font_size = font_size;
        cx.notify();
    }

    /// Run a scrollback search directly against the backing engine.
    pub fn search(&self, query: &str) -> Vec<terminal::SearchMatch> {
        self.engine
            .lock()
            .map(|guard| guard.search(&SearchQuery::new(query, false)))
            .unwrap_or_default()
    }

    fn send_bytes(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            drop(self.input_tx.send(TerminalInputCommand::Bytes(bytes)));
        }
    }

    fn point_to_cell(&self, position: Point<Pixels>) -> (usize, usize) {
        let Some(bounds) = self.last_bounds else {
            return (0, 0);
        };
        let cell_w = f32::from(self.last_cell_size.width).max(1.0);
        let cell_h = f32::from(self.last_cell_size.height).max(1.0);
        let rel_x = (f32::from(position.x) - f32::from(bounds.origin.x)).max(0.0);
        let rel_y = (f32::from(position.y) - f32::from(bounds.origin.y)).max(0.0);
        let max_col = self.last_grid_dims.0.saturating_sub(1);
        let max_row = self.last_grid_dims.1.saturating_sub(1);
        (
            ((rel_x / cell_w) as usize).min(max_col),
            ((rel_y / cell_h) as usize).min(max_row),
        )
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // When an IME composition is active, let the OS input handler commit marked text.
        if self.marked_text.is_some() {
            return;
        }

        let mods = &event.keystroke.modifiers;
        let key_name = event.keystroke.key.as_str();

        // Terminal shortcuts: Ctrl+Shift+C (copy), Ctrl+Shift+V (paste), Ctrl+Shift+F (search).
        if (mods.control || mods.platform) && mods.shift {
            match key_name {
                "c" | "C" if mods.control => {
                    if let Ok(guard) = self.engine.lock()
                        && let Some(text) = guard.selection_text()
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                    cx.stop_propagation();
                    return;
                }
                "v" | "V" if mods.control => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        (self.on_paste)(text, window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "f" | "F" => {
                    (self.on_toggle_search)(window, cx);
                    cx.stop_propagation();
                    return;
                }
                // Let global shell-safe workspace shortcuts bubble up to ToriiApp.
                "p" | "P" | "k" | "K" | "n" | "N" | "b" | "B" => {
                    return;
                }
                _ => {}
            }
        }

        // Let macOS Command shortcuts bubble up without injecting plain characters into the PTY,
        // while keeping Ctrl+B/K/N routed straight to Bash/tmux on every platform.
        if mods.platform && !mods.control {
            return;
        }

        // Plain printable text with no Ctrl/Alt modifiers flows through EntityInputHandler
        // so Vietnamese Telex/VNI IME and Space dead-keys work without duplicate characters.
        let is_plain_char = !mods.control
            && !mods.alt
            && !mods.platform
            && (key_name.chars().count() == 1 || key_name == "space");
        if is_plain_char {
            return;
        }

        let logical_key = match key_name {
            "space" => Some(TerminalKey::Char(' ')),
            "enter" => Some(TerminalKey::Enter),
            "backspace" => Some(TerminalKey::Backspace),
            "tab" => Some(TerminalKey::Tab),
            "escape" => Some(TerminalKey::Escape),
            "up" => Some(TerminalKey::Up),
            "down" => Some(TerminalKey::Down),
            "left" => Some(TerminalKey::Left),
            "right" => Some(TerminalKey::Right),
            "home" => Some(TerminalKey::Home),
            "end" => Some(TerminalKey::End),
            "pageup" => Some(TerminalKey::PageUp),
            "pagedown" => Some(TerminalKey::PageDown),
            "insert" => Some(TerminalKey::Insert),
            "delete" => Some(TerminalKey::Delete),
            name if name.starts_with('f') && name.len() <= 3 => name[1..]
                .parse::<u8>()
                .ok()
                .filter(|num| (1..=12).contains(num))
                .map(TerminalKey::Function),
            single if single.chars().count() == 1 => single.chars().next().map(TerminalKey::Char),
            _ => None,
        };

        if let Some(key) = logical_key {
            let encoded = self.engine.lock().ok().and_then(|guard| {
                guard.encode_key(TerminalKeyEvent {
                    key,
                    ctrl: mods.control,
                    alt: mods.alt,
                    shift: mods.shift,
                })
            });
            if let Some(bytes) = encoded {
                self.send_bytes(bytes);
                if let Ok(mut guard) = self.engine.lock() {
                    guard.scroll_to_bottom();
                }
                cx.notify();
                cx.stop_propagation();
            }
        }
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        window.focus(&self.focus_handle, cx);
        let cell = self.point_to_cell(event.position);
        self.selecting = true;
        self.selection_anchor = Some(cell);
        if let Ok(mut guard) = self.engine.lock() {
            guard.clear_selection();
        }
        cx.notify();
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.selecting {
            return;
        }
        if let Some(anchor) = self.selection_anchor {
            let current = self.point_to_cell(event.position);
            if let Ok(mut guard) = self.engine.lock() {
                guard.set_selection(anchor, current);
            }
            cx.notify();
        }
    }

    fn handle_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selecting = false;
        cx.notify();
    }

    fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta_lines = match event.delta {
            ScrollDelta::Lines(offset) => offset.y.round() as i32,
            ScrollDelta::Pixels(offset) => {
                let cell_h = f32::from(self.last_cell_size.height).max(1.0);
                (f32::from(offset.y) / cell_h).round() as i32
            }
        };
        if delta_lines != 0 {
            if let Ok(mut guard) = self.engine.lock() {
                guard.scroll_display(delta_lines);
            }
            cx.notify();
        }
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let marked = self.marked_text.as_deref()?;
        let utf16: Vec<u16> = marked.encode_utf16().collect();
        let raw_start = range_utf16.start.min(utf16.len());
        let raw_end = range_utf16.end.min(utf16.len());
        let (start, end) = (raw_start.min(raw_end), raw_start.max(raw_end));
        *adjusted_range = Some(start..end);
        String::from_utf16(&utf16[start..end]).ok()
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let len = self
            .marked_text
            .as_ref()
            .map(|text| text.encode_utf16().count())
            .unwrap_or(0);
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_text
            .as_ref()
            .map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked_text = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked_text = None;
        if !text.is_empty() {
            self.send_bytes(text.as_bytes().to_vec());
            if let Ok(mut guard) = self.engine.lock() {
                guard.scroll_to_bottom();
            }
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let updated = match (self.marked_text.as_deref(), range) {
            (Some(existing), Some(span)) => {
                let mut utf16: Vec<u16> = existing.encode_utf16().collect();
                let raw_start = span.start.min(utf16.len());
                let raw_end = span.end.min(utf16.len());
                let (start, end) = (raw_start.min(raw_end), raw_start.max(raw_end));
                let replacement: Vec<u16> = new_text.encode_utf16().collect();
                utf16.splice(start..end, replacement);
                String::from_utf16(&utf16).unwrap_or_else(|_| new_text.to_string())
            }
            _ => new_text.to_string(),
        };
        self.marked_text = (!updated.is_empty()).then_some(updated);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (col, row) = self.last_cursor_cell?;
        let origin = point(
            element_bounds.origin.x + self.last_cell_size.width * (col as f32),
            element_bounds.origin.y + self.last_cell_size.height * (row as f32),
        );
        Some(Bounds::new(origin, self.last_cell_size))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for TerminalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view_entity = cx.entity().clone();
        let engine = self.engine.clone();
        let input_tx = self.input_tx.clone();
        let focus_handle = self.focus_handle.clone();
        let font_family = self.font_family.clone();
        let font_fallbacks = self.font_fallbacks.clone();
        let font_size = self.font_size;
        let marked_text = self.marked_text.clone();
        let active_search_match = self.active_search_match.clone();
        let scroll_badge = self
            .engine
            .lock()
            .ok()
            .map(|guard| guard.display_offset())
            .filter(|offset| *offset > 0)
            .map(|offset| {
                self.scrolled_up_template
                    .replace("{lines}", &offset.to_string())
            });

        let mut container = InteractiveElement::id(
            gpui_kit::div(),
            ElementId::Name(format!("terminal-pane-{}", self.tab_id).into()),
        )
        .relative()
        .size_full()
        .overflow_hidden()
        .track_focus(&self.focus_handle)
        .on_key_down(cx.listener(Self::handle_key_down))
        .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
        .on_mouse_move(cx.listener(Self::handle_mouse_move))
        .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
        .on_scroll(cx.listener(Self::handle_scroll_wheel))
        .child(TerminalCanvasElement {
            view_entity,
            engine,
            input_tx,
            resize_tracker: self.resize_tracker.clone(),
            resize_tx: self.resize_tx.clone(),
            focus_handle,
            font_family,
            font_fallbacks,
            font_size,
            marked_text,
            active_search_match,
        });

        if let Some(badge) = scroll_badge {
            let palette = UiPalette::of(cx);
            container = container.child(
                gpui_kit::div()
                    .absolute()
                    .top(px(8.0))
                    .right(px(12.0))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(4.0))
                    .bg(palette.accent.opacity(0.92))
                    .text_xs()
                    .text_color(palette.on_accent)
                    .child(badge),
            );
        }

        container
    }
}

struct TerminalCanvasElement {
    view_entity: gpui_kit::Entity<TerminalView>,
    engine: Arc<Mutex<TerminalEngine>>,
    input_tx: mpsc::UnboundedSender<TerminalInputCommand>,
    resize_tracker: Arc<Mutex<ResizeTracker>>,
    resize_tx: mpsc::UnboundedSender<Option<(u16, u16)>>,
    focus_handle: FocusHandle,
    font_family: SharedString,
    font_fallbacks: Option<FontFallbacks>,
    font_size: f32,
    marked_text: Option<String>,
    active_search_match: Option<terminal::SearchMatch>,
}

struct TerminalPrepaintState {
    snapshot: TerminalFrameSnapshot,
    cell_size: Size<Pixels>,
}

fn hsla_from_rgb(color: RgbColor) -> Hsla {
    rgb_u8_to_hsla(color.r, color.g, color.b)
}

/// Split a terminal text run into sub-runs so Nerd Font v3 PUA icons route directly to Torii's
/// bundled `Symbols Nerd Font Mono` when the primary font is not itself a Nerd Font.
///
/// Runs without Nerd Font symbol codepoints take a zero-scan-overhead single-run fast path.
fn split_nerd_font_runs(
    text: &str,
    primary_font: &Font,
    symbol_font: Option<&Font>,
    color: Hsla,
    underline: Option<UnderlineStyle>,
) -> smallvec::SmallVec<[TextRun; 4]> {
    let mut runs = smallvec::SmallVec::<[TextRun; 4]>::new();
    let Some(symbol_font) = symbol_font else {
        runs.push(TextRun {
            len: text.len(),
            font: primary_font.clone(),
            color,
            background_color: None,
            underline,
            strikethrough: None,
        });
        return runs;
    };

    if !text.chars().any(is_nerd_font_symbol_char) {
        runs.push(TextRun {
            len: text.len(),
            font: primary_font.clone(),
            color,
            background_color: None,
            underline,
            strikethrough: None,
        });
        return runs;
    }

    let mut run_start = 0usize;
    let mut current_is_symbol: Option<bool> = None;
    for (byte_idx, ch) in text.char_indices() {
        let is_symbol = is_nerd_font_symbol_char(ch);
        match current_is_symbol {
            Some(prev) if prev != is_symbol => {
                runs.push(TextRun {
                    len: byte_idx - run_start,
                    font: if prev {
                        symbol_font.clone()
                    } else {
                        primary_font.clone()
                    },
                    color,
                    background_color: None,
                    underline,
                    strikethrough: None,
                });
                run_start = byte_idx;
                current_is_symbol = Some(is_symbol);
            }
            None => {
                current_is_symbol = Some(is_symbol);
            }
            _ => {}
        }
    }
    if run_start < text.len()
        && let Some(is_symbol) = current_is_symbol
    {
        runs.push(TextRun {
            len: text.len() - run_start,
            font: if is_symbol {
                symbol_font.clone()
            } else {
                primary_font.clone()
            },
            color,
            background_color: None,
            underline,
            strikethrough: None,
        });
    }
    runs
}

impl Element for TerminalCanvasElement {
    type RequestLayoutState = ();
    type PrepaintState = TerminalPrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = gpui_kit::relative(1.0).into();
        style.size.height = gpui_kit::relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        let font = Font {
            family: self.font_family.clone(),
            fallbacks: self.font_fallbacks.clone(),
            ..Default::default()
        };
        let font_size_px = px(self.font_size);
        let probe_run = TextRun {
            len: 1,
            font,
            color: UiPalette::dark().terminal_fg,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let probe_line =
            window
                .text_system()
                .shape_line("M".into(), font_size_px, &[probe_run], None);
        let cell_width = f32::from(probe_line.width).max(6.0);
        let cell_height = (self.font_size * 1.38).ceil().max(12.0);
        let cell_size = size(px(cell_width), px(cell_height));

        let inner_width = (f32::from(bounds.size.width) - CANVAS_PADDING_PX * 2.0).max(16.0);
        let inner_height = (f32::from(bounds.size.height) - CANVAS_PADDING_PX * 2.0).max(16.0);
        let cols = (inner_width / cell_width).floor().max(2.0) as u16;
        let rows = (inner_height / cell_height).floor().max(1.0) as u16;

        let snapshot = if let Ok(mut guard) = self.engine.lock() {
            let current = guard.dimensions();
            let action = if let Ok(mut tracker) = self.resize_tracker.lock() {
                let decision = plan_terminal_resize(
                    tracker.initial_applied,
                    current,
                    (cols, rows),
                    tracker.pending,
                );
                match decision {
                    ResizeAction::ApplyImmediately { .. } => {
                        tracker.initial_applied = true;
                        tracker.pending = None;
                    }
                    ResizeAction::ScheduleDebounced { cols, rows } => {
                        tracker.initial_applied = true;
                        tracker.pending = Some((cols, rows));
                    }
                    ResizeAction::CancelPending => {
                        tracker.pending = None;
                    }
                    ResizeAction::None => {
                        tracker.initial_applied = true;
                    }
                }
                decision
            } else if current != (cols, rows) {
                ResizeAction::ApplyImmediately { cols, rows }
            } else {
                ResizeAction::None
            };

            match action {
                ResizeAction::ApplyImmediately { cols, rows } => {
                    guard.resize(cols, rows);
                    drop(
                        self.input_tx
                            .send(TerminalInputCommand::Resize { cols, rows }),
                    );
                }
                ResizeAction::ScheduleDebounced { cols, rows } => {
                    if self.resize_tx.send(Some((cols, rows))).is_err() {
                        tracing::debug!("terminal resize listener closed before scheduling resize");
                    }
                }
                ResizeAction::CancelPending => {
                    if self.resize_tx.send(None).is_err() {
                        tracing::debug!("terminal resize listener closed before cancelling resize");
                    }
                }
                ResizeAction::None => {}
            }
            guard.snapshot()
        } else {
            let fallback = terminal::resolve_bundled_theme("torii-dark");
            TerminalFrameSnapshot {
                cols,
                rows,
                display_offset: 0,
                history_lines: 0,
                generation: 0,
                foreground: fallback.foreground,
                background: fallback.background,
                cursor_color: fallback.cursor,
                cursor: None,
                rows_data: Vec::new(),
                selection_text: None,
            }
        };

        TerminalPrepaintState {
            snapshot,
            cell_size,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let cell_size = prepaint.cell_size;
        let snapshot = &prepaint.snapshot;
        let font_size_px = px(self.font_size);

        let content_bounds = Bounds::new(
            point(
                bounds.origin.x + px(CANVAS_PADDING_PX),
                bounds.origin.y + px(CANVAS_PADDING_PX),
            ),
            size(
                (bounds.size.width - px(CANVAS_PADDING_PX * 2.0)).max(px(0.0)),
                (bounds.size.height - px(CANVAS_PADDING_PX * 2.0)).max(px(0.0)),
            ),
        );

        // Keep input handler geometry up to date for IME candidate positioning.
        self.view_entity.update(cx, |view, _| {
            view.last_bounds = Some(content_bounds);
            view.last_cell_size = cell_size;
            view.last_grid_dims = (snapshot.cols as usize, snapshot.rows as usize);
            view.last_cursor_cell = snapshot.cursor.map(|cursor| (cursor.col, cursor.row));
        });
        window.handle_input(
            &self.focus_handle,
            ElementInputHandler::new(content_bounds, self.view_entity.clone()),
            cx,
        );

        let default_bg = hsla_from_rgb(snapshot.background);
        window.paint_quad(fill(bounds, default_bg));

        // Pass 1: paint non-default cell backgrounds.
        for row in &snapshot.rows_data {
            let row_y = content_bounds.origin.y + cell_size.height * (row.row as f32);
            for run in &row.runs {
                if run.bg != snapshot.background || run.selected || run.inverse {
                    let run_x = content_bounds.origin.x + cell_size.width * (run.col as f32);
                    let run_width = cell_size.width * (run.cell_count as f32);
                    window.paint_quad(fill(
                        Bounds::new(point(run_x, row_y), size(run_width, cell_size.height)),
                        hsla_from_rgb(run.bg),
                    ));
                }
            }
        }

        // Paint translucent search highlight behind text so matching glyphs stay crisp.
        if let Some(matched) = &self.active_search_match {
            let viewport_row = matched.line + snapshot.display_offset as i32;
            if viewport_row >= 0 && (viewport_row as u16) < snapshot.rows {
                let match_x =
                    content_bounds.origin.x + cell_size.width * (matched.start_col as f32);
                let match_y = content_bounds.origin.y + cell_size.height * (viewport_row as f32);
                let match_w = cell_size.width
                    * (matched.end_col.saturating_sub(matched.start_col).max(1) as f32);
                window.paint_quad(fill(
                    Bounds::new(point(match_x, match_y), size(match_w, cell_size.height)),
                    UiPalette::dark().search_highlight,
                ));
            }
        }

        // Pass 2: paint text runs and underlines on top of backgrounds and highlights.
        let bundled_symbol_font = (!is_nerd_font_family(self.font_family.as_ref())).then(|| Font {
            family: SYMBOLS_NERD_FONT_FAMILY.into(),
            ..Default::default()
        });
        for row in &snapshot.rows_data {
            let row_y = content_bounds.origin.y + cell_size.height * (row.row as f32);
            for run in &row.runs {
                let run_x = content_bounds.origin.x + cell_size.width * (run.col as f32);

                // Paint underlines even on whitespace-only runs.
                if run.text.chars().all(|ch| ch == ' ') && !run.underline {
                    continue;
                }

                let text_color = if run.dim {
                    hsla_from_rgb(run.fg).opacity(0.65)
                } else {
                    hsla_from_rgb(run.fg)
                };
                let font = Font {
                    family: self.font_family.clone(),
                    fallbacks: self.font_fallbacks.clone(),
                    weight: if run.bold {
                        FontWeight::BOLD
                    } else {
                        FontWeight::NORMAL
                    },
                    style: if run.italic {
                        FontStyle::Italic
                    } else {
                        FontStyle::Normal
                    },
                    ..Default::default()
                };
                let underline = run.underline.then_some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(text_color),
                    wavy: false,
                });
                let text_runs = split_nerd_font_runs(
                    &run.text,
                    &font,
                    bundled_symbol_font.as_ref(),
                    text_color,
                    underline,
                );
                let shaped = window.text_system().shape_line(
                    SharedString::from(run.text.clone()),
                    font_size_px,
                    &text_runs,
                    None,
                );
                drop(shaped.paint(
                    point(run_x, row_y),
                    cell_size.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                ));
            }
        }

        // Paint active cursor and inline IME preedit composition text.
        if let Some(cursor) = snapshot.cursor {
            let cursor_x = content_bounds.origin.x + cell_size.width * (cursor.col as f32);
            let cursor_y = content_bounds.origin.y + cell_size.height * (cursor.row as f32);
            let cursor_color = hsla_from_rgb(snapshot.cursor_color);

            match cursor.shape {
                TerminalCursorShape::Underline => {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(cursor_x, cursor_y + cell_size.height - px(2.0)),
                            size(cell_size.width, px(2.0)),
                        ),
                        cursor_color.opacity(0.8),
                    ));
                }
                TerminalCursorShape::Beam => {
                    window.paint_quad(fill(
                        Bounds::new(point(cursor_x, cursor_y), size(px(2.0), cell_size.height)),
                        cursor_color.opacity(0.8),
                    ));
                }
                TerminalCursorShape::Block => {
                    window.paint_quad(fill(
                        Bounds::new(point(cursor_x, cursor_y), cell_size),
                        cursor_color.opacity(0.55),
                    ));
                }
                TerminalCursorShape::HollowBlock => {
                    let thickness = px(1.5);
                    let outline_color = cursor_color.opacity(0.85);
                    window.paint_quad(fill(
                        Bounds::new(point(cursor_x, cursor_y), size(cell_size.width, thickness)),
                        outline_color,
                    ));
                    window.paint_quad(fill(
                        Bounds::new(
                            point(cursor_x, cursor_y + cell_size.height - thickness),
                            size(cell_size.width, thickness),
                        ),
                        outline_color,
                    ));
                    window.paint_quad(fill(
                        Bounds::new(point(cursor_x, cursor_y), size(thickness, cell_size.height)),
                        outline_color,
                    ));
                    window.paint_quad(fill(
                        Bounds::new(
                            point(cursor_x + cell_size.width - thickness, cursor_y),
                            size(thickness, cell_size.height),
                        ),
                        outline_color,
                    ));
                }
                TerminalCursorShape::Hidden => return,
            }

            if let Some(preedit) = &self.marked_text {
                let preedit_run = TextRun {
                    len: preedit.len(),
                    font: Font {
                        family: self.font_family.clone(),
                        fallbacks: self.font_fallbacks.clone(),
                        ..Default::default()
                    },
                    color: hsla_from_rgb(snapshot.foreground),
                    background_color: Some(default_bg),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.5),
                        color: Some(cursor_color),
                        wavy: false,
                    }),
                    strikethrough: None,
                };
                let shaped = window.text_system().shape_line(
                    SharedString::from(preedit.clone()),
                    font_size_px,
                    &[preedit_run],
                    None,
                );
                drop(shaped.paint(
                    point(cursor_x, cursor_y),
                    cell_size.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_resize_applies_immediately_on_mount_then_coalesces_motion() {
        // First mount applies immediately so prompts render at the true viewport width.
        assert_eq!(
            plan_terminal_resize(false, (100, 30), (103, 34), None),
            ResizeAction::ApplyImmediately {
                cols: 103,
                rows: 34
            }
        );

        // Subsequent transient dimensions during sidebar spring debounce instead of spamming PTY.
        assert_eq!(
            plan_terminal_resize(true, (103, 34), (112, 34), None),
            ResizeAction::ScheduleDebounced {
                cols: 112,
                rows: 34
            }
        );
        // Repeated frames with the same settled target keep the existing timer instead of resetting it.
        assert_eq!(
            plan_terminal_resize(true, (103, 34), (112, 34), Some((112, 34))),
            ResizeAction::None
        );
        // Further motion updates the debounced target.
        assert_eq!(
            plan_terminal_resize(true, (103, 34), (121, 34), Some((112, 34))),
            ResizeAction::ScheduleDebounced {
                cols: 121,
                rows: 34
            }
        );
        // Aborted toggle returning to the active size cancels the pending timer with zero PTY traffic.
        assert_eq!(
            plan_terminal_resize(true, (103, 34), (103, 34), Some((112, 34))),
            ResizeAction::CancelPending
        );
        // Steady state is a pure no-op.
        assert_eq!(
            plan_terminal_resize(true, (103, 34), (103, 34), None),
            ResizeAction::None
        );
    }

    #[test]
    fn nerd_font_run_splitter_routes_pua_icons_to_bundled_symbols_without_altering_ascii() {
        let primary = Font {
            family: "JetBrains Mono".into(),
            ..Default::default()
        };
        let symbols = Font {
            family: SYMBOLS_NERD_FONT_FAMILY.into(),
            ..Default::default()
        };
        let color = UiPalette::dark().terminal_fg;

        // Pure ASCII + Vietnamese takes the single-run fast path on the primary font.
        let plain = "Xin chào Torii 123";
        let plain_runs = split_nerd_font_runs(plain, &primary, Some(&symbols), color, None);
        assert_eq!(plain_runs.len(), 1);
        assert_eq!(plain_runs[0].len, plain.len());
        assert_eq!(plain_runs[0].font.family.as_ref(), "JetBrains Mono");

        // Mixed Oh My Posh / Starship prompt splits cleanly on exact UTF-8 byte boundaries.
        let prompt = "in \u{e5ff} Nora \u{f024b} 16:13";
        let split_runs = split_nerd_font_runs(prompt, &primary, Some(&symbols), color, None);
        assert_eq!(split_runs.len(), 5);
        assert_eq!(
            split_runs.iter().map(|run| run.len).sum::<usize>(),
            prompt.len()
        );
        assert_eq!(split_runs[0].font.family.as_ref(), "JetBrains Mono");
        assert_eq!(split_runs[1].font.family.as_ref(), SYMBOLS_NERD_FONT_FAMILY);
        assert_eq!(split_runs[2].font.family.as_ref(), "JetBrains Mono");
        assert_eq!(split_runs[3].font.family.as_ref(), SYMBOLS_NERD_FONT_FAMILY);
        assert_eq!(split_runs[4].font.family.as_ref(), "JetBrains Mono");

        // When primary font is already a Nerd Font (`symbol_font = None`), keep a single run.
        let native_nf = split_nerd_font_runs(prompt, &primary, None, color, None);
        assert_eq!(native_nf.len(), 1);
        assert_eq!(native_nf[0].len, prompt.len());
    }

    #[test]
    fn replacement_channel_immediately_receives_current_engine_dimensions() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        assert!(!send_current_dimensions_on_channel((0, 30), &tx));
        assert!(rx.try_recv().is_err());

        assert!(send_current_dimensions_on_channel((120, 40), &tx));
        match rx.try_recv().expect("queued resize on replacement channel") {
            TerminalInputCommand::Resize { cols, rows } => {
                assert_eq!((cols, rows), (120, 40));
            }
            other => panic!("expected Resize command, got {other:?}"),
        }
    }
}
