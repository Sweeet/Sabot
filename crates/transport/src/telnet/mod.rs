//! Telnet, on any port, also to devices that only send plain text.

mod protocol;

use std::collections::VecDeque;
use std::io::ErrorKind;

use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;

use crate::{
    CloseReason, Event, Input, Link, MAX_OUTPUT, Sent, TelnetAddress, TerminalName, Transport,
    dial, runtime,
};
pub use protocol::Enter;
use protocol::Protocol;

/// While more than this waits for a device that doesn't read, we take in no more keys. The same
/// amount of answers to Telnet commands stops us from reading more of them.
const MAX_OUTGOING: usize = 64 * 1024;

/// A Telnet connection to a device.
#[derive(Clone, Debug)]
pub struct Telnet {
    pub address: TelnetAddress,
    pub enter: Enter,
    pub terminal: TerminalName,
}

impl Transport for Telnet {
    fn start(self: Box<Self>, link: Link) {
        let runtime = match runtime::handle() {
            Ok(runtime) => runtime,
            Err(error) => {
                // The queue is still empty, so there is room.
                let failed = CloseReason::Failed(error.to_string());
                let _ = link.events.try_send(Event::Closed(failed));
                return;
            }
        };
        runtime.spawn(async move {
            let events = link.events.clone();
            let reason = self.run(link).await;
            // This fails when the session closed first and nobody is listening.
            let _ = events.send(Event::Closed(reason)).await;
        });
    }
}

impl Telnet {
    async fn run(self, link: Link) -> CloseReason {
        let TelnetAddress { host, port } = &self.address;
        let mut closing = link.size.clone();
        let session_closed = async { while closing.changed().await.is_ok() {} };
        let stream = tokio::select! {
            stream = dial::connect(host, *port, &link.events) => stream,
            () = session_closed => return CloseReason::Requested,
        };
        match stream {
            Ok(stream) => talk(stream, self, link).await,
            Err(error) => CloseReason::Failed(error),
        }
    }
}

/// One loop in which nothing waits for anything else: a device that doesn't read can't hold up
/// its output, and a session that is behind with output can't hold up keys.
async fn talk(mut stream: TcpStream, telnet: Telnet, link: Link) -> CloseReason {
    let Link {
        events,
        mut input,
        mut size,
    } = link;
    // Some devices send part of a Telnet command as urgent data, which would otherwise go missing.
    let _ = socket2::SockRef::from(&stream).set_out_of_band_inline(true);
    let (reader, mut writer) = stream.split();

    let mut protocol = Protocol::new(telnet.enter, telnet.terminal, *size.borrow_and_update());
    let mut buffer = vec![0; MAX_OUTPUT];
    let mut waiting = VecDeque::from([Event::Log("Connected".into()), Event::Opened]);
    let mut echoes = None;
    let mut answers = 0;
    let mut reports: Vec<Sent> = Vec::new();
    let (mut has_input, mut can_write) = (true, true);
    loop {
        if !can_write {
            // Whatever the device still sent, such as why it hung up, can be read.
            protocol.outgoing.clear();
        }
        if protocol.outgoing.is_empty() {
            answers = 0;
            reports.drain(..).for_each(|sent| sent.report());
        }
        let has_room = protocol.outgoing.len() < MAX_OUTGOING;
        tokio::select! {
            biased;
            changed = size.changed() => match changed {
                Ok(()) => protocol.resize(*size.borrow_and_update()),
                Err(_) => return CloseReason::Requested,
            },
            next = input.recv(), if has_input && has_room => match next {
                Some(Input::Bytes(bytes)) => protocol.send(&bytes),
                Some(Input::Break) => protocol.send_break(),
                Some(Input::KeepAlive) => protocol.send_no_operation(),
                Some(Input::Report(sent)) => reports.push(sent),
                None => has_input = false,
            },
            written = writer.write(&protocol.outgoing), if !protocol.outgoing.is_empty() => {
                match written {
                    Ok(count) => drop(protocol.outgoing.drain(..count)),
                    Err(_) => can_write = false,
                }
            }
            room = events.reserve(), if !waiting.is_empty() => match (room, waiting.pop_front()) {
                (Ok(room), Some(event)) => room.send(event),
                _ => return CloseReason::Requested,
            },
            // Not `read`: it takes a short read to mean that nothing is left. A read also stops
            // short at urgent data, and what follows would only appear with the next output.
            _ = reader.readable(), if waiting.is_empty() && answers < MAX_OUTGOING => match reader
                .try_read(&mut buffer)
            {
                Ok(0) => return CloseReason::Ended,
                Ok(count) => {
                    let before = protocol.outgoing.len();
                    let text = protocol.receive(&buffer[..count]);
                    answers += protocol.outgoing.len() - before;
                    waiting.extend(protocol.log.drain(..).map(Event::Log));
                    if protocol.device_echoes() != echoes {
                        echoes = protocol.device_echoes();
                        waiting.extend(echoes.map(Event::DeviceEchoes));
                    }
                    if !text.is_empty() {
                        waiting.push_back(Event::Output(text));
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                Err(error) => {
                    dial::log(&events, format!("The connection broke: {error}")).await;
                    return dial::connection_lost();
                }
            },
        }
    }
}
