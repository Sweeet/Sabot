//! What alacritty_terminal leaves out or does differently from a real VT terminal, found with
//! vttest. Everything else goes straight to it. `docs/terminal-gaps.md` lists what is still
//! missing.

use std::ops::Range;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{
    Attr, CharsetIndex, ClearMode, CursorShape, CursorStyle, Handler, Hyperlink, KeyboardModes,
    KeyboardModesApplyBehavior, LineClearMode, Mode, ModifyOtherKeys, NamedPrivateMode,
    PrivateMode, Rgb, StandardCharset, TabulationClearMode,
};

use crate::Size;

const REVERSE_SCREEN: u16 = 5;
/// Older ways to ask for the alternate screen and to save the cursor.
const ALTERNATE_SCREEN: [u16; 2] = [47, 1047];
const SAVE_CURSOR: u16 = 1048;

const ORIGIN: PrivateMode = PrivateMode::Named(NamedPrivateMode::Origin);
const FULL_ALTERNATE_SCREEN: PrivateMode =
    PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor);

pub(crate) struct Emulation<T: EventListener> {
    pub term: Term<T>,
    events: T,
    /// The lines that scroll. The terminal has this too, but keeps it to itself.
    region: Range<Line>,
    charset: CharsetIndex,
    /// What saving the cursor keeps besides what the terminal saves: whether positions count from
    /// the top of the region, and the character set in use.
    saved: (bool, CharsetIndex),
    /// How much history there was when the alternate screen was entered.
    history_behind: usize,
    /// Text and background are swapped on the whole screen.
    pub reversed: bool,
    pub rang: bool,
}

impl<T: EventListener> Emulation<T> {
    pub fn new(term: Term<T>, events: T) -> Self {
        let region = whole_screen(&term);
        Self {
            term,
            events,
            region,
            charset: CharsetIndex::default(),
            saved: Default::default(),
            history_behind: 0,
            reversed: false,
            rang: false,
        }
    }

    pub fn resize(&mut self, size: impl Dimensions) {
        let (columns, lines) = (self.term.columns(), self.term.screen_lines());
        if (columns, lines) != (size.columns(), size.screen_lines()) {
            let history = self.term.history_size();
            self.term.resize(size);
            self.region = whole_screen(&self.term);
            self.fill_from_history(history);
        }
    }

    /// Lines that wrap in a narrower window push the first ones into the history, even with room
    /// below the cursor. Brings back as many as fit there.
    fn fill_from_history(&mut self, history_before: usize) {
        let pushed = self.term.history_size().saturating_sub(history_before);
        if pushed == 0 || self.is_alternate() {
            return;
        }
        let grid = self.term.grid();
        let below = grid.cursor.point.line.0 + 1..grid.screen_lines() as i32;
        let room = below.rev().take_while(|line| grid[Line(*line)].is_clear());
        let count = room.take(pushed).count();
        if count > 0 {
            // Fewer rows drop the empty ones, and more rows are filled from the history.
            let size = Size {
                columns: self.term.columns() as u16,
                rows: self.term.screen_lines() as u16,
            };
            self.term.resize(Size {
                rows: size.rows - count as u16,
                ..size
            });
            self.term.resize(size);
        }
    }

    fn is_alternate(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    fn set_alternate(&mut self, on: bool) {
        if on == self.is_alternate() {
            return;
        }
        if on {
            self.history_behind = self.term.history_size();
            self.term.set_private_mode(FULL_ALTERNATE_SCREEN);
        } else {
            self.term.unset_private_mode(FULL_ALTERNATE_SCREEN);
            // The window may have changed meanwhile.
            self.fill_from_history(self.history_behind);
        }
    }

    fn counts_from_region(&self) -> bool {
        self.term.mode().contains(TermMode::ORIGIN)
    }

    /// Moves up or down, and stops at the edge of the region, or of the screen if the cursor is
    /// already past the region.
    fn move_lines(&mut self, lines: i32) {
        let last = self.term.bottommost_line();
        let line = self.term.grid().cursor.point.line;
        let top = Some(self.region.start).filter(|top| line >= *top);
        let bottom = Some(self.region.end - 1).filter(|bottom| line <= *bottom);
        let target = Line(line.0.saturating_add(lines));
        let target = target.clamp(top.unwrap_or(Line(0)), bottom.unwrap_or(last));
        self.place_cursor(target, self.term.grid().cursor.point.column);
    }

    fn place_cursor(&mut self, line: Line, column: Column) {
        let cursor = &mut self.term.grid_mut().cursor;
        cursor.point.line = line;
        cursor.point.column = column;
        cursor.input_needs_wrap = false;
    }

    fn set_other_mode(&mut self, mode: u16, on: bool) {
        match mode {
            REVERSE_SCREEN => self.reversed = on,
            SAVE_CURSOR if on => self.save_cursor_position(),
            SAVE_CURSOR => self.restore_cursor_position(),
            mode if ALTERNATE_SCREEN.contains(&mode) => self.set_alternate(on),
            _ => {}
        }
    }

    /// Changing the number of columns also clears the region.
    fn after_mode(&mut self, mode: PrivateMode) {
        if mode == PrivateMode::Named(NamedPrivateMode::ColumnMode) {
            self.region = whole_screen(&self.term);
        }
    }
}

fn whole_screen(term: &impl Dimensions) -> Range<Line> {
    Line(0)..Line(term.screen_lines() as i32)
}

fn lines(count: usize) -> i32 {
    i32::try_from(count).unwrap_or(i32::MAX)
}

/// Methods that only pass on what they get.
macro_rules! pass_on {
    ($($name:ident($($argument:ident: $type:ty),*);)*) => {
        $(#[inline]
        fn $name(&mut self, $($argument: $type),*) {
            self.term.$name($($argument),*);
        })*
    };
}

impl<T: EventListener> Handler for Emulation<T> {
    fn bell(&mut self) {
        self.rang = true;
    }

