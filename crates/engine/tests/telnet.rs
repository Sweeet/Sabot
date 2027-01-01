//! Telnet over a real connection, against small test devices. Task 1.4's "Done when" is the first:
//! a TL1 login on a port that doesn't echo.

mod common;

use common::*;
use engine::{
    CloseReason, Enter, LocalEcho, Session, Size, Status, Telnet, TelnetAddress, TerminalName,
    create_terminal,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

const WILL_ECHO: &[u8] = b"\xff\xfb\x01";
const WONT_ECHO: &[u8] = b"\xff\xfc\x01";
const DO_ECHO: &[u8] = b"\xff\xfd\x01";
const DO_WINDOW_SIZE: &[u8] = b"\xff\xfd\x1f";

/// Opens a session to a port on this computer, and returns the device's end too.
async fn open(host: &str, enter: Enter) -> (Session, TcpStream) {
    let listener = TcpListener::bind((host, 0)).await.unwrap();
    let address = TelnetAddress {
        host: host.into(),
        port: listener.local_addr().unwrap().port(),
    };
    let telnet = Telnet {
        address,
        enter,
        terminal: TerminalName("vt220".into()),
        jump: None,
    };
    let session = Session::open(telnet, SIZE, create_terminal).unwrap();
    let (device, _) = within_limit("a connection", listener.accept())
        .await
        .unwrap();
    wait_for_status(&session, |status| *status == Status::Open).await;
    (session, device)
}

async fn expect(device: &mut TcpStream, expected: &[u8]) {
    let mut received = vec![0; expected.len()];
    within_limit("bytes from the session", device.read_exact(&mut received))
        .await
        .unwrap();
    assert_eq!(received, expected);
}

/// Types one key at a time, as the window does.
fn type_keys(session: &Session, keys: &str) {
    for key in keys.chars() {
        session.send(key.to_string()).unwrap();
    }
}

async fn wait_for_line(session: &Session, line: &str) {
    wait_for_screen(session, |screen| screen.lines.iter().any(|l| l == line)).await;
}

async fn wait_for_echo(session: &Session, echoes: bool) {
    let mut changes = session.changes();
    within_limit("local echo to change", async {
        while session.echoes_locally() != echoes {
            changes.changed().await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_tl1_login_works_on_a_port_that_does_not_echo() {
    let (session, mut device) = open("127.0.0.1", Enter::default()).await;
    session.set_local_echo(LocalEcho::On);
    wait_for_echo(&session, true).await;

    // The very first bytes the device gets are the ones typed here, so nothing was negotiated.
    let login = "ACT-USER::TEST:1::SECRET;";
    type_keys(&session, "ACT-USEX\x7fR::TEST:1::SECRET;");
    expect(&mut device, b"ACT-USEX\x7fR::TEST:1::SECRET;").await;
    let reply = "\r\n\n   NODE1 26-01-01 00:00:00\r\nM  1 COMPLD\r\n;\r\n< ";
    device.write_all(reply.as_bytes()).await.unwrap();
    wait_for_line(&session, "M  1 COMPLD").await;
    wait_for_line(&session, "<").await;
    let screen = session.screen();
    assert_eq!(screen.lines[0], login);
    assert_eq!(screen.lines[2], "   NODE1 26-01-01 00:00:00");

    type_keys(&session, "RTRV-HDR:::2;\r");
    expect(&mut device, b"RTRV-HDR:::2;\r").await;
    wait_for_line(&session, "< RTRV-HDR:::2;").await;
}

#[tokio::test]
async fn ipv6_works() {
    // The cloud environment has no IPv6. The automated builds do, so there it must work.
    if std::env::var_os("CI").is_none() && TcpListener::bind(("::1", 0)).await.is_err() {
        eprintln!("skipped: no IPv6 here");
        return;
    }
    let (session, mut device) = open("::1", Enter::default()).await;
    device.write_all(b"hello").await.unwrap();
    wait_for_line(&session, "hello").await;
    let log = session.connection_log();
    assert!(log[0].starts_with("Connecting to [::1]:"), "{log:?}");
}

#[tokio::test]
async fn automatic_echo_follows_the_device() {
    let (session, mut device) = open("127.0.0.1", Enter::default()).await;
    type_keys(&session, "a");
    expect(&mut device, b"a").await;
    assert!(!session.echoes_locally());

    // It negotiates, and says nothing about echo.
    device.write_all(DO_WINDOW_SIZE).await.unwrap();
    wait_for_echo(&session, true).await;
    type_keys(&session, "user\r");
    wait_for_line(&session, "user").await;

    // Some devices switch echo on only to hide a password.
    device.write_all(WILL_ECHO).await.unwrap();
    wait_for_echo(&session, false).await;
    type_keys(&session, "hidden\r");
    device.write_all(WONT_ECHO).await.unwrap();
    wait_for_echo(&session, true).await;
    type_keys(&session, "shown");
    wait_for_line(&session, "shown").await;
    assert!(!session.screen().lines.concat().contains("hidden"));

    // The user can overrule it.
    session.set_local_echo(LocalEcho::Off);
    wait_for_echo(&session, false).await;
}

#[tokio::test]
async fn passwords_are_not_echoed() {
    let (session, mut device) = open("127.0.0.1", Enter::default()).await;
    session.set_local_echo(LocalEcho::On);
    device.write_all(b"login: ").await.unwrap();
    wait_for_line(&session, "login:").await;
    type_keys(&session, "joe\r");
    wait_for_line(&session, "login: joe").await;
    device.write_all(b"Password: ").await.unwrap();
    wait_for_line(&session, "Password:").await;
    type_keys(&session, "se\x7f");
    // An alarm in the middle of it doesn't bring it back.
    device.write_all(b"\r\nalarm\r\n").await.unwrap();
    wait_for_line(&session, "alarm").await;
    type_keys(&session, "cret\r> visible");
    wait_for_screen(&session, |s| s.lines.iter().any(|l| l == "> visible")).await;
    let lines = session.screen().lines.join("|");
    assert!(!lines.contains("se") && !lines.contains("cret"), "{lines}");
    expect(&mut device, b"joe\rse\x7fcret\r> visible").await;
}

#[tokio::test]
async fn negotiates_and_sends_sizes_and_breaks() {
    let (session, mut device) = open("127.0.0.1", Enter::default()).await;
    device
        .write_all(&[WILL_ECHO, DO_WINDOW_SIZE].concat())
        .await
        .unwrap();
    expect(&mut device, DO_ECHO).await;
    expect(&mut device, b"\xff\xfb\x1f\xff\xfa\x1f\0\x50\0\x18\xff\xf0").await;
    session.resize(Size {
        columns: 132,
        rows: 43,
    });
    expect(&mut device, b"\xff\xfa\x1f\0\x84\0\x2b\xff\xf0").await;
    type_keys(&session, "\r");
    session.send_break().unwrap();
    type_keys(&session, "x");
    expect(&mut device, b"\r\0\xff\xf3x").await;
    // The log comes through the session, which can be behind the answers.
    let mut changes = session.changes();
    let logged = |line: &str| session.connection_log().iter().any(|l| &**l == line);
    within_limit("the log", async {
        while !logged("Device: will echo") {
            changes.changed().await;
        }
    })
    .await;
}

#[tokio::test]
async fn the_device_is_told_which_terminal_this_is() {
    let (_session, mut device) = open("127.0.0.1", Enter::default()).await;
    // Do use the terminal type, then send it.
    let ask = b"\xff\xfd\x18\xff\xfa\x18\x01\xff\xf0";
    device.write_all(ask).await.unwrap();
    expect(&mut device, b"\xff\xfb\x18\xff\xfa\x18\0vt220\xff\xf0").await;
}

#[tokio::test]
async fn enter_can_add_a_line_feed() {
    let (session, mut device) = open("127.0.0.1", Enter::WithLineFeed).await;
    type_keys(&session, "a\r");
    expect(&mut device, b"a\r\n").await;
}

/// Telnet servers mark the end of flushed output this way after Ctrl+C.
#[tokio::test]
async fn urgent_data_loses_nothing() {
    let (session, mut device) = open("127.0.0.1", Enter::default()).await;
    device.write_all(b"one \xff").await.unwrap();
    let device_socket = socket2::SockRef::from(&device);
    device_socket.send_out_of_band(b"\xf2").unwrap();
    device.write_all(b"two").await.unwrap();
    wait_for_line(&session, "one two").await;
}

#[tokio::test]
async fn a_device_that_does_not_read_still_shows_output() {
    let (session, mut device) = open("127.0.0.1", Enter::default()).await;
    // Far more than the network takes in while nobody reads.
    session.send(vec![b'x'; 20_000_000]).unwrap();
    session.send("more").unwrap();
    device.write_all(b"still here").await.unwrap();
    wait_for_line(&session, "still here").await;
    session.close();
    let closed = Status::Closed(CloseReason::Requested);
    wait_for_status(&session, |status| *status == closed).await;
}

#[tokio::test]
async fn says_how_it_ended() {
    let (session, mut device) = open("127.0.0.1", Enter::default()).await;
    device.write_all(b"bye").await.unwrap();
    drop(device);
    let ended = Status::Closed(CloseReason::Ended);
    wait_for_status(&session, |status| *status == ended).await;
    assert_eq!(session.screen().lines[0], "bye");

    // Nothing listens on a port that was just given back.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    drop(listener);
    let telnet = Telnet {
        address: address.parse().unwrap(),
        enter: Enter::default(),
        terminal: TerminalName::default(),
        jump: None,
    };
    let session = Session::open(telnet, SIZE, create_terminal).unwrap();
    wait_for_status(&session, |status| match status {
        Status::Closed(CloseReason::Lost(why)) => why.contains("refused"),
        _ => false,
    })
    .await;
}

#[tokio::test]
async fn closing_the_session_hangs_up() {
    let (session, mut device) = open("127.0.0.1", Enter::default()).await;
    drop(session);
    let mut rest = Vec::new();
    within_limit("the end", device.read_to_end(&mut rest))
        .await
        .unwrap();
    assert_eq!(rest, b"");
}
