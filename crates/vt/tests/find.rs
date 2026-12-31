//! Finding and clearing, behind our interface.

use std::time::Instant;

use vt::{
    Clear, Direction, Found, HISTORY_LINES, Pattern, Scroll, Size, Terminal, create_terminal,
};

const SIZE: Size = Size {
    columns: 20,
    rows: 6,
};

fn terminal(output: &str) -> Box<dyn Terminal> {
    let mut terminal = create_terminal(SIZE);
    print(&mut *terminal, output);
    terminal
}

fn print(terminal: &mut dyn Terminal, output: &str) {
    terminal.feed(output.as_bytes(), &mut Vec::new());
}

fn numbered(lines: std::ops::Range<usize>) -> String {
    lines.map(|i| format!("line {i}\r\n")).collect()
}

fn text(text: &str) -> Pattern {
    Pattern {
        text: text.into(),
        ..Pattern::default()
    }
}

fn regex(text: &str) -> Pattern {
    Pattern {
        text: text.into(),
        regex: true,
        match_case: true,
    }
}

const FOUND: Found = Found::Match { wrapped: false };
const WRAPPED: Found = Found::Match { wrapped: true };

/// Searches in the smallest steps, to find mistakes between them.
fn finish(terminal: &mut dyn Terminal) -> Found {
    loop {
        if let Some(found) = terminal.go_on_searching(Instant::now()) {
            assert!(!terminal.is_searching());
            return found;
        }
        assert!(terminal.is_searching());
    }
}

fn find(terminal: &mut dyn Terminal, pattern: &Pattern) -> Found {
    terminal.find(Some(pattern)).unwrap();
    finish(terminal)
}

fn step(terminal: &mut dyn Terminal, direction: Direction) -> Found {
    terminal.find_next(direction);
    finish(terminal)
}

/// The selected text, and the text of its row in view.
fn current(terminal: &dyn Terminal) -> (String, String) {
    let screen = terminal.screen();
    let row = screen.selection.iter().position(|row| !row.is_empty());
    let line = &screen.lines[row.expect("the match is in view")];
    (terminal.selected_text().unwrap(), line.clone())
}

fn matches(terminal: &dyn Terminal) -> Vec<(usize, u16, u16)> {
    let rows = terminal.screen().matches.into_iter().enumerate();
    rows.flat_map(|(row, found)| found.into_iter().map(move |m| (row, m.start, m.end)))
        .collect()
}

#[test]
fn goes_through_the_whole_history_and_around() {
    use Direction::{Newer, Older};

    let mut terminal = terminal(&numbered(0..300));
    let terminal = &mut *terminal;
    assert_eq!(find(terminal, &text("LINE 1")), FOUND);
    assert_eq!(current(terminal).1, "line 199");
    assert_eq!(step(terminal, Older), FOUND);
    assert_eq!(current(terminal).1, "line 198");
    // Typing more of it can stay on the same line.
    assert_eq!(find(terminal, &text("line 19")), FOUND);
    assert_eq!(current(terminal), ("line 19".into(), "line 198".into()));
    assert_eq!(find(terminal, &text("line 2")), FOUND);
    assert_eq!(current(terminal).1, "line 29");

    assert_eq!(find(terminal, &regex("^line [01]$")), FOUND);
    assert_eq!(current(terminal).1, "line 1");
    assert_eq!(step(terminal, Older), FOUND);
    assert_eq!(current(terminal).1, "line 0");
    assert_eq!(step(terminal, Older), WRAPPED);
    assert_eq!(current(terminal).1, "line 1");
    assert_eq!(step(terminal, Newer), WRAPPED);
    assert_eq!(current(terminal).1, "line 0");
    assert_eq!(step(terminal, Newer), FOUND);
    assert_eq!(current(terminal).1, "line 1");

    // The only match is found again from itself.
    assert_eq!(find(terminal, &text("line 250")), WRAPPED);
    for direction in [Older, Newer] {
        assert_eq!(step(terminal, direction), WRAPPED);
        assert_eq!(current(terminal).1, "line 250");
    }
    assert_eq!(find(terminal, &text("line 300")), Found::Nothing);
    assert_eq!(terminal.selected_text(), None);
    assert_eq!(step(terminal, Newer), Found::Nothing);
}

