//! Logon steps, with a device that the test plays itself.

mod common;

use std::time::Duration;

use common::*;
use engine::{
    Answer, CloseReason, Event, Input, Link, LocalEcho, LogonPart, LogonState, LogonStatus,
    LogonStep, LogonStop, LogonValue, NotAsked, Question, Session, Status, WaitFor,
    create_terminal,
};

const LONG: Duration = Duration::from_secs(15);

fn step(wait_for: WaitFor, send: Vec<LogonPart>) -> LogonStep {
    LogonStep {
        wait_for,
        send,
        at_most: LONG,
    }
}

fn words(text: &str) -> WaitFor {
    WaitFor::Text(text.into())
}

fn text(text: &str) -> LogonPart {
    LogonPart::Text(text.into())
}

fn password(id: &str) -> LogonPart {
    LogonPart::Value(LogonValue {
        id: id.into(),
        text: "Password".into(),
        hidden: true,
    })
}

async fn open(steps: Vec<LogonStep>) -> (Session, Link) {
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, create_terminal).unwrap();
    session.set_logon(steps);
    let link = link.await.unwrap();
    print(&link, "login: this came before the device was ready\r\n").await;
    link.events.send(Event::Opened).await.unwrap();
    (session, link)
}

async fn typed(link: &mut Link) -> String {
    match within_limit("something typed", link.input.recv()).await {
        Some(Input::Bytes(bytes)) => String::from_utf8(bytes).unwrap(),
        other => panic!("{other:?}"),
    }
}

async fn wait_for_end(session: &Session) -> LogonStatus {
    let mut changes = session.changes();
    within_limit("the end of the steps", async {
        loop {
            if let Some(status) = session.logon()
                && status.state != LogonState::Running
            {
                return LogonStatus::clone(&status);
            }
            assert!(changes.changed().await);
        }
    })
    .await
}

async fn question(session: &Session) -> (u64, LogonValue) {
    let mut changes = session.changes();
    within_limit("a question", async {
        loop {
            if let Some(asked) = session.question()
                && let Question::Logon(value) = &asked.question
            {
                return (asked.id, value.clone());
            }
            assert!(changes.changed().await);
        }
    })
    .await
}

#[tokio::test]
async fn steps_wait_and_send_and_ask_for_each_password_once() {
    let (session, mut link) = open(vec![
        step(words("Login:"), vec![text("joe\r")]),
        step(words("password:"), vec![password("a"), text("\r")]),
        step(WaitFor::Prompt, vec![text("enable\r")]),
        step(words("password:"), vec![password("a"), text("\r")]),
        step(WaitFor::Prompt, vec![]),
    ])
    .await;
    print(&link, "r1 LOGIN: ").await;
    assert_eq!(typed(&mut link).await, "joe\r");
    print(&link, "joe\r\nPassword: ").await;
    let (id, value) = question(&session).await;
    assert_eq!(value.id, "a");
    let two = Answer::Login(vec!["a".into(), "b".into()]);
    assert_eq!(session.answer(id, two), Err(NotAsked));
    session
        .answer(id, Answer::Login(vec!["s3cret".into()]))
        .unwrap();
    assert_eq!(typed(&mut link).await, "s3cret\r");
    print(&link, "\r\nr1>").await;
    assert_eq!(typed(&mut link).await, "enable\r");
    print(&link, "enable\r\nPassword: ").await;
    assert_eq!(typed(&mut link).await, "s3cret\r");
    print(&link, "\r\nr1#").await;
    let end = wait_for_end(&session).await;
    assert_eq!((end.step, end.count, end.state), (5, 5, LogonState::Done));
    let log = session.connection_log().join("\n");
    assert!(
        !log.contains("s3cret") && log.contains("Logon step 5 of 5"),
        "{log}"
    );

    // They run again for the next connection.
    drop(link);
    wait_for_status(&session, |status| matches!(status, Status::Closed(_))).await;
    let (device, link) = fake_device();
    session.connect_again(device);
    let mut link = link.await.unwrap();
    assert_eq!(session.logon(), None);
    link.events.send(Event::Opened).await.unwrap();
    print(&link, "login:").await;
    assert_eq!(typed(&mut link).await, "joe\r");
}

#[tokio::test]
async fn a_step_that_times_out_says_which_and_leaves_the_session_open() {
    let (session, mut link) = open(vec![
        step(words("login:"), vec![text("joe\r")]),
        LogonStep {
            at_most: Duration::from_secs(1),
            ..step(words("Password:"), vec![text("never")])
        },
    ])
    .await;
    print(&link, "login:").await;
    assert_eq!(typed(&mut link).await, "joe\r");
    let end = wait_for_end(&session).await;
    assert_eq!((end.step, end.count), (2, 2));
    let LogonState::Stopped(why) = end.state else {
        panic!("{end:?}");
    };
    let expected = "The device did not show \"Password:\" within 1 second.";
    assert_eq!(why.to_string(), expected);
    print(&link, "Password:").await;
    assert_eq!(*session.status(), Status::Open);
    session.send("mine").unwrap();
    assert_eq!(typed(&mut link).await, "mine");
}

