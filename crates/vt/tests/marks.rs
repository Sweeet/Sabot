//! Highlights and links, behind our interface.

use vt::{
    Highlight, HighlightColor, Highlights, Palette, Rgb, Screen, Size, Terminal, create_terminal,
};

const RED: Rgb = Palette::DARK.named[1];
const GREEN: Rgb = Palette::DARK.named[2];

fn highlight(text: &str, color: u8) -> Highlight {
    Highlight {
        text: text.into(),
        color: Some(HighlightColor::Named(color)),
        ..Highlight::default()
    }
}

fn regex(text: &str, color: u8) -> Highlight {
    Highlight {
        regex: true,
        ..highlight(text, color)
    }
}

fn terminal(highlights: Vec<Highlight>, output: &str) -> Box<dyn Terminal> {
    let size = Size {
        columns: 20,
        rows: 6,
    };
    let mut terminal = create_terminal(size);
    terminal.set_highlights(Highlights::new(highlights).unwrap());
    terminal.feed(output.as_bytes(), &mut Vec::new());
    terminal
}

/// The screen once all of its lines have been looked at.
fn screen(terminal: &dyn Terminal) -> Screen {
    loop {
        let screen = terminal.screen();
        if !terminal.is_highlighting() {
            return screen;
        }
    }
}

/// The text in each color that isn't the usual one, with its row.
fn colored(terminal: &dyn Terminal) -> Vec<(usize, String, Rgb)> {
    let screen = screen(terminal);
    let mut colored: Vec<(usize, String, Rgb)> = vec![];
    for (row, runs) in screen.runs.iter().enumerate() {
        let mut joins = false;
        for run in runs {
            let (text, color) = (&screen.lines[row][run.text.clone()], run.style.foreground);
            let plain = color == screen.colors.foreground;
            match colored.last_mut() {
                // A wide character has a run of its own.
                Some(last) if joins && last.2 == color => last.1 += text,
                _ if !plain => colored.push((row, text.into(), color)),
                _ => {}
            }
            joins = !plain;
        }
    }
    colored
}

fn check(highlights: Vec<Highlight>, output: &str, expected: &[(usize, &str, Rgb)]) {
    let found = colored(&*terminal(highlights, output));
    let found: Vec<_> = (found.iter())
        .map(|(row, text, color)| (*row, text.as_str(), *color))
        .collect();
    assert_eq!(found, expected, "{output:?}");
}

#[test]
fn words_are_whole_words() {
    let down = || vec![highlight("down", 1)];
    check(
        down(),
        "is DOWN, download\r\ngodown (down)",
        &[(0, "DOWN", RED), (1, "down", RED)],
    );
    let exact = Highlight {
        match_case: true,
        ..highlight("DENY", 1)
    };
    check(vec![exact], "deny DENY", &[(0, "DENY", RED)]);
    // Not letters, and nothing that means something in a regex.
    check(
        vec![highlight("*C", 1), highlight("err-disabled", 2)],
        "*C CC err-disabled",
        &[(0, "*C", RED), (0, "err-disabled", GREEN)],
    );
}

#[test]
fn the_first_match_wins() {
    let both = vec![highlight("down", 1), highlight("admin down", 2)];
    let expected = [(0, "admin down", GREEN), (1, "down", RED)];
    check(both, "admin down\r\nis down", &expected);
    let same = vec![regex(r"\d+ errors", 2), regex(r"\d+", 1)];
    let expected = [(0, "5 errors", GREEN), (1, "7", RED)];
    check(same, "5 errors\r\n7 packets", &expected);
}

#[test]
fn finds_wrapped_and_wide_text() {
    check(
        vec![highlight("administratively", 1)],
        "GigabitEth0 administratively down",
        &[(0, "administ", RED), (1, "ratively", RED)],
    );
    check(
        vec![regex("界.", 1), highlight("up", 2)],
        "世界 e\u{301} up 界界",
        &[(0, "界 ", RED), (0, "up", GREEN), (0, "界界", RED)],
    );
}

#[test]
fn the_devices_own_colors_stay() {
    for own in ["\x1b[34m", "\x1b[44m", "\x1b[7m", "\x1b[38;5;200m"] {
        let without = terminal(vec![], &format!("{own}down"));
        let with = terminal(vec![highlight("down", 1)], &format!("{own}down"));
        assert_eq!(screen(&*with), screen(&*without), "{own:?}");
    }
    check(
        vec![highlight("down", 1)],
        "\x1b[1mdown",
        &[(0, "down", RED)],
    );
}

