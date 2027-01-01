//! The terminal behind our interface. These use no alacritty_terminal types, so they would also
//! check a replacement.

use vt::{
    Appearance, Cursor, CursorShape, Palette, Place, Rgb, Scroll, SelectionKind, Size, Style,
    Terminal, Underline, create_terminal,
};

const SIZE: Size = Size {
    columns: 20,
    rows: 4,
};

fn terminal(output: &str) -> Box<dyn Terminal> {
    let mut terminal = create_terminal(SIZE);
    assert_eq!(feed(&mut *terminal, output), "");
    terminal
}

/// Returns what the terminal wants to tell the device.
fn feed(terminal: &mut dyn Terminal, output: &str) -> String {
    let mut replies = Vec::new();
    terminal.feed(output.as_bytes(), &mut replies);
    String::from_utf8(replies).unwrap()
}

fn numbered_lines(count: usize) -> String {
    let lines: Vec<_> = (0..count).map(|i| format!("line {i}")).collect();
    lines.join("\r\n")
}

#[test]
fn shows_text_and_the_cursor() {
    let screen = terminal("one\r\n\x1b[31mtwo\x1b[0m\r\n\r\n$ ").screen();
    assert_eq!(screen.lines, ["one", "two", "", "$"]);
    assert_eq!(
        screen.cursor,
        Some(Cursor {
            column: 2,
            row: 3,
            ..Cursor::default()
        })
    );
    assert_eq!(screen.size, SIZE);
}

#[test]
fn moves_the_cursor_and_erases() {
    let screen = terminal("aaaa\r\nbbbb\x1b[1;2HX\x1b[2;3H\x1b[K").screen();
    assert_eq!(screen.lines, ["aXaa", "bb", "", ""]);
}

#[test]
fn shows_tabs_wide_and_combined_characters() {
    let screen = terminal("a\tb\r\n漢字!\r\ne\u{301}").screen();
    assert_eq!(screen.lines, ["a       b", "漢字!", "e\u{301}", ""]);
}

#[test]
fn a_character_split_between_reads_is_kept() {
    let mut terminal = terminal("");
    let mut replies = Vec::new();
    for byte in "é漢\x1b[1mok".as_bytes() {
        terminal.feed(&[*byte], &mut replies);
    }
    assert_eq!(terminal.screen().lines[0], "é漢ok");
}

#[test]
fn a_hidden_cursor_is_reported() {
    assert_eq!(terminal("\x1b[?25l").screen().cursor, None);
}

#[test]
fn answers_the_device() {
    let mut terminal = terminal("ab");
    assert_eq!(feed(&mut *terminal, "\x1b[6n"), "\x1b[1;3R");
    assert!(feed(&mut *terminal, "\x1b[c").starts_with("\x1b[?"));
    // An answer is given once.
    assert_eq!(feed(&mut *terminal, "x"), "");
}

#[test]
fn scrolls_through_history() {
    let mut terminal = terminal(&numbered_lines(10));
    assert_eq!(terminal.screen().lines[3], "line 9");

    terminal.scroll(Scroll::Lines(2));
    let screen = terminal.screen();
    assert_eq!((&*screen.lines[3], screen.scroll_offset), ("line 7", 2));
    assert_eq!(screen.cursor, None);

    // New output leaves the view where it is.
    feed(&mut *terminal, "\r\nline 10");
    assert_eq!(terminal.screen().lines[3], "line 7");

    terminal.scroll(Scroll::Top);
    assert_eq!(terminal.screen().lines[0], "line 0");
    terminal.scroll(Scroll::Lines(i32::MAX));
    assert_eq!(terminal.screen().lines[0], "line 0");
    terminal.scroll(Scroll::Lines(i32::MIN));
    assert_eq!(terminal.screen().lines[3], "line 10");
    terminal.scroll(Scroll::To(3));
    let screen = terminal.screen();
    assert_eq!((&*screen.lines[3], screen.scroll_offset), ("line 7", 3));
    assert_eq!(screen.history_lines, 7);
    terminal.scroll(Scroll::To(usize::MAX));
    assert_eq!(terminal.screen().lines[0], "line 0");
    terminal.scroll(Scroll::Bottom);
    assert_eq!(terminal.screen().scroll_offset, 0);
}

