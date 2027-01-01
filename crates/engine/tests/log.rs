//! Session logs: what is in them, and what a bad disk does. Task 1.11's "Done when" is the first
//! two: a TL1 login appears in the log without its password.

mod common;

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use common::*;
use engine::{
    CloseReason, Event, Input, Link, LocalEcho, LogFile, LogStatus, PasteDelays, Session, Size,
    Status, create_terminal, logs_finished,
};

async fn open() -> (Session, Link) {
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, create_terminal).unwrap();
    let link = link.await.unwrap();
    link.events.send(Event::Opened).await.unwrap();
    wait_for_status(&session, |status| *status == Status::Open).await;
    (session, link)
}

fn create(path: PathBuf) -> impl FnOnce() -> io::Result<LogFile> + Send + 'static {
    move || {
        let file = Box::new(File::create_new(&path)?);
        Ok(LogFile {
            path,
            file,
            timestamps: false,
        })
    }
}

async fn wait_for_log(session: &Session, matches: impl Fn(Option<&LogStatus>) -> bool) {
    let mut changes = session.changes();
    within_limit("the log to change", async {
        while !matches(session.log().as_deref()) {
            changes.changed().await;
        }
    })
    .await;
}

async fn start(session: &Session, path: &Path) {
    session.start_log(create(path.into()));
    wait_for_log(session, |log| {
        *log.unwrap_or(&LogStatus::Failed(String::new())) == LogStatus::Writing(path.into())
    })
    .await;
}

