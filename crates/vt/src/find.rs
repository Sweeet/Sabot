//! Finding text in the screen and the history.
//!
//! Lines are searched one at a time, with the rows that a long one wraps over joined together. A
//! search goes on in small steps, so that output and typing are handled in between.

use std::fmt;
use std::ops::Range;
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Cell, Flags};
use regex::{Regex, RegexBuilder};

/// Rows looked at above and below the current one for the rest of a wrapped line. A device can
/// print without ever starting a new line, and one step must stay short.
const MAX_WRAPPED: i32 = 50;

/// Large enough for anything typed by hand, and small enough to be ready within milliseconds.
const MAX_REGEX_BYTES: usize = 1 << 20;

pub(crate) const TOO_LARGE: &str = "it is too large";

/// What to look for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pattern {
    pub text: String,
    pub regex: bool,
    pub match_case: bool,
}

/// Why a regular expression can't be used, in a few words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidPattern(pub String);

impl fmt::Display for InvalidPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidPattern {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Up, towards the start of the history.
    Older,
    Newer,
}

/// How a search ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// The match is selected and in view.
    Match {
        /// The search went past one end of the history and on from the other.
        wrapped: bool,
    },
    Nothing,
}

/// A pattern that is ready to use, and the search that is going on with it, if any.
pub(crate) struct Finder {
    regex: Regex,
    search: Option<Search>,
}

struct Search {
    /// `None` for a new pattern, which may match where the last one did.
    step: Option<Direction>,
    /// The next row to look at, and its line with it. Counted from the oldest one.
    row: usize,
    /// Which row that is, even after it has moved. Rows keep their memory when they scroll.
    address: usize,
    /// Older matches must start before this column of the row, and newer ones at or after it.
    column: usize,
    /// Rows looked at, without the first line.
    searched: usize,
    is_first: bool,
    wrapped: bool,
}

/// Both ends are part of the match.
pub(crate) type Match = (Point, Point);

impl Pattern {
    /// Makes it ready to use. Searching for it takes no longer than the text is long.
    pub fn compile(&self) -> Result<Regex, InvalidPattern> {
        let text = match self.regex {
            true => self.text.clone(),
            false => regex::escape(&self.text),
        };
        RegexBuilder::new(&text)
            .case_insensitive(!self.match_case)
            .size_limit(MAX_REGEX_BYTES)
            .build()
            .map_err(|error| InvalidPattern(describe(&error)))
    }
}

impl Finder {
    pub(crate) fn new(pattern: &Pattern) -> Result<Self, InvalidPattern> {
        Ok(Self {
            regex: pattern.compile()?,
            search: None,
        })
    }

    /// Starts from the selection, which is where the last match is, or else from what is in view.
    pub(crate) fn start<T>(&mut self, step: Option<Direction>, term: &Term<T>) {
        let selected = (term.selection.as_ref()).and_then(|selection| selection.to_range(term));
        let (from, column) = match (selected, step) {
            (Some(range), Some(Direction::Older)) => (range.start.line, range.start.column.0),
            (Some(range), _) => (range.start.line, range.start.column.0 + 1),
            (None, Some(Direction::Newer)) => (top_of_view(term), 0),
            (None, _) => (top_of_view(term) + term.bottommost_line().0, term.columns()),
        };
        let row = row_of(from, term);
        self.search = Some(Search {
            step,
            row,
            address: address(row, term.grid()),
            column,
            searched: 0,
            is_first: true,
            wrapped: false,
        });
    }

    /// Rows were rearranged, so a search that is going on starts again.
    pub(crate) fn restart<T>(&mut self, term: &Term<T>) {
        if let Some(search) = &self.search {
            self.start(search.step, term);
        }
    }

    pub(crate) fn is_searching(&self) -> bool {
        self.search.is_some()
    }

    /// Goes on until the time is up, or returns how the search ended. A match is selected.
    pub(crate) fn go_on<T>(&mut self, until: Instant, term: &mut Term<T>) -> Option<Found> {
        let search = self.search.as_mut()?;
        search.follow_row(term.grid());
        let found = loop {
            if let Some(found) = search.next_line(&self.regex, term) {
                break found;
            }
            if Instant::now() >= until {
                search.address = address(search.row, term.grid());
                return None;
            }
        };
        let wrapped = search.wrapped;
        self.search = None;
        term.selection = found.map(|(start, end)| {
            let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
            selection.update(end, Side::Right);
            selection
        });
        Some(match found {
            Some(_) => Found::Match { wrapped },
            None => Found::Nothing,
        })
    }

