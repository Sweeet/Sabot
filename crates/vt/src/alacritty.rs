//! The adapter for alacritty_terminal.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{self, Dimensions, Grid};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Config, TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::{self, Color, Handler as _, NamedColor, Processor};

use crate::emulation::Emulation;
use crate::find::Finder;
use crate::history::{EXTRA_LINES, Reader};
use crate::marks::{Marker, Marks, is_web_address};
use crate::{
    Appearance, BaseColors, Clear, Cursor, CursorShape, Direction, Found, Highlight,
    HighlightColor, Highlights, HistoryPart, InvalidPattern, Modes, MouseEncoding, MouseEvents,
    Palette, Pattern, Place, Rgb, Run, Screen, Scroll, SelectionKind, Size, Style, Terminal,
    Underline, WebLink,
};

/// Asks who the terminal is.
const ENQUIRY: u8 = 0x05;

/// Everything a program can switch on and leave on when its connection drops.
const RESET_MODES: &[u8] = b"\x1b[?1;5;6;1000;1002;1003;1004;1005;1006;2004l\x1b[?7;25;1007h\
    \x1b[4;20l\x1b>\x1b[r\x1b[0m\x1b(B\x1b)B\x0f\x1b[0 q\
    \x1b]104\x07\x1b]110\x07\x1b]111\x07\x1b]112\x07";

pub(crate) struct Alacritty {
    emulation: Emulation<Events>,
    parser: Processor,
    events: Events,
    title: Option<Arc<str>>,
    history_lines: usize,
    palette: Palette,
    /// While something is being looked for.
    finder: Option<Finder>,
    /// Remembers lines from one screen to the next.
    marker: RefCell<Marker>,
    /// While the history is being read.
    reader: Option<Reader>,
    cursor_shape: CursorShape,
    answerback: Vec<u8>,
}

/// Collects what the terminal reports while it parses, in order.
#[derive(Clone, Default)]
struct Events(Rc<RefCell<Vec<Event>>>);

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        // Clipboard requests are ignored until a task needs them.
        if let Event::PtyWrite(_) | Event::ColorRequest(..) | Event::Title(_) | Event::ResetTitle =
            event
        {
            self.0.borrow_mut().push(event);
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.rows.into()
    }

    fn columns(&self) -> usize {
        self.columns.into()
    }
}

impl Alacritty {
    pub(crate) fn new(size: Size, history_lines: usize) -> Self {
        let config = config(history_lines, CursorShape::default());
        let events = Events::default();
        Self {
            emulation: Emulation::new(Term::new(config, &size, events.clone()), events.clone()),
            parser: Processor::new(),
            events,
            title: None,
            history_lines,
            palette: Palette::default(),
            finder: None,
            marker: RefCell::default(),
            reader: None,
            cursor_shape: CursorShape::default(),
            answerback: Vec::new(),
        }
    }

    fn is_alternate(&self) -> bool {
        self.emulation.term.mode().contains(TermMode::ALT_SCREEN)
    }

    fn restart_search(&mut self) {
        if let Some(finder) = &mut self.finder {
            finder.restart(&self.emulation.term);
        }
    }

    fn set_config(&mut self) {
        let extra = self.reader.as_ref().map_or(0, |_| EXTRA_LINES);
        let config = config(self.history_lines + extra, self.cursor_shape);
        self.emulation.term.set_options(config);
        // It reports the title again, which hasn't changed.
        self.events.0.take();
    }

    /// Goes on with reading the history, without a time until its end.
    fn read(&mut self, until: Option<Instant>) {
        if let Some(mut reader) = self.reader.take() {
            self.on_main_screen(|grid| reader.go_on(grid, until));
            self.reader = Some(reader);
        }
    }

