//! Sessions and the command API. Never depends on GPUI and works with no window open.
//!
//! Everything that drives a session goes through [`Session`]: the window now, and scripts and
//! workflows later. Nothing here blocks except [`Output::recv`], [`Changes::changed`] and
//! [`Expect::wait`], which are async and run on any executor.

mod echo;
mod expect;
mod forwards;
mod history;
mod log;
mod logon;
mod mask;
mod paste;
mod tl1;
mod worker;

use std::fmt;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use arc_swap::{ArcSwap, ArcSwapOption};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};

pub use echo::LocalEcho;
pub use expect::{Expect, Expected, Matched, NoMatch};
pub use forwards::SessionForward;
pub use history::{History, HistoryText};
pub use log::{LogFile, LogStatus, logs_finished};
pub use logon::{LogonPart, LogonState, LogonStatus, LogonStep, LogonStop, WaitFor};
pub use paste::{PasteDelays, PasteProgress, TypedPart};
pub use tl1::{Tl1Code, Tl1Reply};
/// Files on a device, and copying them.
pub use transport::{
    Access, Entry, Existing, FileError, Files, Kind, Progress, RemoteItem, RemotePath, Summary,
    Transfer, TransferState, shown,
};
pub use transport::{
    Agent, AlgorithmKind, AlgorithmLists, Answer, CloseReason, DataBits, Enter, Event, FlowControl,
    Forward, ForwardFrom, ForwardProgress, ForwardReports, ForwardState, ForwardTarget, Forwarder,
    HostKeyChange, Input, InstalledShell, InvalidAddress, InvalidForwardTarget,
    InvalidTelnetAddress, JumpHost, KeyInfo, KnownHosts, Link, LocalShell, LoginKey, LoginPrompts,
    LogonValue, MAX_OUTPUT, OldAlgorithm, Parity, Prompt, Question, Secret, Sent, Serial,
    SerialPort, SerialSettings, ShellNamed, Ssh, SshAddress, SshSettings, StopBits, Telnet,
    TelnetAddress, TerminalName, Transport, Unconnected, WindowSize, installed_shells,
    serial_ports,
};
pub use vt::{
    Appearance, BaseColors, Clear, Cursor, CursorShape, Direction, Found, HISTORY_LINES, Highlight,
    HighlightColor, Highlights, InvalidHighlight, InvalidPattern, Modes, MouseEncoding,
    MouseEvents, Palette, Pattern, Place, PlainText, Rgb, Run, Screen, Scroll, SelectionKind, Size,
    Style, Terminal, Underline, WebLink, create_terminal,
};

use expect::Heard;
use paste::{PIECE, Paste};
use vt::MASK;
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
    /// The [`JumpHost::id`], if a jump host on the way asks, and not the device.
    pub jump_host: Option<String>,
    pub question: Question,
}

/// Text to send when nothing has been typed for a while, for devices that log out idle users.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdleText {
    pub after: Duration,
    pub text: Vec<u8>,
}

/// How the latest search is going.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    /// Only said when it takes long enough to notice.
    Searching,
    /// The match is selected and in view.
    Match {
        /// The search went past one end of the history and on from the other.
        wrapped: bool,
    },
    Nothing,
    Invalid(InvalidPattern),
}

/// A handle to one session. Clones share the session, and dropping the last one closes it.
#[derive(Clone)]
pub struct Session {
    commands: mpsc::UnboundedSender<Command>,
    view: Arc<View>,
    changes: watch::Receiver<()>,
    /// Where output is searched.
    searches: Handle,
}

