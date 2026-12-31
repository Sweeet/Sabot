//! Logging in over SSH, driven through the command API like the window does.

mod common;
#[path = "common/ssh_server.rs"]
mod ssh_server;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::*;
use engine::{
    Answer, CloseReason, HostKeyChange, KnownHosts, LoginPrompts, NotAsked, PendingQuestion,
    Question, Session, Size, Ssh, SshAddress, Status, create_terminal,
};
use russh::MethodKind;
use russh::kex;
use ssh_server::*;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// The app's side: a settings folder of its own, so the real one is never touched.
struct Computer {
    folder: TempDir,
    hosts: KnownHosts,
}

impl Computer {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let hosts = KnownHosts {
            ours: folder.path().join("known_hosts"),
            openssh: Some(folder.path().join("openssh")),
        };
        Self { folder, hosts }
    }

    fn connect_to(&self, address: SshAddress) -> Session {
        let ssh = Ssh {
            address,
            known_hosts: self.hosts.clone(),
        };
        Session::open(ssh, SIZE, create_terminal).unwrap()
    }

    fn connect(&self, device: &Running) -> Session {
        self.connect_to(address(device))
    }

    /// Makes the device a known one.
    fn trust(&self, device: &Running, key: &russh::keys::PrivateKey) {
        let port = device.address.port();
        let key = key.public_key().to_openssh().unwrap();
        fs::write(&self.hosts.ours, format!("[127.0.0.1]:{port} {key}\n")).unwrap();
    }
}

fn address(device: &Running) -> SshAddress {
    format!("{USER}@{}", device.address).parse().unwrap()
}

async fn next_question(session: &Session) -> Arc<PendingQuestion> {
    let mut changes = session.changes();
    within_limit("a question", async {
        loop {
            if let Some(question) = session.question() {
                return question;
            }
            if let Status::Closed(reason) = &*session.status() {
                panic!("closed instead of asking: {reason:?}");
            }
            assert!(changes.changed().await, "the session worker stopped");
        }
    })
    .await
}

/// Answers, and waits until the question has gone, so that the next one can't be mistaken for it.
async fn give(session: &Session, asked: &PendingQuestion, answer: Answer) {
    session.answer(asked.id, answer).unwrap();
    let mut changes = session.changes();
    within_limit("the answer to be taken", async {
        while session.question().is_some_and(|now| now.id == asked.id) {
            changes.changed().await;
        }
    })
    .await;
}

/// Checks that the next question is about a login, answers it, and returns it.
async fn log_in(session: &Session, answers: &[&str]) -> LoginPrompts {
    let asked = next_question(session).await;
    let Question::Login(login) = &asked.question else {
        panic!("expected a login, got {asked:?}");
    };
    let answers = answers.iter().map(|&answer| answer.into()).collect();
    give(session, &asked, Answer::Login(answers)).await;
    login.clone()
}

async fn close_reason(session: &Session) -> CloseReason {
    wait_for_status(session, |status| matches!(status, Status::Closed(_))).await;
    match &*session.status() {
        Status::Closed(reason) => reason.clone(),
        _ => unreachable!(),
    }
}

async fn failure(session: &Session) -> String {
    match close_reason(session).await {
        CloseReason::Failed(why) => why,
        other => panic!("expected a failure, got {other:?}"),
    }
}

async fn key_change(session: &Session) -> HostKeyChange {
    match close_reason(session).await {
        CloseReason::HostKeyChanged(change) => *change,
        other => panic!("expected a changed key, got {other:?}"),
    }
}

async fn wait_for_line(session: &Session, text: &str) {
    wait_for_screen(session, |screen| {
        screen.lines.iter().any(|line| line.contains(text))
    })
    .await;
}

async fn wait_until_hung_up(device: &mut Running) {
    let ended = device.seen.wait_for(|seen| seen.ended > 0);
    within_limit("the connection to end", ended).await.unwrap();
}