#[test]
fn finds_every_match_in_a_line() {
    use Direction::{Newer, Older};

    let mut terminal = terminal("up down up\r\nup");
    let terminal = &mut *terminal;
    let place = |terminal: &dyn Terminal| {
        let selection = terminal.screen().selection;
        let row = selection.iter().position(|row| !row.is_empty()).unwrap();
        (row, selection[row].start)
    };
    find(terminal, &text("up"));
    assert_eq!(matches(terminal), [(0, 0, 2), (0, 8, 10), (1, 0, 2)]);
    let mut places = vec![place(terminal)];
    for _ in 0..3 {
        step(terminal, Older);
        places.push(place(terminal));
    }
    assert_eq!(places, [(1, 0), (0, 8), (0, 0), (1, 0)]);
    for expected in [(0, 0), (0, 8), (1, 0)] {
        step(terminal, Newer);
        assert_eq!(place(terminal), expected);
    }
}

#[test]
fn takes_text_literally_unless_it_is_a_regex() {
    let mut terminal = terminal("Gi0/1.100 up\r\nGi0/1x100");
    let terminal = &mut *terminal;
    find(terminal, &text("gi0/1.100"));
    assert_eq!(matches(terminal), [(0, 0, 9)]);
    find(terminal, &regex("Gi0/1.100"));
    assert_eq!(matches(terminal).len(), 2);
    let match_case = Pattern {
        match_case: true,
        ..text("gi0")
    };
    assert_eq!(find(terminal, &match_case), Found::Nothing);

    // Matching nothing at all is not a match.
    assert_eq!(find(terminal, &regex("z*")), Found::Nothing);
    let error = terminal.find(Some(&regex("(up"))).unwrap_err();
    assert_eq!(error.to_string(), "unclosed group");
    let error = terminal.find(Some(&regex(r"(\w{500}){500}"))).unwrap_err();
    assert_eq!(error.to_string(), "it is too large");
    assert!(!terminal.is_searching());
    assert!(terminal.screen().matches.is_empty());
}

#[test]
fn finds_wrapped_wide_and_combined_text() {
    let mut terminal = terminal("0123456789 wrapped around\r\n漢字 ok\r\ne\u{301}t\u{e9}\ta");
    let terminal = &mut *terminal;
    assert_eq!(find(terminal, &text("wrapped around")), FOUND);
    assert_eq!(matches(terminal), [(0, 11, 20), (1, 0, 5)]);
    assert_eq!(terminal.selected_text().unwrap(), "wrapped around");
    find(terminal, &regex("字 o"));
    assert_eq!(matches(terminal), [(2, 2, 6)]);
    find(terminal, &regex("漢"));
    assert_eq!(matches(terminal), [(2, 0, 2)]);
    find(terminal, &text("t\u{e9}"));
    assert_eq!(matches(terminal), [(3, 1, 3)]);
    // Blank cells after the end of a line are not part of it.
    assert_eq!(find(terminal, &regex("ok $")), Found::Nothing);
    find(terminal, &regex("ok$"));
    assert_eq!(matches(terminal), [(2, 5, 7)]);
}

#[test]
fn a_line_without_an_end_is_searched_too() {
    let mut terminal = terminal(&format!("first{}last", "-".repeat(20 * 200)));
    let terminal = &mut *terminal;
    assert_eq!(find(terminal, &text("first")), FOUND);
    assert_eq!(find(terminal, &text("last")), WRAPPED);
    assert_eq!(find(terminal, &text("neither")), Found::Nothing);
}