    /// The history belongs to the main screen, also while a program such as an editor covers it.
    fn on_main_screen<T>(&mut self, read: impl FnOnce(&Grid<Cell>) -> T) -> T {
        let is_covered = self.is_alternate();
        let term = &mut self.emulation.term;
        if !is_covered {
            return read(term.grid());
        }
        // It can only be reached by changing to it, and changing back clears the other screen.
        // That one has no history, so the copy is small.
        let (screen, selection) = (term.grid().clone(), term.selection.take());
        term.swap_alt();
        let result = read(term.grid());
        term.swap_alt();
        *term.grid_mut() = screen;
        term.selection = selection;
        result
    }

    /// Scrolls so that the start of the selection can be seen, with some lines around it.
    fn show_selection(&mut self) {
        let selection = self.emulation.term.selection.as_ref();
        let Some(range) = selection.and_then(|selection| selection.to_range(&self.emulation.term))
        else {
            return;
        };
        let rows = self.emulation.term.screen_lines() as i32;
        // Enough that the box for finding text, in the top corner, doesn't cover it.
        let around = 3.min(rows / 4);
        let line = range.start.line.0;
        let row = line + self.emulation.term.grid().display_offset() as i32;
        // The newest lines have nothing below them.
        let lowest = if line >= rows - around {
            rows
        } else {
            rows - around
        };
        if row < around || row >= lowest {
            self.scroll(Scroll::To((rows / 2 - line).max(0) as usize));
        }
    }

    /// Moves the lines above the cursor's line into the history, and drops what is below it.
    fn clear_screen(&mut self) {
        let wraps = |line: Line, term: &Term<Events>| {
            let last = &term.grid()[line][term.last_column()];
            last.flags.contains(Flags::WRAPLINE)
        };
        let rows = self.emulation.term.screen_lines() as i32;
        let cursor = self.emulation.term.grid().cursor.point.line;
        let (mut first, mut last) = (cursor, cursor);
        while first > 0 && wraps(first - 1, &self.emulation.term) {
            first -= 1;
        }
        while last < rows - 1 && wraps(last, &self.emulation.term) {
            last += 1;
        }
        let grid = self.emulation.term.grid_mut();
        if last < rows - 1 {
            grid.reset_region(last + 1..);
        }
        grid.scroll_up(&(Line(0)..Line(rows)), first.0 as usize);
        grid.cursor.point.line -= first;
    }

    fn colors(&self) -> ScreenColors<'_> {
        ScreenColors {
            device: self.emulation.term.colors(),
            palette: &self.palette,
            reversed: self.emulation.reversed,
        }
    }

    fn handle_events(&mut self, replies: &mut Vec<u8>) {
        for event in self.events.0.take() {
            match event {
                Event::PtyWrite(text) => replies.extend_from_slice(text.as_bytes()),
                Event::ColorRequest(index, answer) => {
                    let Rgb { r, g, b } = self.colors().at(index);
                    replies.extend_from_slice(answer(ansi::Rgb { r, g, b }).as_bytes());
                }
                Event::Title(title) => self.title = Some(title.into()),
                Event::ResetTitle => self.title = None,
                _ => {}
            }
        }
    }

    fn point(&self, place: Place) -> (Point, Side) {
        let line = place.line.min(self.emulation.term.total_lines() - 1);
        let column = usize::from(place.column).min(self.emulation.term.last_column().0);
        let side = match place.right_half {
            true => Side::Right,
            false => Side::Left,
        };
        let line = Line(line as i32 - self.emulation.term.history_size() as i32);
        (Point::new(line, Column(column)), side)
    }

    /// The selected columns of each visible row.
    fn selection(&self) -> Vec<Range<u16>> {
        let selection = self.emulation.term.selection.as_ref();
        let Some(range) = selection.and_then(|selection| selection.to_range(&self.emulation.term))
        else {
            return vec![];
        };
        let grid = self.emulation.term.grid();
        let rows = 0..grid.screen_lines() as i32;
        rows.map(|row| {
            let line = Line(row - grid.display_offset() as i32);
            if line < range.start.line || line > range.end.line {
                return 0..0;
            }
            let from_start = range.is_block || line == range.start.line;
            let to_end = range.is_block || line == range.end.line;
            let mut start = if from_start {
                range.start.column
            } else {
                Column(0)
            };
            let mut end = if to_end {
                range.end.column
            } else {
                self.emulation.term.last_column()
            };
            // Both halves of a wide character are copied, so both are shown.
            if start.0 > 0 && grid[line][start].flags.contains(Flags::WIDE_CHAR_SPACER) {
                start -= 1;
            }
            if grid[line][end].flags.contains(Flags::WIDE_CHAR) {
                end += 1;
            }
            start.0 as u16..end.0 as u16 + 1
        })
        .collect()
    }

    fn cursor(&self) -> Option<Cursor> {
        let grid = self.emulation.term.grid();
        let shape = match self.emulation.term.cursor_style().shape {
            ansi::CursorShape::Block | ansi::CursorShape::HollowBlock => CursorShape::Block,
            ansi::CursorShape::Underline => CursorShape::Underline,
            ansi::CursorShape::Beam => CursorShape::Bar,
            ansi::CursorShape::Hidden => return None,
        };
        if !self.emulation.term.mode().contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        let mut point = grid.cursor.point;
        // On the second half of a wide character, the cursor belongs to the whole character.
        if grid[point].flags.contains(Flags::WIDE_CHAR_SPACER) && point.column.0 > 0 {
            point.column -= 1;
        }
        let wide = grid[point].flags.contains(Flags::WIDE_CHAR);
        let point = point_to_viewport(grid.display_offset(), point)
            .filter(|point| point.line < grid.screen_lines())?;
        Some(Cursor {
            column: point.column.0 as u16,
            row: point.line as u16,
            shape,
            wide,
        })
    }
}

