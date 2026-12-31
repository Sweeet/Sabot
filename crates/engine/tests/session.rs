//! How a session behaves under pressure, checked with a made-up device.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use engine::{
    CloseReason, Event, IdleText, Input, Link, Screen, Scroll, Session, SessionClosed, Size,
    Status, Terminal, create_terminal,
};

async fn open() -> (Session, Link) {
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, create_terminal).unwrap();
    let link = link.await.unwrap();
    link.events.send(Event::Opened).await.unwrap();
    (session, link)
}

/// Prints until the device is made to wait, and returns how much it could print.
async fn print_until_blocked(link: &Link) -> usize {
    let mut printed = 0;
    let wait = Duration::from_millis(200);
    while tokio::time::timeout(wait, print(link, "flood\r\n"))
        .await
        .is_ok()
    {
        printed += 1;
        assert!(printed < 10_000, "the device was never made to wait");
    }
    printed
}

#[tokio::test]
async fn a_stalled_reader_slows_the_device_and_nothing_else() {
    let (session, mut link) = open().await;
    let mut output = session.subscribe();
    let printed = print_until_blocked(&link).await;

    // Typing, resizing and scrolling still work.
    session.send("\x03").unwrap();
    assert_eq!(
        within_limit("Ctrl+C", link.input.recv()).await.unwrap(),
        Input::Bytes(b"\x03".into())
    );
    session.resize(Size {
        columns: 100,
        rows: 10,
    });
    wait_for_screen(&session, |screen| screen.size.columns == 100).await;
    session.scroll(Scroll::Top);
    wait_for_screen(&session, |screen| screen.scroll_offset > 0).await;

    // Once it reads again, it gets everything.
    for _ in 0..printed {
        let bytes = within_limit("output", output.recv()).await.unwrap();
        assert_eq!(&*bytes, b"flood\r\n");
    }
}

#[tokio::test]
async fn dropping_a_stalled_reader_lets_output_continue() {
    let (session, link) = open().await;
    let output = session.subscribe();
    print_until_blocked(&link).await;
    drop(output);
    within_limit("room", print(&link, "after")).await;
    wait_for_screen(&session, |s| s.lines.last().unwrap() == "after").await;
}

#[tokio::test]
async fn closing_works_while_a_reader_is_stalled() {
    let (session, mut link) = open().await;
    let _output = session.subscribe();
    print_until_blocked(&link).await;
    session.close();
    let closed = Status::Closed(CloseReason::Requested);
    wait_for_status(&session, |status| *status == closed).await;
    let asked_to_close = async { while link.size.changed().await.is_ok() {} };
    within_limit("the transport to be told", asked_to_close).await;
}

#[tokio::test]
async fn a_reader_gets_the_reply_to_what_it_sends_next() {
    let (session, mut link) = open().await;
    for i in 0..200 {
        let mut output = session.subscribe();
        session.send("question").unwrap();
        link.input.recv().await.unwrap();
        print(&link, format!("answer {i}")).await;
        let bytes = within_limit("the answer", output.recv()).await.unwrap();
        assert_eq!(&*bytes, format!("answer {i}").as_bytes());
    }
}

#[tokio::test]
async fn history_can_be_read_after_the_device_closes() {
    let (session, link) = open().await;
    let mut output = session.subscribe();
    let reason = CloseReason::Exited { code: 0 };
    let device = async {
        for i in 0..100 {
            print(&link, format!("line {i}\r\n")).await;
        }
        let closed = Event::Closed(reason.clone());
        link.events.send(closed).await.unwrap();
    };
    let reader = async {
        let mut read = 0;
        while output.recv().await.is_some() {
            read += 1;
        }
        read
    };
    let ((), read) = within_limit("all output", async { tokio::join!(device, reader) }).await;
    drop(link);
    assert_eq!(read, 100);
    wait_for_status(&session, |s| *s == Status::Closed(reason.clone())).await;
    // The last output is on the screen by the time the session reports that it closed.
    assert_eq!(session.screen().lines[22], "line 99");

    session.scroll(Scroll::Top);
    wait_for_screen(&session, |screen| screen.lines[0] == "line 0").await;
    assert_eq!(session.send("hello"), Err(SessionClosed));
    assert!(session.subscribe().recv().await.is_none());
}

#[tokio::test]
async fn answers_from_the_terminal_reach_the_device() {
    let (_session, mut link) = open().await;
    print(&link, "\x1b[6n").await;
    let reply = within_limit("the reply", link.input.recv()).await.unwrap();
    assert_eq!(reply, Input::Bytes(b"\x1b[1;1R".into()));
}

