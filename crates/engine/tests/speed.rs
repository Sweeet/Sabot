//! Speed of output and typing in a session. See the `bench` crate for how to run these.

mod common;

use std::hint::black_box;
use std::time::{Duration, Instant};

use bench::{check, colored, fastest, limit, patterns, plain};
use common::*;
use engine::{
    Event, Finding, HISTORY_LINES, Highlight, HighlightColor, Highlights, Input, Link, LogFile,
    MAX_OUTPUT, Pattern, Session, Size, create_terminal,
};

const LARGE: Size = Size {
    columns: 200,
    rows: 50,
};

async fn open() -> (Session, Link) {
    let (device, link) = fake_device();
    let session = Session::open(device, LARGE, create_terminal).unwrap();
    let link = link.await.unwrap();
    link.events.send(Event::Opened).await.unwrap();
    (session, link)
}

/// Prints `text` and waits until the end of it is on the screen.
async fn show(session: &Session, link: &Link, text: &str, end: &str) {
    for piece in text.as_bytes().chunks(MAX_OUTPUT) {
        print(link, piece).await;
    }
    print(link, end).await;
    wait_for_screen(session, |screen| screen.lines.last().unwrap() == end).await;
    print(link, "\r\n").await;
}

#[tokio::test]
#[ignore = "speed check"]
async fn speed_of_output() {
    let (session, link) = open().await;
    // With a full history, every new line also drops an old one.
    show(&session, &link, &"\r\n".repeat(HISTORY_LINES + 50), "full").await;

    // Long enough that waiting for the next frame at the end, up to 8 ms, hardly counts.
    for (what, text, limit) in [
        ("plain output", plain(200, 80_000), limit(52., 34.)),
        ("colored output", colored(200, 40_000), limit(78., 46.)),
    ] {
        let mut best = Duration::MAX;
        for run in 0..5 {
            let started = Instant::now();
            show(&session, &link, &text, &format!("end {run}")).await;
            best = best.min(started.elapsed());
        }
        check(what, best, limit);
    }
}

/// Logging must keep up with the terminal, or it slows the device down.
#[tokio::test]
#[ignore = "speed check"]
async fn speed_of_logged_output() {
    let (session, link) = open().await;
    session.start_log(|| {
        let file = Box::new(std::io::sink());
        let path = "nowhere".into();
        Ok(LogFile {
            path,
            file,
            timestamps: true,
        })
    });
    show(&session, &link, &"\r\n".repeat(HISTORY_LINES + 50), "full").await;
    for (what, text, limit) in [
        ("logged plain output", plain(200, 80_000), limit(52., 34.)),
        (
            "logged colored output",
            colored(200, 40_000),
            limit(78., 46.),
        ),
    ] {
        let mut best = Duration::MAX;
        for run in 0..5 {
            let started = Instant::now();
            show(&session, &link, &text, &format!("end {run}")).await;
            best = best.min(started.elapsed());
        }
        check(what, best, limit);
    }
}

fn highlights() -> Highlights {
    let highlights = patterns().into_iter().map(|text| Highlight {
        text,
        regex: true,
        color: Some(HighlightColor::Named(1)),
        ..Highlight::default()
    });
    Highlights::new(highlights.collect()).unwrap()
}

/// The done-when of task 3.1: the same limits as without highlights.
#[tokio::test]
#[ignore = "speed check"]
async fn speed_of_highlighted_output() {
    let (session, link) = open().await;
    session.set_highlights(highlights());
    show(&session, &link, &"\r\n".repeat(HISTORY_LINES + 50), "full").await;
    for (what, text, limit) in [
        (
            "highlighted plain output",
            plain(200, 80_000),
            limit(52., 34.),
        ),
        (
            "highlighted colored output",
            colored(200, 40_000),
            limit(78., 46.),
        ),
    ] {
        let mut best = Duration::MAX;
        for run in 0..5 {
            let started = Instant::now();
            show(&session, &link, &text, &format!("end {run}")).await;
            best = best.min(started.elapsed());
        }
        check(what, best, limit);
    }
}

/// Saving every tab at once reads each history, and output has to go on meanwhile.
#[tokio::test]
#[ignore = "speed check"]
async fn speed_of_reading_the_history() {
    let (session, link) = open().await;
    show(&session, &link, &plain(200, HISTORY_LINES + 50), "full").await;
    let mut best = Duration::MAX;
    for run in 0..5 {
        let started = Instant::now();
        let mut history = session.history();
        let output = async {
            print(&link, format!("meanwhile {run}")).await;
            let shown = format!("meanwhile {run}");
            wait_for_screen(&session, |screen| *screen.lines.last().unwrap() == shown).await;
            started.elapsed()
        };
        let reading = async {
            let mut lines = 0;
            while let Some(part) = history.next().await.unwrap() {
                lines += part.text.lines().count();
                tokio::task::yield_now().await;
            }
            (lines, started.elapsed())
        };
        let (shown, (lines, read)) = tokio::join!(output, reading);
        assert!(lines >= HISTORY_LINES, "{lines}");
        assert!(
            shown < Duration::from_millis(100),
            "output waited {shown:?}"
        );
        print(&link, "\r\n").await;
        best = best.min(read);
    }
    check("reading the history", best, limit(65., 72.));
}