/// Prints between all steps, so rows move under the search and drop off a full history.
#[test]
fn output_does_not_make_a_search_miss_anything() {
    use Direction::{Newer, Older};

    let mut terminal = terminal("");
    let terminal = &mut *terminal;
    print(terminal, &"\r\n".repeat(HISTORY_LINES));
    print(terminal, "start\r\n");
    print(terminal, &numbered(0..3000));
    print(terminal, "end\r\n");
    // Leaves the history full, with `start` well inside it.
    assert_eq!(terminal.screen().history_lines, HISTORY_LINES);
    for (from, direction, target) in [("start", Newer, "end"), ("end", Older, "start")] {
        find(terminal, &text(from));
        // Both match, so the search starts at the one and has to stop at the other.
        terminal.find(Some(&regex("^(start|end)$"))).unwrap();
        finish(terminal);
        terminal.find_next(direction);
        let mut steps = 0;
        let found = loop {
            if let Some(found) = terminal.go_on_searching(Instant::now()) {
                break found;
            }
            steps += 1;
            print(terminal, "more\r\n\r\n\r\n");
        };
        assert!(steps > 500, "{steps}");
        assert_eq!(found, FOUND, "{target}");
        assert_eq!(terminal.selected_text().unwrap(), target);
    }
}

#[test]
fn a_search_survives_what_moves_its_rows() {
    let mut terminal = terminal(&numbered(0..200));
    let terminal = &mut *terminal;
    let changes: [fn(&mut dyn Terminal); 4] = [
        |terminal| {
            terminal.resize(Size {
                columns: 5,
                rows: 3,
            });
        },
        |terminal| print(terminal, "\x1b[?1049h"),
        |terminal| print(terminal, "\x1b[?1049l"),
        |terminal| terminal.clear(Clear::Both),
    ];
    let expected = [FOUND, Found::Nothing, FOUND, Found::Nothing];
    for (change, expected) in changes.into_iter().zip(expected) {
        terminal.clear_selection();
        terminal.scroll(Scroll::Bottom);
        terminal.find(Some(&text("line 7"))).unwrap();
        assert_eq!(terminal.go_on_searching(Instant::now()), None);
        change(terminal);
        assert_eq!(finish(terminal), expected);
    }
}

#[test]
fn the_view_moves_only_when_it_has_to() {
    let mut terminal = terminal(&numbered(0..100));
    let terminal = &mut *terminal;
    find(terminal, &text("line 97"));
    assert_eq!(terminal.screen().scroll_offset, 0);
    find(terminal, &text("line 50"));
    let screen = terminal.screen();
    let row = screen.lines.iter().position(|line| line == "line 50");
    assert_eq!(row, Some(3));
    // A new pattern starts from what is in view.
    terminal.clear_selection();
    find(terminal, &regex("line .."));
    assert_eq!(current(terminal).1, "line 52");
    terminal.find(None).unwrap();
    assert!(terminal.screen().matches.is_empty());
    assert_eq!(terminal.selected_text().unwrap(), "line 52");
}

#[test]
fn clearing_the_screen_keeps_the_prompt_and_moves_the_rest_into_the_history() {
    let mut terminal = terminal("one\r\ntwo\r\nrouter# show");
    let terminal = &mut *terminal;
    terminal.clear(Clear::Screen);
    // The device goes on with the line.
    print(terminal, " ver");
    let screen = terminal.screen();
    assert_eq!(screen.lines[..2], ["router# show ver", ""]);
    assert_eq!((screen.history_lines, screen.cursor.unwrap().row), (2, 0));
    terminal.scroll(Scroll::Top);
    assert_eq!(
        terminal.screen().lines[..3],
        ["one", "two", "router# show ver"]
    );

    terminal.clear(Clear::History);
    let screen = terminal.screen();
    assert_eq!(screen.lines[0], "router# show ver");
    assert_eq!((screen.history_lines, screen.scroll_offset), (0, 0));
}

#[test]
fn clearing_both_keeps_all_rows_of_the_prompt() {
    let mut terminal = terminal(&numbered(0..50));
    let terminal = &mut *terminal;
    print(terminal, "0123456789 wrapped around\r\nmenu\x1b[A");
    terminal.clear(Clear::Both);
    let screen = terminal.screen();
    assert_eq!(screen.lines[..3], ["0123456789 wrapped a", "round", ""]);
    assert_eq!((screen.history_lines, screen.cursor.unwrap().row), (0, 1));

    // A full-screen program would not know that its screen is gone.
    print(terminal, "\x1b[?1049h\x1b[Hvim");
    terminal.clear(Clear::Both);
    assert_eq!(terminal.screen().lines[0], "vim");
}
