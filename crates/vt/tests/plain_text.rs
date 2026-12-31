//! What ends up in a log.

use vt::{MASK, PlainText, Size, create_terminal};

fn text(columns: u16) -> PlainText {
    create_terminal(Size { columns, rows: 10 }).plain_text()
}

/// The lines, whether the output arrives at once or byte by byte.
fn lines_at(columns: u16, output: &str) -> Vec<String> {
    let mut whole = text(columns);
    whole.feed(output.as_bytes());
    whole.end();
    let lines = whole.take_lines();
    let mut pieces = text(columns);
    output.bytes().for_each(|byte| pieces.feed(&[byte]));
    pieces.end();
    assert_eq!(pieces.take_lines(), lines);
    lines
}

fn lines(output: &str) -> Vec<String> {
    lines_at(20, output)
}

#[test]
fn colors_and_corrections_are_gone() {
    assert_eq!(
        lines("\x1b[1;31mred\x1b[0m plain  \r\n\r\nb"),
        ["red plain", "", "b"]
    );
    assert_eq!(lines("shwo\x08\x08ow\r\n"), ["show"]);
    assert_eq!(lines("ab\x08 \x08c\r\n"), ["ac"]);
    // A pager's prompt is wiped before the next line.
    assert_eq!(lines(" --More-- \r          \rnext\r\n"), ["next"]);
    assert_eq!(lines("50%\r100%\r\n"), ["100%"]);
    assert_eq!(lines("abc\x1b[3D\x1b[K>\r\n"), [">"]);
    // Editing in the middle: insert, delete, erase.
    assert_eq!(lines("acd\x1b[2D\x1b[@b\r\n"), ["abcd"]);
    assert_eq!(lines("abxcd\x1b[3D\x1b[P\r\n"), ["abcd"]);
    assert_eq!(lines("abxd\x1b[2D\x1b[Xc\r\n"), ["abcd"]);
    assert_eq!(lines("acd\x1b[2D\x1b[4hb\x1b[4l\r\n"), ["abcd"]);
    assert_eq!(lines("a\tb\r\n"), ["a       b"]);
    assert_eq!(lines("\x1b(0lqk\x1b(B\r\n"), ["┌─┐"]);
}

#[test]
fn a_wrapped_line_is_one_line() {
    let long = "0123456789".repeat(5);
    assert_eq!(lines(&format!("{long}\r\nnext")), [&long, "next"]);
    // The way shells redraw a long command: to the next row and back up.
    let edited = "x".repeat(20) + " \ryy\x1b[A\rz\n\r\nnext";
    let expected = "z".to_owned() + &"x".repeat(19) + "yy";
    assert_eq!(lines(&edited), [&expected, "next"]);
    // Exactly full.
    assert_eq!(
        lines(&format!("{}\r\nb", "a".repeat(20))),
        [&"a".repeat(20), "b"]
    );
}

#[test]
fn wide_and_combined_characters_stay_whole() {
    assert_eq!(lines("漢字e\u{301}\r\n"), ["漢字e\u{301}"]);
    assert_eq!(lines("漢\x08\x08a\r\n"), ["a"]);
    // It doesn't fit in the last column.
    assert_eq!(lines_at(5, "abcd漢z\r\n"), ["abcd漢z"]);
}

#[test]
fn full_screen_programs_are_left_out() {
    let vim = "$ vim\r\n\x1b[?1049h\x1b[2J\x1b[5;5Hinside\r\n\x1b[?1049l$ ls\r\n";
    assert_eq!(lines(vim), ["$ vim", "$ ls"]);
    // Older ways to do the same.
    for mode in ["47", "1047"] {
        assert_eq!(lines(&vim.replace("1049", mode)), ["$ vim", "$ ls"]);
    }
}

