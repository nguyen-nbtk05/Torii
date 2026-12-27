//! Headless `alacritty_terminal` grid engine facade with zero UI dependencies.

pub mod backpressure;
pub mod grid;
pub mod search;

use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event as AlacrittyEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{Config as TermConfig, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use domain::model::Osc52Policy;

use crate::config::osc52::{MAX_OSC52_DECODED_BYTES, encode_osc52_response};
use crate::config::paste_guard::encode_paste_bytes;
use crate::config::theme::TerminalColorScheme;

pub use backpressure::{
    DEFAULT_OUTPUT_BYTE_CEILING, DEFAULT_OUTPUT_QUEUE_CAPACITY, OutputReceiver, OutputSender,
    bounded_output_channel,
};
pub use grid::{
    StyledCellRun, TerminalCursorShape, TerminalCursorSnapshot, TerminalFrameSnapshot,
    TerminalRowSnapshot,
};
pub use search::{SearchMatch, SearchQuery};

/// Platform-independent logical key codes encoded into VT/xterm byte sequences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalKey {
    Char(char),
    Enter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    Function(u8),
}

/// Key event plus modifier state fed into [`TerminalEngine::encode_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalKeyEvent {
    pub key: TerminalKey,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// Side-effect actions emitted after feeding remote bytes into [`TerminalEngine`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TerminalOutputActions {
    pub title_changed: Option<String>,
    pub reset_title: bool,
    pub bell: bool,
    pub clipboard_writes: Vec<String>,
    pub clipboard_read_requested: bool,
    pub pty_writes: Vec<Vec<u8>>,
    pub dirty: bool,
}

#[derive(Clone, Default)]
struct CapturingListener {
    events: Arc<Mutex<Vec<AlacrittyEvent>>>,
}

impl CapturingListener {
    fn drain(&self) -> Vec<AlacrittyEvent> {
        self.events
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
    }
}