/// A program that starts a redraw and dies must not leave the screen frozen.
#[tokio::test]
async fn an_unfinished_redraw_still_appears() {
    let (session, link) = open().await;
    print(&link, "\x1b[?2026hunfinished").await;
    wait_for_screen(&session, |screen| screen.lines[0] == "unfinished").await;

    print(&link, "\x1b[?2026h, then closed").await;
    link.events
        .send(Event::Closed(CloseReason::Exited { code: 0 }))
        .await
        .unwrap();
    wait_for_status(&session, |status| matches!(status, Status::Closed(_))).await;
    assert_eq!(session.screen().lines[0], "unfinished, then closed");
}

/// Wrapping a full history again takes a moment, and dragging the window's edge asks for many sizes.
#[tokio::test]
async fn only_the_last_of_several_waiting_sizes_is_used() {
    struct Slow(Box<dyn Terminal>, Arc<Mutex<Vec<u16>>>);
    impl Terminal for Slow {
        fn feed(&mut self, bytes: &[u8], replies: &mut Vec<u8>) {
            self.0.feed(bytes, replies);
        }
        fn resize(&mut self, size: Size) {
            self.1.lock().unwrap().push(size.columns);
            std::thread::sleep(Duration::from_millis(200));
            self.0.resize(size);
        }
        fn scroll(&mut self, scroll: Scroll) {
            self.0.scroll(scroll);
        }
        fn screen(&self) -> Screen {
            self.0.screen()
        }
    }

    let sizes = Arc::new(Mutex::new(Vec::new()));
    let used = sizes.clone();
    let (device, _link) = fake_device();
    let session = Session::open(device, SIZE, move |size| {
        Box::new(Slow(create_terminal(size), used))
    })
    .unwrap();
    for columns in 81..=120 {
        session.resize(Size { columns, rows: 24 });
    }
    wait_for_screen(&session, |screen| screen.size.columns == 120).await;
    // The first may be used before the others arrive.
    let sizes = sizes.lock().unwrap();
    assert!(sizes.len() <= 2, "{sizes:?}");
}

#[tokio::test]
async fn a_minimized_window_is_harmless() {
    let (session, link) = open().await;
    let size = Size {
        columns: 0,
        rows: 0,
    };
    session.resize(size);
    wait_for_screen(&session, |screen| screen.size != SIZE).await;
    print(&link, "wide \u{6f22}\u{5b57}\r\n").await;
    session.resize(SIZE);
    print(&link, "still here").await;
    wait_for_screen(&session, |s| s.lines.iter().any(|l| l == "still here")).await;
}

#[tokio::test]
async fn a_connection_that_vanishes_is_reported() {
    let (session, link) = open().await;
    drop(link);
    wait_for_status(&session, |status| {
        matches!(status, Status::Closed(CloseReason::Failed(_)))
    })
    .await;
}

#[tokio::test]
async fn a_crash_in_the_terminal_is_reported() {
    struct Broken;
    impl Terminal for Broken {
        fn feed(&mut self, _: &[u8], _: &mut Vec<u8>) {
            panic!("expected by this test");
        }
        fn resize(&mut self, _: Size) {}
        fn scroll(&mut self, _: Scroll) {}
        fn screen(&self) -> Screen {
            Screen::default()
        }
    }
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, |_| Box::new(Broken)).unwrap();
    let link = link.await.unwrap();
    print(&link, "boom").await;
    wait_for_status(&session, |status| {
        matches!(status, Status::Closed(CloseReason::Failed(_)))
    })
    .await;
}

#[tokio::test]
async fn screens_are_skipped_during_a_flood() {
    struct Counting(Box<dyn Terminal>, Arc<AtomicUsize>);
    impl Terminal for Counting {
        fn feed(&mut self, bytes: &[u8], replies: &mut Vec<u8>) {
            self.0.feed(bytes, replies);
        }
        fn resize(&mut self, size: Size) {
            self.0.resize(size);
        }
        fn scroll(&mut self, scroll: Scroll) {
            self.0.scroll(scroll);
        }
        fn screen(&self) -> Screen {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.screen()
        }
    }
    let copies = Arc::new(AtomicUsize::new(0));
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, {
        let copies = copies.clone();
        move |size| Box::new(Counting(create_terminal(size), copies))
    })
    .unwrap();
    let link = link.await.unwrap();
    let started = std::time::Instant::now();
    for i in 0..20_000 {
        print(&link, format!("line {i}\r\n")).await;
    }
    print(&link, "done").await;
    wait_for_screen(&session, |s| s.lines.last().unwrap() == "done").await;
    let frames = started.elapsed().as_millis() as usize / 8;
    let copies = copies.load(Ordering::Relaxed);
    assert!(copies <= frames + 2, "{copies} screens in {frames} frames");
}

