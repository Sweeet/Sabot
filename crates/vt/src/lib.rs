//! Our terminal interface and the engine adapter. Only this crate may name `alacritty_terminal` types.

mod alacritty;
mod emulation;
mod find;
mod history;
mod marks;
mod palette;
mod plain_text;

use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

pub use find::{Direction, Found, InvalidPattern, Pattern};
pub use history::HistoryPart;
pub use marks::{Highlight, HighlightColor, Highlights, InvalidHighlight, WebLink};
pub use palette::{Appearance, Palette};
pub use plain_text::{MASK, PlainText};

/// Lines of history per terminal. Each one is stored at full width, so at 200 columns a full
/// history takes about 620 MB (decision 15).
pub const HISTORY_LINES: usize = 128_000;

/// A wide character needs two columns, and alacritty_terminal relies on having room for one.
pub const MIN_COLUMNS: u16 = 2;

/// Creates the terminal that sessions use.
pub fn create_terminal(size: Size) -> Box<dyn Terminal> {
    Box::new(alacritty::Alacritty::new(size, HISTORY_LINES))
}

/// The visible area, in character cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    /// Positive moves back into history, negative towards the newest line.
    Lines(i32),
    /// To this many lines above the newest one.
    To(usize),
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionKind {
    Characters,
    Words,
    Lines,
    /// The same columns of several lines.
    Block,
}

/// What to clear. The line with the cursor always stays, because the device doesn't know that
/// anything was cleared and goes on typing there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clear {
    /// Moves the lines above the cursor into the history.
    Screen,
    History,
    Both,
}

/// Where the mouse is, for selecting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// Counted from the oldest line in the history, so it stays right while output arrives.
    pub line: usize,
    pub column: u16,
    /// Past the middle of the cell. A selection includes a cell once more than half is covered.
    pub right_half: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub column: u16,
    pub row: u16,
    pub shape: CursorShape,
    /// The cursor is on a wide character, so it covers two columns.
    pub wide: bool,
}

/// A read-only copy of the visible screen, with everything needed to draw it and to encode keys.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Screen {
    pub size: Size,
    /// One entry per visible row, without trailing spaces.
    pub lines: Vec<String>,
    /// How to draw each row: its runs, from left to right. Columns that no run covers are blank.
    pub runs: Vec<Vec<Run>>,
    /// `None` when the cursor is hidden or scrolled out of view.
    pub cursor: Option<Cursor>,
    /// Lines between the bottom of this view and the newest line.
    pub scroll_offset: usize,
    /// Lines above the newest screen, which is how far back it can scroll.
    pub history_lines: usize,
    pub colors: BaseColors,
    pub modes: Modes,
    /// The window title that the device asked for.
    pub title: Option<Arc<str>>,
    /// The selected columns of each visible row. No rows at all if nothing is selected.
    pub selection: Vec<Range<u16>>,
    /// The columns of each visible row that match what is being looked for. No rows at all if
    /// nothing is.
    pub matches: Vec<Vec<Range<u16>>>,
    /// Web addresses in view. Where two overlap, the first one counts.
    pub links: Vec<WebLink>,
}

impl Screen {
    /// For [`Place::line`].
    pub fn line_at(&self, row: u16) -> usize {
        self.history_lines - self.scroll_offset.min(self.history_lines) + usize::from(row)
    }

    pub fn link_at(&self, column: u16, row: u16) -> Option<&WebLink> {
        self.links.iter().find(|link| {
            let mut cells = link.cells.iter();
            cells.any(|(at, columns)| *at == row && columns.contains(&column))
        })
    }
}

/// Neighboring cells that look the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub column: u16,
    pub columns: u16,
    /// The bytes of the row's line that belong here. Blank cells at the end of a line have no
    /// text, so this can cover fewer cells than `columns`.
    pub text: Range<usize>,
    /// The text is one character that needs two columns or has combining marks. Otherwise every
    /// character in `text` fills exactly one column.
    pub cluster: bool,
    pub style: Style,
}

/// How a cell looks, with its colors worked out: reverse video is already swapped, for example.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub foreground: Rgb,
    /// `None` is the screen's own background.
    pub background: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub hidden: bool,
    pub strikethrough: bool,
    pub underline: Option<Underline>,
    /// `None` is the same color as the text.
    pub underline_color: Option<Rgb>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Underline {
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn hex(value: u32) -> Self {
        Self {
            r: (value >> 16) as u8,
            g: (value >> 8) as u8,
            b: value as u8,
        }
    }
}

/// The colors of a screen where nothing else is asked for. A device can change them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BaseColors {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
}

impl Default for BaseColors {
    fn default() -> Self {
        Self {
            foreground: Palette::DARK.foreground,
            background: Palette::DARK.background,
            cursor: Palette::DARK.cursor,
        }
    }
}