impl Terminal for Alacritty {
    fn feed(&mut self, bytes: &[u8], replies: &mut Vec<u8>) {
        // Each byte adds at most one line, apart from rare ones that scroll by a whole screen.
        let room = self.history_lines + EXTRA_LINES;
        if self.reader.is_some() && self.emulation.term.history_size() + bytes.len() > room {
            self.read(None);
        }
        let was_alternate = self.is_alternate();
        // The parser skips the question, so look for it here, to answer in the right order.
        for piece in bytes.split_inclusive(|byte| *byte == ENQUIRY) {
            self.parser.advance(&mut self.emulation, piece);
            self.handle_events(replies);
            if piece.ends_with(&[ENQUIRY]) {
                replies.extend_from_slice(&self.answerback);
            }
        }
        if self.is_alternate() != was_alternate {
            self.restart_search();
        }
    }

    fn set_highlights(&mut self, highlights: Highlights) {
        self.marker.get_mut().set_highlights(highlights);
    }

    fn is_highlighting(&self) -> bool {
        self.marker.borrow().is_unfinished()
    }

    fn set_answerback(&mut self, answer: Vec<u8>) {
        self.answerback = answer;
    }

    fn take_bell(&mut self) -> bool {
        std::mem::take(&mut self.emulation.rang)
    }

    fn resize(&mut self, size: Size) {
        // Lines wrap at other places afterwards.
        self.read(None);
        self.emulation.resize(size);
        self.restart_search();
    }

    fn scroll(&mut self, scroll: Scroll) {
        // alacritty_terminal adds this to its own position, which overflows for huge values.
        let history = i32::try_from(self.emulation.term.history_size()).unwrap_or(i32::MAX / 2);
        let offset = self.emulation.term.grid().display_offset() as i32;
        self.emulation.term.scroll_display(match scroll {
            Scroll::Lines(lines) => grid::Scroll::Delta(lines.clamp(-history, history)),
            Scroll::To(lines) => {
                let target = i32::try_from(lines).unwrap_or(history).min(history);
                grid::Scroll::Delta(target - offset)
            }
            Scroll::Top => grid::Scroll::Top,
            Scroll::Bottom => grid::Scroll::Bottom,
        });
    }