    fn move_up(&mut self, count: usize) {
        self.move_lines(-lines(count));
    }

    fn move_down(&mut self, count: usize) {
        self.move_lines(lines(count));
    }

    fn move_up_and_cr(&mut self, count: usize) {
        self.move_lines(-lines(count));
        self.term.carriage_return();
    }

    fn move_down_and_cr(&mut self, count: usize) {
        self.move_lines(lines(count));
        self.term.carriage_return();
    }

    /// Stays on its line, also when lines are counted from the region.
    fn goto_col(&mut self, column: usize) {
        let line = self.term.grid().cursor.point.line;
        self.place_cursor(line, Column(column).min(self.term.last_column()));
    }

    fn device_status(&mut self, what: usize) {
        if what == 6 && self.counts_from_region() {
            let point = self.term.grid().cursor.point;
            let (line, column) = (point.line - self.region.start.0 + 1, point.column + 1);
            let report = Event::PtyWrite(format!("\x1b[{line};{column}R"));
            self.events.send_event(report);
        } else {
            self.term.device_status(what);
        }
    }

    fn save_cursor_position(&mut self) {
        self.saved = (self.counts_from_region(), self.charset);
        self.term.save_cursor_position();
    }

    fn restore_cursor_position(&mut self) {
        let (from_region, charset) = self.saved;
        // These move the cursor, so they come first.
        if from_region {
            self.term.set_private_mode(ORIGIN);
        } else {
            self.term.unset_private_mode(ORIGIN);
        }
        self.set_active_charset(charset);
        self.term.restore_cursor_position();
    }

    fn set_active_charset(&mut self, charset: CharsetIndex) {
        self.charset = charset;
        self.term.set_active_charset(charset);
    }

    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        let screen = self.term.screen_lines();
        let bottom = bottom.unwrap_or(screen).min(screen);
        // One line can't scroll. Real terminals ignore this.
        if top < bottom {
            self.region = Line(top as i32 - 1)..Line(bottom as i32);
            self.term.set_scrolling_region(top, Some(bottom));
        }
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        match mode {
            PrivateMode::Unknown(mode) => self.set_other_mode(mode, true),
            FULL_ALTERNATE_SCREEN => self.set_alternate(true),
            mode => self.term.set_private_mode(mode),
        }
        self.after_mode(mode);
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        match mode {
            PrivateMode::Unknown(mode) => self.set_other_mode(mode, false),
            FULL_ALTERNATE_SCREEN => self.set_alternate(false),
            mode => self.term.unset_private_mode(mode),
        }
        self.after_mode(mode);
        if mode == ORIGIN {
            self.term.goto(0, 0);
        }
    }

    fn reset_state(&mut self) {
        self.term.reset_state();
        self.region = whole_screen(&self.term);
        self.charset = CharsetIndex::default();
        self.saved = Default::default();
        self.reversed = false;
    }

    pass_on! {
        set_title(title: Option<String>);
        set_cursor_style(style: Option<CursorStyle>);
        set_cursor_shape(shape: CursorShape);
        input(char: char);
        goto(line: i32, column: usize);
        goto_line(line: i32);
        insert_blank(count: usize);
        identify_terminal(intermediate: Option<char>);
        move_forward(columns: usize);
        move_backward(columns: usize);
        put_tab(count: u16);
        backspace();
        carriage_return();
        linefeed();
        substitute();
        newline();
        set_horizontal_tabstop();
        scroll_up(count: usize);
        scroll_down(count: usize);
        insert_blank_lines(count: usize);
        delete_lines(count: usize);
        erase_chars(count: usize);
        delete_chars(count: usize);
        move_backward_tabs(count: u16);
        move_forward_tabs(count: u16);
        clear_line(mode: LineClearMode);
        clear_screen(mode: ClearMode);
        clear_tabs(mode: TabulationClearMode);
        set_tabs(interval: u16);
        reverse_index();
        terminal_attribute(attribute: Attr);
        set_mode(mode: Mode);
        unset_mode(mode: Mode);
        report_mode(mode: Mode);
        report_private_mode(mode: PrivateMode);
        set_keypad_application_mode();
        unset_keypad_application_mode();
        configure_charset(index: CharsetIndex, charset: StandardCharset);
        set_color(index: usize, color: Rgb);
        dynamic_color_sequence(prefix: String, index: usize, terminator: &str);
        reset_color(index: usize);
        clipboard_store(clipboard: u8, base64: &[u8]);
        clipboard_load(clipboard: u8, terminator: &str);
        decaln();
        push_title();
        pop_title();
        text_area_size_pixels();
        text_area_size_chars();
        set_hyperlink(link: Option<Hyperlink>);
        report_keyboard_mode();
        push_keyboard_mode(mode: KeyboardModes);
        pop_keyboard_modes(count: u16);
        set_keyboard_mode(mode: KeyboardModes, behavior: KeyboardModesApplyBehavior);
        set_modify_other_keys(mode: ModifyOtherKeys);
        report_modify_other_keys();
    }
}
