//! Sessions and the command API. Never depends on GPUI and works with no window open.
//!
//! Everything that drives a session goes through [`Session`]: the window now, and scripts and
//! workflows later. Nothing here blocks except [`Output::recv`] and [`Changes::changed`], which
//! are async and run on any executor.

mod echo;
mod worker;

use std::fmt;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use arc_swap::{ArcSwap, ArcSwapOption};
use tokio::sync::{mpsc, watch};

pub use echo::LocalEcho;
pub use transport::{
    AlgorithmKind, AlgorithmLists, Answer, CloseReason, DataBits, Enter, Event, FlowControl,
    HostKeyChange, Input, InstalledShell, InvalidAddress, InvalidTelnetAddress, KeyInfo,
    KnownHosts, Link, LocalShell, LoginPrompts, MAX_OUTPUT, OldAlgorithm, Parity, Prompt, Question,
    Secret, Serial, SerialPort, SerialSettings, ShellNamed, Ssh, SshAddress, SshSettings, StopBits,
    Telnet, TelnetAddress, Transport, WindowSize, installed_shells, serial_ports,
};
pub use vt::{
    BaseColors, Cursor, CursorShape, HISTORY_LINES, Modes, MouseEncoding, MouseEvents, Rgb, Run,
    Screen, Scroll, Size, Style, Terminal, Underline, create_terminal,
};

use worker::{Command, Worker};

/// Pieces of device output that may wait for the terminal, up to `MAX_OUTPUT` bytes each. When
/// they are all in use, the device has to wait.
const OUTPUT_QUEUE: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Connecting,
    Open,
    Closed(CloseReason),
}

/// The session has ended, so there is nothing to send to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionClosed;

impl fmt::Display for SessionClosed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the session is closed")
    }
}

impl std::error::Error for SessionClosed {}

/// The question was answered already or is no longer asked, or the answer doesn't fit it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotAsked;

impl fmt::Display for NotAsked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the session is not asking for this answer")
    }
}

impl std::error::Error for NotAsked {}

/// Something the connection needs to know before it can go on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingQuestion {
    /// Differs for every question in a session, so a late answer can't reach the next one.
    pub id: u64,
    pub question: Question,
}

/// A handle to one session. Clones share the session, and dropping the last one closes it.
#[derive(Clone)]
pub struct Session {
    input: mpsc::UnboundedSender<Input>,
    commands: mpsc::UnboundedSender<Command>,
    view: Arc<View>,
    changes: watch::Receiver<()>,
}

/// What the worker last published. Swapped whole, so readers never wait on a lock.
struct View {
    screen: ArcSwap<Screen>,
    status: ArcSwap<Status>,
    question: ArcSwapOption<PendingQuestion>,
    log: ArcSwap<Vec<Arc<str>>>,
    echoes: AtomicBool,
}

impl Session {
    /// Starts a session and returns at once. Follow [`Session::status`] to see it connect.
    ///
    /// `create_terminal` runs on the session's own thread, which is the only one that uses the
    /// terminal. Pass [`create_terminal`] for the real one.
    pub fn open(
        transport: impl Transport,
        size: Size,
        create_terminal: impl FnOnce(Size) -> Box<dyn Terminal> + Send + 'static,
    ) -> io::Result<Self> {
        Self::start(Box::new(transport), size, create_terminal, vec![])
    }

    /// Like [`Session::open`], with a subscription that includes the very first output.
    pub fn open_subscribed(
        transport: impl Transport,
        size: Size,
        create_terminal: impl FnOnce(Size) -> Box<dyn Terminal> + Send + 'static,
    ) -> io::Result<(Self, Output)> {
        let (subscriber, output) = output_channel();
        let session = Self::start(Box::new(transport), size, create_terminal, vec![subscriber])?;
        Ok((session, output))
    }

    fn start(
        transport: Box<dyn Transport>,
        size: Size,
        create_terminal: impl FnOnce(Size) -> Box<dyn Terminal> + Send + 'static,
        subscribers: Vec<mpsc::Sender<Arc<[u8]>>>,
    ) -> io::Result<Self> {
        let size = usable(size);
        let (input, link_input) = mpsc::unbounded_channel();
        let (commands, worker_commands) = mpsc::unbounded_channel();
        let (link_events, events) = mpsc::channel(OUTPUT_QUEUE);
        let (window_size, link_size) = watch::channel(worker::window_size(size));
        let (changed, changes) = watch::channel(());
        let view = Arc::new(View {
            screen: ArcSwap::from_pointee(Screen {
                size,
                lines: vec![String::new(); size.rows.into()],
                runs: vec![Vec::new(); size.rows.into()],
                ..Screen::default()
            }),
            status: ArcSwap::from_pointee(Status::Connecting),
            question: ArcSwapOption::empty(),
            log: ArcSwap::default(),
            echoes: AtomicBool::new(false),
        });

        let link = Link {
            events: link_events,
            input: link_input,
            size: link_size,
        };
        let publisher = worker::Publisher::new(view.clone(), changed);
        let replies = input.clone();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        std::thread::Builder::new()
            .name("session".into())
            .spawn(move || {
                let worker = Worker::new(
                    create_terminal(size),
                    worker_commands,
                    events,
                    replies,
                    window_size,
                    subscribers,
                    publisher,
                );
                transport.start(link);
                runtime.block_on(worker.run());
            })?;
        Ok(Self {
            input,
            commands,
            view,
            changes,
        })
    }