#[test]
fn full_screen_programs_leave_the_shell_as_it_was() {
    let mut terminal = terminal("$ vim");
    feed(&mut *terminal, "\x1b[?1049h\x1b[Hediting");
    let screen = terminal.screen();
    assert_eq!((&*screen.lines[0], screen.history_lines), ("editing", 0));
    feed(&mut *terminal, "\x1b[?1049l");
    assert_eq!(terminal.screen().lines[0], "$ vim");
}

#[test]
fn narrowing_wraps_lines_and_widening_joins_them() {
    let mut terminal = terminal("0123456789abcdef");
    let narrow = Size {
        columns: 10,
        rows: 4,
    };
    terminal.resize(narrow);
    // alacritty_terminal keeps the cursor's row in place, so the first half moves into history.
    terminal.scroll(Scroll::Top);
    let screen = terminal.screen();
    assert_eq!(screen.size, narrow);
    assert_eq!(screen.lines[..2], ["0123456789", "abcdef"]);
    terminal.resize(SIZE);
    assert_eq!(terminal.screen().lines[0], "0123456789abcdef");
}

#[test]
fn a_redraw_is_held_until_it_is_complete() {
    let mut terminal = terminal("before");
    assert!(terminal.held_until().is_none());
    feed(&mut *terminal, "\x1b[?2026h\x1b[2J\x1b[Hhalf");
    assert_eq!(terminal.screen().lines[0], "before");
    assert!(terminal.held_until().is_some());
    feed(&mut *terminal, " done\x1b[?2026l");
    assert_eq!(terminal.screen().lines[0], "half done");
    assert!(terminal.held_until().is_none());
}

#[test]
fn a_held_redraw_can_be_released_early() {
    let mut terminal = terminal("");
    feed(&mut *terminal, "\x1b[?2026hhalf\x1b[6n");
    let mut replies = Vec::new();
    terminal.release_held(&mut replies);
    assert_eq!(terminal.screen().lines[0], "half");
    assert_eq!(replies, b"\x1b[1;5R");
    assert!(terminal.held_until().is_none());
}

/// The style of the first cell after printing `output`.
fn first_style(output: &str) -> Style {
    terminal(output).screen().runs[0][0].style
}

#[test]
fn colors_come_in_every_kind() {
    let foreground = |output| first_style(output).foreground;
    let red = foreground("\x1b[31mx");
    let bright_red = foreground("\x1b[91mx");
    assert_ne!(red, bright_red);
    assert_eq!(foreground("\x1b[38;5;1mx"), red);
    assert_eq!(foreground("\x1b[38;5;208mx"), Rgb::hex(0xff8700));
    assert_eq!(foreground("\x1b[38;5;232mx"), Rgb::hex(0x080808));
    assert_eq!(foreground("\x1b[38;5;255mx"), Rgb::hex(0xeeeeee));
    assert_eq!(foreground("\x1b[38;2;1;2;3mx"), Rgb::hex(0x010203));
    assert_eq!(foreground("\x1b[38:2::1:2:3mx"), Rgb::hex(0x010203));
    // Bold brightens the first eight colors and no others.
    assert_eq!(foreground("\x1b[1;31mx"), bright_red);
    assert_eq!(foreground("\x1b[1mx"), foreground("x"));
    assert_eq!(foreground("\x1b[1;38;5;208mx"), Rgb::hex(0xff8700));

    assert_eq!(first_style("x").background, None);
    assert_eq!(first_style("\x1b[41mx").background, Some(red));
}

#[test]
fn reverse_video_swaps_the_colors() {
    let base = terminal("").screen().colors;
    let style = first_style("\x1b[7mx");
    assert_eq!(style.foreground, base.background);
    assert_eq!(style.background, Some(base.foreground));
}

