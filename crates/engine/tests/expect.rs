//! Waiting for things in the output of a session.

mod common;

use std::time::{Duration, Instant};

use common::*;
use engine::{
    CloseReason, Event, Expect, Expected, Input, Link, Matched, NoMatch, Pattern, Session, Status,
    Tl1Code, create_terminal,
};

const LONG: Duration = Duration::from_secs(20);
const SHORT: Duration = Duration::from_millis(50);

async fn open() -> (Session, Link) {
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, create_terminal).unwrap();
    let link = link.await.unwrap();
    link.events.send(Event::Opened).await.unwrap();
    wait_for_status(&session, |status| *status == Status::Open).await;
    (session, link)
}

fn text(text: &str) -> Expected {
    Expected::Text(Pattern {
        text: text.into(),
        ..Pattern::default()
    })
}

async fn wait(expect: &mut Expect, expected: Expected) -> Matched {
    expect.wait(&[expected], LONG).await.unwrap()
}

#[tokio::test]
async fn a_quick_answer_is_not_missed() {
    let (session, mut link) = open().await;
    tokio::spawn(async move {
        print(&link, "r1# ").await;
        while let Some(Input::Bytes(command)) = link.input.recv().await {
            let command = String::from_utf8(command).unwrap();
            print(&link, format!("{command}\nit works\r\nr1# ")).await;
        }
    });
    wait_for_screen(&session, |screen| screen.lines[0] == "r1#").await;
    for i in 0..20 {
        let mut expect = session.expect();
        session.send(format!("show {i}\r")).unwrap();
        // Time for the answer to come first.
        tokio::time::sleep(Duration::from_millis(5)).await;
        let found = wait(&mut expect, Expected::KnownPrompt("r1#".into())).await;
        assert_eq!(found.before, format!("show {i}\nit works\n"));
    }
    // The same one goes on after its last match.
    let mut expect = session.expect();
    for i in 0..3 {
        session.send(format!("show {i}\r")).unwrap();
        let found = wait(&mut expect, Expected::Prompt).await;
        let before = found.before.trim_start();
        assert_eq!(before, format!("show {i}\nit works\n"));
        assert_eq!(found.text, "r1#");
    }
}

#[tokio::test]
async fn a_prompt_counts_once_it_is_quiet() {
    let (session, link) = open().await;
    let mut expect = session.expect();
    print(&link, "r1#").await;
    let printed = Instant::now();
    wait(&mut expect, Expected::Prompt).await;
    assert!(printed.elapsed() >= Duration::from_millis(150));
    // The quiet time counts from the output, not from when waiting starts.
    print(&link, "\r\nlogin$").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let waited = expect.wait(&[Expected::Prompt], Duration::from_millis(100));
    assert_eq!(waited.await.unwrap().text, "login$");
}

#[tokio::test]
async fn finds_a_tl1_reply_between_alarms() {
    let (session, link) = open().await;
    let mut expect = session.expect();
    session.send("RTRV-HDR:::7;").unwrap();
    let alarm = "\r\n\n   NODE 26-01-01 00:00:00\r\nA  1 REPT EVT\r\n   \"x\"\r\n;";
    let reply = "\r\n\n   NODE 26-01-01 00:00:00\r\nM  7 DENY\r\n   IICT\r\n;";
    for part in [alarm, "\r\nIP 7\r\n<", alarm, reply, alarm] {
        print(&link, part).await;
    }
    let found = wait(&mut expect, Expected::Tl1Reply { tag: "7".into() }).await;
    let reply = found.reply.unwrap();
    assert_eq!(
        (reply.code, &*reply.lines),
        (Tl1Code::Denied, &["   IICT".into()][..])
    );
}

#[tokio::test]
async fn each_ending_is_told_apart() {
    let (session, link) = open().await;
    let mut expect = session.expect();
    print(&link, "one two").await;
    assert_eq!(wait(&mut expect, text("one")).await.index, 0);
    let missing = [text("three")];
    assert_eq!(expect.wait(&missing, SHORT).await, Err(NoMatch::TimedOut));
    // A wait that is given up, and one that failed, use nothing up.
    let given_up = tokio::time::timeout(SHORT, expect.wait(&missing, LONG)).await;
    assert!(given_up.is_err());
    let invalid = expect.wait(&[text("two"), text("")], LONG).await;
    assert!(
        matches!(invalid, Err(NoMatch::Invalid(1, _))),
        "{invalid:?}"
    );
    assert_eq!(wait(&mut expect, text("TWO")).await.before, " ");

    print(&link, "\r\nlast words").await;
    link.events
        .send(Event::Closed(CloseReason::Ended))
        .await
        .unwrap();
    wait_for_status(&session, |status| matches!(status, Status::Closed(_))).await;
    assert_eq!(wait(&mut expect, text("last")).await.before, "\n");
    assert_eq!(expect.wait(&missing, LONG).await, Err(NoMatch::Closed));
    let mut late = session.expect();
    assert_eq!(late.wait(&missing, LONG).await, Err(NoMatch::Closed));
}

/// Nothing waits for an [`Expect`] that nobody asks anything, and it still has everything.
#[tokio::test]
async fn an_idle_one_holds_nothing_up() {
    let (session, link) = open().await;
    let mut expect = session.expect();
    let send = async {
        for i in 0..1000 {
            print(&link, format!("line {i}\r\n")).await;
        }
    };
    within_limit("the device to be done", send).await;
    wait_for_screen(&session, |screen| screen.lines[22] == "line 999").await;
    let found = wait(&mut expect, text("line 999")).await;
    assert_eq!(found.before.lines().count(), 999);
    assert!(!found.cut);
}

#[tokio::test]
async fn output_before_a_new_size_stays_in_order() {
    let (session, link) = open().await;
    let mut output = session.subscribe();
    let mut expected = String::new();
    // More than fits, so that some has to wait.
    for i in 0..33 {
        expected += &format!("{i} ");
        print(&link, format!("{i} ")).await;
    }
    wait_for_screen(&session, |screen| screen.lines[1].ends_with("32")).await;
    session.resize(engine::Size {
        columns: 100,
        rows: 24,
    });
    wait_for_screen(&session, |screen| screen.size.columns == 100).await;
    print(&link, "end").await;
    assert_eq!(wait_for_text(&mut output, "end").await, expected + "end");
}
