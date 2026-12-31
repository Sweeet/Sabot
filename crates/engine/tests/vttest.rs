//! Task 1.9's "Done when": the terminal test program vttest shows what it says it should.
//!
//! It runs as a separate program (`apt-get install vttest`), and nothing of it is in this
//! repository. The tests press Enter as a person would, and check what each screen describes.
//! `docs/terminal-gaps.md` lists the parts that don't work.
#![cfg(target_os = "linux")]

mod common;

use common::*;
use engine::{LocalShell, Palette, Screen, Session, create_terminal};

struct VtTest(Session);

impl VtTest {
    /// `None` on a computer without vttest. The automated builds must have it.
    async fn start() -> Option<Self> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        if !std::env::split_paths(&path).any(|folder| folder.join("vttest").is_file()) {
            assert!(std::env::var_os("CI").is_none(), "vttest is not installed");
            eprintln!("skipped, because vttest is not installed");
            return None;
        }
        let shell = LocalShell {
            program: Some("vttest".into()),
            // It would otherwise ask for 132 columns, which we don't switch to.
            args: vec!["24x80.80".into()],
            ..LocalShell::default()
        };
        let test = Self(Session::open(shell, SIZE, create_terminal).unwrap());
        wait_for_screen(&test.0, asks).await;
        Some(test)
    }

    /// Types `keys` and Enter, and waits until the next screen is complete and right.
    async fn next(&self, keys: &str, is_right: impl Fn(&Screen) -> bool) {
        let before = self.0.received();
        self.0.send(format!("{keys}\r")).unwrap();
        // Many screens look like the one before, so there has to be something new.
        wait_for_screen(&self.0, |screen| {
            self.0.received() > before && asks(screen) && is_right(screen)
        })
        .await;
    }
}

/// The cursor is behind a question, so everything before it has arrived.
fn asks(screen: &Screen) -> bool {
    let Some(cursor) = screen.cursor else {
        return false;
    };
    let before = screen.lines[usize::from(cursor.row)].get(..cursor.column.into());
    before.is_some_and(|text| {
        text.ends_with("Push <RETURN>") || text.trim_end().ends_with(':') || text.ends_with("): ")
    }) || screen.lines[usize::from(cursor.row)].contains("Enter choice number")
}

fn full_of(line: &str, char: char) -> bool {
    line == char.to_string().repeat(80)
}

fn is_menu(screen: &Screen) -> bool {
    screen
        .lines
        .iter()
        .any(|line| line.contains("Enter choice"))
}

#[tokio::test]
async fn cursor_movements() {
    let Some(test) = VtTest::start().await else {
        return;
    };
    let frame = |screen: &Screen| {
        let lines = &screen.lines;
        let inner = format!("*{}*", "+".repeat(78));
        let sides = format!("*+{}+*", " ".repeat(76));
        full_of(&lines[0], '*')
            && lines[1] == inner
            && lines[2..8].iter().all(|line| *line == sides)
            && lines[8] == format!("*+{:8}{}{:8}+*", "", "E".repeat(60), "")
            && lines[8] == lines[15]
            && lines[16..22].iter().all(|line| *line == sides)
            && lines[22] == inner
            && full_of(&lines[23], '*')
    };
    test.next("1", frame).await;
    test.next("", frame).await;
    let letters = |screen: &Screen| {
        let rows = screen.lines[2..20].iter().zip('I'..='Z');
        rows.into_iter().all(|(line, letter)| {
            *line == format!("{letter}{:78}{}", "", letter.to_ascii_lowercase())
        })
    };
    test.next("", letters).await;
    test.next("", letters).await;
    let same = |screen: &Screen| {
        let lines = &screen.lines[3..7];
        lines.iter().all(|line| line == "A B C D E F G H I")
    };
    test.next("", same).await;
    let sentence = |screen: &Screen| screen.lines[3] == "This is a correct sentence";
    test.next("", sentence).await;
    test.next("", is_menu).await;
}

