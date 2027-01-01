//! Pasting and copying.

mod common;

use std::time::{Duration, Instant};

use common::*;
use engine::{
    CloseReason, Event, Input, Link, LocalEcho, PasteDelays, Place, SelectionKind, Session,
    SessionClosed, Status, TypedPart, create_terminal,
};

const NONE: PasteDelays = PasteDelays {
    character: Duration::ZERO,
    line: Duration::ZERO,
    prompt: false,
};

async fn open() -> (Session, Link) {
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, create_terminal).unwrap();
    let link = link.await.unwrap();
    link.events.send(Event::Opened).await.unwrap();
    wait_for_status(&session, |status| *status == Status::Open).await;
    (session, link)
}

fn line_delay(milliseconds: u64) -> PasteDelays {
    let line = Duration::from_millis(milliseconds);
    PasteDelays { line, ..NONE }
}

/// The next text. Reports that everything has left at once, like a quick device.
async fn next_text(link: &mut Link) -> String {
    loop {
        match within_limit("input", link.input.recv()).await.unwrap() {
            Input::Bytes(bytes) => return String::from_utf8(bytes).unwrap(),
            Input::Report(sent) => sent.report(),
            other => panic!("unexpected {other:?}"),
        }
    }
}

async fn wait_for_paste_to_end(session: &Session) {
    let mut changes = session.changes();
    while session.paste_progress().is_some() {
        within_limit("the paste to end", changes.changed()).await;
    }
}

/// A console that loses whatever arrives while it is still busy with a line.
#[tokio::test]
async fn a_slow_device_loses_nothing() {
    let (session, mut link) = open().await;
    let config: String = (0..500).map(|i| format!("set interface {i}\r")).collect();
    session.paste(&config, line_delay(1)).unwrap();
    let mut received = String::new();
    while received.len() < config.len() {
        let line = link.input.recv().await.unwrap();
        let Some(Input::Report(sent)) = link.input.recv().await else {
            panic!("expected to be asked for a report");
        };
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(link.input.is_empty(), "sent too early");
        let Input::Bytes(line) = line else {
            panic!("expected a line");
        };
        received += std::str::from_utf8(&line).unwrap();
        sent.report();
    }
    assert!(received == config);
    wait_for_paste_to_end(&session).await;
}

#[tokio::test]
async fn the_delay_starts_when_the_line_has_left() {
    let (session, mut link) = open().await;
    session.paste("one\ntwo\n", line_delay(100)).unwrap();
    let first = link.input.recv().await.unwrap();
    assert_eq!(first, Input::Bytes(b"one\r".into()));
    let Some(Input::Report(sent)) = link.input.recv().await else {
        panic!("expected to be asked for a report");
    };
    // The line is still on its way, however long that takes.
    let early = tokio::time::timeout(Duration::from_millis(300), link.input.recv()).await;
    assert!(early.is_err(), "{early:?}");
    let progress = session.paste_progress().unwrap();
    assert_eq!((progress.lines_sent, progress.lines), (1, 2));

    let left = Instant::now();
    sent.report();
    assert_eq!(next_text(&mut link).await, "two\r");
    assert!(left.elapsed() >= Duration::from_millis(100));
}

const PROMPTS: PasteDelays = PasteDelays {
    prompt: true,
    ..NONE
};

#[tokio::test]
async fn each_line_waits_for_a_prompt() {
    let (session, mut link) = open().await;
    print(&link, "\x1b[?2004hr1# ").await;
    wait_for_screen(&session, |screen| screen.modes.bracketed_paste).await;
    session.paste("one\ntwo\nthree\n", PROMPTS).unwrap();
    assert_eq!(next_text(&mut link).await, "one\r");
    // Neither the old prompt nor the echo counts, and typing can answer a question.
    print(&link, "one\r\nsure? ").await;
    let early = tokio::time::timeout(Duration::from_millis(500), next_text(&mut link)).await;
    assert!(early.is_err(), "{early:?}");
    let progress = session.paste_progress().unwrap();
    assert!(progress.waits_for_prompt);
    assert_eq!((progress.lines_sent, progress.lines), (1, 3));
    session.send("y").unwrap();
    assert_eq!(next_text(&mut link).await, "y");
    print(&link, "y\r\nr1# ").await;
    assert_eq!(next_text(&mut link).await, "two\r");
    // Nothing waits after the last line.
    print(&link, "two\r\nr1# ").await;
    assert_eq!(next_text(&mut link).await, "three\r");
    wait_for_paste_to_end_quickly(&session, &mut link).await;

    session.paste("one\ntwo", PROMPTS).unwrap();
    assert_eq!(next_text(&mut link).await, "one\r");
    session.cancel_paste();
    print(&link, "one\r\nr1# ").await;
    // It goes in pieces, whether the other one has been cancelled yet or not.
    session.paste("new\nmore", line_delay(1)).unwrap();
    for piece in ["\x1b[200~", "new\r", "more", "\x1b[201~"] {
        assert_eq!(next_text(&mut link).await, piece);
    }
}

