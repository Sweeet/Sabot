//! The session worker: one thread that owns the terminal, so nothing else needs a lock on it.

use std::collections::VecDeque;
use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::yield_now;
use tokio::time::{Instant, sleep_until};
use vt::{HistoryPart, MASK};

use crate::echo::{LocalEcho, Typed};
use crate::expect::{Expect, Heard, Listener};
use crate::forwards::Forwards;
use crate::log::{CreateLog, Log, LogStatus, News, next_news};
use crate::logon::{Logon, LogonState, LogonStatus, LogonStep, LogonStop, Piece, Turn, next_turn};
use crate::paste::{Pace, Paste, PasteDelays, Pastes, TypedPart};
use crate::{
    Answer, Appearance, Clear, CloseReason, Direction, Event, Files, Finding, Forward, Found,
    Highlights, IdleText, Input, Link, OUTPUT_QUEUE, Pattern, PendingQuestion, Place, Question,
    Screen, Scroll, Secret, SelectionKind, Sent, Size, Status, Terminal, Transport, View,
    WindowSize,
};

/// The shortest time between two published screens. A starting guess that task 3.11 tunes.
/// The first change after a quiet moment is published at once. A later one waits on a timer, which
/// Windows can fire up to about 16 ms late.
const FRAME: Duration = Duration::from_millis(8);

/// Short enough for firewalls that drop a quiet connection after a few minutes.
const KEEP_ALIVE: Duration = Duration::from_secs(60);

/// How long to search before output and commands get their turn.
const SEARCH_SLICE: Duration = Duration::from_millis(2);

/// The same for reading the history.
const READING_SLICE: Duration = Duration::from_millis(2);

/// A search that is done sooner isn't announced, so that nothing flickers.
const LONG_SEARCH: Duration = Duration::from_millis(300);

type Subscriber = mpsc::Sender<Heard>;

pub(crate) enum Command {
    Resize(Size),
    Scroll(Scroll),
    SetAppearance(Appearance),
    SetHighlights(Highlights),
    SetAnswerback(Vec<u8>),
    SetScrollOnOutput(bool),
    Subscribe(Subscriber),
    Expect(Listener),
    Answer(u64, Answer),
    SetLocalEcho(LocalEcho),
    /// From now on, in logs.
    Hide(Secret),
    /// Something typed, to show it.
    Echo(Vec<u8>),
    SetKeepAlive(Option<Duration>),
    SetIdleText(Option<IdleText>),
    Paste {
        text: String,
        delays: PasteDelays,
        bracketed: bool,
    },
    /// Counts as a paste.
    TypeCommand {
        parts: Vec<TypedPart>,
        delays: PasteDelays,
    },
    CancelPaste,
    SetLogon(Vec<LogonStep>),
    StopLogon,
    StartLog(CreateLog),
    StopLog,
    AddForward(u64, Forward),
    RemoveForward(u64),
    RestartForward(u64),
    Select(SelectionKind, Place),
    ExtendSelection(Place),
    SelectAll,
    ClearSelection,
    Copy(oneshot::Sender<Option<String>>),
    /// Nobody waits for the parts, because there can only be as many as the history has.
    /// The second gets what has to be hidden in it.
    ReadHistory(
        mpsc::UnboundedSender<HistoryPart>,
        oneshot::Sender<Vec<Secret>>,
    ),
    Find(Option<Pattern>),
    FindNext(Direction),
    Clear(Clear),
    Reset,
    Connect(Box<dyn Transport>),
    Close,
}

/// Hands screens and status to the readers. If the worker dies, readers are told.
pub(crate) struct Publisher {
    view: Arc<View>,
    changed: watch::Sender<()>,
}

impl Publisher {
    pub(crate) fn new(view: Arc<View>, changed: watch::Sender<()>) -> Self {
        Self { view, changed }
    }

    fn screen(&self, screen: Screen) {
        self.view.screen.store(Arc::new(screen));
        self.changed.send_replace(());
    }

    fn question(&self, question: Option<PendingQuestion>) {
        self.view.question.store(question.map(Arc::new));
        self.changed.send_replace(());
    }