#[tokio::test]
async fn screen_features() {
    let Some(test) = VtTest::start().await else {
        return;
    };
    let wrapped = |screen: &Screen| {
        screen.lines[..3].iter().all(|line| full_of(line, '*')) && screen.lines[3].is_empty()
    };
    test.next("2", wrapped).await;
    let tabs = |screen: &Screen| {
        screen.lines[0] == "     *".repeat(13)[..].replacen("     *", "      *", 1)
            && screen.lines[0] == screen.lines[1]
    };
    test.next("", tabs).await;

    let palette = Palette::default();
    let is_light = |screen: &Screen| screen.colors.background == palette.foreground;
    for light in [true, true, false, false] {
        test.next("", |screen| is_light(screen) == light).await;
    }

    // Slow and fast scrolling, which are the same here. Up and then down in two lines, then up and
    // down on the whole screen.
    for _ in 0..2 {
        let two_lines = |screen: &Screen| {
            let (above, below) = (&screen.lines[..11], &screen.lines[13..]);
            above.iter().chain(below).all(|line| line.is_empty())
                && screen.lines[11] == "Push <RETURN>"
                && screen.lines[12].ends_with("down region [12..13] size 2 Line 29")
        };
        test.next("", two_lines).await;
        let whole = |screen: &Screen| {
            let rows = screen.lines[1..].iter().zip((7..=29).rev());
            rows.into_iter()
                .all(|(line, number)| line.ends_with(&format!("size 24 Line {number}")))
        };
        test.next("", whole).await;
    }

    let bottom = |screen: &Screen| {
        screen.lines[..22].iter().all(|line| line.is_empty())
            && screen.lines[22].starts_with("This line should be the one above the bottom")
            && screen.lines[23].starts_with("Origin mode test.")
    };
    test.next("", bottom).await;
    let top = |screen: &Screen| screen.lines[0].starts_with("This line should be at the top");
    test.next("", top).await;

    for light in [false, true] {
        let looks = |screen: &Screen| {
            let style = |row: usize, column: u16| {
                let mut runs = screen.runs[row].iter();
                let run = runs.find(|run| (run.column..run.column + run.columns).contains(&column));
                run.unwrap().style
            };
            // Even rows of the pattern are underlined, and the lower half is reversed.
            (0..8).all(|line| {
                let (row, start) = (3 + 2 * line, if line % 2 == 1 { 5 } else { 0 });
                let (left, right) = (style(row, start), style(row, start + 39));
                (!left.bold && right.bold)
                    && [left, right].iter().all(|style| {
                        style.underline.is_some() == (line % 2 == 1)
                            && style.background.is_some() == (line >= 4)
                    })
            }) && is_light(screen) == light
        };
        test.next("", looks).await;
    }

    let saved = |screen: &Screen| {
        let lines = &screen.lines;
        let row = |name: &str, char: &str| {
            let ten = [char.repeat(10).as_str(); 5].join("  ");
            format!("{name:<11}{ten}")
        };
        lines[..4].iter().all(|line| line == "AAAAA")
            && lines[9] == row("stars:", "*")
            && lines[11] == row("line:", "─")
            && lines[13] == row("x'es:", "x")
            && lines[15] == row("diamonds:", "◆")
    };
    test.next("", saved).await;
    test.next("", is_menu).await;
}

#[tokio::test]
async fn inserting_and_deleting() {
    let Some(test) = VtTest::start().await else {
        return;
    };
    // Once for each width that we said we have, which is the same one.
    for keys in ["8", ""] {
        let accordion = |screen: &Screen| {
            let mut rows = screen.lines.iter().zip('A'..='X').enumerate();
            rows.all(|(row, (line, letter))| row == 3 || full_of(line, letter))
        };
        test.next(keys, accordion).await;
        let folded = |screen: &Screen| {
            full_of(&screen.lines[0], 'A')
                && screen.lines[2..23].iter().all(|line| line.is_empty())
                && full_of(&screen.lines[23], 'X')
        };
        test.next("", folded).await;
        let inserted = |screen: &Screen| screen.lines[0] == format!("A{}B", "*".repeat(78));
        test.next("", inserted).await;
        test.next("", |screen| screen.lines[0] == "AB").await;
        for width in [80, 40] {
            let staggered = |screen: &Screen| {
                let mut rows = screen.lines.iter().zip('A'..='X').enumerate();
                rows.all(|(row, (line, letter))| {
                    // The question covers a part of two rows.
                    let count = width - 1 - row;
                    let text = letter.to_string().repeat(count);
                    row == 3 || row == 4 && line.len() == count || *line == text
                })
            };
            test.next("", staggered).await;
        }
        let spaced = |screen: &Screen| {
            screen.lines[5] == screen.lines[2] && screen.lines[5].starts_with("  A B C")
        };
        test.next("", spaced).await;
    }
    test.next("", is_menu).await;
}

#[tokio::test]
async fn reports() {
    let Some(test) = VtTest::start().await else {
        return;
    };
    test.next("6", is_menu).await;
    let positions = |screen: &Screen| {
        screen.lines[1].ends_with("means \"TERMINAL OK\"")
            && screen.lines[4].ends_with("-- OK")
            && screen.lines[7].ends_with("-- OK")
    };
    test.next("3", positions).await;
    test.next("", is_menu).await;
    let known = |screen: &Screen| screen.lines[2].contains("means VT102");
    test.next("4", known).await;
}