#[test]
fn text_attributes_are_reported() {
    let style = first_style("\x1b[1;3;9;4:3;58;2;9;8;7mx");
    assert!(style.bold && style.italic && style.strikethrough && !style.hidden);
    assert_eq!(style.underline, Some(Underline::Curly));
    assert_eq!(style.underline_color, Some(Rgb::hex(0x090807)));
    assert_eq!(first_style("\x1b[4mx").underline, Some(Underline::Single));
    assert!(first_style("\x1b[8mx").hidden);
    let dim = first_style("\x1b[2mx").foreground;
    assert!(dim.r < first_style("x").foreground.r);
}

#[test]
fn runs_give_every_character_its_columns() {
    let screen = terminal("ab漢e\u{301}c\x1b[41m  \x1b[0m  ").screen();
    let runs = &screen.runs[0];
    let described: Vec<_> = runs
        .iter()
        .map(|run| (run.column, run.columns, &screen.lines[0][run.text.clone()]))
        .collect();
    // The last run is colored blank space. Blank space without a color has no run.
    assert_eq!(
        described,
        [
            (0, 2, "ab"),
            (2, 2, "漢"),
            (4, 1, "e\u{301}"),
            (5, 1, "c"),
            (6, 2, "")
        ]
    );
    assert!(screen.runs[1].is_empty());
}

#[test]
fn line_drawing_mode_gives_line_characters() {
    assert_eq!(terminal("\x1b(0lqk\x1b(Bq").screen().lines[0], "┌─┐q");
}

#[test]
fn the_device_chooses_the_cursor() {
    let shape = |output| terminal(output).screen().cursor.unwrap().shape;
    assert_eq!(shape(""), CursorShape::Block);
    assert_eq!(shape("\x1b[4 q"), CursorShape::Underline);
    assert_eq!(shape("\x1b[6 q"), CursorShape::Bar);
    let cursor = terminal("漢\x1b[2D").screen().cursor.unwrap();
    assert!(cursor.wide);
    // On the second half, it still covers the whole character.
    assert_eq!(terminal("漢\x1b[D").screen().cursor, Some(cursor));
}

/// vim asks for the background to choose readable colors.
#[test]
fn answers_color_questions_in_order() {
    let mut terminal = terminal("");
    assert_eq!(
        feed(&mut *terminal, "\x1b]11;?\x07\x1b[6n"),
        "\x1b]11;rgb:1717/1818/2222\x07\x1b[1;1R"
    );
    feed(&mut *terminal, "\x1b]11;#102030\x07");
    assert_eq!(terminal.screen().colors.background, Rgb::hex(0x102030));
    assert_eq!(
        feed(&mut *terminal, "\x1b]11;?\x07"),
        "\x1b]11;rgb:1010/2020/3030\x07"
    );
    feed(&mut *terminal, "\x1b]111\x07");
    assert_eq!(terminal.screen().colors.background, Rgb::hex(0x171822));
}

#[test]
fn text_can_be_read_on_every_named_color() {
    let colors = |output: &str| {
        let style = terminal(output).screen().runs[0][0].style;
        (style.foreground, style.background)
    };
    let dark = Palette::DARK;
    let [black, red, _, _, _, _, _, white, ..] = dark.named;
    for output in ["\x1b[41mx", "\x1b[37;41mx", "\x1b[7;31;47mx"] {
        assert_eq!(colors(output).0, black, "{output:?}");
    }
    assert_eq!(colors("\x1b[47mx"), (black, Some(white)));
    // What is meant to be hidden, or chosen exactly, stays.
    assert_eq!(colors("\x1b[31;41mx"), (red, Some(red)));
    let exact = "\x1b[38;2;200;200;200;41mx";
    assert_eq!(colors(exact).0, Rgb::hex(0xc8c8c8));
}

