//! Reaching devices through jump hosts, with servers on this computer that pass connections on.

mod common;
#[path = "common/file_server.rs"]
mod file_server;
#[path = "common/ssh_server.rs"]
mod ssh_server;

use std::fs;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use engine::{
    Answer, CloseReason, Enter, JumpHost, KnownHosts, LogonPart, LogonState, LogonStep, LogonValue,
    Question, Session, Ssh, SshSettings, Status, Telnet, TerminalName, WaitFor, create_terminal,
};
use ssh_server::*;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

/// The app's side, which knows every key already.
struct Computer(TempDir);

impl Computer {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn ssh(&self, device: &Running, jump: Option<&JumpHost>) -> Ssh {
        let known_hosts = KnownHosts {
            ours: self.0.path().join("known_hosts"),
            openssh: None,
        };
        let key = ed25519(1).public_key().to_openssh().unwrap();
        let mut known = fs::read_to_string(&known_hosts.ours).unwrap_or_default();
        known += &format!("[127.0.0.1]:{} {key}\n", device.address.port());
        fs::write(&known_hosts.ours, known).unwrap();
        Ssh {
            address: format!("{USER}@{}", device.address).parse().unwrap(),
            known_hosts,
            settings: SshSettings::default(),
            agents: vec![],
            terminal: TerminalName::default(),
            files_only: false,
            jump: jump.cloned().map(Arc::new),
        }
    }

    fn jump_host(&self, name: &str, device: &Running, before: Option<&JumpHost>) -> JumpHost {
        JumpHost {
            id: name.to_lowercase(),
            name: name.into(),
            ssh: self.ssh(device, before),
        }
    }
}

async fn jump_host() -> Running {
    let device = Device {
        forwards: true,
        ..Device::default()
    };
    device.start().await
}

async fn open_device() -> Running {
    let device = Device {
        no_login: true,
        ..Device::default()
    };
    device.start().await
}

fn open(ssh: &Ssh) -> Session {
    Session::open(ssh.clone(), SIZE, create_terminal).unwrap()
}

fn telnet(address: SocketAddr, jump: &JumpHost) -> Telnet {
    Telnet {
        address: address.to_string().parse().unwrap(),
        enter: Enter::default(),
        terminal: TerminalName::default(),
        jump: Some(Arc::new(jump.clone())),
    }
}

/// Answers the next question, and returns which jump host asked it.
async fn answer(session: &Session, text: &str) -> Option<String> {
    let mut changes = session.changes();
    within_limit("a question", async {
        loop {
            if let Some(asked) = session.question() {
                let answer = Answer::Login(vec![text.into()]);
                session.answer(asked.id, answer).unwrap();
                while session.question().is_some_and(|now| now.id == asked.id) {
                    changes.changed().await;
                }
                return asked.jump_host.clone();
            }
            let status = session.status();
            assert!(!matches!(*status, Status::Closed(_)), "{status:?}");
            assert!(changes.changed().await);
        }
    })
    .await
}

async fn is_open(session: &Session) {
    wait_for_status(session, |status| {
        assert!(!matches!(status, Status::Closed(_)), "{status:?}");
        *status == Status::Open
    })
    .await;
}

async fn closed(session: &Session) -> CloseReason {
    wait_for_status(session, |status| matches!(status, Status::Closed(_))).await;
    match &*session.status() {
        Status::Closed(reason) => reason.clone(),
        _ => unreachable!(),
    }
}

async fn failure(session: &Session) -> String {
    match closed(session).await {
        CloseReason::Failed(why) | CloseReason::Lost(why) => why,
        reason => panic!("{reason:?}"),
    }
}

async fn sees(device: &mut Running, what: &str, matches: impl FnMut(&Seen) -> bool) {
    within_limit(what, device.seen.wait_for(matches))
        .await
        .unwrap();
}

async fn says(session: &Session, line: &str) {
    let mut changes = session.changes();
    within_limit(line, async {
        while !(session.connection_log().iter()).any(|known| known.contains(line)) {
            assert!(changes.changed().await);
        }
    })
    .await;
}

fn has(session: &Session, line: &str) -> bool {
    session
        .screen()
        .lines
        .iter()
        .any(|known| known.contains(line))
}

#[tokio::test]
async fn a_chain_logs_in_one_after_the_other_and_closes_together() {
    let computer = Computer::new();
    let (mut first, mut second) = (jump_host().await, jump_host().await);
    let mut device = Device::default().start().await;
    let one = computer.jump_host("One", &first, None);
    let two = computer.jump_host("Two", &second, Some(&one));
    let session = open(&computer.ssh(&device, Some(&two)));
    assert_eq!(answer(&session, PASSWORD).await.as_deref(), Some("one"));
    assert_eq!(answer(&session, PASSWORD).await.as_deref(), Some("two"));
    assert_eq!(answer(&session, PASSWORD).await, None);
    wait_for_screen(&session, |screen| screen.lines[0] == "ready 80x24").await;
    session.send("hello").unwrap();
    wait_for_screen(&session, |screen| screen.lines[1] == "> hello").await;
    says(&session, "Two: Logged in").await;
    session.close();
    for (name, device) in [
        ("device", &mut device),
        ("two", &mut second),
        ("one", &mut first),
    ] {
        sees(device, name, |seen| {
            seen.ended == 1 && seen.connections == 1
        })
        .await;
    }
}

