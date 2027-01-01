//! Byte streams to a device or shell.

mod address;
mod dial;
mod installed_shells;
mod known_hosts;
mod local_shell;
mod question;
mod runtime;
mod serial;
mod ssh;
mod stream;
mod telnet;

use std::sync::Arc;

use tokio::sync::{Notify, mpsc, oneshot, watch};

pub use address::{InvalidAddress, InvalidTelnetAddress, SshAddress, TelnetAddress};
pub use installed_shells::{InstalledShell, ShellNamed, installed_shells};
pub use known_hosts::{HostKeyChange, KeyInfo, KnownHosts};
pub use local_shell::LocalShell;
pub use question::{Answer, LoginPrompts, LogonValue, Prompt, Question, Secret};
pub use serial::{
    DataBits, FlowControl, Parity, Serial, SerialPort, SerialSettings, StopBits, serial_ports,
};
pub use ssh::{
    Access, Agent, AlgorithmKind, AlgorithmLists, Entry, Existing, FileError, Files, Forward,
    ForwardFrom, ForwardProgress, ForwardReports, ForwardState, ForwardTarget, Forwarder,
    InvalidForwardTarget, JumpHost, Kind, LoginKey, OldAlgorithm, Progress, RemoteItem, RemotePath,
    Ssh, SshSettings, Summary, Transfer, TransferState, shown,
};
pub use telnet::{Enter, Telnet};

/// The largest piece of output in one [`Event::Output`]. The session worker looks for commands
/// between pieces, so this is what keeps a slice of parsing to about 2 ms on a slow PC.
pub const MAX_OUTPUT: usize = 16 * 1024;

/// The terminal size a device is told about, in character cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowSize {
    pub columns: u16,
    pub rows: u16,
}

/// What a device is told about the kind of terminal, such as `vt220`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalName(pub String);

impl Default for TerminalName {
    fn default() -> Self {
        Self("xterm-256color".into())
    }
}

#[derive(Debug)]
pub enum Event {
    /// One step of connecting, for the connection log. Never a password.
    Log(String),
    /// The connection waits until this is answered. Dropping the sender refuses, and the
    /// connection drops the receiver when it no longer needs an answer.
    Question(Question, oneshot::Sender<Answer>),
    /// The same, from a jump host on the way to the device.
    JumpHostQuestion {
        /// Its [`JumpHost::id`].
        id: String,
        question: Question,
        answer: oneshot::Sender<Answer>,
    },
    /// Whether the device shows what is typed. Only sent if the protocol says so.
    DeviceEchoes(bool),
    /// The device is ready.
    Opened,
    /// The connection can forward ports. Comes after `Opened`.
    Forwarding(Forwarder),
    /// The connection can also be used for files. Whether the device has any isn't known yet.
    Files(Files),
    Output(Vec<u8>),
    /// Always the last event.
    Closed(CloseReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseReason {
    /// The shell ended by itself.
    Exited { code: u32 },
    /// The device closed the connection normally, without an exit code.
    Ended,
    /// It could not start, or the connection broke. With a line break in it, the first line is a
    /// heading that says what went wrong, and the second says what to do. The connection log has
    /// the rest.
    Failed(String),
    /// Like `Failed`, but the same connection may work later: the device can't be reached now, or
    /// the connection broke. A login that was tried and refused is never one of these, because
    /// trying it again and again can lock an account.
    Lost(String),
    /// The device's key is not the saved one. Nothing was sent to it.
    HostKeyChanged(Box<HostKeyChange>),
    /// Our side closed it.
    Requested,
    /// Nobody has asked for a connection yet.
    NotStarted,
}

/// What the session sends to the device, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Bytes(Vec<u8>),
    /// A break signal. Transports that have none ignore it.
    Break,
    /// The protocol's own message that does nothing, so that firewalls see the connection in use.
    /// Transports that have none ignore it.
    KeepAlive,
    /// Report when everything before this has left.
    Report(Sent),
}

/// Tells the session that its input has left, so that a paste can keep pace with the device.
#[derive(Clone, Debug, Default)]
pub struct Sent(Arc<Notify>);

impl Sent {
    pub fn report(&self) {
        self.0.notify_one();
    }

    /// Returns once it has been reported, also when that came first.
    pub async fn reported(&self) {
        self.0.notified().await;
    }
}

impl PartialEq for Sent {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Sent {}

/// The transport's ends of a session's queues.
pub struct Link {
    /// Bounded. When it is full, stop reading, so that the device slows down.
    pub events: mpsc::Sender<Event>,
    /// Keys, terminal replies and breaks. It never waits behind output.
    pub input: mpsc::UnboundedReceiver<Input>,
    /// The latest size. Its sender is dropped when the session wants the connection closed.
    pub size: watch::Receiver<WindowSize>,
}

/// Something that can connect a session to a device.
pub trait Transport: Send + 'static {
    /// Starts connecting and returns at once. Everything after that, including a failure to
    /// connect, is reported through `link.events`.
    fn start(self: Box<Self>, link: Link);
}

/// Connects to nothing, for a session that waits until somebody wants a connection.
pub struct Unconnected;

impl Transport for Unconnected {
    fn start(self: Box<Self>, link: Link) {
        // The queue is still empty, so there is room.
        let _ = link.events.try_send(Event::Closed(CloseReason::NotStarted));
    }
}

impl Transport for Box<dyn Transport> {
    fn start(self: Box<Self>, link: Link) {
        (*self).start(link);
    }
}