#[test]
fn colors_change_while_it_runs_and_the_devices_own_stay() {
    let (red, new_red, white) = (Rgb::hex(0xf7768e), Rgb::hex(0xff0000), Rgb::hex(0xffffff));
    // The device picks its own green and bar cursor, and names the window.
    let output = "\x1b]4;2;#010203\x07\x1b]0;router\x07\x1b[31mred\x1b[32mgreen\x1b[6 q";
    let mut terminal = terminal(output);
    let colors = |terminal: &dyn Terminal| {
        let screen = terminal.screen();
        let runs = screen.runs[0].iter().map(|run| run.style.foreground);
        (runs.collect::<Vec<_>>(), screen.colors.background)
    };
    let green = Rgb::hex(0x010203);
    let dark = Palette::DARK;
    assert_eq!(colors(&*terminal), (vec![red, green], dark.background));

    let mut palette = dark;
    palette.background = white;
    palette.named[1] = new_red;
    palette.named[2] = new_red;
    let cursor = CursorShape::Underline;
    terminal.set_appearance(Appearance { palette, cursor });
    assert_eq!(colors(&*terminal), (vec![new_red, green], white));
    let screen = terminal.screen();
    assert_eq!(screen.title.as_deref(), Some("router"));
    assert_eq!(screen.cursor.unwrap().shape, CursorShape::Bar);
    // Programs that end put back the user's own cursor.
    feed(&mut *terminal, "\x1b[0 q");
    assert_eq!(terminal.screen().cursor.unwrap().shape, cursor);
}

#[test]
fn the_device_can_name_the_window() {
    // vim saves the title first, and puts it back when it ends.
    let mut terminal = terminal("\x1b[22;0t\x1b]0;router\x07");
    assert_eq!(terminal.screen().title.as_deref(), Some("router"));
    feed(&mut *terminal, "\x1b[23;0t");
    assert_eq!(terminal.screen().title, None);
}

fn type_text(terminal: &mut dyn Terminal, text: &str) {
    text.chars().for_each(|char| terminal.echo_char(char));
}

#[test]
fn shows_typed_text_and_takes_it_back() {
    let mut terminal = terminal("\x1b[32m< ");
    assert_eq!(terminal.text_before_cursor(), "< ");
    type_text(&mut *terminal, "RTRV漢x");
    assert_eq!(terminal.text_before_cursor(), "< RTRV漢x");
    terminal.echo_backspace();
    terminal.echo_backspace();
    assert_eq!(terminal.screen().lines[0], "< RTRV");
    assert_eq!(terminal.screen().cursor.unwrap().column, 6);
    terminal.echo_enter();
    type_text(&mut *terminal, "next");
    assert_eq!(terminal.screen().lines, ["< RTRV", "next", "", ""]);
}

#[test]
fn the_text_before_the_cursor_includes_the_rows_it_wrapped_from() {
    let mut terminal = terminal("top\r\n");
    let long = "0123456789".repeat(5);
    feed(&mut *terminal, &long);
    assert_eq!(terminal.text_before_cursor(), long);
    feed(&mut *terminal, "\r\nPassword: ");
    assert_eq!(terminal.text_before_cursor(), "Password: ");
}

/// TL1 commands are often longer than the window is wide.
#[test]
fn typed_text_can_be_taken_back_over_a_wrapped_line() {
    for typed in [19, 20, 21, 40, 41, 45] {
        let mut terminal = terminal("top\r\n");
        type_text(&mut *terminal, &"x".repeat(typed));
        for _ in 0..typed {
            terminal.echo_backspace();
        }
        let screen = terminal.screen();
        assert_eq!(screen.lines, ["top", "", "", ""], "{typed} typed");
        let cursor = screen.cursor.unwrap();
        assert_eq!((cursor.column, cursor.row), (0, 1), "{typed} typed");
        // The line above is not part of what was typed.
        terminal.echo_backspace();
        assert_eq!(terminal.screen(), screen);
        type_text(&mut *terminal, "y");
        assert_eq!(terminal.screen().lines[1], "y");
    }
}

#[test]
fn typed_text_does_not_break_an_escape_sequence() {
    let mut terminal = terminal("a\x1b[3");
    type_text(&mut *terminal, "b");
    feed(&mut *terminal, "1mred");
    let screen = terminal.screen();
    assert_eq!(screen.lines[0], "abred");
    assert_eq!(screen.runs[0].len(), 2);
}