    fn connection_log(&self, line: String) {
        let mut log = Vec::clone(&self.view.connection_log.load());
        log.push(line.into());
        self.view.connection_log.store(Arc::new(log));
        self.changed.send_replace(());
    }

    fn paste(&self, pastes: &Pastes) {
        self.view.paste.store(pastes.progress().map(Arc::new));
        self.changed.send_replace(());
    }

    fn finding(&self, finding: Option<Finding>) {
        self.view.finding.store(finding.map(Arc::new));
        self.changed.send_replace(());
    }

    fn clear_connection_log(&self) {
        self.view.connection_log.store(Arc::default());
    }

    fn files(&self, files: Option<Files>) {
        self.view.files.store(files.map(Arc::new));
        self.changed.send_replace(());
    }

    fn log(&self, status: Option<LogStatus>) {
        self.view.log.store(status.map(Arc::new));
        self.changed.send_replace(());
    }

    fn logon(&self, status: Option<LogonStatus>) {
        self.view.logon.store(status.map(Arc::new));
        self.changed.send_replace(());
    }

    fn forwards(&self, forwards: &Forwards) {
        self.view.forwards.store(Arc::new(forwards.list()));
        self.changed.send_replace(());
    }

    fn echoes(&self, echoes: bool) {
        self.view.echoes.store(echoes, Ordering::Relaxed);
        self.changed.send_replace(());
    }

    fn status(&self, status: Status) {
        self.view.status.store(Arc::new(status));
        self.changed.send_replace(());
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        if !matches!(**self.view.status.load(), Status::Closed(_)) {
            self.question(None);
            self.files(None);
            let reason = CloseReason::Failed("the session stopped unexpectedly".into());
            self.status(Status::Closed(reason));
        }
    }
}

pub(crate) struct Worker {
    terminal: Box<dyn Terminal>,
    size: Size,
    commands: mpsc::UnboundedReceiver<Command>,
    /// `None` once the connection is closed.
    connection: Option<Connection>,
    replies: Vec<u8>,
    /// Where the answer to the published question goes.
    asking: Option<(u64, oneshot::Sender<Answer>)>,
    /// How many questions there have been.
    questions: u64,
    scroll_on_output: bool,
    local_echo: LocalEcho,
    /// What the device said about showing what is typed.
    device_echoes: Option<bool>,
    typed: Typed,
    pastes: Pastes,
    pace: Pace,
    /// Finds the prompts that pastes wait for, while it isn't in `pace`.
    prompts: Option<Expect>,
    searches: Handle,
    /// When to say that the search is still going on.
    announce_search_at: Option<Instant>,
    /// Who wants the whole history. It is being read for the first one.
    readers: VecDeque<mpsc::UnboundedSender<HistoryPart>>,
    subscribers: Vec<Subscriber>,
    /// Subscribers that had no room for the latest output. No more is read until they take it.
    undelivered: VecDeque<(Subscriber, Heard)>,
    /// Can still be finishing after it was stopped.
    log: Option<Log>,
    /// Passwords that were sent, to hide them.
    secrets: Vec<Secret>,
    /// Starts once the device prints something or is ready.
    waiting_log: Option<CreateLog>,
    forwards: Forwards,
    /// For each connection, once it is ready.
    logon_steps: Vec<LogonStep>,
    logon: Option<Logon>,
    publisher: Publisher,
    keep_alive: Option<Duration>,
    idle_text: Option<IdleText>,
    /// When the oldest change that isn't published yet was made.
    changed_at: Option<Instant>,
    published_at: Instant,
}

struct Connection {
    events: mpsc::Receiver<Event>,
    input: Arc<mpsc::UnboundedSender<Input>>,
    /// Dropping this asks the transport to close.
    size: watch::Sender<WindowSize>,
    /// When the last "do nothing" message went out. `None` until the device is ready.
    kept_alive_at: Option<Instant>,
    /// When the idle text was last sent, or the device was ready.
    idle_since: Instant,
}

