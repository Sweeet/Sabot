//! Logging in over SSH, driven through the command API like the window does.

mod common;
#[path = "common/file_server.rs"]
mod file_server;
#[path = "common/ssh_server.rs"]
mod ssh_server;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::*;
use engine::{
    Agent, AlgorithmKind, Answer, CloseReason, HostKeyChange, KnownHosts, LoginKey, LoginPrompts,
    NotAsked, OldAlgorithm, PendingQuestion, Question, Session, Size, Ssh, SshAddress, SshSettings,
    Status, TerminalName, create_terminal,
};
use russh::keys::agent::client::AgentClient;
use russh::keys::agent::{Constraint, server};
use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::{MethodKind, Preferred, cipher, kex, mac};
use ssh_server::*;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// The app's side: a settings folder of its own, so the real one is never touched.
/// It has to outlive its sessions: Windows refuses to read from a folder that is being removed.
struct Computer {
    folder: TempDir,
    hosts: KnownHosts,
    settings: SshSettings,
    agents: Vec<Agent>,
}

impl Computer {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let hosts = KnownHosts {
            ours: folder.path().join("known_hosts"),
            openssh: Some(folder.path().join("openssh")),
        };
        let settings = SshSettings::default();
        Self {
            folder,
            hosts,
            settings,
            agents: vec![],
        }
    }

    fn allowing_old_algorithms() -> Self {
        let mut computer = Self::new();
        computer.settings.old_algorithms = true;
        computer
    }

    fn connect_to(&self, address: SshAddress) -> Session {
        let ssh = Ssh {
            address,
            known_hosts: self.hosts.clone(),
            settings: self.settings.clone(),
            agents: self.agents.clone(),
            terminal: TerminalName("vt220".into()),
            files_only: false,
            jump: None,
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
        CloseReason::Failed(why) | CloseReason::Lost(why) => {
            let lines: Vec<_> = why.lines().collect();
            let is_heading = !lines[0].ends_with('.') && lines[0].len() <= 80;
            assert!(lines.len() == 2 && is_heading, "{why}");
            why
        }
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
    assert_eq!(device.seen.borrow().terminal, "vt220");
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
async fn a_device_without_an_ssh_login_opens_without_a_question() {
    let device = Device {
        no_login: true,
        ..Device::default()
    };
    let device = device.start().await;
    let computer = Computer::new();
    computer.trust(&device, &ed25519(1));
    let session = computer.connect(&device);
    // An open question would keep this line from ever arriving.
    wait_for_line(&session, "ready").await;
    assert_eq!(device.seen.borrow().logins, [format!("none {USER}")]);

    session.send("ACT-USER::").unwrap();
    let mut seen = device.seen.clone();
    let typed = seen.wait_for(|seen| seen.typed == b"ACT-USER::");
    within_limit("the typed login", typed).await.unwrap();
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
    // Trying it again and again could lock the account.
    assert!(matches!(
        close_reason(&session).await,
        CloseReason::Failed(_)
    ));
    assert!(why.contains("did not accept"), "{why}");
}

#[tokio::test]
async fn a_login_method_we_lack_is_named() {
    let device = Device {
        methods: vec![MethodKind::HostBased],
        ..Device::default()
    };
    let device = device.start().await;
    let computer = Computer::new();
    computer.trust(&device, &ed25519(1));
    let why = failure(&computer.connect(&device)).await;
    assert!(why.contains("hostbased"), "{why}");
}

const PASSPHRASE: &str = "only for tests";

fn test_key(name: &str) -> PathBuf {
    let keys = Path::new(env!("CARGO_MANIFEST_DIR")).join("../transport/tests/keys");
    keys.join(name)
}

/// The key of `openssh_ed25519` and `ed25519_v3.ppk`.
fn public_ed25519() -> PublicKey {
    let text = fs::read_to_string(test_key("openssh_ed25519.pub")).unwrap();
    text.parse().unwrap()
}

fn public_rsa() -> PublicKey {
    let key = russh::keys::load_secret_key(test_key("openssh_rsa_no_passphrase"), None);
    key.unwrap().public_key().clone()
}

/// A device that takes these keys or the password.
fn device_with_keys(accepts: Vec<PublicKey>) -> Device {
    Device {
        methods: vec![MethodKind::PublicKey, MethodKind::Password],
        accepts,
        ..Device::default()
    }
}

/// Checks that the next question is about a passphrase, answers it, and returns whether the last
/// one was wrong.
async fn unlock(session: &Session, passphrase: &str) -> bool {
    let asked = next_question(session).await;
    let Question::Passphrase { wrong, .. } = asked.question else {
        panic!("expected a passphrase, got {asked:?}");
    };
    give(session, &asked, Answer::Passphrase(passphrase.into())).await;
    wrong
}

fn logins(device: &Running) -> Vec<String> {
    device.seen.borrow().logins.clone()
}

#[tokio::test]
async fn key_files_log_in_after_their_passphrase() {
    for name in ["openssh_ed25519", "ed25519_v3.ppk"] {
        let device = device_with_keys(vec![public_ed25519()]).start().await;
        let mut computer = Computer::new();
        computer.trust(&device, &ed25519(1));
        computer.settings.key = LoginKey::File(test_key(name));
        let session = computer.connect(&device);
        assert!(!unlock(&session, "wrong").await);
        assert!(unlock(&session, PASSPHRASE).await);
        wait_for_line(&session, "ready").await;
        let expected = ["none admin", "offer ssh-ed25519", "signed ssh-ed25519"];
        assert_eq!(logins(&device), expected, "{name}");
        let log = session.connection_log().join("\n");
        assert!(log.contains(name) && !log.contains(PASSPHRASE), "{log}");
    }
}

#[tokio::test]
async fn a_key_that_does_not_help_leads_to_the_password() {
    for (file, accepted, notice) in [
        ("openssh_rsa_no_passphrase", true, "did not accept the key"),
        ("missing.ppk", true, "can't be read"),
        ("openssh_rsa_no_passphrase", false, "does not accept keys"),
    ] {
        let mut device = device_with_keys(vec![public_ed25519()]);
        if !accepted {
            device.methods = vec![MethodKind::Password];
        }
        let device = device.start().await;
        let mut computer = Computer::new();
        computer.trust(&device, &ed25519(1));
        computer.settings.key = LoginKey::File(test_key(file));
        let session = computer.connect(&device);
        let login = log_in(&session, &[PASSWORD]).await;
        let shown = login.notice.unwrap();
        assert!(shown.contains(notice) && shown.contains(file), "{shown}");
        wait_for_line(&session, "ready").await;
    }

    let device = device_with_keys(vec![]).start().await;
    let mut computer = Computer::new();
    computer.trust(&device, &ed25519(1));
    computer.settings.key = LoginKey::File(test_key("openssh_ed25519"));
    let session = computer.connect(&device);
    for _ in 0..3 {
        unlock(&session, "wrong").await;
    }
    let login = log_in(&session, &[PASSWORD]).await;
    assert!(login.notice.unwrap().contains("wrong 3 times"));
    wait_for_line(&session, "ready").await;
}

#[tokio::test]
async fn a_key_can_be_the_first_of_two_steps() {
    let device = Device {
        two_steps: true,
        ..device_with_keys(vec![public_rsa()])
    };
    let device = device.start().await;
    let mut computer = Computer::new();
    computer.trust(&device, &ed25519(1));
    computer.settings.key = LoginKey::File(test_key("rsa_v3_no_passphrase.ppk"));
    let session = computer.connect(&device);
    let login = log_in(&session, &[PASSWORD]).await;
    assert!(login.notice.unwrap().contains("one more login step"));
    wait_for_line(&session, "ready").await;
    // The strongest that the device says it takes.
    assert!(logins(&device).contains(&"signed rsa-sha2-512".into()));
}

#[tokio::test]
async fn sha_1_signatures_and_dsa_keys_need_old_algorithms() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("dsa");
    let key = dsa();
    let text = key.to_openssh(Default::default()).unwrap();
    fs::write(&file, text.as_bytes()).unwrap();
    // This device says that it takes nothing better.
    let sha_1 = Preferred {
        key: vec![Algorithm::Ed25519, Algorithm::Rsa { hash: None }].into(),
        ..Preferred::default()
    };
    for (file, public, preferred, signed) in [
        (file, key.public_key().clone(), None, "signed ssh-dss"),
        (
            test_key("openssh_rsa_no_passphrase"),
            public_rsa(),
            Some(sha_1),
            "signed ssh-rsa",
        ),
    ] {
        for old in [false, true] {
            let mut device = device_with_keys(vec![public.clone()]);
            if let Some(preferred) = &preferred {
                device.preferred = preferred.clone();
            } else {
                device.preferred.key = vec![Algorithm::Ed25519, Algorithm::Dsa].into();
            }
            let device = device.start().await;
            let mut computer = Computer::new();
            computer.trust(&device, &ed25519(1));
            computer.settings.key = LoginKey::File(file.clone());
            computer.settings.old_algorithms = old;
            let session = computer.connect(&device);
            if !old {
                let login = log_in(&session, &[PASSWORD]).await;
                assert!(login.notice.unwrap().contains("needs old algorithms"));
            }
            wait_for_line(&session, "ready").await;
            assert_eq!(logins(&device).contains(&signed.into()), old, "{signed}");
        }
    }
}

/// An agent with these keys. It refuses to sign with the ones marked so.
async fn agent(folder: &TempDir, keys: &[(&PrivateKey, bool)]) -> Agent {
    #[derive(Clone)]
    struct AskFirst;
    impl server::Agent for AskFirst {
        fn confirm(
            self,
            _: Arc<PrivateKey>,
        ) -> Box<dyn Future<Output = (Self, bool)> + Unpin + Send> {
            Box::new(std::future::ready((self, false)))
        }
    }

    #[cfg(unix)]
    let (place, mut client) = {
        let path = folder.path().join("agent");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let connections = futures::stream::unfold(listener, |listener| async {
            let connection = listener.accept().await.map(|(stream, _)| stream);
            Some((connection, listener))
        });
        tokio::spawn(server::serve(Box::pin(connections), AskFirst));
        let client = AgentClient::connect_uds(&path).await.unwrap();
        (Agent::Socket(path), client)
    };
    #[cfg(windows)]
    let (place, mut client) = {
        use tokio::net::windows::named_pipe::ServerOptions;
        let unique = folder.path().file_name().unwrap().to_str().unwrap();
        let name = format!(r"\\.\pipe\test-agent-{unique}");
        let first = ServerOptions::new().create(&name).unwrap();
        let state = (first, name.clone());
        // Each connection needs a pipe of its own, and the next one has to be there already.
        let connections = futures::stream::unfold(state, |(pipe, name)| async {
            let connected = pipe.connect().await;
            let next = ServerOptions::new().create(&name).unwrap();
            Some((connected.map(|()| pipe), (next, name)))
        });
        tokio::spawn(server::serve(Box::pin(connections), AskFirst));
        let client = AgentClient::connect_named_pipe(&name).await.unwrap();
        (Agent::Pipe(name), client)
    };
    for (key, refuses) in keys {
        let constraints: &[_] = if *refuses {
            &[Constraint::Confirm]
        } else {
            &[]
        };
        client.add_identity(key, constraints).await.unwrap();
    }
    place
}

#[tokio::test]
async fn an_agent_logs_in_without_a_question() {
    let rsa = russh::keys::load_secret_key(test_key("openssh_rsa_no_passphrase"), None).unwrap();
    for (key, signed) in [(ed25519(7), "ssh-ed25519"), (rsa, "rsa-sha2-512")] {
        let device = device_with_keys(vec![key.public_key().clone()])
            .start()
            .await;
        let mut computer = Computer::new();
        computer.trust(&device, &ed25519(1));
        computer.agents =
            vec![agent(&computer.folder, &[(&ed25519(8), false), (&key, false)]).await];
        let session = computer.connect(&device);
        wait_for_line(&session, "ready").await;
        assert!(logins(&device).contains(&format!("signed {signed}")));
    }
}

#[tokio::test]
async fn an_agent_that_cannot_help_leads_to_the_password() {
    let refused = ed25519(7);
    let device = device_with_keys(vec![refused.public_key().clone()])
        .start()
        .await;
    let mut computer = Computer::new();
    computer.trust(&device, &ed25519(1));
    computer.agents = vec![agent(&computer.folder, &[(&refused, true)]).await];
    let session = computer.connect(&device);
    log_in(&session, &[PASSWORD]).await;
    wait_for_line(&session, "ready").await;
    let log = session.connection_log().join("\n");
    assert!(log.contains("The agent did not sign"), "{log}");

    // Without a password to fall back on, the reason is what counts.
    let mut device = device_with_keys(vec![]);
    device.methods = vec![MethodKind::PublicKey];
    let device = device.start().await;
    computer.trust(&device, &ed25519(1));
    let why = failure(&computer.connect(&device)).await;
    assert!(why.contains("has no key for it"), "{why}");
    computer.agents.clear();
    let why = failure(&computer.connect(&device)).await;
    assert!(why.contains("No SSH agent is running"), "{why}");
}

#[tokio::test]
async fn a_device_that_hangs_up_after_a_few_keys_is_explained() {
    let device = Device {
        patience: 2,
        ..device_with_keys(vec![])
    };
    let device = device.start().await;
    let mut computer = Computer::new();
    computer.trust(&device, &ed25519(1));
    let keys = [ed25519(7), ed25519(8), ed25519(9)];
    computer.agents = vec![agent(&computer.folder, &keys.each_ref().map(|key| (key, false))).await];
    let why = failure(&computer.connect(&device)).await;
    assert!(why.contains("after refusing a key"), "{why}");

    computer.settings.key = LoginKey::None;
    let session = computer.connect(&device);
    log_in(&session, &[PASSWORD]).await;
    wait_for_line(&session, "ready").await;
}

/// The real thing, with the files that people have, and a real agent.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn openssh_takes_our_keys() {
    use std::process::{Command, Stdio};

    const SSHD: &str = "/usr/sbin/sshd";
    let folder = tempfile::tempdir().unwrap();
    let [host_key, authorized, private, socket] =
        ["host_key", "authorized", "private", "agent"].map(|name| folder.path().join(name));
    let sshd = |mode: &str| {
        let mut sshd = Command::new(SSHD);
        sshd.args([mode, "-f", "/dev/null", "-h"]).arg(&host_key);
        let authorized = authorized.display();
        for option in [
            format!("AuthorizedKeysFile={authorized}"),
            "StrictModes=no".into(),
            "PasswordAuthentication=no".into(),
            "KbdInteractiveAuthentication=no".into(),
        ] {
            sshd.args(["-o", &option]);
        }
        sshd
    };
    fs::write(
        &host_key,
        ed25519(1).to_openssh(Default::default()).unwrap(),
    )
    .unwrap();
    let only_us = std::os::unix::fs::PermissionsExt::from_mode(0o600);
    fs::set_permissions(&host_key, only_us).unwrap();
    // As root, it also needs a folder that only its service makes.
    if !sshd("-t").status().is_ok_and(|status| status.success()) {
        assert!(std::env::var_os("CI").is_none(), "{SSHD} can't start");
        eprintln!("skipped, because {SSHD} can't start");
        return;
    }
    let keys = [public_ed25519(), public_rsa()].map(|key| key.to_openssh().unwrap() + "\n");
    fs::write(&authorized, keys.concat()).unwrap();
    let user = Command::new("id").arg("-un").output().unwrap().stdout;
    let user = String::from_utf8(user).unwrap();

    fs::copy(test_key("openssh_rsa_no_passphrase"), &private).unwrap();
    let only_us = std::os::unix::fs::PermissionsExt::from_mode(0o600);
    fs::set_permissions(&private, only_us).unwrap();
    let mut agent = Command::new("ssh-agent")
        .args(["-D", "-a"])
        .arg(&socket)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    within_limit("the agent", async {
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let added = Command::new("ssh-add")
        .arg(&private)
        .env("SSH_AUTH_SOCK", &socket)
        .status();
    assert!(added.unwrap().success());

    for (key, signed) in [
        (LoginKey::File(test_key("ed25519_v3.ppk")), "ssh-ed25519"),
        (LoginKey::File(test_key("rsa_v2.ppk")), "rsa-sha2-512"),
        (LoginKey::Agent, "rsa-sha2-512"),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut computer = Computer::new();
        computer.agents = vec![Agent::Socket(socket.clone())];
        computer.settings.key = key.clone();
        let session = computer.connect_to(format!("{}@{address}", user.trim()).parse().unwrap());
        let (stream, _) = within_limit("a connection", listener.accept())
            .await
            .unwrap();
        let stream = stream.into_std().unwrap();
        stream.set_nonblocking(false).unwrap();
        let output = stream.try_clone().unwrap();
        let mut serving = sshd("-i")
            .stdin(std::os::fd::OwnedFd::from(stream))
            .stdout(std::os::fd::OwnedFd::from(output))
            .spawn()
            .unwrap();

        let asked = next_question(&session).await;
        give(&session, &asked, Answer::TrustKey { save: false }).await;
        if key != LoginKey::Agent {
            unlock(&session, PASSPHRASE).await;
        }
        wait_for_status(&session, |status| *status != Status::Connecting).await;
        let log = session.connection_log().join("\n");
        assert_eq!(*session.status(), Status::Open, "{log}");
        assert!(log.contains(&format!("with {signed}")), "{log}");
        session.close();
        serving.wait().unwrap();
    }
    agent.kill().unwrap();
    agent.wait().unwrap();
}

/// A device that offers nothing newer than this.
fn old_device(
    key_exchange: kex::Name,
    key: PrivateKey,
    signature: Algorithm,
    cipher: cipher::Name,
    mac: mac::Name,
) -> Device {
    Device {
        keys: vec![key],
        preferred: Preferred {
            kex: vec![key_exchange].into(),
            key: vec![signature].into(),
            cipher: vec![cipher].into(),
            mac: vec![mac].into(),
            ..Preferred::default()
        },
        ..Device::default()
    }
}

fn oldest_device() -> Device {
    old_device(
        kex::DH_G1_SHA1,
        rsa(1024),
        Algorithm::Rsa { hash: None },
        cipher::TRIPLE_DES_CBC,
        mac::HMAC_SHA1,
    )
}

/// Trusts a new key, logs in, and checks that typing reaches the device and comes back.
async fn use_new_device(session: &Session) {
    let asked = next_question(session).await;
    assert!(matches!(asked.question, Question::NewHostKey { .. }));
    give(session, &asked, Answer::TrustKey { save: true }).await;
    log_in(session, &[PASSWORD]).await;
    wait_for_line(session, "ready").await;
    session.send("show version").unwrap();
    wait_for_line(session, "show version").await;
}

#[tokio::test]
async fn every_old_algorithm_works_when_it_is_allowed() {
    let ssh_rsa = Algorithm::Rsa { hash: None };
    let short_rsa = rsa(1024);
    for (key_exchange, key, signature, cipher, mac) in [
        (
            kex::DH_G1_SHA1,
            &short_rsa,
            ssh_rsa.clone(),
            cipher::TRIPLE_DES_CBC,
            mac::HMAC_SHA1,
        ),
        (
            kex::DH_G14_SHA1,
            &dsa(),
            Algorithm::Dsa,
            cipher::AES_128_CBC,
            mac::HMAC_SHA1_ETM,
        ),
        (
            kex::DH_GEX_SHA1,
            &short_rsa,
            ssh_rsa,
            cipher::AES_192_CBC,
            mac::HMAC_SHA1,
        ),
        (
            kex::CURVE25519,
            &ed25519(1),
            Algorithm::Ed25519,
            cipher::AES_256_CBC,
            mac::HMAC_SHA256,
        ),
    ] {
        let device = old_device(key_exchange, key.clone(), signature, cipher, mac);
        let device = device.start().await;
        let computer = Computer::allowing_old_algorithms();
        let session = computer.connect(&device);
        use_new_device(&session).await;
        let log = session.connection_log().join("\n");
        let used = format!("Using {}", key_exchange.as_ref());
        assert!(log.contains(&used), "{log}");
        assert!(log.contains(&format!("{} with", cipher.as_ref())), "{log}");
        assert_eq!(device.seen.borrow().connections, 1);
    }
}

#[tokio::test]
async fn an_old_device_is_only_used_after_a_yes() {
    let mut device = oldest_device().start().await;
    let computer = Computer::new();
    let session = computer.connect(&device);
    let asked = next_question(&session).await;
    let Question::AllowOldAlgorithms {
        device: name,
        needed,
    } = &asked.question
    else {
        panic!("expected a question about old algorithms, got {asked:?}");
    };
    assert_eq!(*name, device.address.to_string());
    let old = |kind, name: &str| OldAlgorithm {
        kind,
        name: name.into(),
    };
    assert_eq!(
        *needed,
        [
            old(AlgorithmKind::KeyExchange, "diffie-hellman-group1-sha1"),
            old(AlgorithmKind::HostKey, "ssh-rsa"),
            old(AlgorithmKind::Cipher, "3des-cbc"),
            old(AlgorithmKind::Mac, "hmac-sha1"),
        ]
    );
    // The device isn't kept waiting for the answer.
    wait_until_hung_up(&mut device).await;
    give(&session, &asked, Answer::AllowOldAlgorithms).await;
    use_new_device(&session).await;
    assert_eq!(device.seen.borrow().connections, 2);

    // It counted for that session only, and closing refuses.
    let session = computer.connect(&device);
    let asked = next_question(&session).await;
    assert!(matches!(
        asked.question,
        Question::AllowOldAlgorithms { .. }
    ));
    session.close();
    assert_eq!(close_reason(&session).await, CloseReason::Requested);
    assert_eq!(device.seen.borrow().connections, 3);
}

#[tokio::test]
async fn a_known_old_device_keeps_its_key() {
    let known = rsa(1024);
    let device = Device {
        keys: vec![known.clone(), ed25519(1)],
        preferred: Preferred {
            key: vec![Algorithm::Ed25519, Algorithm::Rsa { hash: None }].into(),
            ..Preferred::default()
        },
        ..Device::default()
    };
    let device = device.start().await;
    let computer = Computer::allowing_old_algorithms();
    computer.trust(&device, &known);
    log_in(&computer.connect(&device), &[PASSWORD]).await;
}

#[tokio::test]
async fn a_group_that_is_too_small_is_avoided() {
    let device = |others: &[kex::Name]| Device {
        small_group: true,
        preferred: Preferred {
            kex: [&[kex::DH_GEX_SHA256], others].concat().into(),
            ..Preferred::default()
        },
        ..Device::default()
    };

    // It has another way.
    let running = device(&[kex::DH_G14_SHA256]).start().await;
    let computer = Computer::new();
    let session = computer.connect(&running);
    use_new_device(&session).await;
    let log = session.connection_log().join("\n");
    assert!(log.contains("1024 bits"), "{log}");
    assert_eq!(running.seen.borrow().connections, 2);

    // Its other way is an old one, so it is asked about.
    let running = device(&[kex::DH_G14_SHA1]).start().await;
    let computer = Computer::new();
    let session = computer.connect(&running);
    let asked = next_question(&session).await;
    assert!(matches!(
        asked.question,
        Question::AllowOldAlgorithms { .. }
    ));
    give(&session, &asked, Answer::AllowOldAlgorithms).await;
    use_new_device(&session).await;

    // It has no other way.
    let running = device(&[]).start().await;
    let why = failure(&Computer::new().connect(&running)).await;
    assert!(why.contains("1024 bits"), "{why}");
    assert_eq!(running.seen.borrow().connections, 1);
}

#[tokio::test]
async fn exact_algorithms_can_be_set() {
    let device = Device::default().start().await;
    let mut computer = Computer::new();
    computer.settings.algorithms.ciphers = vec!["aes128-ctr".into()];
    computer.settings.algorithms.macs = vec!["hmac-sha2-512".into()];
    let session = computer.connect(&device);
    use_new_device(&session).await;
    let log = session.connection_log().join("\n");
    assert!(log.contains("aes128-ctr with hmac-sha2-512"), "{log}");

    computer.settings.algorithms.ciphers = vec!["aes128-cbc".into()];
    let why = failure(&computer.connect(&device)).await;
    assert!(why.contains("This connection's settings"), "{why}");

    computer.settings.algorithms.ciphers = vec!["rot13".into()];
    let why = failure(&computer.connect(&device)).await;
    assert!(why.contains("rot13"), "{why}");
    assert_eq!(device.seen.borrow().connections, 2);
}

/// Something that sends these bytes to everyone, and then only listens.
async fn recording(bytes: Vec<u8>) -> SshAddress {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            stream.write_all(&bytes).await.unwrap();
            // Until the app hangs up.
            tokio::spawn(async move { tokio::io::copy(&mut stream, &mut tokio::io::sink()).await });
        }
    });
    format!("{USER}@{address}").parse().unwrap()
}