/// What the device has asked for, as far as it changes what keys and the mouse send.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modes {
    pub application_cursor: bool,
    /// Enter sends a line feed after the carriage return.
    pub newline: bool,
    pub alternate_screen: bool,
    /// On the alternate screen, the wheel sends arrow keys.
    pub alternate_scroll: bool,
    pub focus_events: bool,
    /// Pasted text has to be marked as such.
    pub bracketed_paste: bool,
    pub mouse: MouseEvents,
    pub mouse_encoding: MouseEncoding,
}

/// Which mouse events the device wants. Each one includes the ones before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum MouseEvents {
    #[default]
    None,
    Buttons,
    Drags,
    Moves,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseEncoding {
    #[default]
    Legacy,
    Utf8,
    Sgr,
}

/// One terminal: its parser, its screen and its history.
///
/// The session worker creates it and is the only thread that touches it, so it needs no lock and
/// doesn't have to be `Send`.
pub trait Terminal {
    /// Parses device output. Answers the device is waiting for, such as the cursor position, are
    /// appended to `replies`. On Windows a local shell shows nothing until it gets that answer.
    fn feed(&mut self, bytes: &[u8], replies: &mut Vec<u8>);
    fn resize(&mut self, size: Size);
    fn scroll(&mut self, scroll: Scroll);
    fn screen(&self) -> Screen;

    /// Changes how the terminal looks, including what is already on the screen and in the history.
    /// What the device asked for stays.
    fn set_appearance(&mut self, _appearance: Appearance) {}

    /// What to make stand out on the screen, where the device doesn't ask for colors itself.
    fn set_highlights(&mut self, _highlights: Highlights) {}

    /// The last [`Terminal::screen`] has lines whose highlights and links are missing, because
    /// finding them took too long. They come with the next ones.
    fn is_highlighting(&self) -> bool {
        false
    }

    /// What to reply when the device asks who the terminal is (ENQ). Nothing at first.
    fn set_answerback(&mut self, _answer: Vec<u8>) {}

    /// Whether the bell rang since the last call.
    fn take_bell(&mut self) -> bool {
        false
    }

    fn select(&mut self, _kind: SelectionKind, _at: Place) {}
    fn extend_selection(&mut self, _to: Place) {}
    /// The screen and the whole history.
    fn select_all(&mut self) {}
    fn clear_selection(&mut self) {}

    /// Without spaces at the ends of lines, and with wrapped lines in one piece.
    fn selected_text(&self) -> Option<String> {
        None
    }

    /// Marks everything that matches, and starts looking for the newest match that isn't below the
    /// last one, or below what is in view. `None` ends finding, and leaves the last match selected.
    fn find(&mut self, _pattern: Option<&Pattern>) -> Result<(), InvalidPattern> {
        Ok(())
    }

    /// Starts looking for the next match from the selected one.
    fn find_next(&mut self, _direction: Direction) {}

    fn is_searching(&self) -> bool {
        false
    }

    /// Goes on with the search until the time is up. Returns how it ended, once it has. A match is
    /// then selected and in view.
    fn go_on_searching(&mut self, _until: Instant) -> Option<Found> {
        None
    }

    /// Starts reading every line that is there now, from the oldest to the newest. Full-screen
    /// programs are left out.
    fn start_reading(&mut self) {}

    /// Goes on with reading until the time is up. What is printed meanwhile drops nothing that is
    /// still to come.
    fn go_on_reading(&mut self, _until: Instant) -> HistoryPart {
        HistoryPart::nothing()
    }

    /// For a reader that doesn't want the rest.
    fn stop_reading(&mut self) {}

    /// Does nothing on the alternate screen, which has no history and belongs to a program.
    fn clear(&mut self, _what: Clear) {}

    /// Gets ready for another device, or for the same one after a program has left the terminal in
    /// disorder: undoes what the last one switched on, such as the alternate
    /// screen and mouse reports, and starts a new line. The text and the history stay.
    fn start_over(&mut self) {}

    /// The text on the cursor's line, up to the cursor, with the rows it has wrapped from.
    /// Scrolling doesn't change it.
    fn text_before_cursor(&self) -> String {
        String::new()
    }

    /// The cursor's row on the newest screen, wherever the view is scrolled to.
    fn cursor_row(&self) -> u16 {
        0
    }

    /// Turns the output from now on into plain lines, starting with the one the cursor is on.
    fn plain_text(&self) -> PlainText {
        let screen = self.screen();
        PlainText::new(
            screen.size,
            self.cursor_row(),
            screen.modes.alternate_screen,
            &self.text_before_cursor(),
        )
    }

    /// Shows a typed character that the device doesn't show itself. This and the two below can
    /// come between any two bytes from the device, even in the middle of an escape sequence.
    fn echo_char(&mut self, _char: char) {}

    fn echo_enter(&mut self) {}

    /// Erases the character before the cursor, also when the line has wrapped since.
    fn echo_backspace(&mut self) {}

    /// A program can ask the terminal to hold back changes while it redraws, so nobody sees half
    /// a screen. This is when to stop waiting for it to finish.
    fn held_until(&self) -> Option<Instant> {
        None
    }

    /// Applies the changes that were held back.
    fn release_held(&mut self, _replies: &mut Vec<u8>) {}
}
