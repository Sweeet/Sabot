//! Reading everything a terminal holds, while it goes on working.

use std::time::{Duration, Instant};

use vt::{Clear, HISTORY_LINES, Place, SelectionKind, Size, Terminal, create_terminal};

const SIZE: Size = Size {
    columns: 20,
    rows: 4,
};

fn feed(terminal: &mut dyn Terminal, output: &str) {
    terminal.feed(output.as_bytes(), &mut Vec::new());
}

/// Does something else after each row that is read.
fn read(terminal: &mut dyn Terminal, mut meanwhile: impl FnMut(&mut dyn Terminal)) -> Vec<String> {
    terminal.start_reading();
    let mut lines = vec![];
    let mut progress = 0.;
    loop {
        let part = terminal.go_on_reading(Instant::now());
        lines.extend(part.lines);
        assert!((progress..=1.).contains(&part.progress));
        progress = part.progress;
        if part.is_last {
            return lines;
        }
        meanwhile(terminal);
    }
}

fn read_all(terminal: &mut dyn Terminal) -> Vec<String> {
    read(terminal, |_| {})
}

#[test]
fn lines_are_as_they_were_printed() {
    let mut terminal = create_terminal(SIZE);
    assert!(read_all(&mut *terminal).is_empty());
    let long = "wraps around 漢字 more than once, e\u{301} and 🙂";
    feed(
        &mut *terminal,
        &format!("\x1b[31mred\x1b[0m   \r\n\r\n{long}\r\na\tb\r\n$ "),
    );
    let expected = ["red", "", long, "a       b", "$"];
    assert_eq!(read_all(&mut *terminal), expected);
    // Again, and wrapped at other places.
    terminal.resize(Size {
        columns: 7,
        rows: 3,
    });
    assert_eq!(read_all(&mut *terminal), expected);
}

#[test]
fn nothing_is_lost_while_a_full_terminal_goes_on() {
    let mut terminal = create_terminal(SIZE);
    let total = HISTORY_LINES + 4;
    let text: Vec<_> = (0..total).map(|i| format!("line {i}")).collect();
    feed(&mut *terminal, &text.join("\r\n"));
    terminal.start_reading();
    let mut lines = vec![];
    loop {
        // Far more than there is room for, until the end.
        feed(&mut *terminal, &"\r\nnew".repeat(5_000));
        let part = terminal.go_on_reading(Instant::now() + Duration::from_micros(500));
        lines.extend(part.lines);
        if part.is_last {
            break;
        }
    }
    assert!(lines == text, "{} lines", lines.len());
    // The limit counts again.
    feed(&mut *terminal, "\r\nend");
    let screen = terminal.screen();
    assert_eq!(screen.history_lines, HISTORY_LINES);
    assert_eq!(screen.lines[3], "end");
}

#[test]
fn changes_meanwhile_lose_nothing() {
    let text: Vec<_> = (0..30).map(|i| format!("a line that wraps {i}")).collect();
    let changes: [fn(&mut dyn Terminal); 3] = [
        |terminal| {
            terminal.resize(Size {
                columns: 9,
                rows: 7,
            });
        },
        |terminal| terminal.clear(Clear::Both),
        |terminal| terminal.start_over(),
    ];
    for change in changes {
        let mut terminal = create_terminal(SIZE);
        feed(&mut *terminal, &text.join("\r\n"));
        assert_eq!(read(&mut *terminal, change), text);
    }
    // What the device clears is gone, and the rest is read once.
    let mut terminal = create_terminal(SIZE);
    feed(&mut *terminal, &text.join("\r\n"));
    let lines = read(&mut *terminal, |terminal| feed(terminal, "\x1b[3J"));
    assert!(lines.len() < 10 && lines.last() == text.last(), "{lines:?}");
}

#[test]
fn an_editor_hides_the_history_but_stays_as_it_is() {
    let mut terminal = create_terminal(SIZE);
    let text: Vec<_> = (0..30).map(|i| format!("line {i}")).collect();
    feed(&mut *terminal, &text.join("\r\n"));
    feed(&mut *terminal, "\x1b[?1049h\x1b[2;3H\x1b[1meditor");
    let place = |column| Place {
        line: 1,
        column,
        right_half: false,
    };
    terminal.select(SelectionKind::Characters, place(2));
    terminal.extend_selection(place(5));
    let before = terminal.screen();
    let lines = read(&mut *terminal, |terminal| feed(terminal, "\x1b[2;3Heditor"));
    assert_eq!(lines, text);
    assert_eq!(terminal.screen(), before);
    assert_eq!(terminal.selected_text().as_deref(), Some("edi"));
    feed(&mut *terminal, "\x1b[?1049l!");
    assert_eq!(terminal.screen().lines[3], "line 29!");
    assert_eq!(read_all(&mut *terminal).len(), 30);
}