    /// The columns of each visible row that match.
    pub(crate) fn in_view<T>(&self, term: &Term<T>) -> Vec<Vec<Range<u16>>> {
        let grid = term.grid();
        let (top, rows) = (top_of_view(term), grid.screen_lines());
        let bottom = top + (rows as i32 - 1);
        let mut in_view = vec![vec![]; rows];
        let mut line = top;
        while line <= bottom {
            let whole = whole_line(line, grid);
            // A very long line can come up twice, so only its rows from here on count.
            for found in matches(&self.regex, whole.clone(), grid) {
                for (row, columns) in rows_in_view(found, line, term) {
                    in_view[row].push(columns);
                }
            }
            line = whole.end;
        }
        in_view
    }
}

impl Search {
    /// Output that arrived since the last step can have moved the row up.
    fn follow_row(&mut self, grid: &Grid<Cell>) {
        self.row = self.row.min(grid.total_lines() - 1);
        let moved_to = (0..=self.row)
            .rev()
            .find(|row| address(*row, grid) == self.address);
        if let Some(row) = moved_to {
            self.row = row;
        } else if self.row < grid.history_size() {
            // It dropped off the top, so everything that is left is newer.
            self.row = 0;
            self.column = 0;
        }
    }

    /// Looks at one line and moves on to the next. Returns the match, or `Some(None)` when
    /// everything has been searched.
    fn next_line<T>(&mut self, regex: &Regex, term: &Term<T>) -> Option<Option<Match>> {
        let grid = term.grid();
        let total = grid.total_lines();
        let line = Line(self.row as i32 - grid.history_size() as i32);
        let whole = whole_line(line, grid);
        let limit = Point::new(line, Column(self.column));
        let mut matches = matches(regex, whole.clone(), grid).into_iter();
        let newer = self.step == Some(Direction::Newer);
        let found = if newer {
            matches.find(|(start, _)| *start >= limit)
        } else {
            matches.rfind(|(start, _)| *start < limit)
        };
        if found.is_some() {
            return Some(found);
        }

        if !std::mem::take(&mut self.is_first) {
            // Without the rows of a very long line that were looked at before.
            let rows = if newer {
                whole.end - line
            } else {
                line + 1 - whole.start
            };
            self.searched += rows.0 as usize;
            if self.searched >= total {
                return Some(None);
            }
        }
        if newer {
            let next = row_of(whole.end, term);
            self.wrapped |= next == total;
            self.row = next % total;
            self.column = 0;
        } else {
            let start = row_of(whole.start, term);
            self.wrapped |= start == 0;
            self.row = start.checked_sub(1).unwrap_or(total - 1);
            self.column = grid.columns();
        }
        None
    }
}

fn describe(error: &regex::Error) -> String {
    match error {
        regex::Error::Syntax(text) => describe_syntax(text),
        regex::Error::CompiledTooBig(_) => TOO_LARGE.into(),
        error => error.to_string(),
    }
}

/// The last line says what is wrong. The ones before it draw where.
pub(crate) fn describe_syntax(error: &str) -> String {
    let last = error.lines().last().unwrap_or_default();
    last.trim_start_matches("error: ").into()
}

pub(crate) fn top_of_view<T>(term: &Term<T>) -> Line {
    Line(-(term.grid().display_offset() as i32))
}

fn row_of<T>(line: Line, term: &Term<T>) -> usize {
    (line.0 + term.history_size() as i32).max(0) as usize
}

fn address(row: usize, grid: &Grid<Cell>) -> usize {
    let line = Line(row as i32 - grid.history_size() as i32);
    std::ptr::from_ref(&grid[line][Column(0)]).addr()
}

fn wraps(line: Line, grid: &Grid<Cell>) -> bool {
    let last = &grid[line][grid.last_column()];
    last.flags.contains(Flags::WRAPLINE)
}

/// The rows that a line covers, given one of them.
pub(crate) fn whole_line(line: Line, grid: &Grid<Cell>) -> Range<Line> {
    let (mut start, mut last) = (line, line);
    let first = grid.topmost_line().max(line - MAX_WRAPPED);
    while start > first && wraps(start - 1, grid) {
        start -= 1;
    }
    let bottom = grid.bottommost_line().min(line + MAX_WRAPPED);
    while last < bottom && wraps(last, grid) {
        last += 1;
    }
    start..last + 1
}

