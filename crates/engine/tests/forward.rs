//! Port forwarding through a session, with a device that forwards for real on this computer.

mod common;
#[path = "common/file_server.rs"]
mod file_server;
#[path = "common/ssh_server.rs"]
mod ssh_server;

use std::fs;
use std::io::ErrorKind;
use std::net::SocketAddr;

use common::*;
use engine::{
    Forward, ForwardFrom, ForwardState, ForwardTarget, KnownHosts, Session, SessionForward, Ssh,
    SshSettings, Status, TerminalName, create_terminal,
};
use ssh_server::*;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

struct Setup {
    device: Running,
    session: Session,
    ssh: Ssh,
    _folder: TempDir,
}

impl Setup {
    /// Connected to a device that asks for no login.
    async fn new(device: Device) -> Self {
        let device = Device {
            no_login: true,
            ..device
        };
        let key = device.keys[0].public_key().to_openssh().unwrap();
        let device = device.start().await;
        let folder = tempfile::tempdir().unwrap();
        let known_hosts = KnownHosts {
            ours: folder.path().join("known_hosts"),
            openssh: None,
        };
        let port = device.address.port();
        fs::write(&known_hosts.ours, format!("[127.0.0.1]:{port} {key}\n")).unwrap();
        let ssh = Ssh {
            address: format!("{USER}@{}", device.address).parse().unwrap(),
            known_hosts,
            settings: SshSettings::default(),
            agents: vec![],
            terminal: TerminalName::default(),
            files_only: false,
            jump: None,
        };
        let session = Session::open(ssh.clone(), SIZE, create_terminal).unwrap();
        wait_for_status(&session, |status| *status == Status::Open).await;
        Self {
            device,
            session,
            ssh,
            _folder: folder,
        }
    }

    async fn wait_for(
        &self,
        id: u64,
        what: &str,
        matches: impl Fn(&SessionForward) -> bool,
    ) -> SessionForward {
        let mut changes = self.session.changes();
        within_limit(what, async {
            loop {
                let forwards = self.session.forwards();
                if let Some(forward) = forwards.iter().find(|known| known.id == id)
                    && matches(forward)
                {
                    return forward.clone();
                }
                assert!(changes.changed().await, "the session worker stopped");
            }
        })
        .await
    }

    /// The port it listens on.
    async fn listening(&self, id: u64) -> u16 {
        let is_listening = |known: &SessionForward| {
            if let ForwardState::Failed(why) = &known.progress.state {
                panic!("{why}");
            }
            matches!(known.progress.state, ForwardState::Listening { .. })
        };
        let forward = self.wait_for(id, "the port", is_listening).await;
        match forward.progress.state {
            ForwardState::Listening { port } => port,
            _ => unreachable!(),
        }
    }

    async fn failure(&self, id: u64) -> String {
        let has_failed =
            |known: &SessionForward| matches!(known.progress.state, ForwardState::Failed(_));
        let forward = self.wait_for(id, "a failure", has_failed).await;
        match forward.progress.state {
            ForwardState::Failed(why) => why,
            _ => unreachable!(),
        }
    }

    async fn device_sees(&self, what: &str, matches: impl Fn(&Seen) -> bool) {
        let mut seen = self.device.seen.clone();
        within_limit(what, seen.wait_for(|seen| matches(seen)))
            .await
            .unwrap();
    }
}

fn forward(from: ForwardFrom, port: u16, target: SocketAddr) -> Forward {
    Forward {
        from,
        port,
        shared: false,
        target: target.to_string().parse::<ForwardTarget>().unwrap(),
    }
}

async fn listener() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

/// Nothing listens there.
async fn free_address() -> SocketAddr {
    listener().await.1
}

/// Plays a web server: reads to the end of the request, answers, and hangs up.
async fn web_server(page: Vec<u8>) -> SocketAddr {
    let (listener, address) = listener().await;
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let page = page.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    if stream.read_buf(&mut request).await.unwrap() == 0 {
                        return;
                    }
                }
                let _ = stream.write_all(&page).await;
            });
        }
    });
    address
}

async fn get(port: u16) -> Vec<u8> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(b"GET / HTTP/1.0\r\n\r\n").await.unwrap();
    let mut page = Vec::new();
    within_limit("the page", stream.read_to_end(&mut page))
        .await
        .unwrap();
    page
}