#[tokio::test]
async fn sessions_share_a_jump_host() {
    let computer = Computer::new();
    let (mut jump, device) = (jump_host().await, open_device().await);
    let ssh = computer.ssh(&device, Some(&computer.jump_host("Jump", &jump, None)));
    let first = open(&ssh);
    says(&first, "Jump: The device accepts").await;
    // This one comes while the first is being asked.
    let second = open(&ssh);
    says(&second, "Jump: Waiting for the login in another tab").await;
    answer(&first, PASSWORD).await;
    is_open(&first).await;
    is_open(&second).await;
    let third = open(&ssh);
    is_open(&third).await;
    says(&third, "Jump: Using the open connection").await;

    // It outlives the one that logged in.
    first.close();
    sees(&mut jump, "the first to end", |seen| seen.forwarded == 2).await;
    second.send("still here").unwrap();
    wait_for_screen(&second, |_| has(&second, "still here")).await;
    assert_eq!(jump.seen.borrow().connections, 1);
    drop((second, third));
    sees(&mut jump, "the jump host to be left", |seen| {
        seen.ended == 1
    })
    .await;

    // The next one has to log in again.
    let fourth = open(&ssh);
    answer(&fourth, PASSWORD).await;
    is_open(&fourth).await;
    assert_eq!(jump.seen.borrow().connections, 2);
}

#[tokio::test]
async fn a_wrong_password_is_not_tried_again_by_waiting_sessions() {
    let computer = Computer::new();
    let (jump, device) = (jump_host().await, open_device().await);
    let ssh = computer.ssh(&device, Some(&computer.jump_host("Jump", &jump, None)));
    let first = open(&ssh);
    says(&first, "Jump: The device accepts").await;
    let others = [open(&ssh), open(&ssh)];
    for other in &others {
        says(other, "Waiting for the login").await;
    }
    for _ in 0..3 {
        answer(&first, "wrong").await;
    }
    for session in [&first].into_iter().chain(&others) {
        let why = failure(session).await;
        assert!(
            why.starts_with("Jump: The device did not accept the login\n"),
            "{why}"
        );
    }
    assert_eq!(jump.seen.borrow().connections, 1);
    // Later ones can try.
    let next = open(&ssh);
    answer(&next, PASSWORD).await;
    is_open(&next).await;
}

#[tokio::test]
async fn a_closed_session_leaves_the_login_to_the_next() {
    let computer = Computer::new();
    let (jump, device) = (jump_host().await, open_device().await);
    let ssh = computer.ssh(&device, Some(&computer.jump_host("Jump", &jump, None)));
    let first = open(&ssh);
    says(&first, "Jump: The device accepts").await;
    let second = open(&ssh);
    says(&second, "Waiting for the login").await;
    first.close();
    answer(&second, PASSWORD).await;
    is_open(&second).await;
}

#[tokio::test]
async fn losing_a_jump_host_ends_everything_behind_it() {
    let computer = Computer::new();
    let (first, second) = (jump_host().await, jump_host().await);
    let device = open_device().await;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let one = computer.jump_host("One", &first, None);
    let two = computer.jump_host("Two", &second, Some(&one));
    let ssh = open(&computer.ssh(&device, Some(&two)));
    answer(&ssh, PASSWORD).await;
    answer(&ssh, PASSWORD).await;
    is_open(&ssh).await;
    let address = listener.local_addr().unwrap();
    let telnet = Session::open(telnet(address, &one), SIZE, create_terminal).unwrap();
    is_open(&telnet).await;
    first.hang_up();
    for session in [&ssh, &telnet] {
        let why = failure(session).await;
        assert!(
            why.starts_with("The connection to the jump host One was lost\n"),
            "{why}"
        );
    }
}

#[tokio::test]
async fn what_a_jump_host_cannot_do_is_explained() {
    let (computer, jump) = (Computer::new(), jump_host().await);
    let device = Device {
        no_login: true,
        forwards: false,
        ..Device::default()
    };
    let device = device.start().await;
    let jump_host = computer.jump_host("Jump", &jump, None);
    let closed = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = closed.local_addr().unwrap();
    drop(closed);
    let session = Session::open(telnet(address, &jump_host), SIZE, create_terminal).unwrap();
    answer(&session, PASSWORD).await;
    let why = failure(&session).await;
    let expected = "The jump host Jump could not connect to 127.0.0.1\n";
    assert!(why.starts_with(expected), "{why}");

    // The device itself doesn't pass anything on.
    let jump_host = computer.jump_host("Device", &device, None);
    let session = Session::open(telnet(address, &jump_host), SIZE, create_terminal).unwrap();
    let why = failure(&session).await;
    let expected = "The jump host Device does not pass on connections\n";
    assert!(why.starts_with(expected), "{why}");
}

