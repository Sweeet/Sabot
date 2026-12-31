//! Device output as plain lines, for logs: what a person would have read, without colors and with
//! corrections applied.

use std::mem;
use std::time::Instant;

use alacritty_terminal::vte::ansi::{
    CharsetIndex, ClearMode, Handler, LineClearMode, Mode, NamedPrivateMode, PrivateMode,
    Processor, StandardCharset,
};
use unicode_width::UnicodeWidthChar as _;

use crate::Size;

/// What a hidden piece of text becomes, whatever its length was.
pub const MASK: &str = "****";

/// A device can print forever without a line break.
const LONGEST_LINE: usize = 65_536;

const TAB: usize = 8;

/// Turns output into lines, each handed out once it is finished.
///
/// It follows the cursor within the line being printed, also where that has wrapped, because that
/// is where typing is corrected. A line that was left is finished: if a program goes back up to
/// change it, the new text counts as another line. Full-screen programs are left out.
pub struct PlainText {
    parser: Processor,
    text: Text,
}

struct Text {
    size: Size,
    /// The line being printed. It fills the width of the screen before it goes on in the next row.
    cells: Vec<Cell>,
    /// The combining marks in this line. A cell has the number of its own, counted from one.
    marks: Vec<String>,
    /// Where the cursor is in `cells`. This can be past their end.
    at: usize,
    /// Where the cursor's row starts in `cells`.
    row_start: usize,
    /// The last column is filled, and the next character starts a new row.
    wraps: bool,
    /// The cursor's row on the screen.
    row: usize,
    saved: (usize, usize),
    alternate_screen: bool,
    insert: bool,
    no_wrap: bool,
    charset: usize,
    charsets: [StandardCharset; 4],
    /// What is printed now is hidden.
    hides: bool,
    /// Everything from here to the end of the line is hidden.
    hidden_from: Option<usize>,
    finished: Vec<String>,
}

/// Small, because this is copied for every character.
#[derive(Clone, Copy)]
struct Cell {
    char: char,
    hidden: bool,
    /// Zero for none.
    marks: u16,
}

impl Cell {
    const BLANK: Self = Self::new(' ');
    /// Belongs to the wide character beside it.
    const COVERED: Self = Self::new('\0');

    const fn new(char: char) -> Self {
        Self {
            char,
            hidden: false,
            marks: 0,
        }
    }
}

impl PlainText {
    /// Carries on from a terminal whose cursor is in `row`, after the text `before` it.
    pub(crate) fn new(size: Size, row: u16, alternate_screen: bool, before: &str) -> Self {
        let mut text = Text {
            size,
            cells: vec![],
            marks: vec![],
            at: 0,
            row_start: 0,
            wraps: false,
            row: 0,
            saved: (0, 0),
            alternate_screen: false,
            insert: false,
            no_wrap: false,
            charset: 0,
            charsets: [StandardCharset::Ascii; 4],
            hides: false,
            hidden_from: None,
            finished: vec![],
        };
        for char in before.chars() {
            text.input(char);
        }
        text.row = row.into();
        text.alternate_screen = alternate_screen;
        Self {
            parser: Processor::new(),
            text,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        // A program that asked to hold back changes may never say that it is done.
        let held_until = self.parser.sync_timeout().sync_timeout();
        if held_until.is_some_and(|until| Instant::now() >= until) {
            self.parser.stop_sync(&mut self.text);
        }
        self.parser.advance(&mut self.text, bytes);
    }

    /// `row` is where the cursor is afterwards.
    pub fn resize(&mut self, size: Size, row: u16) {
        self.text.size = size;
        self.text.row = row.into();
        let next = self.text.at + usize::from(self.text.wraps);
        self.text.move_to(next);
    }

    /// Something typed that the device doesn't show itself. See [`crate::Terminal::echo_char`].
    pub fn echo_char(&mut self, char: char, hidden: bool) {
        self.text.hides = hidden;
        self.text.input(char);
        self.text.hides = false;
    }

    pub fn echo_enter(&mut self) {
        self.text.carriage_return();
        self.text.linefeed();
    }

    pub fn echo_backspace(&mut self) {
        self.text.erase_before_cursor();
    }

    /// The line being printed, up to the cursor.
    pub fn before_cursor(&self) -> String {
        let text = &self.text;
        let end = text.at + usize::from(text.wraps);
        let cells = text.cells[..end.min(text.cells.len())].iter();
        let chars = cells.map(|cell| cell.char);
        chars.filter(|char| *char != '\0').collect()
    }

    /// The last visible character before the cursor. Cheaper than the whole line.
    pub fn last_char(&self) -> Option<char> {
        let text = &self.text;
        let end = text.at + usize::from(text.wraps);
        let cells = text.cells[..end.min(text.cells.len())].iter().rev();
        cells
            .map(|cell| cell.char)
            .find(|char| !matches!(char, ' ' | '\0'))
    }

    /// Hides everything that follows in this line, such as the answer to a password prompt.
    pub fn hide_rest(&mut self) {
        let from = self.text.at + usize::from(self.text.wraps);
        self.text.hidden_from.get_or_insert(from);
    }

    /// The lines finished since the last call, without spaces at their ends.
    pub fn take_lines(&mut self) -> Vec<String> {
        mem::take(&mut self.text.finished)
    }

    /// Finishes the last line, if there is something in it.
    pub fn end(&mut self) {
        self.parser.stop_sync(&mut self.text);
        self.text.leave();
    }
}

impl Text {
    fn width(&self) -> usize {
        usize::from(self.size.columns).max(2)
    }