impl Worker {
    pub(crate) fn new(
        terminal: Box<dyn Terminal>,
        size: Size,
        commands: mpsc::UnboundedReceiver<Command>,
        subscribers: Vec<Subscriber>,
        publisher: Publisher,
        searches: Handle,
    ) -> Self {
        Self {
            terminal,
            size,
            commands,
            connection: None,
            replies: Vec::new(),
            asking: None,
            questions: 0,
            scroll_on_output: false,
            local_echo: LocalEcho::default(),
            device_echoes: None,
            typed: Typed::default(),
            pastes: Pastes::default(),
            pace: Pace::default(),
            prompts: None,
            searches,
            announce_search_at: None,
            readers: VecDeque::new(),
            subscribers,
            undelivered: VecDeque::new(),
            log: None,
            secrets: Vec::new(),
            waiting_log: None,
            forwards: Forwards::default(),
            logon_steps: Vec::new(),
            logon: None,
            publisher,
            keep_alive: Some(KEEP_ALIVE),
            idle_text: None,
            changed_at: None,
            published_at: Instant::now(),
        }
    }

    /// `input` is the other end of what the readers' handles send to.
    pub(crate) fn connect(
        &mut self,
        transport: Box<dyn Transport>,
        input: mpsc::UnboundedReceiver<Input>,
    ) {
        let (link_events, events) = mpsc::channel(OUTPUT_QUEUE);
        let (size, link_size) = watch::channel(window_size(self.size));
        self.connection = Some(Connection {
            events,
            input: self.publisher.view.input.load_full(),
            size,
            kept_alive_at: None,
            idle_since: Instant::now(),
        });
        transport.start(Link {
            events: link_events,
            input,
            size: link_size,
        });
    }

    fn connect_again(&mut self, transport: Box<dyn Transport>) {
        if self.connection.is_some() {
            return;
        }
        self.terminal.start_over();
        self.typed = Typed::default();
        self.device_echoes = None;
        self.update_echo();
        self.publisher.clear_connection_log();
        self.publisher.logon(None);
        self.publish();
        let (input, link_input) = mpsc::unbounded_channel();
        self.publisher.view.input.store(Arc::new(input));
        self.publisher.status(Status::Connecting);
        self.connect(transport, link_input);
    }

    /// Runs until every handle to the session is dropped.
    pub(crate) async fn run(mut self) {
        self.publish();
        loop {
            let next_frame = self.changed_at.map(|_| self.published_at + FRAME);
            let held_until = self.terminal.held_until().map(Instant::from_std);
            let quiet = [self.next_keep_alive(), self.next_idle_text()];
            let wake_at = [next_frame, held_until, self.pace.next_at()]
                .into_iter()
                .chain(quiet)
                .flatten()
                .min();
            // Commands come first, so scrolling and closing never wait behind output.
            tokio::select! {
                biased;
                command = self.commands.recv() => match command {
                    Some(command) => self.handle_commands(command),
                    None => break,
                },
                (delay, prompts) = self.pace.ready() => {
                    self.pace = Pace::Until(Instant::now() + delay);
                    self.prompts = prompts.or(self.prompts.take());
                }
                () = no_longer_asked(&mut self.asking) => {
                    self.asking = None;
                    self.publisher.question(None);
                }
                () = deliver_next(&mut self.undelivered) => {}
                news = next_news(&mut self.log) => {
                    if let News::Status(status) = news {
                        self.log_changed(status);
                    }
                }
                () = self.forwards.changed() => self.publisher.forwards(&self.forwards),
                turn = next_turn(&mut self.logon) => self.log_on(turn),
                event = next_event(&mut self.connection),
                    if self.undelivered.is_empty()
                        && self.log.as_ref().is_none_or(Log::has_room) => {
                    // Take commands sent before this event arrived, so that a new subscriber
                    // sees it.
                    if let Ok(command) = self.commands.try_recv() {
                        self.handle_commands(command);
                    }
                    if self.connection.is_some() {
                        self.handle_event(event);
                    }
                }
                () = sleep_until(wake_at.unwrap_or_else(Instant::now)),
                    if wake_at.is_some() => {}
                // Last, so that these only wait when there is something else to do.
                () = yield_now(),
                    if self.terminal.is_searching() || !self.readers.is_empty() => {}
            }
            if self
                .terminal
                .held_until()
                .is_some_and(|until| Instant::now() >= Instant::from_std(until))
            {
                self.release_held();
            }
            if self.pace.next_at().is_some_and(|at| Instant::now() >= at) {
                self.paste_next();
            }
            self.send_if_quiet();
            self.search();
            self.read_history();
            self.publish_if_due();
        }
        // Nobody is left to read this, but it records that the end was wanted.
        self.close(CloseReason::Requested);
        while !self.readers.is_empty() {
            self.read_history();
        }
    }

