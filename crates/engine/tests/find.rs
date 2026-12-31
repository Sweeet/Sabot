//! Finding and clearing in a session, checked with a made-up device.

mod common;

use std::time::Duration;

use common::*;
use engine::{
    Clear, CloseReason, Direction, Event, Finding, Link, Pattern, Screen, Session, Status,
    create_terminal,
};

async fn open() -> (Session, Link) {
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, create_terminal).unwrap();
    let link = link.await.unwrap();
    link.events.send(Event::Opened).await.unwrap();
    (session, link)
}

fn regex(text: &str) -> Option<Pattern> {
    Some(Pattern {
        text: text.into(),
        regex: true,
        match_case: false,
    })
}

async fn wait_for_finding(session: &Session, matches: impl Fn(Option<&Finding>) -> bool) {
    let mut changes = session.changes();
    within_limit("the search", async {
        while !matches(session.finding().as_deref()) {
            assert!(changes.changed().await, "the session worker stopped");
        }
    })
    .await;
}

fn selected_line(screen: &Screen) -> Option<&str> {
    let row = screen.selection.iter().position(|row| !row.is_empty())?;
    Some(&screen.lines[row])
}

#[tokio::test]
async fn output_and_commands_go_on_during_a_search() {
    let (session, link) = open().await;
    print(&link, "the first line\r\n").await;
    for first in (0..30_000).step_by(1000) {
        let lines: String = (first..first + 1000).map(|i| format!("{i}\r\n")).collect();
        print(&link, lines).await;
    }
    print(&link, "ready").await;
    wait_for_screen(&session, |s| s.lines.last().unwrap() == "ready").await;

    session.find(regex("^the (first|last) line$"));
    // Its result is not there yet when output and a resize are.
    print(&link, " and waiting").await;
    session.resize(engine::Size {
        columns: 90,
        rows: 24,
    });
    wait_for_screen(&session, |s| {
        s.size.columns == 90 && s.lines.last().unwrap() == "ready and waiting"
    })
    .await;
    assert!(!matches!(
        session.finding().as_deref(),
        Some(Finding::Match { .. })
    ));
    wait_for_finding(&session, |f| f == Some(&Finding::Match { wrapped: false })).await;
    // The match is on the screen as soon as the result is known.
    assert_eq!(selected_line(&session.screen()), Some("the first line"));
    assert_eq!(session.copy().await.as_deref(), Some("the first line"));

    session.find_next(Direction::Older);
    wait_for_finding(&session, |f| f == Some(&Finding::Match { wrapped: true })).await;
}

#[tokio::test]
async fn works_after_the_session_has_closed() {
    let (session, link) = open().await;
    print(&link, "link up\r\nlink down\r\n$ ").await;
    link.events
        .send(Event::Closed(CloseReason::Ended))
        .await
        .unwrap();
    wait_for_status(&session, |status| matches!(status, Status::Closed(_))).await;

    session.find(regex("LINK"));
    wait_for_finding(&session, |f| matches!(f, Some(Finding::Match { .. }))).await;
    let screen = session.screen();
    assert_eq!(selected_line(&screen), Some("link down"));
    let marked = screen.matches.iter().map(|row| row.first().cloned());
    let marked: Vec<_> = marked.take(3).collect();
    assert_eq!(marked, [Some(0..4), Some(0..4), None]);

    session.find(regex("(link"));
    wait_for_finding(&session, |f| matches!(f, Some(Finding::Invalid(_)))).await;
    session.find(regex("missing"));
    wait_for_finding(&session, |f| f == Some(&Finding::Nothing)).await;
    session.find(None);
    wait_for_finding(&session, |f| f.is_none()).await;
    wait_for_screen(&session, |s| s.matches.is_empty()).await;

    session.clear(Clear::Both);
    wait_for_screen(&session, |s| s.lines[0] == "$").await;
}

/// The device never pauses, so the search can't wait for a quiet moment.
#[tokio::test]
async fn a_search_ends_during_a_flood() {
    let (session, link) = open().await;
    print(&link, "needle\r\n").await;
    let events = link.events.clone();
    let flood = tokio::spawn(async move {
        let text = "flood\r\n".repeat(20).into_bytes();
        while events.send(Event::Output(text.clone())).await.is_ok() {}
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    session.find(regex("needle"));
    wait_for_finding(&session, |f| matches!(f, Some(Finding::Match { .. }))).await;
    assert!(!flood.is_finished());
    flood.abort();
}