    fn column(&self) -> usize {
        self.at - self.row_start
    }

    /// The end of the cursor's row, or of the line if that comes first.
    fn row_end(&self) -> usize {
        (self.row_start + self.width()).min(self.cells.len())
    }

    fn move_to(&mut self, at: usize) {
        self.at = at;
        self.row_start = at - at % self.width();
        self.wraps = false;
    }

    fn down_one(&mut self) {
        let last = usize::from(self.size.rows).saturating_sub(1);
        self.row = (self.row + 1).min(last);
    }

    fn next_row(&mut self) {
        self.move_to(self.row_start + self.width());
        self.down_one();
    }

    fn put(&mut self, at: usize, cell: Cell) {
        if at == self.cells.len() {
            self.cells.push(cell);
            return;
        }
        if at > self.cells.len() {
            self.cells.resize(at + 1, Cell::BLANK);
        }
        // Half a wide character is nothing.
        if self.cells[at].char == '\0' && at > 0 {
            self.cells[at - 1] = Cell::BLANK;
        }
        if let Some(next) = self.cells.get_mut(at + 1)
            && next.char == '\0'
        {
            *next = Cell::BLANK;
        }
        self.cells[at] = cell;
    }

    fn blank(&mut self, from: usize, to: usize) {
        if to >= self.cells.len() {
            self.cells.truncate(from);
        } else {
            for at in from..to {
                self.put(at, Cell::BLANK);
            }
        }
    }

    fn finish(&mut self) {
        let hidden_from = self.hidden_from.take().unwrap_or(usize::MAX);
        let blank = |cell: &Cell| matches!(cell.char, ' ' | '\0') && cell.marks == 0;
        let end = self.cells.iter().rposition(|cell| !blank(cell));
        let mut line = String::with_capacity(self.cells.len());
        let mut hiding = false;
        for (at, cell) in self.cells[..end.map_or(0, |end| end + 1)]
            .iter()
            .enumerate()
        {
            if cell.hidden || at >= hidden_from {
                if !mem::replace(&mut hiding, true) {
                    line.push_str(MASK);
                }
                continue;
            }
            hiding = false;
            if cell.char != '\0' {
                line.push(cell.char);
            }
            if cell.marks > 0 {
                line.push_str(&self.marks[usize::from(cell.marks) - 1]);
            }
        }
        self.finished.push(line);
        self.cells.clear();
        self.marks.clear();
        self.move_to(self.column());
    }

    /// The cursor goes somewhere else, or the line is wiped from the screen.
    fn leave(&mut self) {
        if self.cells.iter().any(|cell| cell.char != ' ') {
            self.finish();
        } else {
            self.cells.clear();
            self.hidden_from = None;
            self.move_to(self.column());
        }
    }

    fn go(&mut self, row: usize, column: usize) {
        let row = row.min(usize::from(self.size.rows).saturating_sub(1));
        let column = column.min(self.width() - 1);
        let in_line = self.at / self.width();
        let rows = self.cells.len().div_ceil(self.width()).max(in_line + 1);
        if row + in_line >= self.row && row + in_line < self.row + rows {
            self.move_to((row + in_line - self.row) * self.width() + column);
        } else if row < self.row {
            self.leave();
            self.move_to(column);
        } else {
            self.finish();
            // However far it jumps, one empty line shows the gap.
            if row + in_line > self.row + rows {
                self.finished.push(String::new());
            }
            self.move_to(column);
        }
        self.row = row;
    }

