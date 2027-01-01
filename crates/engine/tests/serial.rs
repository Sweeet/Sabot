//! Serial sessions on a simulated port. It has no break signal and no real speed, so those need a
//! console cable.

#![cfg(unix)]

mod common;

use std::io::{Read as _, Write as _};

use common::*;
use engine::{
    CloseReason, DataBits, FlowControl, Parity, Serial, SerialSettings, Session, Status, StopBits,
    create_terminal,
};
use portable_pty::{PtyPair, PtySize, native_pty_system};

fn simulated_port() -> (PtyPair, String) {
    let pty = native_pty_system().openpty(PtySize::default()).unwrap();
    let path = pty.master.tty_name().unwrap();
    (pty, path.to_str().unwrap().to_owned())
}

fn open(port: &str, mut settings: SerialSettings) -> Session {
    if cfg!(target_os = "macos") {
        // Simulated ports there refuse every speed. Zero leaves it alone.
        settings.baud_rate = 0;
    }
    let serial = Serial {
        port: port.into(),
        settings,
    };
    Session::open(serial, SIZE, create_terminal).unwrap()
}

async fn wait_for_failure(session: &Session) -> String {
    wait_for_status(session, |status| matches!(status, Status::Closed(_))).await;
    match &*session.status() {
        Status::Closed(CloseReason::Failed(reason) | CloseReason::Lost(reason)) => reason.clone(),
        status => panic!("unexpected status {status:?}"),
    }
}

#[tokio::test]
async fn a_console_session_works_until_the_cable_is_unplugged() {
    let (pty, port) = simulated_port();
    let session = open(&port, SerialSettings::default());
    wait_for_status(&session, |status| *status == Status::Open).await;

    session.send("show version\r").unwrap();
    let mut reader = pty.master.try_clone_reader().unwrap();
    let mut writer = pty.master.take_writer().unwrap();
    let mut received = [0; 13];
    reader.read_exact(&mut received).unwrap();
    // Exactly as typed: the system must not turn the return into something else.
    assert_eq!(&received, b"show version\r");
    writer.write_all(b"Router>").unwrap();
    wait_for_screen(&session, |screen| screen.lines[0] == "Router>").await;

    drop((reader, writer, pty));
    let reason = wait_for_failure(&session).await;
    assert!(reason.contains("was disconnected"), "{reason}");
    assert_eq!(session.screen().lines[0], "Router>");
}

#[tokio::test]
async fn a_large_paste_arrives_complete_while_output_floods_in() {
    let (pty, port) = simulated_port();
    let session = open(&port, SerialSettings::default());
    wait_for_status(&session, |status| *status == Status::Open).await;

    let paste: String = (0..5000).map(|i| format!("line {i}\r")).collect();
    session.send(paste.clone()).unwrap();
    let mut writer = pty.master.take_writer().unwrap();
    let flood = std::thread::spawn(move || {
        for i in 0..5000 {
            writer
                .write_all(format!("output {i}\r\n").as_bytes())
                .unwrap();
        }
        writer.write_all(b"done").unwrap();
        writer
    });
    let mut reader = pty.master.try_clone_reader().unwrap();
    let mut received = vec![0; paste.len()];
    let received = tokio::task::spawn_blocking(move || {
        reader.read_exact(&mut received).unwrap();
        received
    });
    let received = within_limit("the paste", received).await.unwrap();
    assert!(received == paste.as_bytes());
    wait_for_screen(&session, |s| s.lines.last().unwrap() == "done").await;
    let _writer = flood.join().unwrap();
}

#[tokio::test]
async fn closing_frees_the_port() {
    let (_pty, port) = simulated_port();
    let session = open(&port, SerialSettings::default());
    wait_for_status(&session, |status| *status == Status::Open).await;

    // While it is open, nobody else can use it.
    let second = open(&port, SerialSettings::default());
    let reason = wait_for_failure(&second).await;
    assert!(reason.contains("Could not open"), "{reason}");

    session.close();
    let reopened = async {
        loop {
            let session = open(&port, SerialSettings::default());
            wait_for_status(&session, |status| *status != Status::Connecting).await;
            if *session.status() == Status::Open {
                return;
            }
        }
    };
    within_limit("the port to be free", reopened).await;
}

#[tokio::test]
async fn other_settings_are_accepted() {
    let (_pty, port) = simulated_port();
    let settings = SerialSettings {
        baud_rate: 115_200,
        data_bits: DataBits::Eight,
        parity: Parity::None,
        stop_bits: StopBits::Two,
        flow_control: FlowControl::Software,
    };
    let session = open(&port, settings);
    wait_for_status(&session, |status| *status != Status::Connecting).await;
    assert_eq!(*session.status(), Status::Open);
}

#[tokio::test]
async fn a_wrong_port_says_which_ports_there_are() {
    for port in ["", "/dev/no-such-port"] {
        let session = open(port, SerialSettings::default());
        let reason = wait_for_failure(&session).await;
        assert!(reason.contains(port), "{reason}");
        assert!(
            reason.contains("on this computer") || reason.contains("This computer"),
            "{reason}"
        );
    }
}