#[tokio::test]
async fn a_new_device_is_asked_about_once_and_a_wrong_password_can_be_corrected() {
    let device = Device {
        banner: Some("Authorized\nuse only\x1b[6n"),
        ..Device::default()
    };
    let mut device = device.start().await;
    let computer = Computer::new();
    let session = computer.connect(&device);

    let asked = next_question(&session).await;
    let Question::NewHostKey { device: name, key } = &asked.question else {
        panic!("expected a new key, got {asked:?}");
    };
    assert_eq!(*name, device.address.to_string());
    assert_eq!(key.kind, "Ed25519");
    assert!(key.fingerprint.starts_with("SHA256:"));
    // Nothing is sent before the answer.
    assert!(device.seen.borrow().logins.is_empty());
    assert_eq!(
        session.answer(asked.id, Answer::Login(vec![])),
        Err(NotAsked)
    );
    let trust = Answer::TrustKey { save: true };
    give(&session, &asked, trust.clone()).await;

    let login = log_in(&session, &["wrong"]).await;
    assert_eq!(login.device, address(&device).to_string());
    assert_eq!(login.notice, None);
    assert!(!login.prompts[0].echo);
    assert_eq!(session.answer(asked.id, trust), Err(NotAsked));
    let login = log_in(&session, &[PASSWORD]).await;
    assert!(login.notice.unwrap().contains("not accepted"));

    wait_for_status(&session, |status| *status == Status::Open).await;
    wait_for_line(&session, "ready 80x24").await;
    let lines = &session.screen().lines;
    assert_eq!(lines[0].trim_end(), "Authorized");
    // Its control characters are gone, so the terminal answers nothing.
    assert_eq!(lines[1].trim_end(), "use only[6n");

    session.resize(Size {
        columns: 100,
        rows: 30,
    });
    wait_for_line(&session, "now 100x30").await;
    session.send("hello").unwrap();
    wait_for_line(&session, "hello").await;
    assert_eq!(device.seen.borrow().typed, b"hello");
    session.send("x").unwrap();
    assert_eq!(
        close_reason(&session).await,
        CloseReason::Exited { code: 3 }
    );
    wait_until_hung_up(&mut device).await;

    let log = session.connection_log().join("\n");
    assert!(log.contains("Connecting to 127.0.0.1"), "{log}");
    assert!(log.contains(&key.fingerprint), "{log}");
    assert!(!log.contains("wrong") && !log.contains(PASSWORD), "{log}");

    // The key was saved, so the next connection goes straight to the password.
    let session = computer.connect(&device);
    log_in(&session, &[PASSWORD]).await;
    wait_for_line(&session, "ready").await;
    session.send("q").unwrap();
    assert_eq!(close_reason(&session).await, CloseReason::Ended);
}

#[tokio::test]
async fn a_key_that_is_not_saved_is_asked_about_again() {
    let device = Device::default().start().await;
    let computer = Computer::new();
    for _ in 0..2 {
        let session = computer.connect(&device);
        let asked = next_question(&session).await;
        assert!(matches!(asked.question, Question::NewHostKey { .. }));
        let once = Answer::TrustKey { save: false };
        give(&session, &asked, once).await;
        log_in(&session, &[PASSWORD]).await;
        wait_for_line(&session, "ready").await;
    }
    assert!(!computer.hosts.ours.exists());
}

#[tokio::test]
async fn a_changed_key_stops_the_connection_until_the_old_one_is_forgotten() {
    let mut device = Device::default().start().await;
    let computer = Computer::new();
    computer.trust(&device, &ed25519(2));

    let session = computer.connect(&device);
    let change = key_change(&session).await;
    assert_eq!(change.saved.len(), 1);
    assert_ne!(change.saved[0], change.new);
    assert!(change.can_forget);
    wait_until_hung_up(&mut device).await;
    assert!(device.seen.borrow().logins.is_empty());

    computer.hosts.forget(&change.address).unwrap();
    let asked = next_question(&computer.connect(&device)).await;
    assert!(matches!(asked.question, Question::NewHostKey { .. }));
}

#[tokio::test]
async fn another_type_of_key_also_stops_the_connection() {
    let device = Device::default().start().await;
    let computer = Computer::new();
    computer.trust(&device, &ecdsa());
    let change = key_change(&computer.connect(&device)).await;
    assert_eq!(change.saved[0].kind, "ECDSA P-256");
    assert_eq!(change.new.kind, "Ed25519");
}

#[tokio::test]
async fn a_device_with_several_keys_shows_the_one_we_know() {
    let known = ecdsa();
    let device = Device {
        keys: vec![ed25519(1), known.clone()],
        ..Device::default()
    };
    let device = device.start().await;
    let computer = Computer::new();
    computer.trust(&device, &known);
    let session = computer.connect(&device);
    log_in(&session, &[PASSWORD]).await;
    wait_for_line(&session, "ready").await;
}