#[tokio::test]
async fn a_closed_session_connects_again_below_its_history() {
    let (session, link) = open().await;
    print(&link, "one\r\n$ ").await;
    link.events
        .send(Event::Log("old step".into()))
        .await
        .unwrap();
    // Nothing happens while it is connected.
    session.connect_again(fake_device().0);
    link.events
        .send(Event::Closed(CloseReason::Ended))
        .await
        .unwrap();
    wait_for_status(&session, |status| matches!(status, Status::Closed(_))).await;
    session.resize(Size {
        columns: 90,
        rows: 24,
    });

    let (device, new_link) = fake_device();
    session.connect_again(device);
    let mut link = within_limit("the new link", new_link).await.unwrap();
    assert_eq!(link.size.borrow().columns, 90);
    wait_for_status(&session, |status| *status == Status::Connecting).await;
    assert!(session.connection_log().is_empty());
    link.events.send(Event::Opened).await.unwrap();
    print(&link, "two").await;
    wait_for_screen(&session, |screen| screen.lines[..3] == ["one", "$", "two"]).await;

    session.send("x").unwrap();
    let typed = within_limit("a key", link.input.recv()).await.unwrap();
    assert_eq!(typed, Input::Bytes(b"x".into()));
}

#[tokio::test]
async fn quiet_connections_are_kept_alive_once_open() {
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, create_terminal).unwrap();
    session.set_keep_alive(Some(Duration::from_millis(20)));
    let mut link = link.await.unwrap();
    let wait = Duration::from_millis(100);
    let early = tokio::time::timeout(wait, link.input.recv()).await;
    assert!(early.is_err(), "sent before the device was ready");

    link.events.send(Event::Opened).await.unwrap();
    for _ in 0..3 {
        let sent = within_limit("a keepalive", link.input.recv()).await;
        assert_eq!(sent, Some(Input::KeepAlive));
    }
    assert_eq!(*session.status(), Status::Open);
}

#[tokio::test]
async fn idle_text_waits_until_nothing_is_typed() {
    let (session, mut link) = open().await;
    let after = Duration::from_millis(300);
    session.set_idle_text(Some(IdleText {
        after,
        text: b"\r".into(),
    }));
    for _ in 0..10 {
        tokio::time::sleep(after / 6).await;
        session.send("k").unwrap();
    }
    let last_key = std::time::Instant::now();
    let mut keys = 0;
    while link.input.try_recv() == Ok(Input::Bytes(b"k".into())) {
        keys += 1;
    }
    assert_eq!(keys, 10);
    let sent = within_limit("the idle text", link.input.recv()).await;
    assert_eq!(sent, Some(Input::Bytes(b"\r".into())));
    assert!(last_key.elapsed() >= after - Duration::from_millis(50));

    session.set_idle_text(None);
    let quiet = tokio::time::timeout(after * 2, link.input.recv()).await;
    assert!(quiet.is_err(), "{quiet:?}");
}

#[tokio::test]
async fn new_output_can_be_noticed() {
    let (session, link) = open().await;
    assert_eq!(session.received(), 0);
    session.scroll(Scroll::Top);
    session.resize(Size {
        columns: 90,
        rows: 24,
    });
    wait_for_screen(&session, |screen| screen.size.columns == 90).await;
    assert_eq!(session.received(), 0);
    print(&link, "hello").await;
    wait_for_screen(&session, |screen| screen.lines[0] == "hello").await;
    assert_eq!(session.received(), 1);
}

#[tokio::test]
async fn the_bell_is_counted() {
    let (session, link) = open().await;
    print(&link, "a\x07\x07").await;
    wait_for_screen(&session, |screen| screen.lines[0] == "a").await;
    assert_eq!(session.bells(), 1);
    // Also when it comes in a redraw that is held back.
    print(&link, "\x1b[?2026hb\x07\x1b[?2026l").await;
    wait_for_screen(&session, |screen| screen.lines[0] == "ab").await;
    assert_eq!(session.bells(), 2);
}

#[tokio::test]
async fn new_output_can_go_back_to_the_newest_line() {
    let (session, link) = open().await;
    print(&link, "line\r\n".repeat(100)).await;
    wait_for_screen(&session, |screen| screen.history_lines > 0).await;
    session.scroll(Scroll::Top);
    print(&link, "one").await;
    wait_for_screen(&session, |s| s.scroll_offset == s.history_lines).await;
    assert_eq!(session.received(), 2);

    session.set_scroll_on_output(true);
    print(&link, "two").await;
    wait_for_screen(&session, |s| s.lines.last().unwrap() == "onetwo").await;
}

#[tokio::test]
async fn the_device_can_ask_who_the_terminal_is() {
    let (session, mut link) = open().await;
    session.set_answerback("me");
    print(&link, "\x05").await;
    let answer = within_limit("the answer", link.input.recv()).await;
    assert_eq!(answer, Some(Input::Bytes(b"me".into())));
}