/// The cells of a line that have text, from left to right, without the blank ones at the end.
fn cells(rows: Range<Line>, grid: &Grid<Cell>) -> impl Iterator<Item = (Point, &Cell)> {
    (rows.start.0..rows.end.0).flat_map(move |line| {
        let line = Line(line);
        let skipped = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        (used(line, &rows, grid).iter().enumerate())
            .filter(move |(_, cell)| !cell.flags.intersects(skipped))
            .map(move |(column, cell)| (Point::new(line, Column(column)), cell))
    })
}

/// The part of a row that has text. Only the last row of a line can have blank cells at its end.
fn used<'a>(line: Line, rows: &Range<Line>, grid: &'a Grid<Cell>) -> &'a [Cell] {
    let row = &grid[line][..];
    let blank = if line == rows.end - 1 {
        row.iter().rev().take_while(|cell| is_blank(cell)).count()
    } else {
        0
    };
    &row[..row.len() - blank]
}

fn is_blank(cell: &Cell) -> bool {
    matches!(cell.c, ' ' | '\t') && cell.zerowidth().is_none()
}

fn text_of(cell: &Cell) -> impl Iterator<Item = char> {
    // A tab is stored in the first cell it covers, and looks like spaces.
    let char = if cell.c == '\t' { ' ' } else { cell.c };
    std::iter::once(char).chain(cell.zerowidth().into_iter().flatten().copied())
}

/// The matches in one line, from left to right.
fn matches(regex: &Regex, rows: Range<Line>, grid: &Grid<Cell>) -> Vec<Match> {
    let text = text_of_line(rows.clone(), grid);
    // A pattern such as `a*` also matches nothing at all, which can't be shown.
    let found = regex.find_iter(&text).map(|found| found.range());
    places(found.filter(|bytes| !bytes.is_empty()), rows, grid)
}

pub(crate) fn text_of_line(rows: Range<Line>, grid: &Grid<Cell>) -> String {
    let columns = grid.columns();
    let mut text = String::with_capacity((rows.end - rows.start).0 as usize * columns);
    let skipped = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
    // The same cells as in `cells`. This is faster, and it runs for every cell of the history and
    // for every screen.
    for line in rows.start.0..rows.end.0 {
        for cell in used(Line(line), &rows, grid) {
            if cell.flags.intersects(skipped) {
                continue;
            }
            match cell.zerowidth() {
                None if cell.c != '\t' => text.push(cell.c),
                _ => text.extend(text_of(cell)),
            }
        }
    }
    text
}

/// Where pieces of a line's text are. They must come from left to right and not be empty.
pub(crate) fn places(
    pieces: impl Iterator<Item = Range<usize>>,
    rows: Range<Line>,
    grid: &Grid<Cell>,
) -> Vec<Match> {
    let mut cells = cells(rows, grid);
    // The bytes of the text that the last cell covers.
    let mut covered = 0..0;
    let mut at = Point::default();
    let mut wide = false;
    let mut cell_with = |byte: usize| {
        while byte >= covered.end {
            let Some((point, cell)) = cells.next() else {
                break;
            };
            let length: usize = text_of(cell).map(char::len_utf8).sum();
            covered = covered.end..covered.end + length;
            at = point;
            wide = cell.flags.contains(Flags::WIDE_CHAR);
        }
        (at, wide)
    };
    pieces
        .map(|bytes| {
            let (start, _) = cell_with(bytes.start);
            let (mut end, wide) = cell_with(bytes.end - 1);
            if wide {
                end.column += 1;
            }
            (start, end)
        })
        .collect()
}

/// The columns that a match covers in each row from `first` to the bottom of the view.
pub(crate) fn rows_in_view<T>(
    (start, end): Match,
    first: Line,
    term: &Term<T>,
) -> impl Iterator<Item = (usize, Range<u16>)> {
    let (top, columns) = (top_of_view(term), term.columns());
    let bottom = top + (term.screen_lines() as i32 - 1);
    (start.line.0.max(first.0)..=end.line.0.min(bottom.0)).map(move |line| {
        let from = if start.line == line {
            start.column.0
        } else {
            0
        };
        let to = if end.line == line {
            end.column.0 + 1
        } else {
            columns
        };
        ((line - top.0) as usize, from as u16..to as u16)
    })
}
