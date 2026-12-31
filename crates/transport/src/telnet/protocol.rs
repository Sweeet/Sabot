//! The Telnet protocol, without a network. Bytes go in, and bytes for the other side come out.
//!
//! The device speaks first. Until it sends its first Telnet command, nothing is added or changed
//! in either direction, so a plain TL1 port only ever sees what the user types.

use std::ops::Index;

use crate::{TerminalName, WindowSize};

const SE: u8 = 240;
const NO_OPERATION: u8 = 241;
const BREAK: u8 = 243;
const SB: u8 = 250;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const DONT: u8 = 254;
const IAC: u8 = 255;

const BINARY: u8 = 0;
const ECHO: u8 = 1;
const GO_AHEAD: u8 = 3;
const TERMINAL_TYPE: u8 = 24;
const WINDOW_SIZE: u8 = 31;

/// Options we agree to when the device asks us to use them. We refuse all others.
const WE_CAN: [u8; 4] = [BINARY, GO_AHEAD, TERMINAL_TYPE, WINDOW_SIZE];
/// Options the device may use.
const DEVICE_MAY: [u8; 3] = [BINARY, ECHO, GO_AHEAD];

const IS: u8 = 0;
const SEND: u8 = 1;

/// The longest message about an option. After a longer one, the bytes were not Telnet after all.
const MAX_MESSAGE: usize = 1024;
/// Enough to see what a device asked for, however long it goes on.
const MAX_LOG: usize = 40;

/// What Enter sends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Enter {
    #[default]
    CarriageReturn,
    /// A carriage return and a line feed.
    WithLineFeed,
}

/// The options that are on, for one side of the connection.
struct Options([bool; 256]);

impl Index<u8> for Options {
    type Output = bool;

    fn index(&self, option: u8) -> &bool {
        &self.0[usize::from(option)]
    }
}

impl Options {
    /// Returns whether this changed anything.
    fn set(&mut self, option: u8, on: bool) -> bool {
        std::mem::replace(&mut self.0[usize::from(option)], on) != on
    }
}

enum State {
    Text,
    /// After a carriage return, which can have a filler byte behind it.
    CarriageReturn,
    Command,
    /// After WILL, WONT, DO or DONT.
    Option(u8),
    Message(Vec<u8>),
    /// After an IAC inside a message.
    MessageCommand(Vec<u8>),
}

pub(super) struct Protocol {
    enter: Enter,
    terminal: TerminalName,
    size: WindowSize,
    state: State,
    /// The device has sent a Telnet command, so it knows the protocol.
    negotiated: bool,
    ours: Options,
    device: Options,
    /// Bytes for the device.
    pub outgoing: Vec<u8>,
    /// Lines for the connection log.
    pub log: Vec<String>,
    logged: usize,
}

impl Protocol {
    pub fn new(enter: Enter, terminal: TerminalName, size: WindowSize) -> Self {
        Self {
            enter,
            terminal,
            size,
            state: State::Text,
            negotiated: false,
            ours: Options([false; 256]),
            device: Options([false; 256]),
            outgoing: Vec::new(),
            log: Vec::new(),
            logged: 0,
        }
    }

    /// Whether the device shows what is typed. `None` if it hasn't said anything.
    pub fn device_echoes(&self) -> Option<bool> {
        self.negotiated.then(|| self.device[ECHO])
    }