#[test]
fn text_that_is_drawn_elsewhere_is_kept() {
    // Ctrl+L, and a menu.
    let redrawn = lines("a\r\n$ ls\x1b[H\x1b[J$ ls -l\r\n");
    assert_eq!(redrawn, ["a", "$ ls", "$ ls -l"]);
    assert_eq!(lines("old\x1b[2J\x1b[Hnew"), ["old", "new"]);
    assert_eq!(lines("\x1b[HA\x1b[2;3HB\x1b[9;1HC"), ["A", "  B", "", "C"]);
    assert_eq!(lines("a\r\nb\x1b[A\rc"), ["a", "b", "c"]);
    // Held back until the program is done, which it never is here.
    assert_eq!(lines("\x1b[?2026hx"), ["x"]);
}

#[test]
fn extreme_input_is_harmless() {
    for output in [
        "\x1b[99999999C\x1b[99999999D\x1b[99999999A\x1b[99999999B漢",
        "a\x1b[99999999P\x1b[99999999@\x1b[99999999X\x1b[99999999I\x1b[99999999Z",
        "\x1b[0;0H\x1b[5;3r\x1b8\x1bM\x1bc\u{301}\x08\x1b[1K\x1b[1J\x1b[2K",
        "\x1b[?7labcdefghijklmnopqrstuvwxyz漢\x1b[4h漢a\x1b[L\x1b[M",
    ] {
        for columns in [2, 3, 20] {
            lines_at(columns, &output.repeat(3));
        }
    }
    let endless = lines_at(80, &"x".repeat(200_000));
    assert_eq!(endless.concat().len(), 200_000);
    assert!(endless.len() > 1);
}

#[test]
fn typed_text_can_be_hidden() {
    let mut text = text(20);
    for (char, hidden) in [('a', false), ('漢', true), ('b', true), ('x', true)] {
        text.echo_char(char, hidden);
    }
    text.echo_backspace();
    text.echo_char(';', false);
    text.echo_enter();
    assert_eq!(text.take_lines(), [format!("a{MASK};")]);

    // Taking all of it back leaves nothing.
    text.echo_char('s', true);
    text.echo_backspace();
    text.echo_backspace();
    text.echo_enter();
    assert_eq!(text.take_lines(), [""]);

    text.feed(b"Password: ");
    assert_eq!(text.last_char(), Some(':'));
    text.hide_rest();
    text.feed(b"secret, with spaces and wrapped\r\n");
    text.feed(b"Password: ");
    text.hide_rest();
    text.feed(b"\r\nok\r\n");
    let expected = [&*format!("Password: {MASK}"), "Password:", "ok"];
    assert_eq!(text.take_lines(), expected);
}

#[test]
fn carries_on_from_the_line_on_the_screen() {
    let mut terminal = create_terminal(Size {
        columns: 10,
        rows: 4,
    });
    terminal.feed(b"old\r\nprompt# show ve", &mut Vec::new());
    let mut text = terminal.plain_text();
    text.feed(b"r\x08r\r\n");
    text.end();
    assert_eq!(text.take_lines(), ["prompt# show ver"]);

    terminal.feed(b"\r\n\x1b[?1049h", &mut Vec::new());
    let mut text = terminal.plain_text();
    text.feed(b"vim\x1b[?1049l$ ls\r\n");
    text.end();
    assert_eq!(text.take_lines(), ["$ ls"]);
}

#[test]
fn a_new_width_changes_nothing_in_the_line() {
    let mut text = text(10);
    text.feed(b"0123456789abc");
    text.resize(
        Size {
            columns: 40,
            rows: 10,
        },
        0,
    );
    text.feed(b"\x08d\r\n");
    assert_eq!(text.take_lines(), ["0123456789abd"]);

    text.resize(
        Size {
            columns: 5,
            rows: 10,
        },
        0,
    );
    text.feed(b"01234");
    text.resize(
        Size {
            columns: 40,
            rows: 10,
        },
        0,
    );
    text.feed(b"5\r\n");
    assert_eq!(text.take_lines(), ["012345"]);
}