fn string(text: &[u8]) -> Vec<u8> {
    [&u32::try_from(text.len()).unwrap().to_be_bytes(), text].concat()
}

/// A message as it is sent before encryption starts.
fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let padding = 4 + (8 - (body.len() + 10) % 8) % 8;
    let length = u32::try_from(2 + body.len() + padding).unwrap();
    let start = [&length.to_be_bytes()[..], &[padding as u8, kind]].concat();
    [&start, body, &vec![0; padding]].concat()
}

/// The version, and the list of algorithms.
fn hello(key_exchange: &str, host_key: &str, cipher: &str, mac: &str) -> Vec<u8> {
    let mut body = vec![0; 16];
    for list in [key_exchange, host_key, cipher, cipher, mac, mac] {
        body.extend(string(list.as_bytes()));
    }
    for list in ["none", "none", "", ""] {
        body.extend(string(list.as_bytes()));
    }
    body.extend([0; 5]);
    [b"SSH-2.0-Old\r\n".to_vec(), packet(20, &body)].concat()
}

#[tokio::test]
async fn a_device_that_needs_what_we_lack_is_not_asked_about() {
    let bytes = hello(
        "diffie-hellman-group1-sha1",
        "ssh-rsa",
        "blowfish-cbc,3des-cbc",
        "hmac-md5,hmac-sha1-96",
    );
    let computer = Computer::new();
    let session = computer.connect_to(recording(bytes).await);
    let why = failure(&session).await;
    assert_eq!(
        why,
        "This app doesn't have the MACs that the device needs\nIt offers only hmac-md5, \
         hmac-sha1-96. Turn on newer ones on the device, if it has any."
    );
    let log = session.connection_log();
    assert_eq!(**log.last().unwrap(), why.replace('\n', ". "));
    let log = log.join("\n");
    for expected in [
        "The device's version is SSH-2.0-Old",
        "We offer ciphers: chacha20-poly1305@openssh.com, ",
        "The device offers ciphers: blowfish-cbc, 3des-cbc",
        "The device offers key exchange: diffie-hellman-group1-sha1",
    ] {
        assert!(log.contains(expected), "{expected} is not in:\n{log}");
    }
}