/// The session's thread makes this copy for every frame it publishes.
#[test]
#[ignore = "speed check"]
fn speed_of_copying_the_screen() {
    let mut terminal = create_terminal(LARGE);
    terminal.feed(colored(200, 50).as_bytes(), &mut Vec::new());
    let copies = fastest(50, || {
        for _ in 0..20 {
            black_box(terminal.screen());
        }
    });
    check("20 screen copies", copies, limit(1.5, 0.87));
}

/// Every line is new in each of these, as it is while output floods in.
#[test]
#[ignore = "speed check"]
fn speed_of_highlighting_a_screen() {
    let mut terminal = create_terminal(LARGE);
    terminal.set_highlights(highlights());
    let text = plain(200, 50 * 50);
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut screens = lines.chunks(50).cycle();
    let mut best = Duration::MAX;
    for _ in 0..50 {
        terminal.feed(screens.next().unwrap().concat().as_bytes(), &mut Vec::new());
        let time = fastest(1, || {
            black_box(terminal.screen());
        });
        // One that ran out of time would measure the limit. That also happens when the system
        // gives the processor to something else for a moment.
        if !terminal.is_highlighting() {
            best = best.min(time);
        }
    }
    assert!(best < Duration::MAX, "no screen was highlighted in time");
    check("highlighting a screen", best, limit(0.4, 0.15));
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}

/// These two limits are times, not relative, because what slows typing is waiting for something.
#[tokio::test]
#[ignore = "speed check"]
async fn speed_of_typing() {
    // Waiting for the next frame would take up to 8 ms.
    const LIMIT: Duration = Duration::from_millis(2);

    let (session, mut link) = open().await;
    let mut echoes = Vec::new();
    for typed in 1..=50 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let started = Instant::now();
        session.send("x").unwrap();
        let Some(Input::Bytes(key)) = link.input.recv().await else {
            panic!("the key never arrived");
        };
        print(&link, key).await;
        wait_for_screen(&session, |screen| screen.lines[0].len() == typed).await;
        echoes.push(started.elapsed());
    }
    let echo = median(echoes);
    println!("a key and its echo: {echo:.2?} of {LIMIT:.2?} allowed");

    // While output floods in, a key must still go straight out.
    let events = link.events.clone();
    let flood = tokio::spawn(async move {
        let text = plain(200, 80).into_bytes();
        while events.send(Event::Output(text.clone())).await.is_ok() {}
    });
    let mut keys = Vec::new();
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        let started = Instant::now();
        session.send("\x03").unwrap();
        link.input.recv().await.unwrap();
        keys.push(started.elapsed());
    }
    assert!(!flood.is_finished());
    flood.abort();
    let key = median(keys);
    println!("a key during a flood: {key:.2?} of {LIMIT:.2?} allowed");

    assert!(echo < LIMIT, "a key and its echo took {echo:?}");
    assert!(key < LIMIT, "a key during a flood took {key:?}");
}

/// A regex that matches nothing has to look at the whole history.
#[tokio::test]
#[ignore = "speed check"]
async fn speed_of_finding() {
    // A piece of the search and waiting for the next frame.
    const LIMIT: Duration = Duration::from_millis(20);

    let (session, link) = open().await;
    let text = plain(200, 8_000);
    for _ in 0..=HISTORY_LINES / 8_000 {
        show(&session, &link, &text, "full").await;
    }
    assert_eq!(session.screen().history_lines, HISTORY_LINES);
    let find = || {
        session.find(Some(Pattern {
            text: r"(up,|down) +MTU \d{9}".into(),
            regex: true,
            match_case: false,
        }));
    };
    let nothing = || session.finding().as_deref() == Some(&Finding::Nothing);
    let mut changes = session.changes();
    let mut best = Duration::MAX;
    for _ in 0..3 {
        session.find(None);
        while session.finding().is_some() {
            changes.changed().await;
        }
        let started = Instant::now();
        find();
        while !nothing() {
            changes.changed().await;
        }
        best = best.min(started.elapsed());
    }
    check("finding in a full history", best, limit(85., 32.));

    // Output still gets to the screen meanwhile.
    let mut echoes = Vec::new();
    for typed in 1..=30 {
        session.find(None);
        while session.finding().is_some() {
            changes.changed().await;
        }
        find();
        let started = Instant::now();
        print(&link, "x").await;
        wait_for_screen(&session, |s| s.lines.last().unwrap().len() == typed).await;
        echoes.push(started.elapsed());
        assert!(!nothing(), "the search was over before the echo");
    }
    let echo = median(echoes);
    println!("an echo during a search: {echo:.2?} of {LIMIT:.2?} allowed");
    assert!(echo < LIMIT, "an echo during a search took {echo:?}");
}