/// Both are carried by one connection.
#[tokio::test]
async fn a_session_that_floods_does_not_hold_up_another() {
    let computer = Computer::new();
    let (jump, quiet) = (jump_host().await, open_device().await);
    let jump_host = computer.jump_host("Jump", &jump, None);
    let flood = Device {
        no_login: true,
        flood: true,
        ..Device::default()
    };
    let flood = flood.start().await;
    // Nobody reads its subscription, so it takes no more output at some point.
    let ssh = computer.ssh(&flood, Some(&jump_host));
    let (flooded, _unread) = Session::open_subscribed(ssh, SIZE, create_terminal).unwrap();
    answer(&flooded, PASSWORD).await;
    wait_for_screen(&flooded, |_| has(&flooded, "flood")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let other = open(&computer.ssh(&quiet, Some(&jump_host)));
    is_open(&other).await;
    other.send("hello").unwrap();
    wait_for_screen(&other, |_| has(&other, "hello")).await;
}

fn step(wait_for: WaitFor, send: Vec<LogonPart>) -> LogonStep {
    LogonStep {
        wait_for,
        send,
        at_most: Duration::from_secs(10),
    }
}

fn text(text: &str) -> LogonPart {
    LogonPart::Text(text.into())
}

fn password() -> LogonPart {
    LogonPart::Value(LogonValue {
        id: "enable".into(),
        text: "Password".into(),
        hidden: true,
    })
}

async fn logged_on(session: &Session) {
    let mut changes = session.changes();
    within_limit("the logon steps", async {
        loop {
            match session.logon().map(|logon| logon.state.clone()) {
                Some(LogonState::Done) => return,
                Some(LogonState::Stopped(why)) => panic!("{why}"),
                _ => assert!(changes.changed().await),
            }
        }
    })
    .await;
}

/// The "Done when" check of task 2.5.
#[tokio::test]
async fn enable_works_by_itself_through_two_jump_hosts() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut router, _) = listener.accept().await.unwrap();
        for (print, expected) in [
            ("\r\nUse > or # with care\r\nr1>", "enable\r"),
            ("enable\r\nPassword: ", "s3cret\r"),
            ("\r\nr1#", "never"),
        ] {
            router.write_all(print.as_bytes()).await.unwrap();
            let mut typed = vec![0; expected.len()];
            router.read_exact(&mut typed).await.unwrap();
            assert_eq!(String::from_utf8_lossy(&typed), expected);
        }
    });
    let computer = Computer::new();
    let (first, second) = (jump_host().await, jump_host().await);
    let one = computer.jump_host("One", &first, None);
    let two = computer.jump_host("Two", &second, Some(&one));
    let session = Session::open(telnet(address, &two), SIZE, create_terminal).unwrap();
    session.set_logon(vec![
        step(WaitFor::Prompt, vec![text("enable\r")]),
        step(
            WaitFor::Text("Password:".into()),
            vec![password(), text("\r")],
        ),
        step(WaitFor::Prompt, vec![]),
    ]);
    assert_eq!(answer(&session, PASSWORD).await.as_deref(), Some("one"));
    assert_eq!(answer(&session, PASSWORD).await.as_deref(), Some("two"));
    assert_eq!(answer(&session, "s3cret").await, None);
    logged_on(&session).await;
    assert!(has(&session, "r1#"));
}

/// The other half of it.
#[tokio::test]
async fn a_tl1_login_works_by_itself_after_ssh_has_connected() {
    let device = Device {
        no_login: true,
        tl1: true,
        ..Device::default()
    };
    let (computer, device) = (Computer::new(), device.start().await);
    let session = open(&computer.ssh(&device, None));
    session.set_logon(vec![
        step(
            WaitFor::Quiet,
            vec![
                text("ACT-USER::admin:"),
                LogonPart::Tag,
                text("::"),
                password(),
                text(";"),
            ],
        ),
        step(WaitFor::Tl1Reply, vec![]),
    ]);
    let mut changes = session.changes();
    while !session
        .question()
        .is_some_and(|asked| matches!(asked.question, Question::Logon(_)))
    {
        assert!(changes.changed().await);
    }
    answer(&session, PASSWORD).await;
    logged_on(&session).await;
    let typed = device.seen.borrow().typed.clone();
    assert_eq!(
        typed,
        format!("ACT-USER::admin:1::{PASSWORD};").into_bytes()
    );
}