#[tokio::test]
async fn typing_or_refusing_stops_the_steps() {
    let steps = || {
        vec![step(
            words("Password:"),
            vec![password("a"), text("never\r")],
        )]
    };
    let (session, mut link) = open(steps()).await;
    wait_for_status(&session, |status| *status == Status::Open).await;
    session.send("x").unwrap();
    let end = wait_for_end(&session).await;
    assert_eq!(end.state, LogonState::Stopped(LogonStop::ByUser));
    print(&link, "Password:").await;
    assert_eq!(typed(&mut link).await, "x");

    let (session, mut link) = open(steps()).await;
    print(&link, "Password:").await;
    question(&session).await;
    session.stop_logon();
    let end = wait_for_end(&session).await;
    assert_eq!(end.state, LogonState::Stopped(LogonStop::ByUser));
    assert_eq!(session.question(), None);
    session.send("y").unwrap();
    assert_eq!(typed(&mut link).await, "y");
}

#[tokio::test]
async fn a_silent_device_gets_its_login_and_can_deny_it() {
    let login = || {
        vec![
            step(
                WaitFor::Quiet,
                vec![
                    text("ACT-USER::joe:"),
                    LogonPart::Tag,
                    text("::"),
                    password("a"),
                    text(";"),
                ],
            ),
            step(
                WaitFor::Tl1Reply,
                vec![text("RTRV-HDR:::"), LogonPart::Tag, text(";")],
            ),
            step(WaitFor::Tl1Reply, vec![]),
        ]
    };
    for (reply, stop) in [
        ("M  1 COMPLD\r\n;", None),
        (
            "M  1 DENY\r\n   PICC\r\n   /* Wrong password */\r\n;",
            Some("PICC /* Wrong password */"),
        ),
    ] {
        let (session, mut link) = open(login()).await;
        session.set_local_echo(LocalEcho::On);
        let (id, _) = question(&session).await;
        session
            .answer(id, Answer::Login(vec!["s3cret".into()]))
            .unwrap();
        assert_eq!(typed(&mut link).await, "ACT-USER::joe:1::s3cret;");
        // The password isn't shown, although the device leaves that to us.
        wait_for_screen(&session, |screen| {
            screen.lines[1] == "ACT-USER::joe:1::****;"
        })
        .await;
        print(&link, format!("\r\n\n   NODE 27-01-01 00:00:00\r\n{reply}")).await;
        if let Some(why) = stop {
            let end = wait_for_end(&session).await;
            let stopped = LogonStop::Denied(why.into());
            assert_eq!((end.step, end.state), (2, LogonState::Stopped(stopped)));
            continue;
        }
        assert_eq!(typed(&mut link).await, "RTRV-HDR:::2;");
        print(&link, "\r\n\n   NODE 27-01-01 00:00:00\r\nM  2 COMPLD\r\n;").await;
        assert_eq!(wait_for_end(&session).await.state, LogonState::Done);
    }
}

#[tokio::test]
async fn a_quiet_moment_starts_after_the_last_output() {
    let quiet = vec![step(WaitFor::Quiet, vec![text("hello")])];
    let (session, mut link) = open(quiet).await;
    for _ in 0..8 {
        print(&link, "busy ").await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(session.logon().unwrap().state, LogonState::Running);
    assert_eq!(typed(&mut link).await, "hello");
}

#[tokio::test]
async fn a_connection_that_ends_stops_the_steps() {
    let (session, link) = open(vec![step(WaitFor::Prompt, vec![])]).await;
    link.events
        .send(Event::Closed(CloseReason::Ended))
        .await
        .unwrap();
    let end = wait_for_end(&session).await;
    assert_eq!(end.state, LogonState::Stopped(LogonStop::Closed));
}

#[tokio::test]
async fn a_device_that_is_ready_at_once_gets_the_steps() {
    let (device, link) = fake_device();
    let steps = vec![step(WaitFor::Quiet, vec![text("go\r")])];
    let session = Session::open_with_logon(device, SIZE, create_terminal, steps).unwrap();
    let mut link = link.await.unwrap();
    link.events.send(Event::Opened).await.unwrap();
    assert_eq!(typed(&mut link).await, "go\r");
    assert_eq!(wait_for_end(&session).await.state, LogonState::Done);
}
