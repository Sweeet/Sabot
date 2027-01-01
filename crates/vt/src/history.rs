//! Reading everything a terminal holds as plain lines, for saving it. This goes on in small steps,
//! so that output and typing are handled in between.

use std::mem;
use std::time::Instant;

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::{Cell, Flags, LineLength as _};

/// How much longer the history may get while it is read, so that new output drops no row that is
/// still to come and moves none.
pub(crate) const EXTRA_LINES: usize = 32_768;

/// Some of the lines that a terminal holds.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryPart {
    /// Without spaces at their ends, and with wrapped lines in one piece.
    pub lines: Vec<String>,
    /// From 0 to 1.
    pub progress: f32,
    /// Nothing comes after this one.
    pub is_last: bool,
}

impl HistoryPart {
    pub(crate) fn nothing() -> Self {
        Self {
            lines: vec![],
            progress: 1.,
            is_last: true,
        }
    }
}

pub(crate) struct Reader {
    /// The next row to read, and where to stop. Counted from the oldest one.
    row: usize,
    end: usize,
    /// How many rows there were when this last looked.
    total: usize,
    /// A line that goes on in the next row.
    line: String,
    /// Empty lines, which only count when something comes after them.
    empty: usize,
    lines: Vec<String>,
}

impl Reader {
    /// Reads what is there now, and not what is printed later.
    pub(crate) fn new(rows: usize) -> Self {
        Self {
            row: 0,
            end: rows,
            total: rows,
            line: String::new(),
            empty: 0,
            lines: vec![],
        }
    }

    /// Without a time, it reads everything that is left.
    pub(crate) fn go_on(&mut self, grid: &Grid<Cell>, until: Option<Instant>) {
        let total = grid.total_lines();
        // The device has cleared the history, oldest rows first.
        let gone = self.total.saturating_sub(total);
        self.total = total;
        self.row = self.row.saturating_sub(gone);
        self.end = self.end.saturating_sub(gone);
        while self.row < self.end {
            self.read_row(grid);
            if until.is_some_and(|until| Instant::now() >= until) {
                break;
            }
        }
        if self.row >= self.end && !self.line.is_empty() {
            self.end_line();
        }
    }

    pub(crate) fn take(&mut self) -> HistoryPart {
        HistoryPart {
            lines: mem::take(&mut self.lines),
            progress: match self.end {
                0 => 1.,
                end => self.row as f32 / end as f32,
            },
            is_last: self.row >= self.end,
        }
    }

    fn read_row(&mut self, grid: &Grid<Cell>) {
        let row = &grid[Line(self.row as i32 - grid.history_size() as i32)];
        self.row += 1;
        let covered = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        let cells = &row[..row.line_length()];
        for cell in cells.iter().filter(|cell| !cell.flags.intersects(covered)) {
            // A tab is stored in the first cell it covers.
            self.line.push(if cell.c == '\t' { ' ' } else { cell.c });
            self.line.extend(cell.zerowidth().into_iter().flatten());
        }
        let wraps = row
            .last()
            .is_some_and(|cell| cell.flags.contains(Flags::WRAPLINE));
        if !wraps {
            self.end_line();
        }
    }

    fn end_line(&mut self) {
        let mut line = mem::take(&mut self.line);
        line.truncate(line.trim_end_matches(' ').len());
        if line.is_empty() {
            self.empty += 1;
            return;
        }
        let empty = mem::take(&mut self.empty);
        self.lines.extend((0..empty).map(|_| String::new()));
        self.lines.push(line);
    }
}