    fn screen(&self) -> Screen {
        let grid = self.emulation.term.grid();
        let offset = grid.display_offset();
        let colors = self.colors();
        let base = colors.base();
        let mut lines = vec![String::with_capacity(grid.columns()); grid.screen_lines()];
        let mut runs = vec![Vec::new(); grid.screen_lines()];
        // Most cells look like the one before them, so the last answer is kept.
        let mut look = Look::of(&Cell::default());
        let mut style = look.style(&colors, &base);
        let mut marker = self.marker.borrow_mut();
        let Marks {
            rows: marked,
            links: found_links,
        } = marker.marks_in_view(&self.emulation.term);
        let mut marked: Vec<_> = (marked.iter()).map(|row| row.iter().peekable()).collect();
        let mut mark = None;
        let mut links = SetLinks::default();
        for cell in grid.display_iter() {
            let Some(point) = point_to_viewport(offset, cell.point) else {
                continue;
            };
            // The first half of a wide character covers its second half. One that didn't fit at
            // the end of a line leaves a blank there.
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let column = point.column.0 as u16;
            let cell_mark = marked.get_mut(point.line).and_then(|row| {
                while row.next_if(|(columns, _)| columns.end <= column).is_some() {}
                let (columns, index) = row.peek()?;
                columns.contains(&column).then_some(*index)
            });
            let cell_look = Look::of(&cell);
            if cell_look != look || cell_mark != mark {
                look = cell_look;
                mark = cell_mark;
                style = look.style(&colors, &base);
                if let Some(highlight) = mark.and_then(|index| marker.highlight(index))
                    && look.is_plain()
                {
                    style.highlight(highlight, &colors, &base);
                }
            }

            let line = &mut lines[point.line];
            let start = line.len();
            // A tab is stored in the first cell it covers.
            line.push(if cell.c == '\t' { ' ' } else { cell.c });
            line.extend(cell.zerowidth().into_iter().flatten());

            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let cluster = wide || cell.zerowidth().is_some();
            if cell.extra.is_some()
                && let Some(link) = cell.hyperlink()
            {
                links.add(link, point.line as u16, column, 1 + u16::from(wide));
            }
            let row: &mut Vec<Run> = &mut runs[point.line];
            match row.last_mut() {
                Some(run) if !cluster && !run.cluster && run.style == style => {
                    run.columns += 1;
                    run.text.end = line.len();
                }
                _ => row.push(Run {
                    column,
                    columns: 1 + u16::from(wide),
                    text: start..line.len(),
                    cluster,
                    style,
                }),
            }
        }
        for (line, row) in lines.iter_mut().zip(&mut runs) {
            line.truncate(line.trim_end_matches(' ').len());
            // Blank cells still matter when they have a background or a line through them.
            while row
                .pop_if(|run| run.text.start >= line.len() && run.style.blank_is_invisible())
                .is_some()
            {}
            for run in row {
                run.text = run.text.start.min(line.len())..run.text.end.min(line.len());
            }
        }

        Screen {
            size: Size {
                columns: grid.columns() as u16,
                rows: grid.screen_lines() as u16,
            },
            lines,
            runs,
            cursor: self.cursor(),
            scroll_offset: offset,
            history_lines: grid.history_size(),
            colors: base,
            modes: modes(*self.emulation.term.mode()),
            title: self.title.clone(),
            selection: self.selection(),
            matches: (self.finder.as_ref())
                .map(|finder| finder.in_view(&self.emulation.term))
                .unwrap_or_default(),
            links: links.finish().chain(found_links).collect(),
        }
    }

    fn set_appearance(&mut self, appearance: Appearance) {
        self.palette = appearance.palette;
        self.cursor_shape = appearance.cursor;
        self.set_config();
    }

    fn select(&mut self, kind: SelectionKind, at: Place) {
        let (point, side) = self.point(at);
        let kind = match kind {
            SelectionKind::Characters => SelectionType::Simple,
            SelectionKind::Words => SelectionType::Semantic,
            SelectionKind::Lines => SelectionType::Lines,
            SelectionKind::Block => SelectionType::Block,
        };
        self.emulation.term.selection = Some(Selection::new(kind, point, side));
    }

