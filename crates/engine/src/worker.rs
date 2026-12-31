//! The session worker: one thread that owns the terminal, so nothing else needs a lock on it.

use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep_until};

use crate::echo::{LocalEcho, Typed};
use crate::{
    Answer, CloseReason, Event, Input, PendingQuestion, Question, Screen, Scroll, Size, Status,
    Terminal, View, WindowSize,
};

/// The shortest time between two published screens. A starting guess that task 3.11 tunes.
/// The first change after a quiet moment is published at once. A later one waits on a timer, which
/// Windows can fire up to about 16 ms late.
const FRAME: Duration = Duration::from_millis(8);

type Subscriber = mpsc::Sender<Arc<[u8]>>;

pub(crate) enum Command {
    Resize(Size),
    Scroll(Scroll),
    Subscribe(Subscriber),
    Answer(u64, Answer),
    SetLocalEcho(LocalEcho),
    /// Something typed, to show it.
    Echo(Vec<u8>),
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

    fn log(&self, line: String) {
        let mut log = Vec::clone(&self.view.log.load());
        log.push(line.into());
        self.view.log.store(Arc::new(log));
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
            let reason = CloseReason::Failed("the session stopped unexpectedly".into());
            self.status(Status::Closed(reason));
        }
    }
}

pub(crate) struct Worker {
    terminal: Box<dyn Terminal>,
    commands: mpsc::UnboundedReceiver<Command>,
    /// `None` once the connection is closed.
    connection: Option<Connection>,
    replies: Vec<u8>,
    /// Where the answer to the published question goes.
    asking: Option<(u64, oneshot::Sender<Answer>)>,
    /// How many questions there have been.
    questions: u64,
    local_echo: LocalEcho,
    /// What the device said about showing what is typed.
    device_echoes: Option<bool>,
    typed: Typed,
    subscribers: Vec<Subscriber>,
    /// Subscribers that had no room for the latest output. No more is read until they take it.
    undelivered: Vec<(Subscriber, Arc<[u8]>)>,
    publisher: Publisher,
    /// When the oldest change that isn't published yet was made.
    changed_at: Option<Instant>,
    published_at: Instant,
}

struct Connection {
    events: mpsc::Receiver<Event>,
    input: mpsc::UnboundedSender<Input>,
    /// Dropping this asks the transport to close.
    size: watch::Sender<WindowSize>,
}

impl Worker {
    pub(crate) fn new(
        terminal: Box<dyn Terminal>,
        commands: mpsc::UnboundedReceiver<Command>,
        events: mpsc::Receiver<Event>,
        input: mpsc::UnboundedSender<Input>,
        size: watch::Sender<WindowSize>,
        subscribers: Vec<Subscriber>,
        publisher: Publisher,
    ) -> Self {
        Self {
            terminal,
            commands,
            connection: Some(Connection {
                events,
                input,
                size,
            }),
            replies: Vec::new(),
            asking: None,
            questions: 0,
            local_echo: LocalEcho::default(),
            device_echoes: None,
            typed: Typed::default(),
            subscribers,
            undelivered: Vec::new(),
            publisher,
            changed_at: None,
            published_at: Instant::now(),
        }
    }