    fn erase_before_cursor(&mut self) {
        if self.alternate_screen {
            return;
        }
        if !self.wraps {
            if self.at == 0 {
                return;
            }
            if self.column() == 0 {
                self.row = self.row.saturating_sub(1);
            }
            self.move_to(self.at - 1);
        }
        self.wraps = false;
        let covered = |cell: &Cell| cell.char == '\0';
        let mut end = self.at + 1;
        if self.cells.get(self.at).is_some_and(covered) && self.at > 0 {
            self.at -= 1;
            end = self.at + 2;
        }
        self.blank(self.at, end);
    }
}

impl Handler for Text {
    fn input(&mut self, char: char) {
        if self.alternate_screen {
            return;
        }
        // Nearly everything is this.
        if matches!(char, ' '..='~')
            && self.at == self.cells.len()
            && self.at < LONGEST_LINE
            && !(self.wraps || self.insert || self.hides)
            && self.charsets[self.charset] == StandardCharset::Ascii
        {
            self.cells.push(Cell::new(char));
            if self.column() + 1 == self.width() {
                self.wraps = !self.no_wrap;
            } else {
                self.at += 1;
            }
            return;
        }
        let char = self.charsets[self.charset].map(char);
        let Some(width) = char.width() else {
            return;
        };
        if width == 0 {
            let before = self.at + usize::from(self.wraps);
            let count = self.cells.len();
            let cells = &mut self.cells[..before.min(count)];
            if let Some(cell) = cells.iter_mut().rfind(|cell| cell.char != '\0') {
                if cell.marks == 0 && self.marks.len() < usize::from(u16::MAX) {
                    self.marks.push(String::new());
                    cell.marks = self.marks.len() as u16;
                }
                if cell.marks > 0 {
                    self.marks[usize::from(cell.marks) - 1].push(char);
                }
            }
            return;
        }
        if self.wraps {
            self.next_row();
        }
        if self.cells.len() >= LONGEST_LINE && self.column() == 0 {
            let hides = self.hidden_from.is_some();
            self.finish();
            self.hidden_from = hides.then_some(0);
        }
        if self.column() + width > self.width() {
            self.put(self.at, Cell::COVERED);
            self.next_row();
        }
        if self.insert {
            self.insert_blank(width);
        }
        let hidden = self.hides;
        let new = |char| Cell {
            hidden,
            ..Cell::new(char)
        };
        self.put(self.at, new(char));
        if width == 2 {
            self.at += 1;
            if self.at < self.cells.len() {
                self.put(self.at, Cell::BLANK);
                self.cells[self.at] = new('\0');
            } else {
                self.cells.push(new('\0'));
            }
        }
        if self.column() + 1 == self.width() {
            self.wraps = !self.no_wrap;
        } else {
            self.at += 1;
        }
    }

    fn goto(&mut self, row: i32, column: usize) {
        if !self.alternate_screen {
            self.go(usize::try_from(row).unwrap_or(0), column);
        }
    }

    fn goto_line(&mut self, row: i32) {
        self.goto(row, self.column());
    }

    fn goto_col(&mut self, column: usize) {
        if !self.alternate_screen {
            self.move_to(self.row_start + column.min(self.width() - 1));
        }
    }

    fn move_up(&mut self, rows: usize) {
        if !self.alternate_screen {
            self.go(self.row.saturating_sub(rows), self.column());
        }
    }

    fn move_down(&mut self, rows: usize) {
        if !self.alternate_screen {
            self.go(self.row.saturating_add(rows), self.column());
        }
    }

    fn move_up_and_cr(&mut self, rows: usize) {
        self.move_up(rows);
        self.carriage_return();
    }

    fn move_down_and_cr(&mut self, rows: usize) {
        self.move_down(rows);
        self.carriage_return();
    }

    fn move_forward(&mut self, columns: usize) {
        self.goto_col(self.column().saturating_add(columns));
    }

    fn move_backward(&mut self, columns: usize) {
        self.goto_col(self.column().saturating_sub(columns));
    }

    fn backspace(&mut self) {
        self.move_backward(1);
    }

    fn carriage_return(&mut self) {
        self.goto_col(0);
    }

    fn put_tab(&mut self, count: u16) {
        if self.wraps && !self.alternate_screen {
            self.next_row();
        } else {
            self.move_forward_tabs(count);
        }
    }

    fn move_forward_tabs(&mut self, count: u16) {
        self.goto_col((self.column() / TAB + usize::from(count)) * TAB);
    }

    fn move_backward_tabs(&mut self, count: u16) {
        self.goto_col((self.column().div_ceil(TAB)).saturating_sub(count.into()) * TAB);
    }