    fn extend_selection(&mut self, to: Place) {
        let (point, side) = self.point(to);
        if let Some(selection) = &mut self.emulation.term.selection {
            selection.update(point, side);
        }
    }

    fn select_all(&mut self) {
        let grid = self.emulation.term.grid();
        let start = Point::new(grid.topmost_line(), Column(0));
        let end = Point::new(grid.bottommost_line(), grid.last_column());
        let mut selection = Selection::new(SelectionType::Lines, start, Side::Left);
        selection.update(end, Side::Right);
        self.emulation.term.selection = Some(selection);
    }

    fn clear_selection(&mut self) {
        self.emulation.term.selection = None;
    }

    fn selected_text(&self) -> Option<String> {
        let selected = self.emulation.term.selection_to_string()?;
        let mut text = String::with_capacity(selected.len());
        for (index, line) in selected.split('\n').enumerate() {
            if index > 0 {
                // Programs fill lines with spaces that nobody sees.
                text.truncate(text.trim_end_matches(' ').len());
                text.push('\n');
            }
            text.push_str(line);
        }
        // Whole lines end with a line break, which would press Enter when pasted.
        let whole_lines = (self.emulation.term.selection.as_ref())
            .is_some_and(|selection| selection.ty == SelectionType::Lines);
        if whole_lines {
            text.truncate(text.trim_end_matches([' ', '\n']).len());
        }
        Some(text)
    }

    fn find(&mut self, pattern: Option<&Pattern>) -> Result<(), InvalidPattern> {
        self.finder = None;
        if let Some(pattern) = pattern {
            let mut finder = Finder::new(pattern)?;
            finder.start(None, &self.emulation.term);
            self.finder = Some(finder);
        }
        Ok(())
    }

    fn find_next(&mut self, direction: Direction) {
        if let Some(finder) = &mut self.finder {
            finder.start(Some(direction), &self.emulation.term);
        }
    }

    fn is_searching(&self) -> bool {
        self.finder.as_ref().is_some_and(Finder::is_searching)
    }

    fn go_on_searching(&mut self, until: Instant) -> Option<Found> {
        let found = self
            .finder
            .as_mut()?
            .go_on(until, &mut self.emulation.term)?;
        self.show_selection();
        Some(found)
    }

    fn start_reading(&mut self) {
        let rows = self.on_main_screen(|grid| grid.total_lines());
        self.reader = Some(Reader::new(rows));
        self.set_config();
    }

    fn go_on_reading(&mut self, until: Instant) -> HistoryPart {
        self.read(Some(until));
        let part = (self.reader.as_mut()).map_or_else(HistoryPart::nothing, Reader::take);
        if part.is_last {
            self.stop_reading();
        }
        part
    }

    fn stop_reading(&mut self) {
        if self.reader.take().is_some() {
            self.set_config();
        }
    }

    fn clear(&mut self, what: Clear) {
        if self.is_alternate() {
            return;
        }
        self.read(None);
        if what != Clear::History {
            self.clear_screen();
        }
        if what != Clear::Screen {
            self.emulation.term.grid_mut().clear_history();
        }
        self.emulation.term.selection = None;
        self.emulation.term.scroll_display(grid::Scroll::Bottom);
        self.restart_search();
    }

    fn start_over(&mut self) {
        // The last output can have ended in the middle of an escape sequence.
        self.parser = Processor::new();
        if self.is_alternate() {
            self.parser.advance(&mut self.emulation, b"\x1b[?1049l");
        }
        // Setting the margins moves the cursor.
        let cursor = self.emulation.term.grid().cursor.point;
        self.parser.advance(&mut self.emulation, RESET_MODES);
        self.emulation.term.grid_mut().cursor.point = cursor;
        if cursor.column > 0 {
            self.echo_enter();
        }
        self.restart_search();
        self.events.0.take();
        self.title = None;
    }