/// The file is complete soon after the log has ended.
async fn read_when(path: &Path, complete: impl Fn(&str) -> bool) -> String {
    within_limit("the file", async {
        loop {
            let text = fs::read_to_string(path).unwrap_or_default();
            if complete(&text) {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

fn type_keys(session: &Session, keys: &str) {
    for key in keys.chars() {
        session.send(key.to_string()).unwrap();
    }
}

#[tokio::test]
async fn a_tl1_login_that_the_device_echoes() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("log");
    let (session, link) = open().await;
    print(&link, "< ").await;
    wait_for_screen(&session, |screen| screen.lines[0] == "<").await;
    start(&session, &path).await;
    // In pieces, and corrected.
    for piece in ["ACT-U", "SER::TE", "ST:1::\"SE:", "CX\x08 \x08;RE", "T\";"] {
        print(&link, piece).await;
    }
    print(
        &link,
        "\r\n\n   \x1b[32mNODE1\x1b[0m 26-01-01 00:00:00\r\nM  1 COMPLD\r\n;\r\n< bye",
    )
    .await;
    print(&link, "\r\n").await;
    let text = read_when(&path, |text| text.contains("bye")).await;
    let expected =
        "< ACT-USER::TEST:1::****;\n\n   NODE1 26-01-01 00:00:00\nM  1 COMPLD\n;\n< bye\n";
    assert_eq!(text, expected);
}

#[tokio::test]
async fn a_tl1_login_that_we_echo() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("log");
    let (session, mut link) = open().await;
    session.set_local_echo(LocalEcho::On);
    start(&session, &path).await;
    type_keys(&session, "ACT-USEX\x7fR::TEST:1::SEC");
    wait_for_screen(&session, |screen| screen.lines[0].ends_with("SEC")).await;
    // An alarm arrives while the password is being typed.
    let alarm = "\r\n\n   NODE1 26-01-01 00:00:00\r\nA  5 REPT ALM\r\n;\r\n";
    print(&link, alarm).await;
    wait_for_screen(&session, |screen| screen.lines[4] == ";").await;
    type_keys(&session, "RQ\x7fET;\r");
    // Pasted, too.
    let delays = PasteDelays {
        line: Duration::from_millis(1),
        ..PasteDelays::default()
    };
    session
        .paste("ACT-USER::TEST:2::SECRET;\nRTRV-HDR:::3;\n", delays)
        .unwrap();
    let shown = wait_for_screen(&session, |screen| screen.lines[7] == "RTRV-HDR:::3;");
    let device = async {
        loop {
            if let Some(Input::Report(sent)) = link.input.recv().await {
                sent.report();
            }
        }
    };
    tokio::select! {
        () = shown => {}
        () = device => {}
    }
    session.stop_log();
    let text = read_when(&path, |text| text.contains("RTRV")).await;
    let expected = "ACT-USER::TEST:1::****\n\n   NODE1 26-01-01 00:00:00\nA  5 REPT ALM\n;\n\
                    ****;\nACT-USER::TEST:2::****;\nRTRV-HDR:::3;\n";
    assert_eq!(text, expected);
}

#[tokio::test]
async fn an_answer_to_a_password_prompt_is_hidden() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("log");
    let (session, link) = open().await;
    print(&link, "login: joe\r\nPassword: ").await;
    wait_for_screen(&session, |screen| screen.lines[1] == "Password:").await;
    // Also when the log starts at the prompt.
    start(&session, &path).await;
    for piece in [
        "s",
        "ecret\r\n",
        "New password: ",
        "\r\n",
        "Password: ",
        "other\r\n",
        "$ \r\n",
    ] {
        print(&link, piece).await;
        // As a person would, after the prompt.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let text = read_when(&path, |text| text.contains('$')).await;
    assert_eq!(text, "Password: ****\nNew password:\nPassword: ****\n$\n");
}

#[tokio::test]
async fn each_connection_has_its_own_log() {
    let folder = tempfile::tempdir().unwrap();
    let path = |name: &str| folder.path().join(name);
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, create_terminal).unwrap();
    let link = link.await.unwrap();
    // Nothing is created for a connection that fails.
    session.start_log(create(path("one")));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!path("one").exists());
    print(&link, "banner\r\n").await;
    link.events.send(Event::Opened).await.unwrap();
    print(&link, "$ unfinished").await;
    link.events
        .send(Event::Closed(CloseReason::Ended))
        .await
        .unwrap();
    wait_for_status(&session, |status| matches!(status, Status::Closed(_))).await;
    assert_eq!(session.log(), None);
    let text = read_when(&path("one"), |text| text.contains("unfinished")).await;
    assert_eq!(text, "banner\n$ unfinished\n");

    let (device, new_link) = fake_device();
    session.start_log(create(path("two")));
    session.connect_again(device);
    let link = within_limit("the new link", new_link).await.unwrap();
    print(&link, "again\r\n").await;
    assert_eq!(
        read_when(&path("two"), |text| !text.is_empty()).await,
        "again\n"
    );

    // Dropping the session finishes its log.
    print(&link, "the end").await;
    wait_for_screen(&session, |screen| screen.lines[3] == "the end").await;
    drop(session);
    within_limit("all logs", logs_finished()).await;
    assert_eq!(fs::read_to_string(path("two")).unwrap(), "again\nthe end\n");
}

/// Starts to fail when the test says so, like a disk that is full.
struct FailsLater(mpsc::Receiver<()>);

impl Write for FailsLater {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.0.try_recv() {
            Ok(()) => Err(io::ErrorKind::StorageFull.into()),
            Err(_) => Ok(bytes.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_full_disk_ends_only_the_log() {
    let (session, mut link) = open().await;
    let (fail, fails) = mpsc::channel();
    session.start_log(|| {
        let file = Box::new(FailsLater(fails));
        Ok(LogFile {
            path: "a.log".into(),
            file,
            timestamps: false,
        })
    });
    print(&link, "one\r\n").await;
    wait_for_log(&session, |log| matches!(log, Some(LogStatus::Writing(_)))).await;
    fail.send(()).unwrap();
    print(&link, "two\r\n").await;
    wait_for_log(&session, |log| matches!(log, Some(LogStatus::Failed(why)) if why.starts_with("Could not write to a.log: "))).await;

    // Far more than could wait for a log.
    for _ in 0..200 {
        within_limit("room", print(&link, "more\r\n")).await;
    }
    print(&link, "done").await;
    wait_for_screen(&session, |screen| screen.lines.last().unwrap() == "done").await;
    session.send("x").unwrap();
    assert_eq!(link.input.recv().await, Some(Input::Bytes(b"x".into())));
    assert!(session.log().is_some());
    session.stop_log();
    wait_for_log(&session, |log| log.is_none()).await;

    session.start_log(|| Err(io::ErrorKind::PermissionDenied.into()));
    wait_for_log(&session, |log| matches!(log, Some(LogStatus::Failed(why)) if why.starts_with("Could not create the log: "))).await;
}

/// Waits for the test before each write.
struct Slow(mpsc::Receiver<()>, File);

impl Write for Slow {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _ = self.0.recv();
        self.1.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_slow_disk_makes_only_the_device_wait() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("log");
    let (session, mut link) = open().await;
    let (go_on, wait) = mpsc::channel();
    let file = File::create(&path).unwrap();
    session.start_log(move || {
        let file = Box::new(Slow(wait, file));
        Ok(LogFile {
            path: "slow".into(),
            file,
            timestamps: false,
        })
    });
    let mut printed = 0;
    while tokio::time::timeout(Duration::from_millis(200), print(&link, "flood\r\n"))
        .await
        .is_ok()
    {
        printed += 1;
        assert!(printed < 10_000, "the device was never made to wait");
    }
    // Typing and resizing still work.
    session.send("\x03").unwrap();
    let typed = within_limit("Ctrl+C", link.input.recv()).await;
    assert_eq!(typed, Some(Input::Bytes(b"\x03".into())));
    session.resize(Size {
        columns: 100,
        rows: 10,
    });
    wait_for_screen(&session, |screen| screen.size.columns == 100).await;

    // Stopping the log lets the device go on, and what was waiting is still written.
    session.stop_log();
    within_limit("room", print(&link, "after")).await;
    wait_for_screen(&session, |s| s.lines.last().unwrap() == "after").await;
    drop(go_on);
    let logged = printed - OUTPUT_THAT_CAME_LATER;
    let text = read_when(&path, |text| text.lines().count() >= logged).await;
    assert!(text.lines().all(|line| line == "flood"), "{text}");
}

/// The session had not taken these when the log was stopped.
const OUTPUT_THAT_CAME_LATER: usize = 32;

#[tokio::test]
async fn a_password_that_the_app_sends_is_hidden_everywhere() {
    let folder = tempfile::tempdir().unwrap();
    let (session, mut link) = open().await;
    session.set_local_echo(LocalEcho::On);
    print(&link, "code? ").await;
    wait_for_screen(&session, |screen| screen.lines[0] == "code?").await;
    let first = folder.path().join("first");
    start(&session, &first).await;
    session.send_secret(&"s3cret".into()).unwrap();
    session.send("\r").unwrap();
    for expected in ["s3cret", "\r"] {
        let input = link.input.recv().await;
        assert_eq!(input, Some(Input::Bytes(expected.into())));
    }
    print(&link, "s3cret is wrong\r\nbye\r\n").await;
    let text = read_when(&first, |text| text.contains("bye")).await;
    assert_eq!(text, "code? ****\n**** is wrong\nbye\n");
    wait_for_screen(&session, |screen| screen.lines[0] == "code? ****").await;

    // Also in a log that starts later.
    session.stop_log();
    let second = folder.path().join("second");
    start(&session, &second).await;
    print(&link, "you sent s3cret\r\n").await;
    let text = read_when(&second, |text| text.contains("sent")).await;
    assert!(text.ends_with("you sent ****\n"), "{text:?}");
}

#[tokio::test]
async fn each_line_can_have_its_time() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("log");
    let (session, link) = open().await;
    let log = path.clone();
    session.start_log(move || {
        Ok(LogFile {
            timestamps: true,
            ..create(log)()?
        })
    });
    print(&link, "one\r\n\r\nmo").await;
    print(&link, "re\r\n").await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    print(&link, "two\r\nlast").await;
    wait_for_screen(&session, |screen| screen.lines[4] == "last").await;
    session.stop_log();
    let text = read_when(&path, |text| text.contains("last")).await;
    let (times, lines): (Vec<_>, Vec<_>) = text.lines().map(|line| line.split_at(24)).unzip();
    assert_eq!(lines, ["one", "", "more", "two", "last"]);
    assert!(times.is_sorted() && times[2] < times[3], "{times:?}");
    for time in times {
        let time = time.strip_suffix(' ').unwrap();
        let parsed = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S%.f", time);
        assert!(parsed.is_ok(), "{time}");
    }
}