/// Reports what is left to report.
async fn wait_for_paste_to_end_quickly(session: &Session, link: &mut Link) {
    while session.paste_progress().is_some() {
        if let Ok(Input::Report(sent)) = link.input.try_recv() {
            sent.report();
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[tokio::test]
async fn typing_goes_out_during_a_paste_and_cancel_stops_it() {
    let (session, mut link) = open().await;
    print(&link, "\x1b[?2004h").await;
    wait_for_screen(&session, |screen| screen.modes.bracketed_paste).await;
    session
        .paste("one\ntwo\nthree", line_delay(60_000))
        .unwrap();
    session.paste("four", NONE).unwrap();
    assert_eq!(next_text(&mut link).await, "\x1b[200~");
    assert_eq!(next_text(&mut link).await, "one\r");
    session.send("\x03").unwrap();
    assert_eq!(next_text(&mut link).await, "\x03");

    session.cancel_paste();
    // Later input must not count as pasted.
    assert_eq!(next_text(&mut link).await, "\x1b[201~");
    wait_for_paste_to_end(&session).await;
    session.paste("again", NONE).unwrap();
    assert_eq!(next_text(&mut link).await, "\x1b[200~again\x1b[201~");
}

#[tokio::test]
async fn typed_text_is_never_marked_as_pasted() {
    let (session, mut link) = open().await;
    print(&link, "\x1b[?2004h").await;
    wait_for_screen(&session, |screen| screen.modes.bracketed_paste).await;
    session.type_text("one\r\ntwo", line_delay(1)).unwrap();
    assert_eq!(next_text(&mut link).await, "one\r");
    assert_eq!(next_text(&mut link).await, "two");
    session.type_text("short", NONE).unwrap();
    assert_eq!(next_text(&mut link).await, "short");
}

#[tokio::test]
async fn pastes_do_not_mix() {
    let (session, mut link) = open().await;
    let long = "x".repeat(3000);
    session.paste(&long, NONE).unwrap();
    session.paste("short", NONE).unwrap();
    let mut received = String::new();
    while received.len() < long.len() + 5 {
        received += &next_text(&mut link).await;
    }
    assert!(received == long + "short");
}

#[tokio::test]
async fn enter_right_after_a_short_paste_comes_after_it() {
    let (session, mut link) = open().await;
    for _ in 0..100 {
        session.paste("show version", line_delay(50)).unwrap();
        session.send("\r").unwrap();
        assert_eq!(next_text(&mut link).await, "show version");
        assert_eq!(next_text(&mut link).await, "\r");
    }
}

#[tokio::test]
async fn a_paste_is_echoed_locally() {
    let (session, mut link) = open().await;
    session.set_local_echo(LocalEcho::On);
    let mut changes = session.changes();
    while !session.echoes_locally() {
        within_limit("local echo", changes.changed()).await;
    }
    session.paste("one\ntwo", line_delay(1)).unwrap();
    assert_eq!(next_text(&mut link).await, "one\r");
    assert_eq!(next_text(&mut link).await, "two");
    wait_for_screen(&session, |screen| screen.lines[..2] == ["one", "two"]).await;
}

#[tokio::test]
async fn a_paste_ends_with_its_connection() {
    let (session, mut link) = open().await;
    session.paste("one\ntwo", line_delay(60_000)).unwrap();
    assert_eq!(next_text(&mut link).await, "one\r");
    let closed = Event::Closed(CloseReason::Ended);
    link.events.send(closed).await.unwrap();
    wait_for_status(&session, |status| matches!(status, Status::Closed(_))).await;
    assert!(session.paste_progress().is_none());
    assert_eq!(session.paste("a\nb", line_delay(1)), Err(SessionClosed));

    // A new connection doesn't get the rest.
    let (device, new_link) = fake_device();
    session.connect_again(device);
    let mut link = within_limit("the new link", new_link).await.unwrap();
    wait_for_status(&session, |status| *status == Status::Connecting).await;
    session.paste("new", NONE).unwrap();
    assert_eq!(next_text(&mut link).await, "new");
}

#[tokio::test]
async fn copies_what_is_selected_also_after_closing() {
    let (session, link) = open().await;
    print(&link, "one two\r\nthree").await;
    wait_for_screen(&session, |screen| screen.lines[1] == "three").await;
    drop(link);
    wait_for_status(&session, |status| matches!(status, Status::Closed(_))).await;
    assert_eq!(session.copy().await, None);
    let place = |column| Place {
        line: session.screen().line_at(0),
        column,
        right_half: false,
    };
    session.select(SelectionKind::Characters, place(4));
    session.extend_selection(place(7));
    assert_eq!(session.copy().await.as_deref(), Some("two"));
    wait_for_screen(&session, |screen| screen.selection.first() == Some(&(4..7))).await;
    session.clear_selection();
    assert_eq!(session.copy().await, None);
}

#[tokio::test]
async fn a_command_pauses_waits_its_turn_and_can_be_cancelled() {
    let text = |text: &str| TypedPart::Text(text.into());
    let pause = |time| TypedPart::Pause(Duration::from_millis(time));
    let (session, mut link) = open().await;
    session.paste("one\ntwo", line_delay(20)).unwrap();
    let command = vec![text("\x03"), pause(100), text("show\r")];
    session.type_command(command, NONE).unwrap();
    for expected in ["one\r", "two", "\x03"] {
        assert_eq!(next_text(&mut link).await, expected);
    }
    let started = Instant::now();
    assert_eq!(next_text(&mut link).await, "show\r");
    assert!(started.elapsed() >= Duration::from_millis(90));
    let Some(Input::Report(sent)) = link.input.recv().await else {
        panic!("expected to be asked for a report");
    };
    sent.report();
    wait_for_paste_to_end(&session).await;

    // Without pauses it leaves at once, so what is typed next can't overtake it.
    session.type_command(vec![text("a\r")], NONE).unwrap();
    session.send(*b"b").unwrap();
    assert_eq!(next_text(&mut link).await, "a\r");
    assert_eq!(next_text(&mut link).await, "b");

    let never = vec![text("first"), pause(60_000), text("never")];
    session.type_command(never, NONE).unwrap();
    assert_eq!(next_text(&mut link).await, "first");
    session.cancel_paste();
    wait_for_paste_to_end(&session).await;
    session.send(*b"c").unwrap();
    assert_eq!(next_text(&mut link).await, "c");
}