    fn text_before_cursor(&self) -> String {
        let grid = self.emulation.term.grid();
        let cursor = &grid.cursor;
        let end = cursor.point.column + usize::from(cursor.input_needs_wrap);
        let last_column = self.emulation.term.last_column();
        let wraps = |line: Line| grid[line][last_column].flags.contains(Flags::WRAPLINE);
        let mut first = cursor.point.line;
        // Longer lines than this are no prompt and no command.
        while first > grid.topmost_line() && cursor.point.line - first < 50 && wraps(first - 1) {
            first -= 1;
        }
        let mut text = String::new();
        let mut line = first;
        while line <= cursor.point.line {
            let cells = match line == cursor.point.line {
                true => &grid[line][..end],
                false => &grid[line][..],
            };
            let covered = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
            let cells = cells.iter().filter(|cell| !cell.flags.intersects(covered));
            // A tab is stored in the first cell it covers.
            text.extend(cells.map(|cell| if cell.c == '\t' { ' ' } else { cell.c }));
            line += 1;
        }
        text
    }

    fn cursor_row(&self) -> u16 {
        self.emulation.term.grid().cursor.point.line.0 as u16
    }

    // These call the terminal directly. Going through the parser would mix the text into an
    // escape sequence that has only partly arrived.
    fn echo_char(&mut self, char: char) {
        self.emulation.term.input(char);
    }

    fn echo_enter(&mut self) {
        self.emulation.term.carriage_return();
        self.emulation.term.linefeed();
    }

    fn echo_backspace(&mut self) {
        let last_column = self.emulation.term.last_column();
        let grid = self.emulation.term.grid_mut();
        let mut point = grid.cursor.point;
        // After the last column is filled, the cursor stays on it until the next character.
        if !grid.cursor.input_needs_wrap {
            if point.column > 0 {
                point.column -= 1;
            } else {
                let above: Line = point.line - 1;
                let wrapped = above >= grid.topmost_line()
                    && point.line > 0
                    && grid[above][last_column].flags.contains(Flags::WRAPLINE);
                if !wrapped {
                    return;
                }
                point = Point::new(above, last_column);
            }
        }
        let wide = grid[point].flags.contains(Flags::WIDE_CHAR_SPACER) && point.column > 0;
        if wide {
            point.column -= 1;
        }
        grid.cursor.point = point;
        grid.cursor.input_needs_wrap = false;
        self.emulation.term.erase_chars(1 + usize::from(wide));
    }

    fn held_until(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    fn release_held(&mut self, replies: &mut Vec<u8>) {
        if self.held_until().is_some() {
            let was_alternate = self.is_alternate();
            self.parser.stop_sync(&mut self.emulation);
            if self.is_alternate() != was_alternate {
                self.restart_search();
            }
            self.handle_events(replies);
        }
    }
}

/// The links that programs set themselves (OSC 8), which can be on any text.
#[derive(Default)]
struct SetLinks(Vec<(Hyperlink, WebLink)>);

impl SetLinks {
    fn add(&mut self, link: Hyperlink, row: u16, column: u16, columns: u16) {
        // Nearly always the last one. A link can also go on after something else, such as the
        // border of a window.
        let known = self.0.iter_mut().rev().find(|(known, _)| *known == link);
        let Some((_, known)) = known else {
            if is_web_address(link.uri()) {
                let address = link.uri().into();
                let cells = vec![(row, column..column + columns)];
                self.0.push((link, WebLink { address, cells }));
            }
            return;
        };
        match known.cells.last_mut() {
            Some((last, covered)) if *last == row && covered.end == column => {
                covered.end += columns;
            }
            _ => known.cells.push((row, column..column + columns)),
        }
    }

    fn finish(self) -> impl Iterator<Item = WebLink> {
        self.0.into_iter().map(|(_, link)| link)
    }
}

/// The parts of a cell that decide how it looks.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    foreground: Color,
    background: Color,
    underline: Option<Color>,
    flags: Flags,
}

