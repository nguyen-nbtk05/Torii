//! Immutable render snapshot builder extracting 24-bit RGB styled cell runs.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};

use crate::config::theme::{RgbColor, TerminalColorScheme};

/// Rendered cursor glyph style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalCursorShape {
    Block,
    Underline,
    Beam,
    HollowBlock,
    Hidden,
}

/// Cursor position and shape relative to the visible viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCursorSnapshot {
    pub col: usize,
    pub row: usize,
    pub shape: TerminalCursorShape,
}

/// Contiguous run of visible cells sharing identical colors and text attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledCellRun {
    pub col: usize,
    pub cell_count: usize,
    pub text: String,
    pub fg: RgbColor,
    pub bg: RgbColor,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub dim: bool,
    pub inverse: bool,
    pub selected: bool,
}

/// Styled runs for one visible viewport row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalRowSnapshot {
    pub row: usize,
    pub runs: Vec<StyledCellRun>,
}

/// Immutable terminal frame consumed by GPU renderers without locking the grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFrameSnapshot {
    pub cols: u16,
    pub rows: u16,
    pub display_offset: usize,
    pub history_lines: usize,
    pub generation: u64,
    pub foreground: RgbColor,
    pub background: RgbColor,
    pub cursor_color: RgbColor,
    pub cursor: Option<TerminalCursorSnapshot>,
    pub rows_data: Vec<TerminalRowSnapshot>,
    pub selection_text: Option<String>,
}

fn scale_dim(color: RgbColor) -> RgbColor {
    RgbColor::new(
        ((color.r as u16 * 2) / 3) as u8,
        ((color.g as u16 * 2) / 3) as u8,
        ((color.b as u16 * 2) / 3) as u8,
    )
}

/// Resolve an `alacritty_terminal` color descriptor into a concrete 24-bit RGB color.
pub fn resolve_color(
    color: Color,
    palette: &TerminalColorScheme,
    custom_colors: &Colors,
) -> RgbColor {
    match color {
        Color::Spec(rgb) => RgbColor::new(rgb.r, rgb.g, rgb.b),
        Color::Indexed(index) => {
            if let Some(overridden) = custom_colors[index as usize] {
                RgbColor::new(overridden.r, overridden.g, overridden.b)
            } else {
                palette.indexed_color(index)
            }
        }
        Color::Named(named) => {
            if let Some(overridden) = custom_colors[named] {
                return RgbColor::new(overridden.r, overridden.g, overridden.b);
            }
            match named {
                NamedColor::Foreground => palette.foreground,
                NamedColor::Background => palette.background,
                NamedColor::Cursor => palette.cursor,
                NamedColor::Black => palette.ansi_colors[0],
                NamedColor::Red => palette.ansi_colors[1],
                NamedColor::Green => palette.ansi_colors[2],
                NamedColor::Yellow => palette.ansi_colors[3],
                NamedColor::Blue => palette.ansi_colors[4],
                NamedColor::Magenta => palette.ansi_colors[5],
                NamedColor::Cyan => palette.ansi_colors[6],
                NamedColor::White => palette.ansi_colors[7],
                NamedColor::BrightBlack => palette.ansi_colors[8],
                NamedColor::BrightRed => palette.ansi_colors[9],
                NamedColor::BrightGreen => palette.ansi_colors[10],
                NamedColor::BrightYellow => palette.ansi_colors[11],
                NamedColor::BrightBlue => palette.ansi_colors[12],
                NamedColor::BrightMagenta => palette.ansi_colors[13],
                NamedColor::BrightCyan => palette.ansi_colors[14],
                NamedColor::BrightWhite => palette.ansi_colors[15],
                NamedColor::DimBlack => scale_dim(palette.ansi_colors[0]),
                NamedColor::DimRed => scale_dim(palette.ansi_colors[1]),
                NamedColor::DimGreen => scale_dim(palette.ansi_colors[2]),
                NamedColor::DimYellow => scale_dim(palette.ansi_colors[3]),
                NamedColor::DimBlue => scale_dim(palette.ansi_colors[4]),
                NamedColor::DimMagenta => scale_dim(palette.ansi_colors[5]),
                NamedColor::DimCyan => scale_dim(palette.ansi_colors[6]),
                NamedColor::DimWhite => scale_dim(palette.ansi_colors[7]),
                NamedColor::BrightForeground => palette.foreground,
                NamedColor::DimForeground => scale_dim(palette.foreground),
            }
        }
    }
}