    /// Takes bytes from the device and returns the text in them.
    pub fn receive(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut text = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            self.state = match std::mem::replace(&mut self.state, State::Text) {
                State::Text => self.text(byte, &mut text),
                State::CarriageReturn => {
                    if byte == 0 && self.negotiated && !self.device[BINARY] {
                        State::Text
                    } else {
                        self.text(byte, &mut text)
                    }
                }
                State::Command => self.command(byte, &mut text),
                State::Option(verb) => {
                    self.option(verb, byte);
                    State::Text
                }
                State::Message(message) if byte == IAC => State::MessageCommand(message),
                State::Message(message) => add_to_message(message, byte),
                State::MessageCommand(message) if byte == IAC => add_to_message(message, byte),
                State::MessageCommand(message) => {
                    self.message(&message);
                    // Anything but the end is a mistake, but it does end the message.
                    if byte == SE {
                        State::Text
                    } else {
                        self.command(byte, &mut text)
                    }
                }
            };
        }
        text
    }

    fn text(&mut self, byte: u8, text: &mut Vec<u8>) -> State {
        if byte == IAC {
            return State::Command;
        }
        text.push(byte);
        if byte == b'\r' {
            State::CarriageReturn
        } else {
            State::Text
        }
    }

    fn command(&mut self, byte: u8, text: &mut Vec<u8>) -> State {
        match byte {
            IAC => text.push(IAC),
            WILL..=DONT => {
                self.negotiated = true;
                return State::Option(byte);
            }
            SB => return State::Message(Vec::new()),
            // The rest, such as "are you there" and "go ahead", needs nothing from us.
            _ => {}
        }
        State::Text
    }

    fn option(&mut self, verb: u8, option: u8) {
        let on = matches!(verb, WILL | DO);
        let (side, allowed, yes, no) = if matches!(verb, WILL | WONT) {
            (&mut self.device, &DEVICE_MAY[..], DO, DONT)
        } else {
            (&mut self.ours, &WE_CAN[..], WILL, WONT)
        };
        let agreed = on && allowed.contains(&option);
        // Answering only a change, or a request that we refuse, is what keeps both sides from
        // answering each other forever.
        let changed = side.set(option, agreed);
        let answer = (changed || on != agreed).then_some(if agreed { yes } else { no });
        self.add_to_log("Device", verb, option);
        if let Some(answer) = answer {
            self.outgoing.extend([IAC, answer, option]);
            self.add_to_log("We", answer, option);
        }
        if changed && agreed && verb == DO && option == WINDOW_SIZE {
            self.send_size();
        }
    }

    fn message(&mut self, message: &[u8]) {
        if message == [TERMINAL_TYPE, SEND] && self.ours[TERMINAL_TYPE] {
            self.outgoing.extend([IAC, SB, TERMINAL_TYPE, IS]);
            self.outgoing.extend(self.terminal.0.bytes());
            self.outgoing.extend([IAC, SE]);
        }
    }

    pub fn resize(&mut self, size: WindowSize) {
        if self.size != size {
            self.size = size;
            if self.ours[WINDOW_SIZE] {
                self.send_size();
            }
        }
    }

    fn send_size(&mut self) {
        self.outgoing.extend([IAC, SB, WINDOW_SIZE]);
        for length in [self.size.columns, self.size.rows] {
            for byte in length.to_be_bytes() {
                self.push(byte);
            }
        }
        self.outgoing.extend([IAC, SE]);
    }

    /// Adds typed or pasted bytes to `outgoing`.
    pub fn send(&mut self, bytes: &[u8]) {
        for (index, &byte) in bytes.iter().enumerate() {
            self.push(byte);
            if byte != b'\r' || bytes.get(index + 1) == Some(&b'\n') {
                continue;
            }
            if self.enter == Enter::WithLineFeed {
                self.outgoing.push(b'\n');
            } else if self.negotiated && !self.ours[BINARY] {
                // Telnet's own way to write a carriage return without a line feed. A strict
                // device would otherwise swallow the next key.
                self.outgoing.push(0);
            }
        }
    }

    /// Does nothing on a plain port, which would take the command for text.
    pub fn send_break(&mut self) {
        if self.negotiated {
            self.outgoing.extend([IAC, BREAK]);
        }
    }

    /// Keeps the connection in use. Like a break, it is only for devices that know Telnet.
    pub fn send_no_operation(&mut self) {
        if self.negotiated {
            self.outgoing.extend([IAC, NO_OPERATION]);
        }
    }

    fn push(&mut self, byte: u8) {
        self.outgoing.push(byte);
        if byte == IAC && self.negotiated {
            self.outgoing.push(IAC);
        }
    }

    fn add_to_log(&mut self, who: &str, verb: u8, option: u8) {
        self.logged += 1;
        if self.logged > MAX_LOG {
            return;
        }
        let verb = match verb {
            WILL => "will",
            WONT => "won't",
            DO => "do",
            _ => "don't",
        };
        let option = match option {
            BINARY => "binary".into(),
            ECHO => "echo".into(),
            GO_AHEAD => "suppress go-ahead".into(),
            TERMINAL_TYPE => "terminal type".into(),
            WINDOW_SIZE => "window size".into(),
            number => format!("option {number}"),
        };
        self.log.push(format!("{who}: {verb} {option}"));
    }
}