impl Look {
    fn of(cell: &Cell) -> Self {
        let layout = Flags::WRAPLINE
            | Flags::WIDE_CHAR
            | Flags::WIDE_CHAR_SPACER
            | Flags::LEADING_WIDE_CHAR_SPACER;
        Self {
            foreground: cell.fg,
            background: cell.bg,
            underline: cell.underline_color(),
            flags: cell.flags.difference(layout),
        }
    }

    /// The device asked for no color here.
    fn is_plain(&self) -> bool {
        self.foreground == Color::Named(NamedColor::Foreground)
            && self.background == Color::Named(NamedColor::Background)
            && !self.flags.contains(Flags::INVERSE)
    }

    fn style(self, colors: &ScreenColors, base: &BaseColors) -> Style {
        let has = |flag| self.flags.contains(flag);
        let mut foreground = match self.foreground {
            // Bold also brightens the first eight colors, as in xterm. Older devices and programs
            // use it as the only way to reach the bright ones.
            Color::Named(name) if has(Flags::BOLD) && (name as usize) < 8 => {
                colors.at(name as usize + 8)
            }
            Color::Indexed(index @ 0..8) if has(Flags::BOLD) => colors.at(usize::from(index) + 8),
            color => colors.resolve(color),
        };
        let mut background = (self.background != Color::Named(NamedColor::Background))
            .then(|| colors.resolve(self.background));
        if has(Flags::DIM) {
            foreground = mix(foreground, background.unwrap_or(base.background));
        }
        if has(Flags::INVERSE) {
            let text = background.unwrap_or(base.background);
            background = Some(foreground);
            foreground = text;
        }
        // The named colors are bright, so that they can be read as text. As a background, they
        // can hide text that programs expect to stand out, such as white on red. The same color
        // twice is hidden on purpose, and exact colors are left alone.
        let named = |color| matches!(color, Color::Named(_) | Color::Indexed(0..16));
        if let Some(background) = background
            && self.foreground != self.background
            && named(self.foreground)
            && named(self.background)
            && contrast(foreground, background) < 3.
        {
            let (dark, light) = (colors.palette.named[0], colors.palette.named[15]);
            foreground = if contrast(dark, background) > contrast(light, background) {
                dark
            } else {
                light
            };
        }
        let underline = [
            (Flags::UNDERLINE, Underline::Single),
            (Flags::DOUBLE_UNDERLINE, Underline::Double),
            (Flags::UNDERCURL, Underline::Curly),
            (Flags::DOTTED_UNDERLINE, Underline::Dotted),
            (Flags::DASHED_UNDERLINE, Underline::Dashed),
        ];
        Style {
            foreground,
            background,
            bold: has(Flags::BOLD),
            italic: has(Flags::ITALIC),
            hidden: has(Flags::HIDDEN),
            strikethrough: has(Flags::STRIKEOUT),
            underline: underline
                .into_iter()
                .find_map(|(flag, kind)| has(flag).then_some(kind)),
            underline_color: self.underline.map(|color| colors.resolve(color)),
        }
    }
}

impl Style {
    fn highlight(&mut self, highlight: &Highlight, colors: &ScreenColors, base: &BaseColors) {
        let color = match highlight.color {
            Some(HighlightColor::Named(index)) => colors.at(usize::from(index.min(15))),
            Some(HighlightColor::Exact(color)) => color,
            None => self.foreground,
        };
        self.bold |= highlight.bold;
        self.foreground = color;
        if highlight.reverse {
            self.background = Some(color);
            let (dark, light) = (base.background, base.foreground);
            self.foreground = if contrast(dark, color) > contrast(light, color) {
                dark
            } else {
                light
            };
        }
    }

    fn blank_is_invisible(&self) -> bool {
        self.background.is_none() && self.underline.is_none() && !self.strikethrough
    }
}

/// The device's own choices, and the palette for everything else.
struct ScreenColors<'a> {
    device: &'a Colors,
    palette: &'a Palette,
    /// Text and background are swapped.
    reversed: bool,
}