#[tokio::test]
async fn a_host_key_that_is_too_short_is_explained() {
    // The signature is nonsense too, but no signature by such a key can be checked.
    let number = [&[0], &[0xc5; 96][..]].concat();
    let key = [string(b"ssh-rsa"), string(&[1, 0, 1]), string(&number)].concat();
    let signature = [string(b"rsa-sha2-256"), string(&[0x55; 96])].concat();
    let reply = [string(&key), string(&[9; 32]), string(&signature)].concat();
    let hello = hello(
        "curve25519-sha256",
        "rsa-sha2-256",
        "aes128-ctr",
        "hmac-sha2-256",
    );
    let bytes = [hello, packet(31, &reply)].concat();
    let why = failure(&Computer::new().connect_to(recording(bytes).await)).await;
    assert!(why.contains("only 768 bits"), "{why}");
}

#[tokio::test]
async fn something_other_than_ssh_2_is_explained() {
    for (says, expected) in [
        ("SSH-1.5-Old\r\n", "SSH version 1"),
        ("Too many users\r\n", "It said: Too many users"),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let computer = Computer::new();
        let session = computer.connect_to(address.parse().unwrap());
        let (mut stream, _) = within_limit("a connection", listener.accept())
            .await
            .unwrap();
        stream.write_all(says.as_bytes()).await.unwrap();
        // Only our side of it, so that the app's own greeting doesn't break the connection.
        stream.shutdown().await.unwrap();
        let why = failure(&session).await;
        assert!(why.contains(expected), "{why}");
    }
}