/// What the worker last published. Swapped whole, so readers never wait on a lock.
struct View {
    screen: ArcSwap<Screen>,
    status: ArcSwap<Status>,
    question: ArcSwapOption<PendingQuestion>,
    connection_log: ArcSwap<Vec<Arc<str>>>,
    files: ArcSwapOption<Files>,
    log: ArcSwapOption<LogStatus>,
    logon: ArcSwapOption<LogonStatus>,
    paste: ArcSwapOption<PasteProgress>,
    finding: ArcSwapOption<Finding>,
    forwards: ArcSwap<Vec<SessionForward>>,
    /// How many forwards there have been.
    forward_ids: AtomicU64,
    /// Pastes that the worker hasn't finished, including ones it hasn't heard of yet.
    pastes: AtomicUsize,
    echoes: AtomicBool,
    /// Where input goes. Another connection of the same session has another one.
    input: ArcSwap<mpsc::UnboundedSender<Input>>,
    received: AtomicU64,
    bells: AtomicU64,
    started: Instant,
    /// Milliseconds between `started` and the last input.
    last_input: AtomicU64,
}

impl View {
    fn note_input(&self) {
        let now = self.started.elapsed().as_millis() as u64;
        self.last_input.store(now, Ordering::Relaxed);
    }

    fn last_input(&self) -> Instant {
        self.started + Duration::from_millis(self.last_input.load(Ordering::Relaxed))
    }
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
        Self::start(Box::new(transport), size, create_terminal, vec![], vec![])
    }

    /// Like [`Session::open`], with the steps of [`Session::set_logon`]. Setting them afterwards is
    /// too late for a device that is ready at once.
    pub fn open_with_logon(
        transport: impl Transport,
        size: Size,
        create_terminal: impl FnOnce(Size) -> Box<dyn Terminal> + Send + 'static,
        steps: Vec<LogonStep>,
    ) -> io::Result<Self> {
        let first = vec![Command::SetLogon(steps)];
        Self::start(Box::new(transport), size, create_terminal, vec![], first)
    }

    /// Like [`Session::open`], with a subscription that includes the very first output.
    pub fn open_subscribed(
        transport: impl Transport,
        size: Size,
        create_terminal: impl FnOnce(Size) -> Box<dyn Terminal> + Send + 'static,
    ) -> io::Result<(Self, Output)> {
        let (subscriber, output) = output_channel();
        let subscribers = vec![subscriber];
        let session = Self::start(
            Box::new(transport),
            size,
            create_terminal,
            subscribers,
            vec![],
        )?;
        Ok((session, output))
    }

    fn start(
        transport: Box<dyn Transport>,
        size: Size,
        create_terminal: impl FnOnce(Size) -> Box<dyn Terminal> + Send + 'static,
        subscribers: Vec<mpsc::Sender<Heard>>,
        first: Vec<Command>,
    ) -> io::Result<Self> {
        let size = usable(size);
        let (commands, worker_commands) = mpsc::unbounded_channel();
        // The worker takes commands before anything that the connection says.
        for command in first {
            let _ = commands.send(command);
        }
        let (input, link_input) = mpsc::unbounded_channel();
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
            connection_log: ArcSwap::default(),
            files: ArcSwapOption::empty(),
            log: ArcSwapOption::empty(),
            logon: ArcSwapOption::empty(),
            paste: ArcSwapOption::empty(),
            finding: ArcSwapOption::empty(),
            forwards: ArcSwap::default(),
            forward_ids: AtomicU64::new(0),
            pastes: AtomicUsize::new(0),
            echoes: AtomicBool::new(false),
            input: ArcSwap::from_pointee(input),
            received: AtomicU64::new(0),
            bells: AtomicU64::new(0),
            started: Instant::now(),
            last_input: AtomicU64::new(0),
        });

        let searches = expect::runtime()?;
        let worker_searches = searches.clone();
        let publisher = worker::Publisher::new(view.clone(), changed);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        std::thread::Builder::new()
            .name("session".into())
            .spawn(move || {
                let mut worker = Worker::new(
                    create_terminal(size),
                    size,
                    worker_commands,
                    subscribers,
                    publisher,
                    worker_searches,
                );
                worker.connect(transport, link_input);
                runtime.block_on(worker.run());
            })?;
        Ok(Self {
            commands,
            view,
            changes,
            searches,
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

    /// Sends a password without Enter. From now on it is hidden in logs wherever it appears, also
    /// when the device repeats it in a place where nobody expects one.
    pub fn send_secret(&self, secret: &Secret) -> Result<(), SessionClosed> {
        // First, so that the device's answer can't overtake it.
        self.command(Command::Hide(secret.clone()));
        let sent = Input::Bytes(secret.text().into());
        self.send_showing(sent, MASK.as_bytes())
    }

    fn send_input(&self, input: Input) -> Result<(), SessionClosed> {
        let typed = match &input {
            Input::Bytes(bytes) => bytes.clone(),
            _ => vec![],
        };
        self.send_showing(input, &typed)
    }

    /// With local echo, `typed` is what appears.
    fn send_showing(&self, input: Input, typed: &[u8]) -> Result<(), SessionClosed> {
        // The transport can take a moment to stop listening after the session has closed.
        if matches!(**self.view.status.load(), Status::Closed(_)) {
            return Err(SessionClosed);
        }
        // Two that type at once would mix up their text.
        if self.is_logging_on() {
            self.stop_logon();
        }
        if !typed.is_empty() && self.echoes_locally() {
            // First, so that the device's answer can't overtake it.
            self.command(Command::Echo(typed.into()));
        }
        self.view.note_input();
        let sent = self.view.input.load().send(input);
        sent.map_err(|_| SessionClosed)
    }

    /// Sends text as if it was typed, with every line break as Enter and without other control
    /// characters. A paste waits for the ones before it.
    pub fn paste(&self, text: &str, delays: PasteDelays) -> Result<(), SessionClosed> {
        // Otherwise a shell would wait for the whole text before it shows a prompt.
        let bracketed = self.screen().modes.bracketed_paste && !delays.prompt;
        self.send_text(text, delays, bracketed)
    }

    /// Like [`Session::paste`], but the program is never told that the text was pasted, so a shell
    /// runs each line as it arrives.
    pub fn type_text(&self, text: &str, delays: PasteDelays) -> Result<(), SessionClosed> {
        self.send_text(text, delays, false)
    }

    /// Types a saved command, with its control characters and pauses. Otherwise it is like
    /// [`Session::type_text`]: it waits for pastes before it, and can be cancelled with them.
    pub fn type_command(
        &self,
        parts: Vec<TypedPart>,
        delays: PasteDelays,
    ) -> Result<(), SessionClosed> {
        let at_once = Paste::command(parts.clone(), delays).at_once();
        self.send_paste(at_once, Command::TypeParts { parts, delays })
    }

    fn send_text(
        &self,
        text: &str,
        delays: PasteDelays,
        bracketed: bool,
    ) -> Result<(), SessionClosed> {
        let short = text.len() <= PIECE;
        let at_once = short.then(|| Paste::new(text, delays, bracketed).at_once());
        let text = text.into();
        let paste = Command::Paste {
            text,
            delays,
            bracketed,
        };
        self.send_paste(at_once.flatten(), paste)
    }

    /// A short one goes straight to the writer, so that Enter pressed next can't overtake it.
    fn send_paste(&self, at_once: Option<Vec<u8>>, paste: Command) -> Result<(), SessionClosed> {
        if self.view.pastes.load(Ordering::Relaxed) == 0
            && let Some(bytes) = at_once
        {
            return self.send(bytes);
        }
        if matches!(**self.view.status.load(), Status::Closed(_)) {
            return Err(SessionClosed);
        }
        self.view.pastes.fetch_add(1, Ordering::Relaxed);
        self.command(paste);
        Ok(())
    }

    /// How far the pastes are that are still being sent, if there are any.
    pub fn paste_progress(&self) -> Option<Arc<PasteProgress>> {
        self.view.paste.load_full()
    }

    /// Stops sending what is left of all pastes.
    pub fn cancel_paste(&self) {
        self.command(Command::CancelPaste);
    }

    /// Everything that the terminal holds now, as plain lines with passwords hidden. Full-screen
    /// programs are left out. Output and typing go on meanwhile, and nothing is lost if the
    /// session closes or every handle to it is dropped.
    pub fn history(&self) -> History {
        let (sender, parts) = mpsc::unbounded_channel();
        let (hide, secrets) = oneshot::channel();
        self.command(Command::ReadHistory(sender, hide));
        History::new(parts, secrets)
    }

    /// Starts a selection, which replaces the one before. Get the line from
    /// [`Screen::line_at`]. Characters and blocks select nothing until the selection is extended.
    pub fn select(&self, kind: SelectionKind, at: Place) {
        self.command(Command::Select(kind, at));
    }

    /// Moves the end of the selection.
    pub fn extend_selection(&self, to: Place) {
        self.command(Command::ExtendSelection(to));
    }

    /// Selects the screen and the whole history.
    pub fn select_all(&self) {
        self.command(Command::SelectAll);
    }

    pub fn clear_selection(&self) {
        self.command(Command::ClearSelection);
    }

    /// The selected text, or `None` if nothing is selected. Works after the session has closed too.
    pub fn copy(&self) -> impl Future<Output = Option<String>> + Send + 'static {
        let (sender, text) = oneshot::channel();
        self.command(Command::Copy(sender));
        async move { text.await.ok().flatten() }
    }

    /// Marks everything that matches in [`Screen::matches`] and looks for the newest match, from
    /// the last one or else from the bottom of the view. The whole history is searched while
    /// output and typing go on. `None` ends finding, and leaves the last match selected.
    ///
    /// [`Session::finding`] says how it went.
    pub fn find(&self, pattern: Option<Pattern>) {
        self.command(Command::Find(pattern));
    }

    /// Looks for the next match, and goes on from the other end of the history if it has to.
    pub fn find_next(&self, direction: Direction) {
        self.command(Command::FindNext(direction));
    }

    /// How the latest search went. `None` until the first one has ended.
    pub fn finding(&self) -> Option<Arc<Finding>> {
        self.view.finding.load_full()
    }

    /// Clears what is shown here. The device isn't told.
    pub fn clear(&self, what: Clear) {
        self.command(Command::Clear(what));
    }

    /// Undoes what programs on the device switched on, such as the alternate screen, mouse reports
    /// and line-drawing characters, and starts a new line. The text and the history stay, and the
    /// device isn't told.
    pub fn reset(&self) {
        self.command(Command::Reset);
    }

    /// Connects again after the session has closed. The screen and the history stay, and the new
    /// output goes below them. Does nothing while the session is still connected.
    pub fn connect_again(&self, transport: impl Transport) {
        self.command(Command::Connect(Box::new(transport)));
    }

    /// How often the protocol's own "do nothing" message is sent while connected. It starts as one
    /// minute, and `None` turns it off.
    pub fn set_keep_alive(&self, every: Option<Duration>) {
        self.command(Command::SetKeepAlive(every));
    }

    /// Off at first, because the text can land in a command that is only half typed.
    pub fn set_idle_text(&self, idle: Option<IdleText>) {
        self.command(Command::SetIdleText(idle));
    }

    /// Grows with every piece of output, to notice that there is some without reading it.
    pub fn received(&self) -> u64 {
        self.view.received.load(Ordering::Relaxed)
    }

    /// Grows when the device rings the bell. Several in one piece of output count once.
    pub fn bells(&self) -> u64 {
        self.view.bells.load(Ordering::Relaxed)
    }

    /// What to reply when the device asks who the terminal is (ENQ). Nothing at first.
    pub fn set_answerback(&self, answer: impl Into<Vec<u8>>) {
        self.command(Command::SetAnswerback(answer.into()));
    }

    /// Whether new output goes back to the newest line when an older one is on screen. Off at
    /// first.
    pub fn set_scroll_on_output(&self, on: bool) {
        self.command(Command::SetScrollOnOutput(on));
    }

    /// Starts as [`LocalEcho::Auto`].
    pub fn set_local_echo(&self, echo: LocalEcho) {
        self.command(Command::SetLocalEcho(echo));
    }

    /// Whether what is typed now is shown by us instead of the device.
    pub fn echoes_locally(&self) -> bool {
        self.view.echoes.load(Ordering::Relaxed)
    }

    /// Changes the colors and the cursor, also of what is already on the screen.
    pub fn set_appearance(&self, appearance: Appearance) {
        self.command(Command::SetAppearance(appearance));
    }

    /// What to make stand out, also in what is already on the screen. Nothing at first. Only the
    /// screen changes, and not logs, copies or output that is read elsewhere.
    pub fn set_highlights(&self, highlights: Highlights) {
        self.command(Command::SetHighlights(highlights));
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

    /// What to do by itself once the device is ready, for this connection if it isn't ready yet, and
    /// for the next ones. Typing something stops it.
    pub fn set_logon(&self, steps: Vec<LogonStep>) {
        self.command(Command::SetLogon(steps));
    }

    /// How the logon steps of this connection are going, if it has any and they have started.
    pub fn logon(&self) -> Option<Arc<LogonStatus>> {
        self.view.logon.load_full()
    }

    /// Sends no more steps. Also refuses a [`Question::Logon`].
    pub fn stop_logon(&self) {
        self.command(Command::StopLogon);
    }

    fn is_logging_on(&self) -> bool {
        let logon = self.view.logon.load();
        logon
            .as_ref()
            .is_some_and(|logon| logon.state == LogonState::Running)
    }

    /// The steps of connecting so far, oldest first. It holds addresses, but never passwords.
    pub fn connection_log(&self) -> Arc<Vec<Arc<str>>> {
        self.view.connection_log.load_full()
    }

    /// The files of the device, while the session is connected over SSH. Another connection of the
    /// same session has other ones.
    pub fn files(&self) -> Option<Arc<Files>> {
        self.view.files.load_full()
    }

    /// Starts a log of the lines that appear from now on, with passwords hidden. While the session
    /// is still connecting or has closed, the log starts with the next connection's first output.
    /// Each connection needs its own: the log ends when the connection does.
    ///
    /// `create` runs on the log's own thread. If the disk can't keep up, the device has to wait,
    /// but typing doesn't. If writing fails, only the log ends.
    pub fn start_log(&self, create: impl FnOnce() -> io::Result<LogFile> + Send + 'static) {
        self.command(Command::StartLog(Box::new(create)));
    }

    /// Ends the log, or forgets why the last one failed.
    pub fn stop_log(&self) {
        self.command(Command::StopLog);
    }

    /// `None` if there is no log. Failures stay until the next log or [`Session::stop_log`].
    pub fn log(&self) -> Option<Arc<LogStatus>> {
        self.view.log.load_full()
    }

    /// Forwards a port while the session is connected over SSH, now and after connecting again.
    /// Returns its ID. [`Session::forwards`] says how it goes.
    pub fn add_forward(&self, forward: Forward) -> u64 {
        let id = self.view.forward_ids.fetch_add(1, Ordering::Relaxed) + 1;
        self.command(Command::AddForward(id, forward));
        id
    }

    /// Also ends the connections that it carries.
    pub fn remove_forward(&self, id: u64) {
        self.command(Command::RemoveForward(id));
    }

    /// Tries again, for one that failed.
    pub fn restart_forward(&self, id: u64) {
        self.command(Command::RestartForward(id));
    }

    /// In the order they were added.
    pub fn forwards(&self) -> Arc<Vec<SessionForward>> {
        self.view.forwards.load_full()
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

    /// Waits for things in the output from now on. Call it before sending what the device is to
    /// answer, so that a quick answer isn't missed. Use a new one to forget what came before.
    ///
    /// It ends with the connection, and [`Session::connect_again`] needs another.
    pub fn expect(&self) -> Expect {
        let (expect, listener) = Expect::new(&self.searches);
        self.command(Command::Expect(listener));
        expect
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
pub struct Output(mpsc::Receiver<Heard>);

impl Output {
    /// Returns `None` once the session has closed and everything has been read.
    pub async fn recv(&mut self) -> Option<Arc<[u8]>> {
        loop {
            if let Heard::Output(bytes) = self.0.recv().await? {
                return Some(bytes);
            }
        }
    }
}

fn output_channel() -> (mpsc::Sender<Heard>, Output) {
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