impl ScreenColors<'_> {
    fn resolve(&self, color: Color) -> Rgb {
        match color {
            Color::Named(name) => self.at(name as usize),
            Color::Indexed(index) => self.at(index.into()),
            Color::Spec(ansi::Rgb { r, g, b }) => Rgb { r, g, b },
        }
    }

    /// Looks up a color by alacritty_terminal's numbering.
    fn at(&self, index: usize) -> Rgb {
        const FOREGROUND: usize = NamedColor::Foreground as usize;
        const BACKGROUND: usize = NamedColor::Background as usize;
        const CURSOR: usize = NamedColor::Cursor as usize;
        let index = match index {
            FOREGROUND if self.reversed => BACKGROUND,
            BACKGROUND if self.reversed => FOREGROUND,
            index => index,
        };
        if let Some(ansi::Rgb { r, g, b }) = self.device[index] {
            return Rgb { r, g, b };
        }
        match index {
            0..=255 => self.palette.indexed(index as u8),
            BACKGROUND => self.palette.background,
            // The usual one is about as bright as the text, which is the background now.
            CURSOR if self.reversed => self.palette.background,
            CURSOR => self.palette.cursor,
            // The dim colors are never stored in a cell. We dim when we draw.
            _ => self.palette.foreground,
        }
    }

    fn base(&self) -> BaseColors {
        BaseColors {
            foreground: self.at(NamedColor::Foreground as usize),
            background: self.at(NamedColor::Background as usize),
            cursor: self.at(NamedColor::Cursor as usize),
        }
    }
}

fn config(history_lines: usize, cursor: CursorShape) -> Config {
    Config {
        scrolling_history: history_lines,
        default_cursor_style: ansi::CursorStyle {
            shape: match cursor {
                CursorShape::Block => ansi::CursorShape::Block,
                CursorShape::Underline => ansi::CursorShape::Underline,
                CursorShape::Bar => ansi::CursorShape::Beam,
            },
            blinking: false,
        },
        ..Config::default()
    }
}

/// How well one color stands out from another, from 1 to 21. Close to how WCAG defines it, but
/// quicker, because this runs while drawing.
fn contrast(a: Rgb, b: Rgb) -> f32 {
    let brightness = |Rgb { r, g, b }: Rgb| {
        let [r, g, b] = [r, g, b].map(|part| (f32::from(part) / 255.).powi(2));
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (brightness(a), brightness(b));
    a.max(b) / a.min(b)
}

/// A third of the way from `color` to `towards`.
fn mix(color: Rgb, towards: Rgb) -> Rgb {
    let mix = |a: u8, b: u8| ((2 * u16::from(a) + u16::from(b)) / 3) as u8;
    Rgb {
        r: mix(color.r, towards.r),
        g: mix(color.g, towards.g),
        b: mix(color.b, towards.b),
    }
}

fn modes(mode: TermMode) -> Modes {
    let has = |flag| mode.contains(flag);
    Modes {
        application_cursor: has(TermMode::APP_CURSOR),
        newline: has(TermMode::LINE_FEED_NEW_LINE),
        alternate_screen: has(TermMode::ALT_SCREEN),
        alternate_scroll: has(TermMode::ALTERNATE_SCROLL),
        focus_events: has(TermMode::FOCUS_IN_OUT),
        bracketed_paste: has(TermMode::BRACKETED_PASTE),
        mouse: if has(TermMode::MOUSE_MOTION) {
            MouseEvents::Moves
        } else if has(TermMode::MOUSE_DRAG) {
            MouseEvents::Drags
        } else if has(TermMode::MOUSE_REPORT_CLICK) {
            MouseEvents::Buttons
        } else {
            MouseEvents::None
        },
        mouse_encoding: if has(TermMode::SGR_MOUSE) {
            MouseEncoding::Sgr
        } else if has(TermMode::UTF8_MOUSE) {
            MouseEncoding::Utf8
        } else {
            MouseEncoding::Legacy
        },
    }
}