fn add_to_message(mut message: Vec<u8>, byte: u8) -> State {
    message.push(byte);
    if message.len() > MAX_MESSAGE {
        State::Text
    } else {
        State::Message(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: WindowSize = WindowSize {
        columns: 80,
        rows: 24,
    };

    fn protocol() -> Protocol {
        Protocol::new(Enter::default(), TerminalName("vt220".into()), SIZE)
    }

    fn sent(protocol: &mut Protocol) -> Vec<u8> {
        std::mem::take(&mut protocol.outgoing)
    }

    #[test]
    fn a_plain_port_gets_exactly_what_is_typed() {
        let mut protocol = protocol();
        assert_eq!(protocol.receive(b"\r\n;\r\0<"), b"\r\n;\r\0<");
        protocol.resize(WindowSize {
            columns: 132,
            rows: 43,
        });
        protocol.send_break();
        protocol.send_no_operation();
        protocol.send(b"RTRV-HDR:::1;\r\xff");
        assert_eq!(sent(&mut protocol), b"RTRV-HDR:::1;\r\xff");
        assert_eq!(protocol.device_echoes(), None);
        assert!(protocol.log.is_empty());
    }

    #[test]
    fn enter_can_add_a_line_feed() {
        let mut protocol = Protocol::new(Enter::WithLineFeed, TerminalName::default(), SIZE);
        protocol.send(b"a\rb\r\nc\n");
        assert_eq!(sent(&mut protocol), b"a\r\nb\r\nc\n");
    }

    #[test]
    fn keepalives_need_a_device_that_knows_telnet() {
        let mut protocol = protocol();
        protocol.receive(&[IAC, WONT, ECHO]);
        sent(&mut protocol);
        protocol.send_no_operation();
        assert_eq!(sent(&mut protocol), [IAC, NO_OPERATION]);
    }

    /// What a Cisco router sends first, and then what a login needs.
    const LOGIN: &[u8] = &[
        IAC,
        WILL,
        ECHO,
        IAC,
        WILL,
        GO_AHEAD,
        IAC,
        DO,
        TERMINAL_TYPE,
        IAC,
        DO,
        WINDOW_SIZE,
        b'h',
        b'i',
        IAC,
        SB,
        TERMINAL_TYPE,
        SEND,
        IAC,
        SE,
        b'!',
    ];

    fn login_answer() -> Vec<u8> {
        let mut answer = vec![
            IAC,
            DO,
            ECHO,
            IAC,
            DO,
            GO_AHEAD,
            IAC,
            WILL,
            TERMINAL_TYPE,
            IAC,
            WILL,
            WINDOW_SIZE,
            IAC,
            SB,
            WINDOW_SIZE,
            0,
            80,
            0,
            24,
            IAC,
            SE,
            IAC,
            SB,
            TERMINAL_TYPE,
            IS,
        ];
        answer.extend(b"vt220");
        answer.extend([IAC, SE]);
        answer
    }

    #[test]
    fn negotiates_a_login_however_it_is_split() {
        for size in 1..=LOGIN.len() {
            let mut protocol = protocol();
            let pieces = LOGIN.chunks(size);
            let text: Vec<u8> = pieces.flat_map(|piece| protocol.receive(piece)).collect();
            assert_eq!(text, b"hi!", "in pieces of {size}");
            assert_eq!(sent(&mut protocol), login_answer(), "in pieces of {size}");
            assert_eq!(protocol.device_echoes(), Some(true));
        }
    }

    #[test]
    fn answers_only_changes_and_refusals() {
        let mut protocol = protocol();
        // Off already, so there is nothing to say.
        protocol.receive(&[IAC, WONT, ECHO, IAC, DONT, WINDOW_SIZE, IAC, WONT, 99]);
        assert_eq!(sent(&mut protocol), []);
        assert_eq!(protocol.device_echoes(), Some(false));

        // We never echo for the device, and don't know option 99.
        protocol.receive(&[IAC, DO, ECHO, IAC, WILL, 99]);
        assert_eq!(sent(&mut protocol), [IAC, WONT, ECHO, IAC, DONT, 99]);

        protocol.receive(&[IAC, WILL, ECHO, IAC, WILL, ECHO]);
        assert_eq!(sent(&mut protocol), [IAC, DO, ECHO]);
        protocol.receive(&[IAC, WONT, ECHO, IAC, WONT, ECHO]);
        assert_eq!(sent(&mut protocol), [IAC, DONT, ECHO]);
        assert_eq!(protocol.device_echoes(), Some(false));
    }

    #[test]
    fn escapes_what_telnet_would_misread() {
        let mut protocol = protocol();
        protocol.receive(&[IAC, DO, WINDOW_SIZE]);
        sent(&mut protocol);

        protocol.send(b"\xff\r\r\n");
        assert_eq!(sent(&mut protocol), b"\xff\xff\r\0\r\n");
        protocol.resize(WindowSize {
            columns: 255,
            rows: 24,
        });
        let size = [IAC, SB, WINDOW_SIZE, 0, 255, 255, 0, 24, IAC, SE];
        assert_eq!(sent(&mut protocol), size);
        protocol.resize(WindowSize {
            columns: 255,
            rows: 24,
        });
        assert_eq!(sent(&mut protocol), []);

        assert_eq!(protocol.receive(b"a\xff\xffb\r\0\n\r"), b"a\xffb\r\n\r");
        assert_eq!(protocol.receive(b"\0\0"), b"\0");
    }

    #[test]
    fn binary_mode_leaves_bytes_alone() {
        let mut protocol = protocol();
        protocol.receive(&[IAC, DO, BINARY, IAC, WILL, BINARY]);
        assert_eq!(sent(&mut protocol), [IAC, WILL, BINARY, IAC, DO, BINARY]);
        protocol.send(b"\r");
        assert_eq!(sent(&mut protocol), b"\r");
        assert_eq!(protocol.receive(b"\r\0"), b"\r\0");
    }

    #[test]
    fn other_commands_and_messages_are_skipped() {
        let mut protocol = protocol();
        let text = protocol.receive(b"a\xff\xf9b\xff\xf6c\xff\xfa\x63\xff\xff!\xff\xf0d");
        assert_eq!(text, b"abcd");
        // Asked before we agreed to it.
        protocol.receive(&[IAC, SB, TERMINAL_TYPE, SEND, IAC, SE]);
        assert_eq!(sent(&mut protocol), []);
    }

    #[test]
    fn a_message_without_an_end_does_not_hide_output_forever() {
        let mut protocol = protocol();
        protocol.receive(&[IAC, SB]);
        protocol.receive(&[b'x'; MAX_MESSAGE + 1]);
        assert_eq!(protocol.receive(b"back"), b"back");
    }

    #[test]
    fn the_log_stays_short() {
        let mut protocol = protocol();
        protocol.receive(&[IAC, DO, 99].repeat(1000));
        assert_eq!(
            protocol.log[..2],
            ["Device: do option 99", "We: won't option 99"]
        );
        assert_eq!(protocol.log.len(), MAX_LOG);
    }
}