    /// Sends bytes to the device. They go straight to the writer and never wait behind output.
    /// Anything sent while the session is still connecting goes out once it is open.
    pub fn send(&self, bytes: impl Into<Vec<u8>>) -> Result<(), SessionClosed> {
        self.send_input(Input::Bytes(bytes.into()))
    }

    /// Sends a break signal after everything sent before it. Local shells ignore it.
    pub fn send_break(&self) -> Result<(), SessionClosed> {
        self.send_input(Input::Break)
    }

    fn send_input(&self, input: Input) -> Result<(), SessionClosed> {
        // The transport can take a moment to stop listening after the session has closed.
        if matches!(**self.view.status.load(), Status::Closed(_)) {
            return Err(SessionClosed);
        }
        if let Input::Bytes(bytes) = &input
            && self.echoes_locally()
        {
            // First, so that the device's answer can't overtake it.
            self.command(Command::Echo(bytes.clone()));
        }
        self.input.send(input).map_err(|_| SessionClosed)
    }

    /// Starts as [`LocalEcho::Auto`].
    pub fn set_local_echo(&self, echo: LocalEcho) {
        self.command(Command::SetLocalEcho(echo));
    }

    /// Whether what is typed now is shown by us instead of the device.
    pub fn echoes_locally(&self) -> bool {
        self.view.echoes.load(Ordering::Relaxed)
    }

    pub fn resize(&self, size: Size) {
        self.command(Command::Resize(usable(size)));
    }

    /// Works after the session has closed too, so its history stays readable.
    pub fn scroll(&self, scroll: Scroll) {
        self.command(Command::Scroll(scroll));
    }

    /// The latest screen.
    pub fn screen(&self) -> Arc<Screen> {
        self.view.screen.load_full()
    }

    pub fn status(&self) -> Arc<Status> {
        self.view.status.load_full()
    }

    /// What the connection is waiting for, if anything. Reply with [`Session::answer`], or close
    /// the session to refuse.
    pub fn question(&self) -> Option<Arc<PendingQuestion>> {
        self.view.question.load_full()
    }

    pub fn answer(&self, id: u64, answer: Answer) -> Result<(), NotAsked> {
        let fits = |asked: &PendingQuestion| asked.id == id && asked.question.accepts(&answer);
        if !self.question().is_some_and(|asked| fits(&asked)) {
            return Err(NotAsked);
        }
        self.command(Command::Answer(id, answer));
        Ok(())
    }

    /// The steps of connecting so far, oldest first. It holds addresses, but never passwords.
    pub fn connection_log(&self) -> Arc<Vec<Arc<str>>> {
        self.view.log.load_full()
    }

    /// Tells the caller when anything that can be read here has changed.
    pub fn changes(&self) -> Changes {
        Changes(self.changes.clone())
    }

    /// Receives all output from now on, including the reply to anything sent after this call.
    pub fn subscribe(&self) -> Output {
        let (subscriber, output) = output_channel();
        self.command(Command::Subscribe(subscriber));
        output
    }

    /// Closes the connection. The last screen and the history stay until the handle is dropped.
    pub fn close(&self) {
        self.command(Command::Close);
    }

    fn command(&self, command: Command) {
        // The worker outlives every handle unless the terminal code panicked, which `status`
        // reports.
        let _ = self.commands.send(command);
    }
}

pub struct Changes(watch::Receiver<()>);

impl Changes {
    /// Waits for the next change. Several changes in a row can arrive as one. Returns `false`
    /// when no more can come.
    pub async fn changed(&mut self) -> bool {
        self.0.changed().await.is_ok()
    }
}

/// The device's output, exactly as it was received.
///
/// Nothing is ever skipped, so a reader that stops reading makes the device wait. Drop it when
/// it is no longer needed.
pub struct Output(mpsc::Receiver<Arc<[u8]>>);

impl Output {
    /// Returns `None` once the session has closed and everything has been read.
    pub async fn recv(&mut self) -> Option<Arc<[u8]>> {
        self.0.recv().await
    }
}

fn output_channel() -> (mpsc::Sender<Arc<[u8]>>, Output) {
    let (sender, receiver) = mpsc::channel(OUTPUT_QUEUE);
    (sender, Output(receiver))
}

/// A minimized window can report a size of zero, which terminals and ConPTY reject.
fn usable(size: Size) -> Size {
    Size {
        columns: size.columns.max(vt::MIN_COLUMNS),
        rows: size.rows.max(1),
    }
}