async fn is_refused(port: u16) -> bool {
    match TcpStream::connect(("127.0.0.1", port)).await {
        Ok(_) => false,
        Err(error) => error.kind() == ErrorKind::ConnectionRefused,
    }
}

/// Larger than a channel's window, so that it has to be refilled.
fn large_page() -> Vec<u8> {
    (0..5_000_000_u32).map(|n| (n % 251) as u8).collect()
}

#[tokio::test]
async fn a_page_behind_the_device_opens_here() {
    let setup = Setup::new(Device::default()).await;
    let page = large_page();
    let server = web_server(page.clone()).await;
    let id = setup
        .session
        .add_forward(forward(ForwardFrom::Here, 0, server));
    let port = setup.listening(id).await;
    let (first, second, third) = tokio::join!(get(port), get(port), get(port));
    assert!(first == page && second == page && third == page);
    let done = |known: &SessionForward| known.progress.connections == 0;
    let forward = setup.wait_for(id, "the connections to end", done).await;
    assert_eq!(forward.progress.problem, None);
    setup
        .device_sees("no open channels", |seen| seen.forwarded == 0)
        .await;
}

#[tokio::test]
async fn a_page_here_opens_on_the_device() {
    let setup = Setup::new(Device::default()).await;
    let page = large_page();
    let server = web_server(page.clone()).await;
    for port in [0, free_address().await.port()] {
        let id = setup
            .session
            .add_forward(forward(ForwardFrom::Device, port, server));
        let listening = setup.listening(id).await;
        assert!(port == 0 || listening == port);
        assert!(get(listening).await == page);
        setup.session.remove_forward(id);
        setup
            .device_sees("the port to close", |seen| seen.listening.is_empty())
            .await;
        assert!(is_refused(listening).await);
    }
}

#[tokio::test]
async fn one_direction_can_end_before_the_other() {
    let setup = Setup::new(Device::default()).await;
    let (server, address) = listener().await;
    let id = setup
        .session
        .add_forward(forward(ForwardFrom::Here, 0, address));
    let mut here = TcpStream::connect(("127.0.0.1", setup.listening(id).await))
        .await
        .unwrap();
    let (mut there, _) = within_limit("the connection", server.accept())
        .await
        .unwrap();
    here.write_all(b"question").await.unwrap();
    here.shutdown().await.unwrap();
    let mut question = String::new();
    within_limit("the question", there.read_to_string(&mut question))
        .await
        .unwrap();
    there.write_all(b"answer").await.unwrap();
    drop(there);
    let mut answer = String::new();
    within_limit("the answer", here.read_to_string(&mut answer))
        .await
        .unwrap();
    assert_eq!((&*question, &*answer), ("question", "answer"));
}

#[tokio::test]
async fn a_connection_that_nobody_reads_does_not_hold_up_the_terminal() {
    let setup = Setup::new(Device::default()).await;
    // Neither end reads what the other one sends.
    let (server, address) = listener().await;
    let id = setup
        .session
        .add_forward(forward(ForwardFrom::Here, 0, address));
    let port = setup.listening(id).await;
    let here = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (there, _) = within_limit("the connection", server.accept())
        .await
        .unwrap();
    for stream in [&here, &there] {
        let mut sent = 0;
        // Until nothing has moved for a moment.
        while let Ok(ready) =
            tokio::time::timeout(std::time::Duration::from_millis(500), stream.writable()).await
        {
            ready.unwrap();
            sent += stream.try_write(&[0; 65536]).unwrap_or(0);
        }
        assert!(sent > 2_000_000, "only {sent} bytes fit");
    }
    let mut output = setup.session.subscribe();
    setup.session.send("still here").unwrap();
    wait_for_text(&mut output, "still here").await;
}

#[tokio::test]
async fn removing_a_forward_ends_its_connections_and_frees_its_port() {
    let setup = Setup::new(Device::default()).await;
    let (server, address) = listener().await;
    let port = free_address().await.port();
    let wanted = forward(ForwardFrom::Here, port, address);
    let first = setup.session.add_forward(wanted.clone());
    setup.listening(first).await;
    let mut here = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (mut there, _) = within_limit("the connection", server.accept())
        .await
        .unwrap();
    let busy = |known: &SessionForward| known.progress.connections == 1;
    setup.wait_for(first, "the count", busy).await;

    setup.session.remove_forward(first);
    // At once, on the same port.
    let second = setup.session.add_forward(wanted);
    assert_ne!(first, second);
    assert_eq!(setup.listening(second).await, port);
    let ended = within_limit("the end", here.read(&mut [0; 8])).await;
    assert!(matches!(ended, Ok(0) | Err(_)));
    // The device was told too.
    let ended = within_limit("the end at the target", there.read(&mut [0; 8])).await;
    assert!(matches!(ended, Ok(0) | Err(_)));
    drop(there);
    setup
        .device_sees("no open channels", |seen| seen.forwarded == 0)
        .await;
    assert_eq!(setup.session.forwards().len(), 1);
}