#[tokio::test]
async fn an_unreadable_file_stops_before_connecting() {
    let device = Device::default().start().await;
    let computer = Computer::new();
    for damage in [b"127.0.0.1 broken".as_slice(), b"\xff\xfe\x00"] {
        let port = device.address.port();
        let line = [format!("[127.0.0.1]:{port} x ").as_bytes(), damage].concat();
        fs::write(&computer.hosts.ours, line).unwrap();
        let why = failure(&computer.connect(&device)).await;
        assert!(why.contains("can't be read"), "{why}");
        assert!(why.contains("known_hosts"), "{why}");
    }
    assert_eq!(device.seen.borrow().connections, 0);
}

#[tokio::test]
async fn a_key_that_cannot_be_saved_says_so() {
    let device = Device::default().start().await;
    let mut computer = Computer::new();
    // The folder for the file can't be made, because a file is in the way.
    let in_the_way = computer.folder.path().join("file");
    fs::write(&in_the_way, "").unwrap();
    computer.hosts.ours = in_the_way.join("known_hosts");
    let session = computer.connect(&device);
    let why = if cfg!(windows) {
        // Windows calls this path missing, so the lookup is fine and saving fails.
        let asked = next_question(&session).await;
        let save = Answer::TrustKey { save: true };
        give(&session, &asked, save).await;
        failure(&session).await
    } else {
        failure(&session).await
    };
    assert!(why.contains("known_hosts"), "{why}");
    assert!(device.seen.borrow().logins.is_empty());
}

#[tokio::test]
async fn the_device_asks_its_own_questions_and_then_wants_a_password() {
    let device = Device {
        methods: vec![MethodKind::KeyboardInteractive, MethodKind::Password],
        two_steps: true,
        ..Device::default()
    };
    let device = device.start().await;
    let computer = Computer::new();
    computer.trust(&device, &ed25519(1));
    let session = computer.connect(&device);

    let login = log_in(&session, &[PASSWORD, "000000"]).await;
    assert_eq!(login.instructions, "Lab access\nUse your own\naccount.");
    let shown: Vec<_> = login
        .prompts
        .iter()
        .map(|prompt| (&*prompt.text, prompt.echo))
        .collect();
    assert_eq!(shown, [("Password:", false), ("Code:", true)]);
    let login = log_in(&session, &[PASSWORD, CODE]).await;
    assert!(login.notice.unwrap().contains("not accepted"));

    let login = log_in(&session, &[PASSWORD]).await;
    assert!(login.notice.unwrap().contains("one more login step"));
    assert_eq!(login.prompts.len(), 1);
    wait_for_line(&session, "ready").await;
}

#[tokio::test]
async fn a_missing_user_name_is_asked_for() {
    let device = Device::default().start().await;
    let computer = Computer::new();
    computer.trust(&device, &ed25519(1));
    let session = computer.connect_to(device.address.to_string().parse().unwrap());
    let login = log_in(&session, &[USER]).await;
    assert!(login.prompts[0].echo);
    log_in(&session, &[PASSWORD]).await;
    wait_for_line(&session, "ready").await;
}

#[tokio::test]
async fn repeated_wrong_passwords_end_the_login() {
    let device = Device::default().start().await;
    let computer = Computer::new();
    computer.trust(&device, &ed25519(1));
    let session = computer.connect(&device);
    for _ in 0..3 {
        log_in(&session, &["wrong"]).await;
    }
    let why = failure(&session).await;
    assert!(why.contains("did not accept"), "{why}");
}

#[tokio::test]
async fn a_login_method_we_lack_is_named() {
    let device = Device {
        methods: vec![MethodKind::PublicKey],
        ..Device::default()
    };
    let device = device.start().await;
    let computer = Computer::new();
    computer.trust(&device, &ed25519(1));
    let why = failure(&computer.connect(&device)).await;
    assert!(why.contains("publickey"), "{why}");
}

#[tokio::test]
async fn old_algorithms_are_named_and_not_used() {
    let device = Device {
        preferred: russh::Preferred {
            kex: vec![kex::DH_G1_SHA1].into(),
            ..russh::Preferred::default()
        },
        ..Device::default()
    };
    let device = device.start().await;
    let why = failure(&Computer::new().connect(&device)).await;
    assert!(why.contains("diffie-hellman-group1-sha1"), "{why}");
}