    /// Runs until every handle to the session is dropped.
    pub(crate) async fn run(mut self) {
        self.publish();
        loop {
            let next_frame = self.changed_at.map(|_| self.published_at + FRAME);
            let held_until = self.terminal.held_until().map(Instant::from_std);
            let wake_at = next_frame.into_iter().chain(held_until).min();
            // Commands come first, so scrolling and closing never wait behind output.
            tokio::select! {
                biased;
                command = self.commands.recv() => match command {
                    Some(command) => self.handle_commands(command),
                    None => break,
                },
                () = no_longer_asked(&mut self.asking) => {
                    self.asking = None;
                    self.publisher.question(None);
                }
                () = deliver_next(&mut self.undelivered) => {}
                event = next_event(&mut self.connection), if self.undelivered.is_empty() => {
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
            }
            if self
                .terminal
                .held_until()
                .is_some_and(|until| Instant::now() >= Instant::from_std(until))
            {
                self.release_held();
            }
            self.publish_if_due();
        }
        // Nobody is left to read this, but it records that the end was wanted.
        self.close(CloseReason::Requested);
    }

    /// Handles `first` and every other command that is waiting. Only the last size counts, because
    /// a full history takes a moment to wrap again and dragging the window's edge asks for many.
    fn handle_commands(&mut self, first: Command) {
        let mut size = None;
        let mut next = Some(first);
        while let Some(command) = next {
            match command {
                Command::Resize(latest) => size = Some(latest),
                command => self.handle_command(command),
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
                self.terminal.resize(size);
                if let Some(connection) = &self.connection {
                    connection.size.send_replace(window_size(size));
                }
                self.mark_changed();
            }
            Command::Scroll(scroll) => {
                self.terminal.scroll(scroll);
                self.mark_changed();
            }
            // Without a connection there is no output to come, so the subscription ends here.
            Command::Subscribe(subscriber) => {
                if self.connection.is_some() {
                    self.subscribers.push(subscriber);
                }
            }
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
            Command::Echo(bytes) => {
                if self.connection.is_some() {
                    self.typed.echo(&bytes, &mut *self.terminal);
                    self.mark_changed();
                }
            }
            Command::Close => self.close(CloseReason::Requested),
        }
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::Log(line) => self.publisher.log(line),
            Event::Question(question, sender) => self.ask(question, sender),
            Event::DeviceEchoes(echoes) => {
                self.device_echoes = Some(echoes);
                self.update_echo();
            }
            Event::Opened => self.publisher.status(Status::Open),
            Event::Output(bytes) => {
                self.terminal.feed(&bytes, &mut self.replies);
                self.typed.interrupted();
                self.mark_changed();
                self.send_replies();
                self.deliver(bytes.into());
            }
            Event::Closed(reason) => self.close(reason),
        }
    }

    fn update_echo(&self) {
        self.publisher.echoes(match self.local_echo {
            LocalEcho::On => true,
            LocalEcho::Off => false,
            LocalEcho::Auto => self.device_echoes == Some(false),
        });
    }

    fn ask(&mut self, question: Question, sender: oneshot::Sender<Answer>) {
        self.questions += 1;
        let id = self.questions;
        self.asking = Some((id, sender));
        // What the device printed before it asked, such as a banner, belongs with the question.
        self.publish();
        self.publisher
            .question(Some(PendingQuestion { id, question }));
    }

    fn release_held(&mut self) {
        self.terminal.release_held(&mut self.replies);
        self.mark_changed();
        self.send_replies();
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

    fn deliver(&mut self, bytes: Arc<[u8]>) {
        self.subscribers
            .retain(|subscriber| match subscriber.try_send(bytes.clone()) {
                Ok(()) => true,
                Err(mpsc::error::TrySendError::Full(bytes)) => {
                    self.undelivered.push((subscriber.clone(), bytes));
                    true
                }
                Err(mpsc::error::TrySendError::Closed(_)) => false,
            });
    }

    /// Closes the connection. The terminal stays, so the last screen can still be scrolled.
    fn close(&mut self, reason: CloseReason) {
        if self.connection.take().is_none() {
            return;
        }
        self.subscribers.clear();
        self.undelivered.clear();
        self.asking = None;
        self.publisher.question(None);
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
async fn deliver_next(undelivered: &mut Vec<(Subscriber, Arc<[u8]>)>) {
    let Some((subscriber, bytes)) = undelivered.last() else {
        return pending().await;
    };
    // An error means the subscriber has gone.
    if let Ok(permit) = subscriber.reserve().await {
        permit.send(bytes.clone());
    }
    undelivered.pop();
}

pub(crate) fn window_size(size: Size) -> WindowSize {
    WindowSize {
        columns: size.columns,
        rows: size.rows,
    }
}