    fn linefeed(&mut self) {
        if self.alternate_screen {
            return;
        }
        if self.row_start + self.width() < self.cells.len() {
            self.move_to(self.at + self.width());
        } else {
            self.finish();
        }
        self.down_one();
    }

    fn reverse_index(&mut self) {
        if self.alternate_screen {
        } else if self.row > 0 {
            self.move_up(1);
        } else {
            self.leave();
        }
    }

    fn insert_blank(&mut self, count: usize) {
        if self.alternate_screen || self.at >= self.cells.len() {
            return;
        }
        let count = count.min(self.width() - self.column());
        let (start, end) = (self.row_start, self.row_end());
        self.cells
            .splice(self.at..self.at, vec![Cell::BLANK; count]);
        // What no longer fits in the row is lost.
        let fits = (start + self.width()).min(end + count);
        self.cells.drain(fits..end + count);
    }

    fn delete_chars(&mut self, count: usize) {
        if self.alternate_screen || self.at >= self.cells.len() {
            return;
        }
        let end = self.row_end();
        let count = count.min(end - self.at);
        self.cells.drain(self.at..self.at + count);
        if end - count < self.cells.len() {
            self.cells
                .splice(end - count..end - count, vec![Cell::BLANK; count]);
        }
    }

    fn erase_chars(&mut self, count: usize) {
        if !self.alternate_screen {
            let end = self.row_end().min(self.at.saturating_add(count));
            self.blank(self.at, end);
        }
    }

    fn clear_line(&mut self, mode: LineClearMode) {
        if self.alternate_screen {
            return;
        }
        let end = self.row_end();
        match mode {
            LineClearMode::Right if self.wraps => {}
            LineClearMode::Right => self.blank(self.at, end),
            LineClearMode::Left => self.blank(self.row_start, end.min(self.at + 1)),
            LineClearMode::All => self.blank(self.row_start, end),
        }
    }

    fn clear_screen(&mut self, mode: ClearMode) {
        if self.alternate_screen {
            return;
        }
        match mode {
            ClearMode::Below => self.cells.truncate(self.at + usize::from(self.wraps)),
            ClearMode::Above => self.blank(0, self.cells.len().min(self.at + 1)),
            // It has been read, so it stays in the log.
            ClearMode::All => self.leave(),
            ClearMode::Saved => {}
        }
    }

    fn insert_blank_lines(&mut self, _: usize) {
        if !self.alternate_screen {
            self.leave();
        }
    }

    fn delete_lines(&mut self, _: usize) {
        if !self.alternate_screen {
            self.leave();
        }
    }

    fn save_cursor_position(&mut self) {
        if !self.alternate_screen {
            self.saved = (self.row, self.column());
        }
    }

    fn restore_cursor_position(&mut self) {
        if !self.alternate_screen {
            self.go(self.saved.0, self.saved.1);
        }
    }

    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        if top < bottom.unwrap_or(self.size.rows.into()) {
            self.goto(0, 0);
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        self.insert |= is_insert(mode);
    }

    fn unset_mode(&mut self, mode: Mode) {
        self.insert &= !is_insert(mode);
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        match mode {
            PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor)
            | PrivateMode::Unknown(47 | 1047) => {
                self.alternate_screen = true;
            }
            PrivateMode::Named(NamedPrivateMode::LineWrap) => self.no_wrap = false,
            PrivateMode::Unknown(1048) => self.save_cursor_position(),
            _ => {}
        }
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        match mode {
            PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor)
            | PrivateMode::Unknown(47 | 1047) => {
                self.alternate_screen = false;
            }
            PrivateMode::Named(NamedPrivateMode::LineWrap) => self.no_wrap = true,
            PrivateMode::Unknown(1048) => self.restore_cursor_position(),
            _ => {}
        }
    }

    fn set_active_charset(&mut self, index: CharsetIndex) {
        self.charset = index as usize;
    }

    fn configure_charset(&mut self, index: CharsetIndex, charset: StandardCharset) {
        self.charsets[index as usize] = charset;
    }

    fn reset_state(&mut self) {
        self.alternate_screen = false;
        self.leave();
        self.move_to(0);
        self.row = 0;
        (self.insert, self.no_wrap) = (false, false);
        (self.charset, self.charsets) = (0, [StandardCharset::Ascii; 4]);
    }
}

fn is_insert(mode: Mode) -> bool {
    use alacritty_terminal::vte::ansi::NamedMode;
    matches!(mode, Mode::Named(NamedMode::Insert))
}