#[tokio::test]
async fn closing_hangs_up_whatever_the_connection_waits_for() {
    // While it asks about the key.
    let mut device = Device::default().start().await;
    let computer = Computer::new();
    let session = computer.connect(&device);
    next_question(&session).await;
    session.close();
    assert_eq!(close_reason(&session).await, CloseReason::Requested);
    assert_eq!(session.question(), None);
    wait_until_hung_up(&mut device).await;
    assert!(!computer.hosts.ours.exists());

    // While it asks for the password.
    let mut device = Device::default().start().await;
    computer.trust(&device, &ed25519(1));
    let session = computer.connect(&device);
    next_question(&session).await;
    session.close();
    wait_until_hung_up(&mut device).await;

    // While the other end says nothing at all.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let silent = listener.local_addr().unwrap().to_string();
    let session = computer.connect_to(silent.parse().unwrap());
    let (stream, _) = within_limit("a connection", listener.accept())
        .await
        .unwrap();
    session.close();
    let mut buffer = [0; 256];
    within_limit("it to hang up", async {
        loop {
            stream.readable().await.unwrap();
            match stream.try_read(&mut buffer) {
                Ok(0) => break,
                Err(error) if error.kind() != std::io::ErrorKind::WouldBlock => break,
                _ => {}
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_refused_connection_says_which_address() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let session = Computer::new().connect_to(address.to_string().parse().unwrap());
    let why = failure(&session).await;
    assert_eq!(
        why,
        format!("Could not connect: {address} refused the connection")
    );
}

#[tokio::test]
async fn typing_and_closing_work_during_a_flood() {
    let device = Device {
        flood: true,
        ..Device::default()
    };
    let mut device = device.start().await;
    let computer = Computer::new();
    computer.trust(&device, &ed25519(1));
    let session = computer.connect(&device);
    log_in(&session, &[PASSWORD]).await;
    // A subscriber that never reads makes everything before it stop.
    let _stalled = session.subscribe();
    wait_for_line(&session, "flood").await;
    session.send("\x03").unwrap();
    let typed = device.seen.wait_for(|seen| seen.typed == b"\x03");
    within_limit("Ctrl+C", typed).await.unwrap();
    session.close();
    wait_until_hung_up(&mut device).await;
}

/// A firewall that only sees encrypted bytes notices the keepalives, and the session stays open.
#[tokio::test]
async fn an_idle_connection_is_kept_alive() {
    let device = Device::default().start().await;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let firewall = listener.local_addr().unwrap();
    let passed = Arc::new(AtomicUsize::new(0));
    tokio::spawn({
        let passed = passed.clone();
        async move {
            let (near, _) = listener.accept().await.unwrap();
            let far = TcpStream::connect(device.address).await.unwrap();
            let (mut near_reader, mut near_writer) = near.into_split();
            let (mut far_reader, mut far_writer) = far.into_split();
            tokio::spawn(async move { tokio::io::copy(&mut far_reader, &mut near_writer).await });
            let mut buffer = [0; 4096];
            while let Ok(count @ 1..) = near_reader.read(&mut buffer).await {
                passed.fetch_add(count, Ordering::Relaxed);
                far_writer.write_all(&buffer[..count]).await.unwrap();
            }
        }
    });

    let computer = Computer::new();
    let session = computer.connect_to(format!("{USER}@{firewall}").parse().unwrap());
    let asked = next_question(&session).await;
    give(&session, &asked, Answer::TrustKey { save: false }).await;
    log_in(&session, &[PASSWORD]).await;
    wait_for_line(&session, "ready").await;
    let quiet = Duration::from_millis(300);
    tokio::time::sleep(quiet).await;
    let before = passed.load(Ordering::Relaxed);
    tokio::time::sleep(quiet).await;
    assert_eq!(passed.load(Ordering::Relaxed), before);

    session.set_keep_alive(Some(Duration::from_millis(20)));
    tokio::time::sleep(quiet).await;
    assert!(passed.load(Ordering::Relaxed) > before);
    assert_eq!(*session.status(), Status::Open);
    session.send("still here").unwrap();
    wait_for_line(&session, "still here").await;
}