/// A dropped connection can leave behind whatever the last program switched on.
#[test]
fn starting_over_keeps_the_text_and_resets_the_rest() {
    let mut terminal = terminal(&format!("{}\r\n$ vim", numbered_lines(10)));
    let left_on = "\x1b]0;vim\x07\x1b[?1049h\x1b[?1;25l\x1b[?1;1003;1004;1006h\x1b[4;20h\x1b[2;3r\
                   \x1b[31m\x1b(0\x1b]11;#ffffff\x07~\x1b[";
    feed(&mut *terminal, left_on);
    terminal.start_over();
    let screen = terminal.screen();
    assert_eq!(screen.modes, create_terminal(SIZE).screen().modes);
    assert_eq!(screen.colors, create_terminal(SIZE).screen().colors);
    assert_eq!(screen.title, None);
    assert_eq!(screen.lines, ["line 8", "line 9", "$ vim", ""]);
    assert_eq!(screen.history_lines, 8);
    assert_eq!(
        (screen.cursor.unwrap().column, screen.cursor.unwrap().row),
        (0, 3)
    );

    feed(&mut *terminal, "login:\r\nq");
    let screen = terminal.screen();
    assert_eq!(screen.lines, ["line 9", "$ vim", "login:", "q"]);
    assert_eq!(screen.runs[3][0].style, create_style());
}

fn create_style() -> Style {
    terminal("q").screen().runs[0][0].style
}

fn place(line: usize, column: u16, right_half: bool) -> Place {
    Place {
        line,
        column,
        right_half,
    }
}

/// Selects from the left of one cell to the right of another.
fn select(terminal: &mut dyn Terminal, kind: SelectionKind, from: (usize, u16), to: (usize, u16)) {
    terminal.select(kind, place(from.0, from.1, false));
    terminal.extend_selection(place(to.0, to.1, true));
}

#[test]
fn copies_characters_words_lines_and_blocks() {
    use SelectionKind::{Block, Characters, Lines, Words};
    let output = "ge-0/0/1 up  \x1b[44m   \x1b[0m\r\nge-0/0/2 down\r\nend";
    for (kind, from, to, expected) in [
        (Characters, (0, 3), (0, 7), "0/0/1"),
        (Characters, (0, 9), (1, 7), "up\nge-0/0/2"),
        // The other way round, which leaves out the cells at both ends.
        (Characters, (1, 7), (0, 8), "up\nge-0/0/"),
        (Words, (1, 5), (1, 5), "ge-0/0/2"),
        (Lines, (1, 5), (1, 5), "ge-0/0/2 down"),
        (Lines, (0, 5), (1, 5), "ge-0/0/1 up\nge-0/0/2 down"),
        (Block, (0, 9), (1, 12), "up\ndown"),
        (Block, (1, 12), (0, 9), "p\now"),
    ] {
        let mut terminal = terminal(output);
        select(&mut *terminal, kind, from, to);
        let text = terminal.selected_text();
        assert_eq!(text.as_deref(), Some(expected), "{kind:?} {from:?} {to:?}");
    }
}

#[test]
fn a_click_selects_nothing() {
    let mut terminal = terminal("text");
    terminal.select(SelectionKind::Characters, place(0, 1, false));
    assert_eq!(terminal.selected_text(), None);
    assert!(terminal.screen().selection.is_empty());
    select(&mut *terminal, SelectionKind::Characters, (0, 0), (0, 1));
    assert_eq!(terminal.screen().selection, [0..2, 0..0, 0..0, 0..0]);
    terminal.clear_selection();
    assert_eq!(terminal.selected_text(), None);
}

#[test]
fn all_of_it_is_selected_with_the_history() {
    let mut terminal = terminal("1\r\n2\r\n3\r\n4\r\n5\r\n6");
    terminal.select_all();
    let text = terminal.selected_text().unwrap();
    assert_eq!(text.trim_end(), "1\n2\n3\n4\n5\n6");
}

#[test]
fn a_wrapped_line_is_copied_in_one_piece() {
    let text = "abcdefghijklmnopqrstuvwxyz";
    let mut terminal = terminal(&format!("{text}\r\nnext"));
    select(&mut *terminal, SelectionKind::Characters, (0, 0), (2, 19));
    assert_eq!(terminal.selected_text().unwrap(), format!("{text}\nnext"));
    select(&mut *terminal, SelectionKind::Lines, (1, 0), (1, 0));
    assert_eq!(terminal.selected_text().unwrap(), text);
}