#[tokio::test]
async fn forwards_come_back_with_the_connection() {
    let setup = Setup::new(Device::default()).await;
    let server = web_server(b"page".to_vec()).await;
    let port = free_address().await.port();
    let id = setup
        .session
        .add_forward(forward(ForwardFrom::Here, port, server));
    setup.listening(id).await;
    setup.session.close();
    let is_waiting = |known: &SessionForward| known.progress.state == ForwardState::Waiting;
    setup.wait_for(id, "the end", is_waiting).await;
    within_limit("the port to close", async {
        while !is_refused(port).await {
            tokio::task::yield_now().await;
        }
    })
    .await;
    // Added while there is no connection.
    let other = setup
        .session
        .add_forward(forward(ForwardFrom::Device, 0, server));
    setup.session.connect_again(setup.ssh.clone());
    assert_eq!(setup.listening(id).await, port);
    assert_eq!(get(port).await, b"page");
    assert_eq!(get(setup.listening(other).await).await, b"page");
}

#[tokio::test]
async fn failures_say_what_to_do() {
    let setup = Setup::new(Device::default()).await;
    let (taken, address) = listener().await;
    let port = address.port();
    for (from, expected) in [
        (
            ForwardFrom::Here,
            format!("Port {port} is already in use on this computer. Choose another one."),
        ),
        (
            ForwardFrom::Device,
            format!(
                "The device refused to open port {port}. It may be in use there, or port \
                 forwarding may be off."
            ),
        ),
    ] {
        let id = setup.session.add_forward(forward(from, port, address));
        assert_eq!(setup.failure(id).await, expected);
    }
    // It works after the port is free.
    let id = setup.session.forwards()[0].id;
    drop(taken);
    setup.session.restart_forward(id);
    let is_listening =
        |known: &SessionForward| known.progress.state == ForwardState::Listening { port };
    setup.wait_for(id, "the port", is_listening).await;
}

#[tokio::test]
async fn a_target_that_cannot_be_reached_is_reported_until_one_can() {
    let setup = Setup::new(Device::default()).await;
    let target = free_address().await;
    for (from, who) in [
        (ForwardFrom::Here, "The device"),
        (ForwardFrom::Device, "This computer"),
    ] {
        let id = setup.session.add_forward(forward(from, 0, target));
        let port = setup.listening(id).await;
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let ended = within_limit("the end", stream.read(&mut [0; 8])).await;
        assert!(matches!(ended, Ok(0) | Err(_)));
        let has_problem = |known: &SessionForward| known.progress.problem.is_some();
        let forward = setup.wait_for(id, "the problem", has_problem).await;
        let expected = format!("{who} could not connect to {target}.");
        assert_eq!(forward.progress.problem, Some(expected));

        let server = TcpListener::bind(target).await.unwrap();
        let _stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let _accepted = within_limit("the connection", server.accept()).await;
        let is_fine = |known: &SessionForward| known.progress.problem.is_none();
        setup.wait_for(id, "the problem to go", is_fine).await;
    }
}

#[tokio::test]
async fn a_device_that_does_not_forward_says_so() {
    let setup = Setup::new(Device {
        forwards: false,
        ..Device::default()
    })
    .await;
    let target = free_address().await;
    let id = setup
        .session
        .add_forward(forward(ForwardFrom::Device, 0, target));
    assert_eq!(
        setup.failure(id).await,
        "The device refused. It may not allow port forwarding."
    );
    let id = setup
        .session
        .add_forward(forward(ForwardFrom::Here, 0, target));
    let port = setup.listening(id).await;
    let _stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let has_problem = |known: &SessionForward| known.progress.problem.is_some();
    let forward = setup.wait_for(id, "the problem", has_problem).await;
    let expected = format!("The device doesn't allow forwarding to {target}.");
    assert_eq!(forward.progress.problem, Some(expected));
}