    /// Handles `first` and every other command that is waiting. Only the last size counts, because
    /// a full history takes a moment to wrap again and dragging the window's edge asks for many.
    fn handle_commands(&mut self, first: Command) {
        let mut size = None;
        let mut next = Some(first);
        while let Some(command) = next {
            match command {
                Command::Resize(latest) => size = Some(latest),
                command => {
                    // A new connection starts at the size asked for before it.
                    if matches!(command, Command::Connect(_))
                        && let Some(size) = size.take()
                    {
                        self.handle_command(Command::Resize(size));
                    }
                    self.handle_command(command);
                }
            }
            next = self.commands.try_recv().ok();
        }
        if let Some(size) = size {
            self.handle_command(Command::Resize(size));
        }
    }

    fn handle_command(&mut self, command: Command) {
        match command {
            Command::Resize(size) => {
                self.size = size;
                self.terminal.resize(size);
                if let Some(connection) = &self.connection {
                    connection.size.send_replace(window_size(size));
                }
                let row = self.terminal.cursor_row();
                if let Some(log) = &self.log {
                    log.resize(size, row);
                }
                self.deliver(|| Heard::Resize(size, row));
                self.mark_changed();
            }
            Command::Scroll(scroll) => {
                self.terminal.scroll(scroll);
                self.mark_changed();
            }
            Command::SetAppearance(appearance) => {
                self.terminal.set_appearance(appearance);
                self.mark_changed();
            }
            Command::SetHighlights(highlights) => {
                self.terminal.set_highlights(highlights);
                self.mark_changed();
            }
            Command::SetAnswerback(answer) => self.terminal.set_answerback(answer),
            Command::SetScrollOnOutput(on) => self.scroll_on_output = on,
            // Without a connection there is no output to come, so the subscription ends here.
            Command::Subscribe(subscriber) => {
                if self.connection.is_some() {
                    self.subscribers.push(subscriber);
                }
            }
            Command::Expect(listener) => self.listen(listener),
            Command::Answer(id, answer) => {
                if let Some((_, sender)) = self.asking.take_if(|(asked, _)| *asked == id) {
                    self.publisher.question(None);
                    let _ = sender.send(answer);
                }
            }
            Command::SetLocalEcho(echo) => {
                self.local_echo = echo;
                self.update_echo();
            }
            Command::Hide(secret) => self.hide(secret),
            Command::Echo(bytes) => {
                if self.connection.is_some() {
                    let log = self.log.as_ref();
                    self.typed.echo(&bytes, &mut *self.terminal, log);
                    self.mark_changed();
                }
            }
            Command::SetKeepAlive(every) => self.keep_alive = every,
            Command::SetIdleText(idle) => self.idle_text = idle,
            Command::Paste {
                text,
                delays,
                bracketed,
            } => self.paste(|| Paste::new(&text, delays, bracketed)),
            Command::TypeCommand { parts, delays } => {
                self.paste(|| Paste::command(parts, delays));
            }
            Command::CancelPaste => self.cancel_paste(),
            Command::SetLogon(steps) => self.logon_steps = steps,
            Command::StopLogon => self.stop_logon(LogonStop::ByUser),
            Command::StartLog(create) => {
                self.waiting_log = Some(create);
                if **self.publisher.view.status.load() == Status::Open {
                    self.start_waiting_log();
                }
            }
            Command::StopLog => {
                self.finish_log();
                self.publisher.log(None);
            }
            Command::AddForward(id, forward) => {
                self.forwards.add(id, forward);
                self.publisher.forwards(&self.forwards);
            }
            Command::RemoveForward(id) => {
                self.forwards.remove(id);
                self.publisher.forwards(&self.forwards);
            }
            Command::RestartForward(id) => {
                self.forwards.restart(id);
                self.publisher.forwards(&self.forwards);
            }
            Command::Select(kind, at) => {
                self.terminal.select(kind, at);
                self.mark_changed();
            }
            Command::ExtendSelection(to) => {
                self.terminal.extend_selection(to);
                self.mark_changed();
            }
            Command::SelectAll => {
                self.terminal.select_all();
                self.mark_changed();
            }
            Command::ClearSelection => {
                self.terminal.clear_selection();
                self.mark_changed();
            }
            Command::Copy(sender) => {
                let _ = sender.send(self.terminal.selected_text());
            }
            Command::ReadHistory(reader, secrets) => {
                let _ = secrets.send(self.secrets.clone());
                self.readers.push_back(reader);
                if self.readers.len() == 1 {
                    self.terminal.start_reading();
                }
            }
            Command::Find(pattern) => self.find(pattern.as_ref()),
            Command::FindNext(direction) => {
                self.terminal.find_next(direction);
                self.search_started();
            }
            Command::Clear(what) => {
                self.terminal.clear(what);
                self.mark_changed();
            }
            Command::Reset => {
                self.terminal.start_over();
                self.mark_changed();
            }
            Command::Connect(transport) => self.connect_again(transport),
            Command::Close => self.close(CloseReason::Requested),
        }
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::Log(line) => self.publisher.connection_log(line),
            Event::Question(question, sender) => self.ask(None, question, sender),
            Event::JumpHostQuestion {
                id,
                question,
                answer,
            } => self.ask(Some(id), question, answer),
            Event::DeviceEchoes(echoes) => {
                self.device_echoes = Some(echoes);
                self.update_echo();
            }
            Event::Opened => {
                if let Some(connection) = &mut self.connection {
                    connection.idle_since = Instant::now();
                    connection.kept_alive_at = Some(connection.idle_since);
                }
                self.start_waiting_log();
                if !self.logon_steps.is_empty() {
                    let steps = self.logon_steps.clone();
                    let (logon, listener) = Logon::start(steps, &self.searches);
                    self.listen(listener);
                    self.logon = Some(logon);
                    self.log_on(Turn::Step(1));
                }
                self.publisher.status(Status::Open);
            }
            Event::Forwarding(forwarder) => self.forwards.connected(forwarder),
            Event::Files(files) => self.publisher.files(Some(files)),
            Event::Output(bytes) => {
                self.start_waiting_log();
                self.publisher.view.received.fetch_add(1, Ordering::Relaxed);
                self.terminal.feed(&bytes, &mut self.replies);
                if self.scroll_on_output {
                    self.terminal.scroll(Scroll::Bottom);
                }
                self.note_bell();
                self.typed.interrupted();
                self.mark_changed();
                self.send_replies();
                let bytes: Arc<[u8]> = bytes.into();
                if let Some(log) = &self.log {
                    log.output(bytes.clone());
                }
                self.deliver(|| Heard::Output(bytes.clone()));
            }
            Event::Closed(reason) => self.close(reason),
        }
    }

    fn find(&mut self, pattern: Option<&Pattern>) {
        let ready = self.terminal.find(pattern);
        self.search_started();
        self.mark_changed();
        match (pattern, ready) {
            (None, _) => self.publisher.finding(None),
            (_, Err(error)) => self.publisher.finding(Some(Finding::Invalid(error))),
            // The last result stays until there is a new one.
            (Some(_), Ok(())) => {}
        }
    }

    fn search_started(&mut self) {
        let searching = self.terminal.is_searching();
        self.announce_search_at = searching.then(|| Instant::now() + LONG_SEARCH);
    }

    /// Goes on with a search for a moment, if there is one.
    fn search(&mut self) {
        if !self.terminal.is_searching() {
            return;
        }
        let now = Instant::now();
        let until = now + SEARCH_SLICE;
        if let Some(found) = self.terminal.go_on_searching(until.into_std()) {
            // The screen first, so that a reader that sees the result can also see the match.
            self.publish();
            self.publisher.finding(Some(match found {
                Found::Match { wrapped } => Finding::Match { wrapped },
                Found::Nothing => Finding::Nothing,
            }));
        } else if self.announce_search_at.take_if(|at| now >= *at).is_some() {
            self.publisher.finding(Some(Finding::Searching));
        }
    }

    /// Goes on with reading the history for a moment, if somebody wants it.
    fn read_history(&mut self) {
        let Some(reader) = self.readers.front() else {
            return;
        };
        if !reader.is_closed() {
            let until = Instant::now() + READING_SLICE;
            let part = self.terminal.go_on_reading(until.into_std());
            let is_last = part.is_last;
            // This fails only when nobody wants it any more, which the next turn notices.
            let _ = reader.send(part);
            if !is_last {
                return;
            }
        }
        self.terminal.stop_reading();
        self.readers.pop_front();
        if !self.readers.is_empty() {
            self.terminal.start_reading();
        }
    }

    fn start_waiting_log(&mut self) {
        if let Some(create) = self.waiting_log.take() {
            // A log that this replaces finishes by itself.
            let text = self.terminal.plain_text();
            self.log = Some(Log::start(create, text, self.secrets.clone()));
        }
    }

    fn finish_log(&mut self) {
        self.waiting_log = None;
        if let Some(log) = &mut self.log {
            log.finish();
        }
    }

    fn log_changed(&mut self, status: Option<LogStatus>) {
        match status {
            Some(LogStatus::Writing(path)) => {
                if self.log.as_ref().is_some_and(Log::is_running) {
                    self.publisher.log(Some(LogStatus::Writing(path)));
                }
            }
            Some(failed) => {
                self.log = None;
                self.publisher.log(Some(failed));
            }
            None => self.log = None,
        }
    }

    fn paste(&mut self, paste: impl FnOnce() -> Paste) {
        if self.connection.is_none() {
            self.publisher.view.pastes.fetch_sub(1, Ordering::Relaxed);
            return;
        }
        // Like typing.
        self.stop_logon(LogonStop::ByUser);
        self.pastes.add(paste());
        if let Pace::NotPasting = self.pace {
            self.paste_next();
        } else {
            self.publisher.paste(&self.pastes);
        }
    }

    fn paste_next(&mut self) {
        let Some(piece) = self.pastes.next() else {
            self.end_pastes();
            return;
        };
        // From before it is sent, so that a quick answer isn't missed.
        let prompts = piece.prompt.then(|| {
            self.prompts.take().unwrap_or_else(|| {
                let (prompts, listener) = Expect::new(&self.searches);
                self.listen(listener);
                prompts
            })
        });
        let view = &self.publisher.view;
        if view.echoes.load(Ordering::Relaxed) {
            let log = self.log.as_ref();
            self.typed.echo(&piece.bytes, &mut *self.terminal, log);
            self.mark_changed();
        }
        self.publisher.view.note_input();
        let sent = Sent::default();
        if let Some(connection) = &self.connection {
            // These fail only when the device has gone, and then the session is about to close.
            if !piece.bytes.is_empty() {
                let _ = connection.input.send(Input::Bytes(piece.bytes));
            }
            let _ = connection.input.send(Input::Report(sent.clone()));
        }
        self.pace = Pace::Sending {
            sent,
            delay: piece.delay,
            prompts,
        };
        self.publisher.paste(&self.pastes);
    }

    fn cancel_paste(&mut self) {
        if let Some(end) = self.pastes.cancel()
            && let Some(connection) = &self.connection
        {
            let _ = connection.input.send(Input::Bytes(end.into()));
        }
        self.end_pastes();
    }

    fn end_pastes(&mut self) {
        let ended = self.pastes.count();
        self.pastes = Pastes::default();
        self.pace = Pace::NotPasting;
        self.prompts = None;
        self.publisher
            .view
            .pastes
            .fetch_sub(ended, Ordering::Relaxed);
        self.publisher.paste(&self.pastes);
    }

    fn next_keep_alive(&self) -> Option<Instant> {
        Some(self.connection.as_ref()?.kept_alive_at? + self.keep_alive?)
    }

    fn next_idle_text(&self) -> Option<Instant> {
        let connection = self.connection.as_ref()?;
        connection.kept_alive_at?;
        let typed_at = Instant::from_std(self.publisher.view.last_input());
        Some(connection.idle_since.max(typed_at) + self.idle_text.as_ref()?.after)
    }

    fn send_if_quiet(&mut self) {
        let now = Instant::now();
        let is_due = |at: Option<Instant>| at.is_some_and(|at| now >= at);
        let keep_alive = is_due(self.next_keep_alive());
        let idle = is_due(self.next_idle_text());
        let Some(connection) = &mut self.connection else {
            return;
        };
        // These fail only when the device has gone, and then the session is about to close.
        if keep_alive {
            connection.kept_alive_at = Some(now);
            let _ = connection.input.send(Input::KeepAlive);
        }
        if idle && let Some(idle) = &self.idle_text {
            connection.idle_since = now;
            let _ = connection.input.send(Input::Bytes(idle.text.clone()));
        }
    }

    fn update_echo(&self) {
        self.publisher.echoes(match self.local_echo {
            LocalEcho::On => true,
            LocalEcho::Off => false,
            LocalEcho::Auto => self.device_echoes == Some(false),
        });
    }

    fn hide(&mut self, secret: Secret) {
        if !secret.text().is_empty() && !self.secrets.contains(&secret) {
            if let Some(log) = &self.log {
                log.hide(secret.clone());
            }
            self.secrets.push(secret);
        }
    }

    /// Does what the logon steps want next.
    fn log_on(&mut self, turn: Turn) {
        let Some(logon) = &mut self.logon else {
            return;
        };
        let state = match turn {
            Turn::Step(step) => {
                logon.step = step;
                LogonState::Running
            }
            Turn::Ask(question, answer) => {
                self.ask(None, question, answer);
                return;
            }
            Turn::Send(pieces) => {
                self.send_pieces(pieces);
                return;
            }
            Turn::End(state) => state,
        };
        let (step, count) = (logon.step, logon.count);
        let line = match &state {
            LogonState::Running => format!("Logon step {step} of {count}"),
            LogonState::Done => "The logon steps are done".into(),
            LogonState::Stopped(why) => {
                format!("The logon steps stopped at step {step} of {count}. {why}")
            }
        };
        if state != LogonState::Running {
            self.logon = None;
        }
        self.publisher.connection_log(line);
        self.publisher
            .logon(Some(LogonStatus { step, count, state }));
    }

    fn stop_logon(&mut self, why: LogonStop) {
        if self.logon.is_none() {
            return;
        }
        // While the steps run, the connection itself has no questions. This
        // one goes first, so that it never shows after the steps have stopped.
        if self.asking.take().is_some() {
            self.publisher.question(None);
        }
        self.log_on(Turn::End(LogonState::Stopped(why)));
    }

    fn send_pieces(&mut self, pieces: Vec<Piece>) {
        let (mut bytes, mut shown) = (vec![], String::new());
        for piece in pieces {
            match piece {
                Piece::Text(text) => {
                    bytes.extend_from_slice(text.as_bytes());
                    shown.push_str(&text);
                }
                Piece::Secret(secret) => {
                    bytes.extend_from_slice(secret.text().as_bytes());
                    shown.push_str(MASK);
                    // First, so that the device's answer can't overtake it.
                    self.hide(secret);
                }
            }
        }
        if self.publisher.view.echoes.load(Ordering::Relaxed) {
            let log = self.log.as_ref();
            self.typed.echo(shown.as_bytes(), &mut *self.terminal, log);
            self.mark_changed();
        }
        self.publisher.view.note_input();
        if let Some(connection) = &self.connection {
            // This fails only when the device has gone, and then the session is about to close.
            let _ = connection.input.send(Input::Bytes(bytes));
        }
    }

    fn ask(
        &mut self,
        jump_host: Option<String>,
        question: Question,
        sender: oneshot::Sender<Answer>,
    ) {
        self.questions += 1;
        let id = self.questions;
        self.asking = Some((id, sender));
        // What the device printed before it asked, such as a banner, belongs with the question.
        self.publish();
        self.publisher.question(Some(PendingQuestion {
            id,
            jump_host,
            question,
        }));
    }

    fn release_held(&mut self) {
        self.terminal.release_held(&mut self.replies);
        self.note_bell();
        self.mark_changed();
        self.send_replies();
    }

    /// The caller also marks a change, which is when readers look at the count.
    fn note_bell(&mut self) {
        if self.terminal.take_bell() {
            self.publisher.view.bells.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn send_replies(&mut self) {
        if !self.replies.is_empty()
            && let Some(connection) = &self.connection
        {
            // This fails only when the device has gone, and then no reply is needed.
            let replies = std::mem::take(&mut self.replies);
            let _ = connection.input.send(Input::Bytes(replies));
        }
    }

    /// Without a connection there is no output to come, so this drops the listener.
    fn listen(&mut self, listener: Listener) {
        if self.connection.is_some() && listener.text.send(self.terminal.plain_text()).is_ok() {
            self.subscribers.push(listener.output);
        }
    }

    fn deliver(&mut self, heard: impl Fn() -> Heard) {
        self.subscribers.retain(|subscriber| {
            let waits = |(other, _): &(Subscriber, _)| other.same_channel(subscriber);
            // A new size must not overtake the output before it.
            let sent = match self.undelivered.iter().any(waits) {
                true => Err(TrySendError::Full(heard())),
                false => subscriber.try_send(heard()),
            };
            match sent {
                Ok(()) => true,
                Err(TrySendError::Full(heard)) => {
                    self.undelivered.push_back((subscriber.clone(), heard));
                    true
                }
                Err(TrySendError::Closed(_)) => false,
            }
        });
    }

    /// Closes the connection. The terminal stays, so the last screen can still be scrolled.
    fn close(&mut self, reason: CloseReason) {
        if self.connection.take().is_none() {
            return;
        }
        self.stop_logon(LogonStop::Closed);
        self.subscribers.clear();
        self.undelivered.clear();
        self.asking = None;
        self.publisher.question(None);
        self.publisher.files(None);
        self.end_pastes();
        self.forwards.disconnected();
        self.publisher.forwards(&self.forwards);
        self.finish_log();
        // A failure stays, so that it is seen.
        if let Some(LogStatus::Writing(_)) = self.publisher.view.log.load().as_deref() {
            self.publisher.log(None);
        }
        // The program can't finish its redraw any more, so show what it sent.
        self.release_held();
        self.publish();
        self.publisher.status(Status::Closed(reason));
    }

    fn mark_changed(&mut self) {
        self.changed_at.get_or_insert_with(Instant::now);
    }

    /// Publishes at most once per frame. While more output is waiting, it holds back for up to a
    /// frame, so a screen that is redrawn in several pieces isn't shown half done.
    fn publish_if_due(&mut self) {
        let Some(changed_at) = self.changed_at else {
            return;
        };
        let more_waiting = self
            .connection
            .as_ref()
            .is_some_and(|connection| !connection.events.is_empty());
        let now = Instant::now();
        if now >= self.published_at + FRAME && (!more_waiting || now >= changed_at + FRAME) {
            self.publish();
        }
    }

    fn publish(&mut self) {
        self.publisher.screen(self.terminal.screen());
        self.changed_at = None;
        self.published_at = Instant::now();
        // The highlights that are missing come with the next screen.
        if self.terminal.is_highlighting() {
            self.mark_changed();
        }
    }
}

async fn next_event(connection: &mut Option<Connection>) -> Event {
    match connection {
        Some(connection) => connection.events.recv().await.unwrap_or_else(|| {
            let reason = "the connection stopped unexpectedly".into();
            Event::Closed(CloseReason::Failed(reason))
        }),
        None => pending().await,
    }
}

/// Returns when the connection has stopped waiting for an answer.
async fn no_longer_asked(asking: &mut Option<(u64, oneshot::Sender<Answer>)>) {
    match asking {
        Some((_, sender)) => sender.closed().await,
        None => pending().await,
    }
}

/// Hands one waiting subscriber its output. Losing the race in `select!` loses no output.
async fn deliver_next(undelivered: &mut VecDeque<(Subscriber, Heard)>) {
    let Some((subscriber, _)) = undelivered.front() else {
        return pending().await;
    };
    // An error means the subscriber has gone.
    let permit = subscriber.clone().reserve_owned().await;
    if let (Some((_, heard)), Ok(permit)) = (undelivered.pop_front(), permit) {
        permit.send(heard);
    }
}

pub(crate) fn window_size(size: Size) -> WindowSize {
    WindowSize {
        columns: size.columns,
        rows: size.rows,
    }
}