impl EventListener for CapturingListener {
    fn send_event(&self, event: AlacrittyEvent) {
        if let Ok(mut queue) = self.events.lock() {
            queue.push(event);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct GridDimensions {
    columns: usize,
    screen_lines: usize,
}

impl Dimensions for GridDimensions {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }

    fn screen_lines(&self) -> usize {
        self.screen_lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

fn map_osc52_policy(policy: Osc52Policy) -> Osc52 {
    match policy {
        Osc52Policy::Disabled => Osc52::Disabled,
        Osc52Policy::WriteOnly => Osc52::OnlyCopy,
        Osc52Policy::ReadWrite => Osc52::CopyPaste,
    }
}

/// Thread-safe, UI-independent terminal emulator wrapping `alacritty_terminal`.
pub struct TerminalEngine {
    term: Term<CapturingListener>,
    processor: Processor,
    listener: CapturingListener,
    theme: TerminalColorScheme,
    osc52_policy: Osc52Policy,
    scrollback_lines: usize,
    generation: u64,
    cols: u16,
    rows: u16,
}

impl TerminalEngine {
    /// Construct a new terminal engine with the given viewport size and scrollback retention.
    pub fn new(
        cols: u16,
        rows: u16,
        scrollback_lines: usize,
        theme: TerminalColorScheme,
        osc52_policy: Osc52Policy,
    ) -> Self {
        let safe_cols = cols.max(2);
        let safe_rows = rows.max(1);
        let listener = CapturingListener::default();
        let config = TermConfig {
            scrolling_history: scrollback_lines,
            osc52: map_osc52_policy(osc52_policy),
            ..TermConfig::default()
        };
        let dimensions = GridDimensions {
            columns: safe_cols as usize,
            screen_lines: safe_rows as usize,
        };
        let term = Term::new(config, &dimensions, listener.clone());
        Self {
            term,
            processor: Processor::new(),
            listener,
            theme,
            osc52_policy,
            scrollback_lines,
            generation: 0,
            cols: safe_cols,
            rows: safe_rows,
        }
    }

    /// Feed raw UTF-8 / VT / ANSI output bytes into the terminal grid.
    pub fn feed_bytes(&mut self, bytes: &[u8]) -> TerminalOutputActions {
        let mut actions = TerminalOutputActions::default();
        if bytes.is_empty() {
            return actions;
        }

        self.processor.advance(&mut self.term, bytes);
        self.generation = self.generation.saturating_add(1);
        actions.dirty = true;

        for event in self.listener.drain() {
            match event {
                AlacrittyEvent::Title(title) => actions.title_changed = Some(title),
                AlacrittyEvent::ResetTitle => actions.reset_title = true,
                AlacrittyEvent::Bell => actions.bell = true,
                AlacrittyEvent::PtyWrite(response) => {
                    actions.pty_writes.push(response.into_bytes());
                }
                AlacrittyEvent::ClipboardStore(_, text) => {
                    if self.osc52_policy != Osc52Policy::Disabled
                        && text.len() <= MAX_OSC52_DECODED_BYTES
                    {
                        actions.clipboard_writes.push(text);
                    }
                }
                AlacrittyEvent::ClipboardLoad(_, _)
                    if self.osc52_policy == Osc52Policy::ReadWrite =>
                {
                    actions.clipboard_read_requested = true;
                }
                _ => {}
            }
        }
        actions
    }

    /// Respond to a permitted OSC 52 read request using the current OS clipboard contents.
    pub fn format_osc52_read_response(&self, clipboard_text: &str) -> Option<Vec<u8>> {
        if self.osc52_policy == Osc52Policy::ReadWrite {
            Some(encode_osc52_response(b'c', clipboard_text))
        } else {
            None
        }
    }

    /// Resize the terminal grid dimensions and reflow scrollback lines.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let safe_cols = cols.max(2);
        let safe_rows = rows.max(1);
        if safe_cols == self.cols && safe_rows == self.rows {
            return;
        }
        self.cols = safe_cols;
        self.rows = safe_rows;
        self.term.resize(GridDimensions {
            columns: safe_cols as usize,
            screen_lines: safe_rows as usize,
        });
        self.generation = self.generation.saturating_add(1);
    }

    /// Scroll the viewport relative to its current offset (positive scrolls up into history).
    pub fn scroll_display(&mut self, delta_lines: i32) {
        if delta_lines != 0 {
            self.term.scroll_display(Scroll::Delta(delta_lines));
            self.generation = self.generation.saturating_add(1);
        }
    }

    /// Return the viewport to the live bottom row.
    pub fn scroll_to_bottom(&mut self) {
        if self.term.grid().display_offset() != 0 {
            self.term.scroll_display(Scroll::Bottom);
            self.generation = self.generation.saturating_add(1);
        }
    }

    /// Update the active terminal color scheme.
    pub fn set_theme(&mut self, theme: TerminalColorScheme) {
        self.theme = theme;
        self.generation = self.generation.saturating_add(1);
    }

    /// Borrow the active terminal color scheme.
    pub fn theme(&self) -> &TerminalColorScheme {
        &self.theme
    }

    /// Update the OSC 52 clipboard access policy inside both facade and `alacritty_terminal`.
    pub fn set_osc52_policy(&mut self, policy: Osc52Policy) {
        self.osc52_policy = policy;
        let config = TermConfig {
            scrolling_history: self.scrollback_lines,
            osc52: map_osc52_policy(policy),
            ..TermConfig::default()
        };
        self.term.set_options(config);
        // Drain the synthetic title event emitted by `Term::set_options`.
        let _ignored = self.listener.drain();
    }

    /// Begin or replace a viewport text selection using zero-based `(col, row)` coordinates
    /// clamped safely inside the active grid dimensions.
    pub fn set_selection(&mut self, start: (usize, usize), end: (usize, usize)) {
        let max_col = (self.cols as usize).saturating_sub(1);
        let max_row = (self.rows as usize).saturating_sub(1);
        let start_col = start.0.min(max_col);
        let start_row = start.1.min(max_row);
        let end_col = end.0.min(max_col);
        let end_row = end.1.min(max_row);
        let offset = self.term.grid().display_offset() as i32;
        let start_point = Point::new(Line(start_row as i32 - offset), Column(start_col));
        let end_point = Point::new(Line(end_row as i32 - offset), Column(end_col));
        let mut selection = Selection::new(SelectionType::Simple, start_point, Side::Left);
        selection.update(end_point, Side::Right);
        self.term.selection = Some(selection);
        self.generation = self.generation.saturating_add(1);
    }

    /// Clear any active text selection.
    pub fn clear_selection(&mut self) {
        if self.term.selection.take().is_some() {
            self.generation = self.generation.saturating_add(1);
        }
    }

    /// Return the currently selected plain text, if any.
    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string()
    }

    /// Search across scrollback history and visible viewport rows.
    pub fn search(&self, query: &SearchQuery) -> Vec<SearchMatch> {
        search::search_scrollback(&self.term, query)
    }

    /// Produce an immutable render snapshot for GPU presentation.
    pub fn snapshot(&self) -> TerminalFrameSnapshot {
        grid::build_frame_snapshot(&self.term, &self.theme, self.generation)
    }

    /// Number of rows the viewport is scrolled above the live terminal.
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Encode pasted clipboard text respecting bracketed paste mode.
    pub fn encode_paste(&self, text: &str) -> Vec<u8> {
        let bracketed = self.term.mode().contains(TermMode::BRACKETED_PASTE);
        encode_paste_bytes(text, bracketed)
    }

    /// Encode a logical key event into xterm/VT bytes respecting `APP_CURSOR` mode.
    pub fn encode_key(&self, event: TerminalKeyEvent) -> Option<Vec<u8>> {
        let app_cursor = self.term.mode().contains(TermMode::APP_CURSOR);
        let bytes = match event.key {
            TerminalKey::Char(ch) => {
                if event.ctrl {
                    let ctrl_byte = match ch.to_ascii_lowercase() {
                        '@' | ' ' => 0x00,
                        'a'..='z' => (ch.to_ascii_lowercase() as u8) - b'a' + 1,
                        '[' => 0x1B,
                        '\\' => 0x1C,
                        ']' => 0x1D,
                        '^' => 0x1E,
                        '_' => 0x1F,
                        _ => return None,
                    };
                    if event.alt {
                        vec![0x1B, ctrl_byte]
                    } else {
                        vec![ctrl_byte]
                    }
                } else {
                    let mut encoded = Vec::with_capacity(5);
                    if event.alt {
                        encoded.push(0x1B);
                    }
                    let mut utf8_buf = [0u8; 4];
                    encoded.extend_from_slice(ch.encode_utf8(&mut utf8_buf).as_bytes());
                    encoded
                }
            }
            TerminalKey::Enter => {
                if event.alt {
                    b"\x1b\r".to_vec()
                } else {
                    b"\r".to_vec()
                }
            }
            TerminalKey::Backspace => {
                if event.alt {
                    b"\x1b\x7f".to_vec()
                } else {
                    b"\x7f".to_vec()
                }
            }
            TerminalKey::Tab => {
                if event.shift {
                    b"\x1b[Z".to_vec()
                } else {
                    b"\t".to_vec()
                }
            }
            TerminalKey::Escape => vec![0x1B],
            TerminalKey::Up => arrow_bytes(b'A', app_cursor, event),
            TerminalKey::Down => arrow_bytes(b'B', app_cursor, event),
            TerminalKey::Right => arrow_bytes(b'C', app_cursor, event),
            TerminalKey::Left => arrow_bytes(b'D', app_cursor, event),
            TerminalKey::Home => {
                if app_cursor {
                    b"\x1bOH".to_vec()
                } else {
                    b"\x1b[H".to_vec()
                }
            }
            TerminalKey::End => {
                if app_cursor {
                    b"\x1bOF".to_vec()
                } else {
                    b"\x1b[F".to_vec()
                }
            }
            TerminalKey::Insert => b"\x1b[2~".to_vec(),
            TerminalKey::Delete => b"\x1b[3~".to_vec(),
            TerminalKey::PageUp => b"\x1b[5~".to_vec(),
            TerminalKey::PageDown => b"\x1b[6~".to_vec(),
            TerminalKey::Function(number) => match number {
                1 => b"\x1bOP".to_vec(),
                2 => b"\x1bOQ".to_vec(),
                3 => b"\x1bOR".to_vec(),
                4 => b"\x1bOS".to_vec(),
                5 => b"\x1b[15~".to_vec(),
                6 => b"\x1b[17~".to_vec(),
                7 => b"\x1b[18~".to_vec(),
                8 => b"\x1b[19~".to_vec(),
                9 => b"\x1b[20~".to_vec(),
                10 => b"\x1b[21~".to_vec(),
                11 => b"\x1b[23~".to_vec(),
                12 => b"\x1b[24~".to_vec(),
                _ => return None,
            },
        };
        Some(bytes)
    }

    /// Return viewport `(cols, rows)`.
    pub fn dimensions(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// Return trimmed text content of one visible row (useful for accessibility and tests).
    pub fn visible_row_text(&self, row: usize) -> String {
        let snapshot = self.snapshot();
        let Some(row_data) = snapshot.rows_data.get(row) else {
            return String::new();
        };
        let mut text = String::new();
        for run in &row_data.runs {
            text.push_str(&run.text);
        }
        text.trim_end().to_string()
    }
}

fn arrow_bytes(final_byte: u8, app_cursor: bool, event: TerminalKeyEvent) -> Vec<u8> {
    let modifier =
        1 + u8::from(event.shift) + if event.alt { 2 } else { 0 } + if event.ctrl { 4 } else { 0 };
    if modifier > 1 {
        format!("\x1b[1;{modifier}{}", final_byte as char).into_bytes()
    } else if app_cursor {
        vec![0x1B, b'O', final_byte]
    } else {
        vec![0x1B, b'[', final_byte]
    }
}
