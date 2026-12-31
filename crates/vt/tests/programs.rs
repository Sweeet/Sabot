//! Task 0.6's "Done when", as far as a test can check it: recorded output of vim, htop and tmux
//! gives the expected screen.
//!
//! The expected screens are next to the recordings. After a wanted change, write them again with
//! `UPDATE_SCREENS=1 cargo test -p vt --test programs` and check the difference.

use std::fmt::Write;
use std::path::Path;

use vt::{CursorShape, Modes, MouseEncoding, MouseEvents, Rgb, Screen, Size, create_terminal};

const SIZE: Size = Size {
    columns: 80,
    rows: 24,
};

/// Parses a recording in pieces of `piece` bytes.
fn replay(name: &str, piece: usize) -> Screen {
    let path = Path::new("tests/recordings").join(name);
    let recording = std::fs::read(path).unwrap();
    let mut terminal = create_terminal(SIZE);
    let mut replies = Vec::new();
    for bytes in recording.chunks(piece) {
        terminal.feed(bytes, &mut replies);
    }
    terminal.screen()
}

fn check(name: &str) -> Screen {
    let screen = replay(&format!("{name}.vt"), usize::MAX);
    let actual = describe(&screen);
    let path = Path::new("tests/recordings").join(format!("{name}.screen"));
    if std::env::var_os("UPDATE_SCREENS").is_some() {
        std::fs::write(&path, &actual).unwrap();
    }
    // Git may have changed the line endings on Windows.
    let expected = std::fs::read_to_string(&path).unwrap().replace('\r', "");
    for (number, (actual, expected)) in actual.lines().zip(expected.lines()).enumerate() {
        assert_eq!(actual, expected, "{name}.screen, line {}", number + 1);
    }
    assert_eq!(actual.lines().count(), expected.lines().count());

    // Where the network happens to split the output must not matter.
    assert!(replay(&format!("{name}.vt"), 7) == screen);
    screen
}

/// The text of the screen, then each row's runs as `first column+columns foreground/background`.
fn describe(screen: &Screen) -> String {
    let hex = |color: Rgb| format!("{:02x}{:02x}{:02x}", color.r, color.g, color.b);
    let mut text = String::new();
    for (row, line) in screen.lines.iter().enumerate() {
        writeln!(text, "{row:02}|{line}").unwrap();
    }
    writeln!(text, "\ncursor {:?}\n", screen.cursor).unwrap();
    for (row, runs) in screen.runs.iter().enumerate() {
        write!(text, "{row:02}|").unwrap();
        for run in runs {
            let style = run.style;
            write!(text, " {}+{}", run.column, run.columns).unwrap();
            write!(text, " {}", hex(style.foreground)).unwrap();
            if let Some(background) = style.background {
                write!(text, "/{}", hex(background)).unwrap();
            }
            for (on, name) in [
                (style.bold, " bold"),
                (style.italic, " italic"),
                (style.hidden, " hidden"),
                (style.strikethrough, " strikethrough"),
            ] {
                text.push_str(if on { name } else { "" });
            }
            if let Some(underline) = style.underline {
                write!(text, " {underline:?}").unwrap();
            }
            text.push(';');
        }
        text.push('\n');
    }
    text
}

#[test]
fn vim() {
    let screen = check("vim");
    assert!(screen.modes.alternate_screen);
    assert!(screen.modes.application_cursor);
}

#[test]
fn htop() {
    let screen = check("htop");
    // This is how htop gets its clicks.
    assert_eq!(screen.modes.mouse, MouseEvents::Buttons);
    assert_eq!(screen.modes.mouse_encoding, MouseEncoding::Sgr);
}

#[test]
fn tmux() {
    let screen = check("tmux");
    assert!(screen.modes.alternate_screen);
    assert_eq!(screen.cursor.unwrap().shape, CursorShape::Block);
    assert_ne!(screen.modes, Modes::default());
}