#[test]
fn half_a_wide_character_selects_all_of_it() {
    let mut terminal = terminal("a漢b");
    for column in [1, 2] {
        let cell = (0, column);
        select(&mut *terminal, SelectionKind::Characters, cell, cell);
        assert_eq!(terminal.selected_text().unwrap(), "漢");
        assert_eq!(terminal.screen().selection[0], 1..3);
    }
}

#[test]
fn a_selection_stays_on_its_text() {
    let mut terminal = terminal(&numbered_lines(10));
    let line = terminal.screen().line_at(1);
    assert_eq!(line, 7);
    select(
        &mut *terminal,
        SelectionKind::Characters,
        (line, 0),
        (line, 5),
    );
    feed(&mut *terminal, "\r\nmore\r\nmore\r\nmore");
    assert_eq!(terminal.selected_text().unwrap(), "line 7");
    assert!(terminal.screen().selection.iter().all(|row| row.is_empty()));
    terminal.scroll(Scroll::Lines(3));
    let screen = terminal.screen();
    assert_eq!(screen.line_at(1), 7);
    assert_eq!(screen.selection, [0..0, 0..6, 0..0, 0..0]);
    // Text further back is reached the same way.
    select(&mut *terminal, SelectionKind::Lines, (0, 0), (1, 0));
    assert_eq!(terminal.selected_text().unwrap(), "line 0\nline 1");
}

#[test]
fn a_place_outside_the_text_is_harmless() {
    let mut terminal = terminal("text");
    select(
        &mut *terminal,
        SelectionKind::Characters,
        (0, 0),
        (9999, 9999),
    );
    assert_eq!(terminal.selected_text().unwrap().trim_end(), "text");
}

#[test]
fn says_whether_pastes_are_marked() {
    let mut terminal = terminal("\x1b[?2004h");
    assert!(terminal.screen().modes.bracketed_paste);
    terminal.start_over();
    assert!(!terminal.screen().modes.bracketed_paste);
}

#[test]
fn a_region_that_scrolls_can_have_its_own_first_line() {
    // The first line and column of the region, then relative moves that stop at its edges.
    let mut screen = terminal("\x1b[2;3r\x1b[?6h\x1b[1;1Ha\x1b[5Gb\x1b[9Ac\x1b[9Bd\x1b[1Ge");
    assert_eq!(screen.screen().lines, ["", "a   bc", "e     d", ""]);
    // Where the cursor is counts from the region too.
    assert_eq!(feed(&mut *screen, "\x1b[6n"), "\x1b[2;2R");
    // Scrolling back at the first line moves only the region.
    feed(&mut *screen, "\x1b[H\x1bMf");
    assert_eq!(screen.screen().lines, ["", "f", "a   bc", ""]);
    // Saving the cursor keeps how lines are counted.
    feed(&mut *screen, "\x1b7\x1b[?6l\x1b[4;1Hg\x1b8\x1b[2;1Hh");
    assert_eq!(screen.screen().lines, ["", "f", "h   bc", "g"]);
    // Turning it off goes to the top of the screen.
    feed(&mut *screen, "\x1b[?6li");
    assert_eq!(screen.screen().lines[0], "i");
}

#[test]
fn moving_past_a_region_stops_at_the_screen() {
    let screen = terminal("\x1b[2;3r\x1b[4;1H\x1b[Ba\x1b[2Ab\x1b[H\x1b[Bc\x1b[9Bd").screen();
    assert_eq!(screen.lines, ["", "cb", " d", "a"]);
    // A new size makes the whole screen scroll again.
    let mut terminal = terminal("\x1b[2;3r");
    terminal.resize(Size { rows: 3, ..SIZE });
    terminal.resize(SIZE);
    feed(&mut *terminal, "\x1b[2;1H\x1b[9Ba\x1b[9Ab");
    assert_eq!(terminal.screen().lines, [" b", "", "", "a"]);
}

#[test]
fn text_and_background_can_be_swapped() {
    let mut terminal = terminal("\x1b[?5ha\x1b[31mb");
    let palette = Palette::default();
    let screen = terminal.screen();
    assert_eq!(screen.colors.background, palette.foreground);
    assert_eq!(screen.colors.cursor, palette.background);
    assert_eq!(screen.runs[0][0].style.foreground, palette.background);
    assert_eq!(screen.runs[0][1].style.background, None);
    feed(&mut *terminal, "\x1b[?5l");
    assert_eq!(terminal.screen().colors.background, palette.background);
}