/// Real OpenSSH servers, each limited to one set of old algorithms. A question about the password
/// means that everything before it worked, encryption included.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn openssh_with_old_algorithms_asks_for_the_password() {
    const SSHD: &str = "/usr/sbin/sshd";
    // Without it there is nothing to test here. The build machines have it.
    if !std::path::Path::new(SSHD).exists() {
        assert!(std::env::var_os("CI").is_none(), "{SSHD} is missing");
        eprintln!("skipped, because {SSHD} is missing");
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    for (key_exchange, key, host_key, cipher, mac) in [
        (
            "diffie-hellman-group1-sha1",
            "rsa",
            "ssh-rsa",
            "3des-cbc",
            "hmac-sha1",
        ),
        (
            "diffie-hellman-group14-sha1",
            "dsa",
            "ssh-dss",
            "aes128-cbc",
            "hmac-sha1-etm@openssh.com",
        ),
        (
            "diffie-hellman-group-exchange-sha1",
            "rsa",
            "ssh-rsa",
            "aes256-cbc",
            "hmac-sha1",
        ),
    ] {
        let file = folder.path().join(host_key);
        if !file.exists() {
            let made = std::process::Command::new("ssh-keygen")
                .args(["-q", "-N", "", "-b", "1024", "-t", key, "-f"])
                .arg(&file)
                .status();
            assert!(made.unwrap().success());
        }
        let options = [
            format!("KexAlgorithms={key_exchange}"),
            format!("HostKeyAlgorithms={host_key}"),
            format!("Ciphers={cipher}"),
            format!("MACs={mac}"),
            "PasswordAuthentication=yes".into(),
        ];
        let sshd = |mode: &str| {
            let mut sshd = std::process::Command::new(SSHD);
            sshd.args([mode, "-f", "/dev/null", "-h"]).arg(&file);
            for option in &options {
                sshd.args(["-o", option]);
            }
            sshd
        };
        // As root, it also needs a folder that only its service makes.
        if !sshd("-t").status().unwrap().success() {
            assert!(std::env::var_os("CI").is_none(), "{SSHD} can't start");
            eprintln!("skipped, because {SSHD} can't start");
            return;
        }

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let session = Computer::allowing_old_algorithms()
            .connect_to(format!("{USER}@{address}").parse().unwrap());
        let (stream, _) = within_limit("a connection", listener.accept())
            .await
            .unwrap();
        let stream = stream.into_std().unwrap();
        stream.set_nonblocking(false).unwrap();
        let output = stream.try_clone().unwrap();
        // It serves this one connection and ends with it.
        let mut serving = sshd("-i")
            .stdin(std::os::fd::OwnedFd::from(stream))
            .stdout(std::os::fd::OwnedFd::from(output))
            .spawn()
            .unwrap();

        let asked = next_question(&session).await;
        assert!(matches!(asked.question, Question::NewHostKey { .. }));
        give(&session, &asked, Answer::TrustKey { save: false }).await;
        let asked = next_question(&session).await;
        assert!(matches!(asked.question, Question::Login(_)));
        let log = session.connection_log().join("\n");
        let used = format!("Using {key_exchange}, {host_key}, {cipher} with {mac}");
        assert!(log.contains(&used), "{log}");
        session.close();
        serving.wait().unwrap();
    }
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
    let computer = Computer::new();
    let session = computer.connect_to(address.to_string().parse().unwrap());
    let why = failure(&session).await;
    assert!(matches!(close_reason(&session).await, CloseReason::Lost(_)));
    assert_eq!(
        why,
        format!(
            "127.0.0.1 refused the connection\nCheck that port {} is right and turned on there.",
            address.port()
        )
    );
    let log = session.connection_log().join("\n");
    let line = format!("{address} refused the connection");
    assert!(log.contains(&line), "{log}");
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