/// Extract an immutable [`TerminalFrameSnapshot`] from the live terminal grid.
pub fn build_frame_snapshot<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    palette: &TerminalColorScheme,
    generation: u64,
) -> TerminalFrameSnapshot {
    let grid = term.grid();
    let cols = grid.columns();
    let screen_lines = grid.screen_lines();
    let display_offset = grid.display_offset();
    let history_lines = grid.history_size();
    let custom_colors = term.colors();
    let selection = term.selection.as_ref().and_then(|sel| sel.to_range(term));
    let selection_text = term.selection_to_string();

    let mut rows_data = Vec::with_capacity(screen_lines);
    for row_index in 0..screen_lines {
        let grid_line = Line(row_index as i32 - display_offset as i32);
        let mut runs: Vec<StyledCellRun> = Vec::new();
        let mut active_run: Option<StyledCellRun> = None;

        for col_index in 0..cols {
            let point = Point::new(grid_line, Column(col_index));
            let cell = &grid[point];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }

            let mut fg = resolve_color(cell.fg, palette, custom_colors);
            let mut bg = resolve_color(cell.bg, palette, custom_colors);
            let inverse = cell.flags.contains(Flags::INVERSE);
            if inverse {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            let selected = selection
                .as_ref()
                .is_some_and(|range| range.contains(point));
            if selected {
                fg = palette.selection_foreground;
                bg = palette.selection_background;
            }

            let bold = cell.flags.contains(Flags::BOLD);
            let italic = cell.flags.contains(Flags::ITALIC);
            let underline = cell.flags.intersects(
                Flags::UNDERLINE
                    | Flags::DOUBLE_UNDERLINE
                    | Flags::UNDERCURL
                    | Flags::DOTTED_UNDERLINE
                    | Flags::DASHED_UNDERLINE,
            );
            let dim = cell.flags.contains(Flags::DIM);
            let cell_span = if cell.flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };

            let mut text_fragment = String::new();
            text_fragment.push(cell.c);
            if let Some(extra) = cell.zerowidth() {
                for combining in extra {
                    text_fragment.push(*combining);
                }
            }

            let can_merge = active_run.as_ref().is_some_and(|run| {
                run.fg == fg
                    && run.bg == bg
                    && run.bold == bold
                    && run.italic == italic
                    && run.underline == underline
                    && run.dim == dim
                    && run.inverse == inverse
                    && run.selected == selected
                    && run.col + run.cell_count == col_index
            });

            if can_merge {
                if let Some(run) = active_run.as_mut() {
                    run.text.push_str(&text_fragment);
                    run.cell_count += cell_span;
                }
            } else {
                if let Some(previous) = active_run.take() {
                    runs.push(previous);
                }
                active_run = Some(StyledCellRun {
                    col: col_index,
                    cell_count: cell_span,
                    text: text_fragment,
                    fg,
                    bg,
                    bold,
                    italic,
                    underline,
                    dim,
                    inverse,
                    selected,
                });
            }
        }

        if let Some(last_run) = active_run {
            runs.push(last_run);
        }
        rows_data.push(TerminalRowSnapshot {
            row: row_index,
            runs,
        });
    }

    let cursor_visible = term.mode().contains(TermMode::SHOW_CURSOR) && display_offset == 0;
    let cursor = if cursor_visible {
        let render_cursor = term.renderable_content().cursor;
        let shape = match render_cursor.shape {
            CursorShape::Block => TerminalCursorShape::Block,
            CursorShape::Underline => TerminalCursorShape::Underline,
            CursorShape::Beam => TerminalCursorShape::Beam,
            CursorShape::HollowBlock => TerminalCursorShape::HollowBlock,
            CursorShape::Hidden => TerminalCursorShape::Hidden,
        };
        let row = (render_cursor.point.line.0 + display_offset as i32).max(0) as usize;
        let col = render_cursor.point.column.0;
        (shape != TerminalCursorShape::Hidden && row < screen_lines)
            .then_some(TerminalCursorSnapshot { col, row, shape })
    } else {
        None
    };

    TerminalFrameSnapshot {
        cols: cols as u16,
        rows: screen_lines as u16,
        display_offset,
        history_lines,
        generation,
        foreground: palette.foreground,
        background: palette.background,
        cursor_color: palette.cursor,
        cursor,
        rows_data,
        selection_text,
    }
}