#[test]
fn older_programs_reach_the_alternate_screen() {
    for mode in [47, 1047, 1049] {
        let mut terminal = terminal("shell\x1b7");
        feed(&mut *terminal, &format!("\x1b[?{mode}h\x1b[Heditor"));
        let screen = terminal.screen();
        assert!(screen.modes.alternate_screen);
        assert_eq!(screen.lines[0], "editor");
        feed(&mut *terminal, &format!("\x1b[?{mode}l\x1b8!"));
        assert_eq!(terminal.screen().lines[0], "shell!", "{mode}");
    }
    let screen = terminal("ab\x1b[?1048h\r\ncd\x1b[?1048l!").screen();
    assert_eq!(screen.lines[..2], ["ab!", "cd"]);
}

#[test]
fn the_bell_is_reported_once() {
    let mut terminal = terminal("a\x07b\x07");
    assert!(terminal.take_bell());
    assert!(!terminal.take_bell());
    // This one only ends a title.
    feed(&mut *terminal, "\x1b]0;title\x07");
    assert!(!terminal.take_bell());
}

#[test]
fn says_who_it_is_when_asked() {
    let mut terminal = terminal("\x05");
    terminal.set_answerback(b"me".into());
    assert_eq!(feed(&mut *terminal, "a\x05b\x1b[6n\x05"), "me\x1b[1;3Rme");
    assert_eq!(terminal.screen().lines[0], "ab");
}

/// Text in every script, wrapped and cut by sizes that change in between.
#[test]
fn resizing_never_loses_text() {
    let mut terminal = create_terminal(SIZE);
    let text = "abc 漢字 e\u{301} привет שלום 🙂🇺🇸 ";
    let mut expected = String::new();
    for step in 0..200_u16 {
        let line = format!("{step} {}", text.repeat(usize::from(step % 4)));
        feed(&mut *terminal, &format!("{line}\r\n"));
        expected.push_str(line.trim_end());
        expected.push('\n');
        // Down to the smallest size there is.
        terminal.resize(Size {
            columns: 2 + step * 7 % 90,
            rows: 1 + step * 5 % 30,
        });
        if step % 3 == 0 {
            terminal.scroll(Scroll::Lines(i32::from(step)));
        }
        terminal.screen();
    }
    terminal.resize(Size {
        columns: 200,
        rows: 24,
    });
    let screen = terminal.screen();
    let place = |line, column| Place {
        line,
        column,
        right_half: false,
    };
    terminal.select(SelectionKind::Lines, place(0, 0));
    terminal.extend_selection(place(screen.history_lines + 23, 0));
    let all = terminal.selected_text().unwrap();
    let lines = |text: &str| -> Vec<String> { text.lines().map(Into::into).collect() };
    assert_eq!(lines(all.trim_end()), lines(expected.trim_end()));
}

#[test]
fn a_narrower_window_uses_the_empty_room_first() {
    let narrow = Size { columns: 5, ..SIZE };
    for in_editor in [false, true] {
        let mut terminal = terminal("one two\r\n$ ");
        if in_editor {
            feed(&mut *terminal, "\x1b[?1049heditor");
        }
        terminal.resize(narrow);
        if in_editor {
            feed(&mut *terminal, "\x1b[?1049l");
        }
        let screen = terminal.screen();
        assert_eq!(screen.lines, ["one t", "wo", "$", ""]);
        assert_eq!(screen.history_lines, 0);
        assert_eq!(screen.cursor.unwrap().row, 2);
        feed(&mut *terminal, "x");
        assert_eq!(terminal.screen().lines[2], "$ x");
    }
    // Without room, the first line goes to the history.
    let mut full = terminal("one two\r\n2\r\n3\r\n4");
    full.resize(narrow);
    assert_eq!(full.screen().lines, ["wo", "2", "3", "4"]);
    assert_eq!(full.screen().history_lines, 1);
}