#[test]
fn bold_and_reverse_and_exact_colors() {
    let color = Rgb::hex(0xff8800);
    let loud = Highlight {
        color: Some(HighlightColor::Exact(color)),
        bold: true,
        reverse: true,
        ..highlight("down", 0)
    };
    let screen = screen(&*terminal(vec![loud], "is down"));
    let style = screen.runs[0][1].style;
    assert_eq!(style.background, Some(color));
    assert_eq!(style.foreground, Palette::DARK.background);
    assert!(style.bold);
}

#[test]
fn new_highlights_change_what_is_on_screen() {
    let mut terminal = terminal(vec![highlight("down", 1)], "up down");
    assert_eq!(colored(&*terminal), [(0, "down".into(), RED)]);
    terminal.set_highlights(Highlights::new(vec![highlight("up", 2)]).unwrap());
    assert_eq!(colored(&*terminal), [(0, "up".into(), GREEN)]);
    terminal.set_highlights(Highlights::default());
    assert_eq!(colored(&*terminal), []);
}

#[test]
fn says_which_highlight_is_wrong() {
    for (wrong, why) in [
        ("(down", "unclosed group"),
        ("(?x) a # )", "unclosed"),
        ("a*", "nothing at all"),
        ("^", "nothing at all"),
    ] {
        let invalid = Highlights::new(vec![highlight("(", 1), regex(wrong, 1)]).err();
        // A comment only ends the pattern that it is in.
        if wrong.starts_with("(?x)") {
            assert_eq!(invalid, None);
            continue;
        }
        let invalid = invalid.unwrap();
        assert_eq!(invalid.index, Some(1));
        assert!(invalid.reason.0.contains(why), "{}", invalid.reason);
    }
    let huge = Highlights::new(vec![regex(r"\w{5000}", 1)]);
    assert_eq!(huge.unwrap_err().index, None);
}

/// Each address, and the text on the screen that leads there.
fn links(output: &str) -> Vec<(String, String)> {
    let screen = screen(&*terminal(vec![], output));
    let text = |link: &vt::WebLink| {
        let cells = link.cells.iter().flat_map(|(row, columns)| {
            let line = screen.lines[usize::from(*row)].chars();
            line.skip(columns.start.into()).take(columns.len())
        });
        cells.collect::<String>()
    };
    (screen.links.iter())
        .map(|link| (link.address.to_string(), text(link)))
        .collect()
}

#[test]
fn finds_web_addresses() {
    for (output, expected) in [
        ("http://a.com/b.", "http://a.com/b"),
        ("(https://a.com/x)", "https://a.com/x"),
        ("https://a.com/x_(y)", "https://a.com/x_(y)"),
        ("\"http://a.com/?q=1\"", "http://a.com/?q=1"),
        ("<HTTP://192.0.2.1/>", "HTTP://192.0.2.1/"),
        ("http://[::1]:80/", "http://[::1]:80/"),
        // Wraps twice.
        (
            "see https://example.com/a/long/path/to/a/page now",
            "https://example.com/a/long/path/to/a/page",
        ),
    ] {
        assert_eq!(links(output), [(expected.into(), expected.into())]);
    }
    assert_eq!(
        links("at www.a.com, ok"),
        [("https://www.a.com".into(), "www.a.com".into())]
    );
    for none in [
        "http://",
        "https://...",
        "www.",
        "ftp://a.com",
        "file:///etc",
    ] {
        assert_eq!(links(none), [], "{none}");
    }
}

#[test]
fn programs_can_set_links() {
    let set = |address: &str, text: &str| format!("\x1b]8;;{address}\x07{text}\x1b]8;;\x07");
    let output = format!("a {} b", set("https://a.com/x", "the page"));
    let expected = [("https://a.com/x".into(), "the page".into())];
    assert_eq!(links(&output), expected);
    // What opens is the link, and not the address that it shows.
    let screen = screen(&*terminal(vec![], &set("https://a.com", "https://b.com")));
    let address = |column| screen.link_at(column, 0).map(|link| &*link.address);
    assert_eq!(address(0), Some("https://a.com"));
    assert_eq!(address(13), None);
    for other in ["file:///etc/passwd", "calc:", "ssh://a.com", "https://"] {
        assert_eq!(links(&set(other, "click")), [], "{other}");
    }
}
