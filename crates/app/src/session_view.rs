//! One session, shown in a tab: its terminal, and a strip that asks questions while it connects and says why it
//! closed.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::{
    Answer, Clear, CloseReason, Forward, History, HostKeyChange, IdleText, JumpHost, LogStatus,
    LogonState, LogonStatus, LogonStep, LogonStop, PasteDelays, PasteProgress, Pattern,
    PendingQuestion, Question, Secret, Session, SessionForward, Size, Status,
};
use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    PathPromptOptions, Render, Styled as _, Task, Window, div, prelude::FluentBuilder as _, px,
    relative,
};
use gpui_kit::base::dock::{Panel, PanelEvent};
use gpui_kit::component::{
    ActiveTheme as _,
    button::{Button, ButtonVariants as _},
};
use settings::{
    ButtonSet, CommandPiece, CommandText, Mark, SavedCommand, SavedForward, SavedSession, SavedTab,
    SecretKind, SessionSettings, Settings,
};

use crate::command_form::{CommandForm, CommandFormEvent};
use crate::connection::Connection;
use crate::connection_log;
use crate::file_names::Labels;
use crate::files_panel::{FileBrowser, Leave};
use crate::find::{FindBar, FindClosed};
use crate::findable::Findable as _;
use crate::forwards;
use crate::keys;
use crate::library;
use crate::logins::{self, Asked, Logins};
use crate::logon;
use crate::mark;
use crate::opening::Opening;
use crate::panel::{key_line, panel, small_button, strip};
use crate::paste::{self, Clipboard, PasteForm, PasteFormEvent, Source};
use crate::preferences::Preferences;
use crate::question_form::{Extras, QuestionForm, QuestionFormEvent};
use crate::reconnect::{Countdown, Reconnect, may_come_back};
use crate::saved::{self, Saved};
use crate::session_log;
use crate::terminal_view::{PasteRequested, TerminalView};
use crate::text_file::{self, TextFile};
use crate::theme::FONT;

pub struct SessionView {
    /// The dock's, which has the tab bar in it too. It passes the keyboard on to the terminal.
    focus: FocusHandle,
    /// Around everything in here.
    inside: FocusHandle,
    connection: Connection,
    idle_text: Option<IdleText>,
    /// The ID of the saved session that it was opened from.
    saved: Option<String>,
    /// What is set for it. For a saved session, [`Self::own`] knows it better.
    own: SessionSettings,
    /// A saved password only goes to its address once the user has said so.
    asks_first: bool,
    name: String,
    /// The user gave this tab another name.
    renamed: bool,
    /// It was opened without connecting, and nobody has asked for that yet.
    waits: bool,
    session: Session,
    terminal: Entity<TerminalView>,
    /// The device's files, if it is an SSH connection. Without a terminal, they fill the tab.
    files: Option<Entity<FileBrowser>>,
    status: Arc<Status>,
    log: Arc<Vec<Arc<str>>>,
    forwards: Arc<Vec<SessionForward>>,
    form: Option<Entity<QuestionForm>>,
    login: Login,
    paste_form: Option<Entity<PasteForm>>,
    /// A saved command that asks something first.
    command_form: Option<Entity<CommandForm>>,
    /// The ID of the button set that the user picked for this tab.
    picked_set: Option<String>,
    /// For the next command with a tag in it.
    next_tag: u32,
    find: Option<Entity<FindBar>>,
    /// What was looked for last.
    pattern: Pattern,
    /// Chosen in the preview for this tab. Otherwise the settings have them.
    paste_delays: Option<PasteDelays>,
    pasting: Option<Arc<PasteProgress>>,
    /// Shows the progress once a paste has taken a moment, also if nothing happens then.
    show_pasting: Option<Task<()>>,
    /// Why a text file wasn't sent.
    file_problem: Option<String>,
    /// Each connection gets a log.
    logs: bool,
    log_status: Option<Arc<LogStatus>>,
    /// When the connection was ready.
    opened_at: Option<Instant>,
    /// Its tab is the one that its tab group shows.
    on_screen: bool,
    /// It is the tab in use, and nothing covers it. Otherwise it must not take the keyboard.
    in_use: bool,
    /// How much output there was when it was last on screen.
    seen: u64,
    /// The last thing in here that had the keyboard before something else got it.
    focused: Option<FocusHandle>,
    tab_status: TabStatus,
    /// What a program in the terminal calls itself.
    title: Option<Arc<str>>,
    forgetting: Forgetting,
    show_log: bool,
    reconnect: Reconnect,
    /// The logon steps of this connection, as far as they got.
    logon: Option<Arc<LogonStatus>>,
    /// The message about them was read.
    logon_dismissed: bool,
    _follow: Task<()>,
}

/// The user did something in here, so it is the tab in use.
pub struct Used;

impl EventEmitter<Used> for SessionView {}
impl EventEmitter<PanelEvent> for SessionView {}

impl Focusable for SessionView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// For the dock, which holds the tab groups.
impl Panel for SessionView {
    fn panel_name(&self) -> &'static str {
        "Session"
    }
}

/// What the dot on a tab says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStatus {
    Connecting,
    NeedsAnswer,
    Connected,
    /// Connected, and the device has printed something since the tab was last on screen.
    NewOutput,
    Closed,
}

/// Answers questions with saved and kept passwords, for one connection.
#[derive(Default)]
struct Login {
    /// The last question that was looked at.
    asked: u64,
    /// The logon step that asked it. The steps can be further on once an answer is noted here.
    step: usize,
    /// It is being answered, so the user doesn't need to see it.
    hidden: bool,
    _reading: Option<Task<()>>,
    /// Each password is sent once. If it is wrong, sending it again could lock an account.
    used: Vec<Sent>,
    /// What to tell the user with the question.
    note: Option<String>,
    /// The saved password didn't work before, so it is only sent if the user says so.
    offers_saved: bool,
    /// What the user typed and wants to keep, if it turns out to be right.
    typed: Vec<(Asked, Secret)>,
    /// The logon steps sent these, and the device hasn't shown yet that they are right.
    logon: Vec<LogonSecret>,
    /// When the last step was done.
    logon_done: Option<Instant>,
}

struct Sent {
    asked: Asked,
    from: SecretFrom,
    /// The ID of the jump host that asked, if it wasn't the device.
    jump_host: Option<String>,
}

struct LogonSecret {
    step: usize,
    asked: Asked,
    from: SecretFrom,
    /// Kept until the app closes if it is right.
    keep: Option<Secret>,
}

/// Devices count their own messages from low numbers.
const FIRST_TAG: u32 = 101;

/// A device that hangs up so soon after a password didn't like it.
const LOGON_REFUSED: Duration = Duration::from_secs(10);

#[derive(Clone, PartialEq)]
enum SecretFrom {
    /// Typed earlier, and kept until the app closes.
    Kept,
    /// The credential's ID.
    Saved(String),
}

/// What became of the old key after "Forget the old key".
enum Forgetting {
    NotAsked,
    Running,
    Done,
    Failed(String),
}

impl SessionView {
    /// Starts a session that is the tab in use from the start, with the keyboard.
    pub fn open(
        mut opening: Opening,
        size: Size,
        window: &mut Window,
        cx: &mut App,
    ) -> io::Result<Entity<Self>> {
        let (connection, own) = (&mut opening.connection, &opening.settings);
        let settings = cx.global::<Preferences>().for_session(own);
        connection.set_terminal_name(&settings.terminal.name);
        use_credential(connection, cx);
        let id = opening.saved.as_ref().map(|saved| &*saved.id);
        let steps = logon_steps(connection, id, own, cx);
        let session = connection.open(size, steps, opening.waits)?;
        session.set_idle_text(opening.idle_text.clone());
        if let Connection::Ssh(..) = connection {
            let forwards = own.forwards.iter().flatten();
            for forward in forwards.filter_map(forwards::from_saved) {
                session.add_forward(forward);
            }
        }
        Ok(cx.new(|cx| Self::new(opening, session, size, window, cx)))
    }

    fn new(
        opening: Opening,
        session: Session,
        size: Size,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Opening {
            connection,
            idle_text,
            settings: own,
            saved,
            asks_first,
            waits,
        } = opening;
        let (saved, name) = match saved {
            Some(saved) => (Some(saved.id), saved.name),
            None => (None, connection.name()),
        };
        if saved.is_some() {
            cx.observe_global::<Saved>(|this, cx| {
                // A session that was deleted keeps its last name and settings here.
                let Some(saved) = this.saved_session(cx) else {
                    return;
                };
                let name = saved.name.clone();
                let own = cx.global::<Saved>().sessions().settings_of(saved);
                this.own = own.clone();
                (this.terminal).update(cx, |terminal, cx| terminal.use_own(own, cx));
                if name != this.name && !this.renamed {
                    this.name = name;
                }
                // The tab may have another color now.
                cx.notify();
            })
            .detach();
        }
        let (focus, inside) = (cx.focus_handle(), cx.focus_handle());
        cx.on_focus_in(&inside, window, |_, _, cx| cx.emit(Used))
            .detach();
        // The dock knows only this one.
        cx.on_focus(&focus, window, Self::focus_main).detach();
        let terminal =
            cx.new(|cx| TerminalView::new(session.clone(), own.clone(), size, window, cx));
        cx.subscribe_in(&terminal, window, |this, _, event, window, cx| {
            let PasteRequested(text) = event;
            this.paste(text, window, cx);
        })
        .detach();
        Self::choose_keys(&connection, &terminal, cx);
        let files_only = connection.is_files_only();
        let files =
            (connection.is_ssh()).then(|| cx.new(|cx| FileBrowser::new(files_only, window, cx)));
        if let Some(files) = (files.as_ref()).filter(|_| files_only) {
            files.update(cx, |files, cx| files.focus(window, cx));
        }
        if let Some(files) = &files {
            cx.subscribe_in(files, window, |this, _, _: &Leave, window, cx| {
                this.focus_main(window, cx);
            })
            .detach();
        }
        let logs = terminal.read(cx).settings().log.every_connection && !files_only;
        if logs && !waits {
            start_log(
                &session,
                labels(&connection, &name, saved.as_deref(), cx),
                cx,
            );
        }
        let opened_at = (*session.status() == Status::Open).then(Instant::now);
        Self {
            focus,
            inside,
            idle_text,
            saved,
            own,
            asks_first,
            name,
            renamed: false,
            waits,
            files,
            logs,
            log_status: None,
            status: session.status(),
            log: session.connection_log(),
            forwards: session.forwards(),
            _follow: Self::follow(&session, window, cx),
            paste_delays: None,
            show_pasting: None,
            paste_form: None,
            command_form: None,
            picked_set: None,
            next_tag: FIRST_TAG,
            find: None,
            pattern: Pattern::default(),
            pasting: None,
            file_problem: None,
            connection,
            session,
            terminal,
            form: None,
            opened_at,
            on_screen: true,
            in_use: true,
            login: Login::default(),
            seen: 0,
            focused: None,
            tab_status: TabStatus::Connecting,
            title: None,
            forgetting: Forgetting::NotAsked,
            show_log: false,
            reconnect: Reconnect::default(),
            logon: None,
            logon_dismissed: false,
        }
    }

    /// The keys go with the terminal that the device was told about when it connected.
    fn choose_keys(connection: &Connection, terminal: &Entity<TerminalView>, cx: &mut App) {
        terminal.update(cx, |terminal, _| {
            let vt = keys::is_vt(&terminal.settings().terminal.name) && !connection.is_local();
            terminal.use_vt_keys(vt);
        });
    }

    /// The user's settings as they are for this session.
    pub fn settings<'a>(&self, cx: &'a App) -> &'a Settings {
        self.terminal.read(cx).settings()
    }

    /// The color that it is marked with.
    pub fn mark(&self, cx: &App) -> Option<Mark> {
        self.terminal.read(cx).mark()
    }

    fn saved_session<'a>(&self, cx: &'a App) -> Option<&'a SavedSession> {
        cx.global::<Saved>()
            .sessions()
            .session(self.saved.as_deref()?)
    }

    /// Everything that is set for it now.
    fn own(&self, cx: &App) -> SessionSettings {
        let saved = self.saved_session(cx);
        let now = saved.map(|saved| cx.global::<Saved>().sessions().settings_of(saved));
        now.unwrap_or_else(|| self.own.clone())
    }

    /// What its tab is called.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn rename(&mut self, name: String, cx: &mut Context<Self>) {
        self.renamed = true;
        self.name = name;
        cx.notify();
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// For the names of files.
    pub fn labels(&self, cx: &App) -> Labels {
        labels(&self.connection, &self.name, self.saved.as_deref(), cx)
    }

    /// Everything that the terminal holds now.
    pub fn history(&self) -> History {
        self.session.history()
    }

    pub fn tab_status(&self) -> TabStatus {
        self.tab_status
    }

    /// The file that a log is being written to.
    pub fn log_path(&self) -> Option<&Path> {
        match self.log_status.as_deref() {
            Some(LogStatus::Writing(path)) => Some(path),
            _ => None,
        }
    }

    /// What another tab to the same device needs.
    pub fn opening(&self, cx: &App) -> Result<Opening, String> {
        let opening = match self.saved_session(cx) {
            // It may have been edited.
            Some(saved) => Opening::saved(saved, cx.global::<Saved>().sessions())?,
            None => Opening {
                settings: self.own.clone(),
                ..Opening::plain(self.connection.clone(), self.idle_text.clone())
            },
        };
        Ok(Opening {
            asks_first: self.asks_first,
            ..opening
        })
    }

    /// What opens this tab again later. A connection that was lost is one to make again, and one
    /// that the user or the device ended, or that was refused, isn't.
    pub fn to_saved(&self, cx: &App) -> SavedTab {
        let connects = match &*self.status {
            _ if self.waits => false,
            Status::Connecting | Status::Open => true,
            Status::Closed(CloseReason::Lost(_)) => true,
            Status::Closed(_) => self.is_waiting(),
        };
        let tab = SavedTab {
            name: self.name.clone(),
            renamed: self.renamed,
            waits: !connects,
            ..SavedTab::default()
        };
        if self.is_saved(cx) {
            return SavedTab {
                session: self.saved.clone(),
                ..tab
            };
        }
        match &self.connection {
            Connection::LocalShell(shell) => SavedTab {
                program: (shell.program.iter().chain(&shell.args)).cloned().collect(),
                ..tab
            },
            Connection::ShellNamed(shell) => SavedTab {
                shell: Some(shell.0.clone()),
                ..tab
            },
            connection => {
                let mut settings = match self.own == SessionSettings::default() {
                    true => connection.chosen(),
                    false => self.own.clone(),
                };
                let address = connection.address().unwrap_or_default();
                // The address has these, so that two tabs to one device look the same.
                settings.port = None;
                if address.contains('@') {
                    settings.user = None;
                }
                SavedTab {
                    address: Some(address),
                    settings,
                    ..tab
                }
            }
        }
    }

    /// Whether it could ever forward a port.
    pub fn can_forward(&self) -> bool {
        self.connection.is_ssh()
    }

    pub fn is_saved(&self, cx: &App) -> bool {
        self.saved_session(cx).is_some()
    }

    pub fn forwards(&self) -> &Arc<Vec<SessionForward>> {
        &self.forwards
    }

    /// `keep` saves it with the session, if that is saved.
    pub fn add_forward(&self, forward: Forward, keep: bool, cx: &mut App) {
        if keep {
            let saved = forwards::to_saved(&forward);
            self.change_saved_forwards(move |all| all.push(saved.clone()), cx);
        }
        self.session.add_forward(forward);
    }

    /// Also from the saved session.
    pub fn remove_forward(&self, id: u64, cx: &mut App) {
        if let Some(known) = self.forwards.iter().find(|known| known.id == id) {
            let saved = forwards::to_saved(&known.forward);
            let all = cx.global::<Saved>().sessions();
            let is_kept = (self.saved_session(cx))
                .and_then(|session| all.settings_of(session).forwards)
                .is_some_and(|all| all.contains(&saved));
            if is_kept {
                let forget = move |all: &mut Vec<SavedForward>| {
                    all.retain(|other| *other != saved);
                };
                self.change_saved_forwards(forget, cx);
            }
        }
        self.session.remove_forward(id);
    }

    pub fn restart_forward(&self, id: u64) {
        self.session.restart_forward(id);
    }

    fn change_saved_forwards(
        &self,
        change: impl Fn(&mut Vec<SavedForward>) + Send + 'static,
        cx: &mut App,
    ) {
        let Some(id) = self.saved.clone() else {
            return;
        };
        let change = move |sessions: &mut settings::Sessions| {
            if let Some(mut session) = sessions.session(&id).cloned() {
                // A session that changes what its folder has gets a list of its own.
                let mut forwards = sessions.settings_of(&session).forwards.unwrap_or_default();
                change(&mut forwards);
                let around = sessions.inherited(session.folder.as_deref(), None).settings;
                let differs = forwards != around.forwards.unwrap_or_default();
                session.settings.forwards = differs.then_some(forwards);
                sessions.put_session(session);
            }
        };
        saved::change(change, cx);
    }

    #[cfg(test)]
    pub fn files(&self) -> Option<&Entity<FileBrowser>> {
        self.files.as_ref()
    }

    /// For the sidebar, unless they are in the tab itself.
    pub fn files_beside(&self) -> Option<&Entity<FileBrowser>> {
        (self.files.as_ref()).filter(|_| !self.connection.is_files_only())
    }

    /// Whether there is a terminal that is connected.
    pub fn is_open(&self) -> bool {
        *self.status == Status::Open && !self.connection.is_files_only()
    }

    /// Without one, the tab shows the files of the device.
    pub fn has_terminal(&self) -> bool {
        !self.connection.is_files_only()
    }

    /// For how long the device can be used already.
    pub fn open_for(&self) -> Option<Duration> {
        self.is_open().then_some(self.opened_at?.elapsed())
    }

    pub fn grid_now(&self) -> Size {
        self.session.screen().size
    }

    /// Why the command window leaves this one out, if it does.
    pub fn takes_no_commands(&self) -> Option<&'static str> {
        if self.connection.is_files_only() {
            return Some("shows only files");
        }
        // Not as it was last drawn, because a command must not wait for the next connection.
        if *self.session.status() != Status::Open {
            return Some("not connected");
        }
        // The text could end up where the steps send a password.
        let logon = self.session.logon();
        let logging_on = logon.is_some_and(|logon| logon.state == LogonState::Running);
        logging_on.then_some("still logging in")
    }

    /// Types text and Enter, with this tab's delays. Returns whether it could be sent.
    pub fn type_command(&self, text: &str, cx: &App) -> bool {
        self.terminal.read(cx).show_newest();
        let text = format!("{}\n", text.trim_matches(['\r', '\n']));
        let sent = self.session.type_text(&text, self.paste_delays(cx));
        sent.is_ok()
    }

    /// When the text that is still being sent was started.
    pub fn sending_since(&self) -> Option<Instant> {
        Some(self.session.paste_progress()?.started)
    }

    /// Drops what is left of it.
    pub fn stop_sending(&self) {
        self.session.cancel_paste();
    }

    pub fn send_break(&self) {
        // This fails only when the session has closed, and then the window says so.
        let _ = self.session.send_break();
    }

    /// Undoes what programs on the device switched on in this terminal.
    pub fn reset(&self) {
        self.session.reset();
    }

    pub fn has_selection(&self) -> bool {
        let screen = self.session.screen();
        screen.selection.iter().any(|columns| !columns.is_empty())
    }

    pub fn select_all(&self) {
        self.session.select_all();
    }

    pub fn copy(&self, cx: &App) {
        paste::copy(&self.session, &[Clipboard::Usual], cx);
    }

    pub fn paste_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = Clipboard::Usual.read(cx) {
            self.paste(&text, window, cx);
        }
    }

    /// Reconnecting starts another log if there was one.
    pub fn toggle_log(&mut self, cx: &App) {
        self.logs = self.log_path().is_none();
        match self.logs {
            true => start_log(&self.session, self.labels(cx), cx),
            false => self.session.stop_log(),
        }
    }

    #[cfg(test)]
    pub fn screen(&self) -> Arc<engine::Screen> {
        self.session.screen()
    }

    /// Hangs up. The tab stays.
    pub fn disconnect(&self) {
        self.session.close();
    }

    #[cfg(test)]
    pub fn has_shown_output(&self) -> bool {
        self.seen > 0
    }

    #[cfg(test)]
    pub fn is_flashing(&self, cx: &App) -> bool {
        self.terminal.read(cx).is_flashing()
    }

    #[cfg(test)]
    pub fn rows(&self, cx: &App) -> u16 {
        self.terminal.read(cx).grid().rows
    }

    /// For the window's title.
    pub fn title(&self) -> String {
        match &self.title {
            Some(title) => title.to_string(),
            None if self.saved.is_some() => self.name.clone(),
            None => (self.connection.address()).unwrap_or_else(|| self.connection.name()),
        }
    }

    /// The room that its terminal has, once it was drawn.
    pub fn area(&self, cx: &App) -> Option<gpui::Size<gpui::Pixels>> {
        self.terminal.read(cx).area()
    }

    /// What it has room for without zoom.
    #[cfg(test)]
    pub fn grid(&self, window: &Window, cx: &App) -> Size {
        let area = self.area(cx).expect("it was drawn");
        crate::terminal_view::grid_size(area, self.settings(cx), window, cx)
    }

    /// Makes the text larger or smaller by this many steps, or resets it.
    pub fn zoom(&self, steps: Option<i32>, cx: &mut App) {
        (self.terminal).update(cx, |terminal, cx| terminal.zoom(steps, cx));
    }

    /// Its tab group shows its tab, or another one.
    pub fn set_on_screen(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_screen != on {
            self.on_screen = on;
            self.update(window, cx);
            cx.notify();
        }
    }

    /// It is the tab in use now, and gets the keyboard.
    pub fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.in_use = true;
        let focused = self.focused.take();
        // A click has already put the keyboard where it belongs.
        if !self.inside.contains_focused(window, cx) {
            match focused {
                Some(focused) => focused.focus(window, cx),
                None => {
                    // A form that is made again takes the keyboard.
                    self.form = None;
                    self.focus_main(window, cx);
                }
            }
        }
        self.update(window, cx);
        cx.notify();
    }

    /// Another tab is in use now, or something covers this one.
    pub fn leave(&mut self, window: &Window, cx: &App) {
        if std::mem::take(&mut self.in_use) {
            let focused = window.focused(cx);
            self.focused = focused.filter(|focused| self.inside.contains(focused, window));
        }
    }

    /// For when what had the keyboard in here is gone.
    fn give_to_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.in_use {
            true => self.focus_main(window, cx),
            false => self.focused = None,
        }
    }

    /// Gives the keyboard to the terminal, or to the files if there is none.
    fn focus_main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(files) = (self.files.as_ref()).filter(|_| self.connection.is_files_only()) {
            files.update(cx, |files, cx| files.focus(window, cx));
            return;
        }
        (self.terminal).update(cx, |terminal, cx| terminal.focus(window, cx));
    }

    /// Opens the box for finding text, or goes back to it.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connection.is_files_only() {
            return;
        }
        if let Some(find) = &self.find {
            find.update(cx, |find, cx| find.focus(window, cx));
            return;
        }
        let (session, pattern) = (self.session.clone(), self.pattern.clone());
        let find = cx.new(|cx| FindBar::new(session, pattern, window, cx));
        // It lives as long as the box.
        cx.subscribe_in(&find, window, |this, find, _: &FindClosed, window, cx| {
            this.pattern = find.read(cx).pattern().clone();
            this.find = None;
            this.session.find(None);
            this.focus_main(window, cx);
            cx.notify();
        })
        .detach();
        self.find = Some(find);
        cx.notify();
    }

    /// Looks up the selected text in the browser.
    pub fn search_web(&self, cx: &mut Context<Self>) {
        let selected = self.session.copy();
        let search = cx.global::<Preferences>().web().search.clone();
        cx.spawn(async move |_, cx| {
            if let Some(text) = selected.await.as_deref().and_then(search_text) {
                cx.update(|cx| cx.open_url(&format!("{search}{text}")));
            }
        })
        .detach();
    }

    pub fn clear(&self, what: Clear) {
        self.session.clear(what);
    }

    /// A full-screen program has no history, and wouldn't know that its screen is gone.
    pub fn can_clear(&self) -> bool {
        !self.connection.is_files_only() && !self.session.screen().modes.alternate_screen
    }

    /// Sends one line at once, and shows several first.
    fn paste(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Like keys, nothing goes to a device that isn't ready.
        if *self.session.status() != Status::Open {
            return;
        }
        // One line with a line break counts too, because it would press Enter.
        if !self.settings(cx).paste.preview_lines || !text.contains(['\r', '\n']) {
            self.send_paste(text, cx);
            return;
        }
        self.preview(Source::Clipboard, text, window, cx);
    }

    /// Lets the user pick a text file, and shows it before it is typed.
    pub fn choose_text_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_problem = None;
        cx.notify();
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let file = match chosen.await {
                Ok(Ok(Some(paths))) => {
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    let reading = async move { text_file::read(&path) };
                    cx.background_executor().spawn(reading).await
                }
                // Some Linux desktops have none.
                Ok(Err(_)) => Err("No file picker opened. Paste the text instead.".into()),
                // Nothing was chosen, or the window is closing.
                Ok(Ok(None)) | Err(_) => return,
            };
            // This fails when the tab has closed.
            let _ = this.update_in(cx, |this, window, cx| match file {
                // Its text has nowhere to go if the session closed meanwhile.
                Ok(_) if *this.session.status() != Status::Open => {}
                Ok(TextFile { name, text }) => {
                    this.preview(Source::File(name), &text, window, cx);
                }
                Err(problem) => {
                    this.file_problem = Some(problem);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Shows text that is sent when the user says so.
    fn preview(&mut self, source: Source, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let typed = matches!(source, Source::File(_));
        let shown = self.paste_delays(cx);
        let form = cx.new(|cx| PasteForm::new(source, text, shown, window, cx));
        let focus = form.read(cx).focus_handle().clone();
        match self.in_use {
            true => focus.focus(window, cx),
            // It gets the keyboard when its tab is shown.
            false => self.focused = Some(focus),
        }
        // It lives as long as the form.
        cx.subscribe_in(&form, window, move |this, _, event, window, cx| {
            if let PasteFormEvent::Paste { text, delays } = event {
                if *delays != shown {
                    this.paste_delays = Some(*delays);
                }
                if typed {
                    this.terminal.read(cx).show_newest();
                    // This fails only when the session has closed, and then the window says so.
                    let _ = this.session.type_text(text, *delays);
                } else {
                    this.send_paste(text, cx);
                }
            }
            this.paste_form = None;
            this.focus_main(window, cx);
            cx.notify();
        })
        .detach();
        self.paste_form = Some(form);
        cx.notify();
    }

    fn paste_delays(&self, cx: &App) -> PasteDelays {
        self.paste_delays.unwrap_or_else(|| {
            let settings = &self.settings(cx).paste;
            paste::delays(settings, self.connection.is_serial())
        })
    }

    fn send_paste(&self, text: &str, cx: &App) {
        self.terminal.read(cx).show_newest();
        // This fails only when the session has closed, and then the window says so.
        let _ = self.session.paste(text, self.paste_delays(cx));
    }

    /// The button set that was picked for the tab, or else the one in its settings. One that was
    /// deleted counts as none.
    pub fn button_set<'a>(&self, cx: &'a App) -> Option<&'a ButtonSet> {
        let all = library::get(cx);
        let picked = self.picked_set.as_deref().and_then(|id| all.set(id));
        picked.or_else(|| all.set(self.own.button_set.as_deref()?))
    }

    pub fn pick_button_set(&mut self, id: &str, cx: &mut Context<Self>) {
        self.picked_set = Some(id.into());
        cx.notify();
    }

    /// Whether keys go to the terminal now.
    pub fn takes_keys(&self, window: &Window, cx: &App) -> bool {
        self.terminal.read(cx).takes_keys(window)
    }

    /// Sends a saved command, or asks for its values first.
    pub fn run_command(
        &mut self,
        command: &SavedCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = command.text().filter(|_| self.is_open()) else {
            return;
        };
        if !command.confirm && text.asks().is_empty() {
            self.send_command(&text, &[], cx);
            return;
        }
        let form = {
            let (command, text) = (command.clone(), text.clone());
            cx.new(|cx| CommandForm::new(command, text, window, cx))
        };
        let focus = form.read(cx).first_focus(cx);
        match self.in_use {
            true => focus.focus(window, cx),
            false => self.focused = Some(focus),
        }
        // It lives as long as the form.
        cx.subscribe_in(&form, window, move |this, _, event, window, cx| {
            if let CommandFormEvent::Send(answers) = event {
                this.send_command(&text, answers, cx);
            }
            this.command_form = None;
            this.give_to_terminal(window, cx);
            cx.notify();
        })
        .detach();
        self.command_form = Some(form);
        cx.notify();
    }

    fn send_command(&mut self, text: &CommandText, answers: &[(String, String)], cx: &App) {
        let parts = library::fill(text, answers, self.next_tag);
        if text.0.contains(&CommandPiece::Tag) {
            self.next_tag += 1;
        }
        self.terminal.read(cx).show_newest();
        // This fails only when the session has closed, and then the window says so.
        let _ = self.session.type_command(parts, self.paste_delays(cx));
    }

    fn current_tab_status(&self) -> TabStatus {
        match *self.status {
            Status::Closed(_) => TabStatus::Closed,
            _ if self.session.question().is_some() && !self.login.hidden => TabStatus::NeedsAnswer,
            Status::Connecting => TabStatus::Connecting,
            Status::Open if self.session.received() != self.seen => TabStatus::NewOutput,
            Status::Open => TabStatus::Connected,
        }
    }

    fn follow(session: &Session, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        let mut changes = session.changes();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let updated = this.update_in(cx, |this, window, cx| this.update(window, cx));
                if updated.is_err() || !changes.changed().await {
                    break;
                }
            }
        })
    }

    /// Picks up a change. Most changes are only new output, which the terminal draws by itself.
    fn update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (status, log) = (self.session.status(), self.session.connection_log());
        if !Arc::ptr_eq(&status, &self.status) || !Arc::ptr_eq(&log, &self.log) {
            if *status == Status::Open && *self.status != Status::Open {
                self.opened_at = Some(Instant::now());
            }
            let just_closed =
                !Arc::ptr_eq(&status, &self.status) && matches!(*status, Status::Closed(_));
            (self.status, self.log) = (status, log);
            if just_closed {
                self.closed(window, cx);
            }
            cx.notify();
        }
        let forwards = self.session.forwards();
        if !Arc::ptr_eq(&forwards, &self.forwards) {
            self.forwards = forwards;
            cx.notify();
        }
        if *self.status == Status::Open {
            self.reconnect.opened(cx.background_executor().now());
        }
        if let Some(files) = &self.files {
            let of_device = self.session.files();
            files.update(cx, |files, cx| files.set_files(of_device, cx));
        }
        let log_status = self.session.log();
        if log_status != self.log_status {
            self.log_status = log_status;
            cx.notify();
        }
        let pasting = self.session.paste_progress();
        if pasting != self.pasting {
            if pasting.is_none() {
                self.show_pasting = None;
            } else if self.show_pasting.is_none() {
                self.show_pasting = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(paste::SHORT).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                }));
            }
            self.pasting = pasting;
            cx.notify();
        }
        // Its text has nowhere to go.
        let closed = matches!(*self.status, Status::Closed(_));
        let had_form =
            closed && (self.paste_form.take().is_some() | self.command_form.take().is_some());
        if had_form {
            self.give_to_terminal(window, cx);
            cx.notify();
        }
        if self.on_screen {
            self.seen = self.session.received();
        }
        let asked = self.session.question();
        match &asked {
            Some(asked) if asked.id != self.login.asked => self.find_password(asked, window, cx),
            Some(_) => {}
            None => self.login.hidden = false,
        }
        self.logon_went_on(cx);
        // A question that a saved password answers needs nobody.
        if asked.is_some() && !self.login.hidden {
            self.reconnect.asked();
        }
        self.login_ended(cx);
        let tab_status = self.current_tab_status();
        let screen = self.session.screen();
        if (tab_status, &screen.title) != (self.tab_status, &self.title) {
            self.tab_status = tab_status;
            self.title = screen.title.clone();
            cx.notify();
        }
        if !self.on_screen {
            return;
        }

        let asked = asked.filter(|_| !self.login.hidden);
        let shown = self.form.as_ref().map(|form| form.read(cx).id());
        if asked.as_ref().map(|asked| asked.id) == shown {
            return;
        }
        // A connection that starts by itself must not take the keyboard from somebody who types
        // in the sidebar, for example. What they type could be sent as a password.
        let terminal_is_used = self.terminal.read(cx).has_keyboard(window);
        let form_is_used =
            (self.form.as_ref()).is_some_and(|form| form.read(cx).has_keyboard(window, cx));
        let before = window.focused(cx);
        let used_elsewhere = (before.clone())
            .filter(|_| self.reconnect.is_trying() && !terminal_is_used && !form_is_used);
        self.form = asked.map(|asked| {
            let session = self.session.clone();
            let jump_host = asked.jump_host.as_deref();
            let jump_host = jump_host.and_then(|id| self.jump_host(id));
            let extras = Extras {
                is_saved: self.saved_session(cx).is_some() || jump_host.is_some(),
                jump_host: jump_host.map(|jump| jump.name),
                note: self.login.note.clone(),
                offers_saved: self.login.offers_saved,
            };
            let form = cx.new(|cx| QuestionForm::new(session, asked, extras, window, cx));
            // It lives as long as the form.
            cx.subscribe_in(&form, window, |this, _, event, window, cx| match event {
                QuestionFormEvent::OldAlgorithmsAllowed(jump_host) => {
                    this.allow_old_algorithms(jump_host.as_deref(), cx);
                }
                QuestionFormEvent::Keep(asked @ Asked::Logon { .. }, secret) => {
                    let keep = Some(secret.clone());
                    this.sent_to_logon(asked.clone(), SecretFrom::Kept, keep);
                }
                QuestionFormEvent::Keep(asked, secret) => {
                    this.login.typed.push((asked.clone(), secret.clone()));
                }
                QuestionFormEvent::UseSaved => this.use_saved(window, cx),
            })
            .detach();
            form
        });
        if let Some(used) = used_elsewhere {
            used.focus(window, cx);
        } else if self.form.is_none() {
            self.give_to_terminal(window, cx);
        } else if !self.in_use {
            // A new form takes the keyboard, which belongs to the tab in use.
            self.focused = window.focused(cx);
            match before {
                Some(before) => before.focus(window, cx),
                None => window.blur(cx),
            }
        }
        cx.notify();
    }

    /// Sends the saved password after all.
    pub fn use_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pending) = self.session.question()
            && let Some(asked) = Asked::of(&pending.question)
            && let Some(id) = self.credential_for(&pending, cx)
        {
            if self.is_new_to(&pending, &asked, &id, cx) {
                logins::allow(id.clone(), self.connection.place(), cx);
            }
            self.read_password(&pending, asked, id, window, cx);
            self.update(window, cx);
        }
    }

    #[cfg(test)]
    /// What is said with the question that the user sees, if there is one.
    pub fn question(&self, _: &App) -> Option<Option<String>> {
        self.form.as_ref().map(|_| self.login.note.clone())
    }

    /// For a test that waits in vain.
    #[cfg(test)]
    pub fn connection_state(&self) -> String {
        let (status, log) = (self.session.status(), self.session.connection_log());
        let (question, logon) = (self.session.question(), self.session.logon());
        format!("{status:?}, {question:?}, {logon:?}, {log:?}")
    }

    fn jump_host(&self, id: &str) -> Option<JumpHost> {
        let mut found = None;
        self.connection.clone().each_jump_host(|jump| {
            if jump.id == id {
                found = Some(jump.clone());
            }
        });
        found
    }

    /// For the device, or for a jump host on the way to it.
    fn allow_old_algorithms(&mut self, jump_host: Option<&str>, cx: &mut App) {
        match jump_host {
            Some(id) => self.connection.each_jump_host(|jump| {
                jump.ssh.settings.old_algorithms |= jump.id == id;
            }),
            None => self.connection.allow_old_algorithms(),
        }
        if let Some(id) = jump_host.map(str::to_owned).or_else(|| self.saved.clone()) {
            let allow = move |all: &mut settings::Sessions| {
                if let Some(mut session) = all.session(&id).cloned() {
                    session.settings.old_algorithms = Some(true);
                    all.put_session(session);
                }
            };
            saved::change(allow, cx);
        }
    }

    /// The ID of the saved credential that may answer a question.
    fn credential_for(&self, pending: &PendingQuestion, cx: &App) -> Option<String> {
        if let Some(jump_host) = &pending.jump_host {
            let all = cx.global::<Saved>().sessions();
            let credential = all.settings_of(all.session(jump_host)?).credential;
            return credential.filter(|id| !id.is_empty());
        }
        let id = match &pending.question {
            Question::Logon(value) => logon::credential_of(value),
            _ => self.connection.credential(),
        };
        id.map(Into::into)
    }

    /// Whether the user has to say first that a saved password may go to this device.
    fn is_new_to(&self, pending: &PendingQuestion, asked: &Asked, id: &str, cx: &App) -> bool {
        // A jump host is a saved session, and a passphrase goes nowhere.
        self.asks_first
            && pending.jump_host.is_none()
            && asked.kind() == SecretKind::Password
            && !(cx.global::<Logins>()).is_allowed(id, &self.connection.place())
    }

    /// Answers a new question with a password that we have, or finds out what to tell the user.
    fn find_password(
        &mut self,
        pending: &PendingQuestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let step = self.session.logon().map_or(0, |logon| logon.step);
        let login = &mut self.login;
        (login.asked, login.step) = (pending.id, step);
        login.hidden = false;
        login._reading = None;
        login.note = None;
        login.offers_saved = false;
        let Some(asked) = Asked::of(&pending.question) else {
            return;
        };
        // It is asked again, so what was typed was wrong.
        login.typed.retain(|(typed, _)| *typed != asked);
        let name = |id: &str, cx: &App| {
            let credentials = cx.global::<Logins>().credentials();
            (credentials.get(id)).map(|credential| credential.name.clone())
        };
        if let Some(Sent { from, .. }) = login.used.iter().find(|used| used.asked == asked) {
            let what = what(asked.kind());
            login.note = Some(match from {
                SecretFrom::Kept => format!("The {what} you typed before didn't work."),
                SecretFrom::Saved(id) => {
                    let name = name(id, cx).unwrap_or_default();
                    format!("The saved {what} \"{name}\" didn't work.")
                }
            });
            let from = from.clone();
            did_not_work(asked, from, cx);
            return;
        }
        if let Some(kept) = cx.global::<Logins>().kept(&asked).cloned() {
            login.hidden = true;
            self.sent(pending, asked.clone(), SecretFrom::Kept);
            // It fails if the connection ended meanwhile, and then the window says so.
            let _ = (self.session).answer(pending.id, answer(&asked, kept));
            return;
        }
        let Some(id) = self.credential_for(pending, cx) else {
            return;
        };
        let login = &mut self.login;
        let Some(credential) = cx.global::<Logins>().credentials().get(&id) else {
            login.note = Some("The credential of this session was deleted.".into());
            return;
        };
        if credential.kind != asked.kind() {
            return;
        }
        if cx.global::<Logins>().was_refused(&id, &asked) {
            let (what, name) = (what(asked.kind()), &credential.name);
            login.note = Some(format!(
                "The saved {what} \"{name}\" didn't work last time, so it wasn't sent again."
            ));
            login.offers_saved = true;
            return;
        }
        let name = credential.name.clone();
        if self.is_new_to(pending, &asked, &id, cx) {
            let place = self.connection.place();
            self.login.note = Some(format!(
                "The saved password \"{name}\" was never sent to {place} before."
            ));
            self.login.offers_saved = true;
            return;
        }
        self.read_password(pending, asked, id, window, cx);
    }

    /// Remembers what was sent, until it is clear whether it was right.
    fn sent(&mut self, pending: &PendingQuestion, asked: Asked, from: SecretFrom) {
        match asked {
            Asked::Logon { .. } => self.sent_to_logon(asked, from, None),
            _ => self.login.used.push(Sent {
                asked,
                from,
                jump_host: pending.jump_host.clone(),
            }),
        }
    }

    fn sent_to_logon(&mut self, asked: Asked, from: SecretFrom, keep: Option<Secret>) {
        self.login.logon.push(LogonSecret {
            step: self.login.step,
            asked,
            from,
            keep,
        });
    }

    /// Finds out from how far the logon steps got which passwords were right.
    fn logon_went_on(&mut self, cx: &mut Context<Self>) {
        let logon = self.session.logon();
        if logon != self.logon {
            self.logon = logon;
            self.logon_dismissed = false;
            cx.notify();
        }
        let Some(logon) = self.logon.clone().filter(|_| !self.login.logon.is_empty()) else {
            return;
        };
        // The step after the one with the password got what it waited for.
        let reached = match &logon.state {
            LogonState::Done => logon.count + 1,
            _ => logon.step,
        };
        let sent = std::mem::take(&mut self.login.logon);
        let (right, open): (Vec<_>, Vec<_>) =
            (sent.into_iter()).partition(|secret| secret.step + 2 <= reached);
        keep_typed(right, cx);
        match &logon.state {
            LogonState::Running => self.login.logon = open,
            // The password went out last, so only what the device does now can tell.
            LogonState::Done => {
                let now = cx.background_executor().now();
                let done = *self.login.logon_done.get_or_insert(now);
                if now.duration_since(done) >= LOGON_REFUSED {
                    keep_typed(open, cx);
                } else if matches!(*self.status, Status::Closed(_)) {
                    logon_refused(open, cx);
                } else {
                    self.login.logon = open;
                }
            }
            LogonState::Stopped(LogonStop::ByUser | LogonStop::Invalid(_)) => {}
            LogonState::Stopped(_) => logon_refused(open, cx),
        }
    }

    /// Answers a question from the keychain. Only this tab waits if the system wants it unlocked.
    fn read_password(
        &mut self,
        pending: &PendingQuestion,
        asked: Asked,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reading = cx.global::<Logins>().keychain().read(&id);
        let pending = pending.clone();
        self.login.hidden = true;
        self.login._reading = Some(cx.spawn_in(window, async move |this, cx| {
            let read = reading.await;
            // This fails when the tab has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                let note = match read {
                    Ok(Some(secret)) => {
                        this.sent(&pending, asked.clone(), SecretFrom::Saved(id));
                        let _ = (this.session).answer(pending.id, answer(&asked, secret.into()));
                        return;
                    }
                    Ok(None) => format!(
                        "This computer's keychain doesn't have the {}. You can type it again \
                         under Credentials.",
                        what(asked.kind())
                    ),
                    Err(problem) => problem.to_string(),
                };
                this.login.note = Some(note);
                this.login.hidden = false;
                this.update(window, cx);
            });
        }));
        cx.notify();
    }

    /// Draws the conclusions once the device has let us in or has hung up.
    fn login_ended(&mut self, cx: &mut App) {
        match &*self.status {
            Status::Connecting => return,
            Status::Open => {
                if !self.login.typed.is_empty() {
                    logins::keep(std::mem::take(&mut self.login.typed), cx);
                }
            }
            // Some devices hang up after one wrong password instead of asking again.
            Status::Closed(CloseReason::Failed(reason)) => {
                for used in std::mem::take(&mut self.login.used) {
                    // A jump host that let us in isn't to blame for what comes after it.
                    let blamed = (used.jump_host.as_deref())
                        .and_then(|id| self.jump_host(id))
                        .is_none_or(|jump| reason.starts_with(&format!("{}: ", jump.name)));
                    if blamed {
                        did_not_work(used.asked, used.from, cx);
                    }
                }
            }
            Status::Closed(_) => {}
        }
        self.login.used.clear();
        self.login.typed.clear();
    }

    /// Asked for by the user. While the tab is waiting to connect again, this is the next try.
    pub fn connect_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_log = false;
        self.terminal.read(cx).show_newest();
        self.start_connection(self.is_waiting(), cx);
        self.give_to_terminal(window, cx);
    }

    /// Whether it will connect again by itself.
    pub fn is_waiting(&self) -> bool {
        self.reconnect.countdown.is_some()
    }

    fn closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Status::Closed(reason) = &*self.status else {
            return;
        };
        let wanted = self.own(cx).auto_reconnect == Some(true);
        let now = cx.background_executor().now();
        let wait = self.reconnect.closed(reason, wanted, now);
        if let Some(seconds) = wait.filter(|_| !self.connection.is_local()) {
            self.count_down(seconds, window, cx);
        }
    }

    fn count_down(&mut self, seconds: u32, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                // This fails when the tab has closed.
                let waits = this.update(cx, |this, cx| {
                    let left = (this.reconnect.countdown.as_mut()).map(|countdown| {
                        countdown.seconds = countdown.seconds.saturating_sub(1);
                        countdown.seconds
                    });
                    if left == Some(0) {
                        this.start_connection(true, cx);
                    }
                    cx.notify();
                    left.is_some_and(|left| left > 0)
                });
                if !waits.unwrap_or(false) {
                    break;
                }
            }
        });
        self.reconnect.countdown = Some(Countdown {
            seconds,
            _task: task,
        });
        cx.notify();
    }

    fn keep_trying(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reconnect.keep_trying = true;
        let seconds = self.reconnect.next_wait();
        self.count_down(seconds, window, cx);
    }

    pub fn stop_trying(&mut self, cx: &mut Context<Self>) {
        self.reconnect.stop();
        cx.notify();
    }

    fn start_connection(&mut self, by_itself: bool, cx: &mut Context<Self>) {
        self.reconnect.started(by_itself);
        self.waits = false;
        self.forgetting = Forgetting::NotAsked;
        // It may have been edited. If it can't be used now, the old one still can.
        let all = cx.global::<Saved>().sessions();
        let saved = self.saved_session(cx);
        if let Some(Ok((connection, idle_text))) =
            saved.map(|saved| Connection::from_saved(saved, all))
        {
            self.connection = connection;
            self.session.set_idle_text(idle_text.clone());
            self.idle_text = idle_text;
        }
        let steps = logon_steps(&self.connection, self.saved.as_deref(), &self.own(cx), cx);
        self.session.set_logon(steps);
        if self.logs {
            start_log(&self.session, self.labels(cx), cx);
        }
        self.login.used.clear();
        self.login.typed.clear();
        self.login.logon.clear();
        self.login.logon_done = None;
        use_credential(&mut self.connection, cx);
        let name = self.settings(cx).terminal.name.clone();
        self.connection.set_terminal_name(&name);
        Self::choose_keys(&self.connection, &self.terminal, cx);
        self.connection.open_again(&self.session);
        cx.notify();
    }

    fn forget_old_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Status::Closed(CloseReason::HostKeyChanged(change)), Some(known_hosts)) =
            (&*self.status, self.connection.known_hosts().cloned())
        else {
            return;
        };
        let address = change.address.clone();
        self.forgetting = Forgetting::Running;
        let forgotten = cx.background_spawn(async move { known_hosts.forget(&address) });
        cx.spawn_in(window, async move |this, cx| {
            let result = forgotten.await;
            // This fails when the window has closed.
            let _ = this.update(cx, |this, cx| {
                this.forgetting = match result {
                    Ok(()) => Forgetting::Done,
                    Err(error) => Forgetting::Failed(error.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn connect_again_button(&self, cx: &mut Context<Self>) -> Button {
        small_button(
            "reconnect",
            if self.waits { "Connect" } else { "Reconnect" },
        )
        .on_click(cx.listener(|this, _, window, cx| this.connect_again(window, cx)))
    }

    fn strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(form) = &self.form {
            return Some(form.clone().into_any_element());
        }
        if let Some(form) = &self.command_form {
            return Some(form.clone().into_any_element());
        }
        if let Some(form) = &self.paste_form {
            return Some(form.clone().into_any_element());
        }
        let reason = match &*self.status {
            Status::Open => return None,
            Status::Connecting => return Some(self.connecting(cx)?.into_any_element()),
            Status::Closed(reason) => reason,
        };
        if let CloseReason::HostKeyChanged(change) = reason {
            return Some(self.key_changed(change, cx).into_any_element());
        }
        let address = self.connection.address();
        let message = match reason {
            CloseReason::Exited { code: 0 } if address.is_some() => "The session ended.".into(),
            reason => closed_message(reason),
        };
        let failed = matches!(reason, CloseReason::Failed(_) | CloseReason::Lost(_));
        let danger = cx.theme().danger;
        let words = div().flex_1().min_w_0().flex().flex_col().gap_1();
        let words = match message.split_once('\n') {
            // A device can say a lot. The log has all of it.
            Some((heading, advice)) => words
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(danger)
                        .child(heading.to_owned()),
                )
                .child(div().line_clamp(2).child(advice.to_owned())),
            None => words
                .when(failed, |words| words.text_color(danger))
                .child(message),
        };
        // A local shell has no log.
        let log_button = (failed && !self.log.is_empty()).then(|| {
            let label = if self.show_log {
                "Hide log"
            } else {
                "Show log"
            };
            small_button("log", label).on_click(cx.listener(|this, _, _, cx| {
                this.show_log = !this.show_log;
                cx.notify();
            }))
        });
        let (again, other) = match &self.reconnect.countdown {
            Some(_) => {
                let now = small_button("reconnect", "Try now")
                    .on_click(cx.listener(|this, _, window, cx| this.connect_again(window, cx)));
                let stop = small_button("stop-trying", "Stop")
                    .on_click(cx.listener(|this, _, _, cx| this.stop_trying(cx)));
                (now, Some(stop))
            }
            None => {
                let can_keep = address.is_some() && may_come_back(reason);
                let keep = can_keep.then(|| {
                    small_button("keep-trying", "Keep trying")
                        .on_click(cx.listener(|this, _, window, cx| this.keep_trying(window, cx)))
                });
                (self.connect_again_button(cx), keep)
            }
        };
        let quiet = cx.theme().muted_foreground;
        let countdown = self.reconnect.countdown.as_ref().map(|countdown| {
            let text = format!("Trying again in {} s", countdown.seconds);
            div().flex_none().text_color(quiet).child(text)
        });
        let buttons = (div().flex().flex_none().gap_2())
            .children(log_button)
            .children(other);
        let row = div()
            .flex()
            .items_center()
            .gap_3()
            .child(words)
            .children(countdown)
            .child(buttons.child(again));
        let log = (failed && self.show_log).then(|| connection_log::view(&self.log, cx));
        Some(
            strip(cx)
                .child(row)
                .children(log.flatten())
                .into_any_element(),
        )
    }

    /// Nothing for a local shell, which is there at once.
    fn connecting(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let address = self.connection.address()?;
        let step = match self.login.hidden {
            true => Some("Waiting for the keychain".into()),
            false => self.log.last().map(|step| step.to_string()),
        };
        let session = self.session.clone();
        let cancel = small_button("cancel", "Cancel").on_click(move |_, _, _| session.close());
        let quiet = cx.theme().muted_foreground;
        Some(
            strip(cx).child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(format!("Connecting to {address}"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(quiet)
                            .children(step),
                    )
                    .child(cancel),
            ),
        )
    }

    /// The session goes on, so this doesn't cover the line being typed.
    fn log_failed(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let Some(LogStatus::Failed(why)) = self.log_status.as_deref() else {
            return None;
        };
        let session = self.session.clone();
        let dismiss =
            small_button("dismiss-log", "Dismiss").on_click(move |_, _, _| session.stop_log());
        let text = format!("This session is not being logged. {why}");
        Some(problem_box(text, dismiss, cx))
    }

    fn file_failed(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let problem = self.file_problem.clone()?;
        let dismiss =
            small_button("dismiss-file", "Dismiss").on_click(cx.listener(|this, _, _, cx| {
                this.file_problem = None;
                cx.notify();
            }));
        Some(problem_box(problem, dismiss, cx))
    }

    /// The logon steps stopped. The terminal is open, so this doesn't cover the line being typed.
    fn logon_stopped(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let logon = self.logon.as_ref().filter(|_| !self.logon_dismissed)?;
        let why = match &logon.state {
            LogonState::Stopped(LogonStop::ByUser | LogonStop::Closed) => return None,
            LogonState::Stopped(why) => why,
            LogonState::Running | LogonState::Done => return None,
        };
        let dismiss =
            small_button("dismiss-logon", "Dismiss").on_click(cx.listener(|this, _, _, cx| {
                this.logon_dismissed = true;
                cx.notify();
            }));
        let (step, count) = (logon.step, logon.count);
        let text = format!("The logon steps stopped at step {step} of {count}. {why}");
        Some(problem_box(text, dismiss, cx))
    }

    fn key_changed(&self, change: &HostKeyChange, cx: &mut Context<Self>) -> impl IntoElement {
        let device = &change.address.host;
        if let Forgetting::Done = self.forgetting {
            return panel("The old key is forgotten", cx)
                .child("The next connection shows the device's key and asks about it.")
                .child(
                    div()
                        .flex()
                        .pt_1()
                        .child(self.connect_again_button(cx).primary()),
                );
        }
        let place = format!("{}, line {}", change.file.display(), change.line);
        let saved = change.saved.iter().map(|key| key_line("Saved", key, cx));
        let panel = panel(format!("The key of {device} has changed"), cx)
            .text_color(cx.theme().foreground)
            .child(
                "This is normal after a device is replaced or reset. Otherwise, someone may be \
                 intercepting the connection.",
            )
            .children(saved)
            .child(key_line("Shown now", &change.new, cx))
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("The saved key is in {place}.")),
            );
        if !change.can_forget {
            let name = match change.address.port {
                22 => device.clone(),
                port => format!("[{device}]:{port}"),
            };
            return panel
                .child(
                    "If the new key is right, remove the old one with this command, then \
                     reconnect:",
                )
                .child(
                    div()
                        .font_family(FONT)
                        .child(format!("ssh-keygen -R \"{name}\"")),
                )
                .child(div().flex().pt_1().child(self.connect_again_button(cx)));
        }
        let error = match &self.forgetting {
            Forgetting::Failed(error) => Some(format!("Could not change the file: {error}")),
            _ => None,
        };
        let forget = small_button("forget", "Forget the old key")
            .loading(matches!(self.forgetting, Forgetting::Running))
            .on_click(cx.listener(|this, _, window, cx| this.forget_old_key(window, cx)));
        panel
            .children(error.map(|error| div().text_color(cx.theme().danger).child(error)))
            .child(div().flex().pt_1().child(forget))
    }
}

/// None without a terminal.
/// `saved` is the ID of the saved session, if it is one.
fn logon_steps(
    connection: &Connection,
    saved: Option<&str>,
    settings: &SessionSettings,
    cx: &App,
) -> Vec<LogonStep> {
    if connection.is_files_only() {
        return vec![];
    }
    let id = saved.map_or_else(|| connection.place(), Into::into);
    logon::steps(&id, settings, cx.global::<Logins>().credentials())
}

fn logon_refused(sent: Vec<LogonSecret>, cx: &mut App) {
    for secret in sent {
        did_not_work(secret.asked, secret.from, cx);
    }
}

fn keep_typed(sent: Vec<LogonSecret>, cx: &mut App) {
    let typed = sent.into_iter();
    let typed: Vec<_> = typed
        .filter_map(|secret| Some((secret.asked, secret.keep?)))
        .collect();
    if !typed.is_empty() {
        logins::keep(typed, cx);
    }
}

/// Any press on it makes this the tab in use, also where nothing takes the keyboard.
fn uses(element: Div, cx: &Context<SessionView>) -> Div {
    element.capture_any_mouse_down(cx.listener(|_, _, _, cx| cx.emit(Used)))
}

/// For what lies over the terminal. A press beside its buttons leaves the keyboard alone.
fn covers(element: Div, cx: &Context<SessionView>) -> Div {
    (uses(element, cx).occlude())
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
}

/// The user names of its credential and of its jump hosts' ones, if they have any.
fn use_credential(connection: &mut Connection, cx: &App) {
    let all = cx.global::<Saved>().sessions();
    connection.each_jump_host(|jump| {
        let credential = (all.session(&jump.id)).and_then(|session| {
            let id = all.settings_of(session).credential?;
            cx.global::<Logins>().credentials().get(&id)
        });
        if let Some(user) = credential.and_then(|credential| credential.user.clone()) {
            jump.ssh.address.user = Some(user);
        }
    });
    let credentials = cx.global::<Logins>().credentials();
    let credential = (connection.credential()).and_then(|id| credentials.get(id));
    if let Some(user) = credential.and_then(|credential| credential.user.clone()) {
        connection.set_user(&user);
    }
}

fn what(kind: SecretKind) -> &'static str {
    match kind {
        SecretKind::Password => "password",
        SecretKind::Passphrase => "passphrase",
    }
}

fn answer(asked: &Asked, secret: Secret) -> Answer {
    match asked {
        Asked::Password { .. } | Asked::Logon { .. } => Answer::Login(vec![secret]),
        Asked::Passphrase { .. } => Answer::Passphrase(secret),
    }
}

/// So that it isn't sent there again by itself.
fn did_not_work(asked: Asked, from: SecretFrom, cx: &mut App) {
    match from {
        SecretFrom::Kept => logins::forget(&asked, cx),
        SecretFrom::Saved(id) => logins::refuse(id, asked, cx),
    }
}

/// A problem that leaves the session usable.
fn problem_box(text: String, dismiss: Button, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .gap_2()
        .max_w(px(560.))
        .pl_3()
        .pr_1()
        .py_1()
        .bg(theme.background)
        .border_1()
        .border_color(theme.danger)
        .text_color(theme.foreground)
        .child(div().min_w_0().child(text))
        .child(dismiss.tab_stop(false))
}

/// Text as it goes at the end of a web address, on one line. `None` if there is nothing to look
/// for.
fn search_text(text: &str) -> Option<String> {
    // Search engines ignore what comes after this, and so much was hardly selected on purpose.
    const LONGEST: usize = 300;
    let words: Vec<_> = text.split_whitespace().collect();
    let text: String = words.join(" ").chars().take(LONGEST).collect();
    let mut encoded = String::new();
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte.into());
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    (!encoded.is_empty()).then_some(encoded)
}

/// For the names of files. `saved` is the ID of the saved session, if it is one.
fn labels(connection: &Connection, name: &str, saved: Option<&str>, cx: &App) -> Labels {
    let sessions = cx.global::<Saved>().sessions();
    let folder =
        (saved.and_then(|id| sessions.session(id))).and_then(|session| session.folder.as_deref());
    let folders = folder.map_or_else(Vec::new, |folder| sessions.path(folder));
    Labels {
        session: saved.map(|_| name.into()),
        folders: folders.into_iter().map(Into::into).collect(),
        address: connection.place(),
    }
}

fn start_log(session: &Session, labels: Labels, cx: &App) {
    let folder = session_log::folder(cx);
    let settings = cx.global::<Preferences>().log().clone();
    session.start_log(move || session_log::create(folder, &labels, &settings));
}

fn closed_message(reason: &CloseReason) -> String {
    match reason {
        CloseReason::Exited { code: 0 } => "The program ended.".into(),
        CloseReason::Exited { code } => format!("The program ended with code {code}."),
        CloseReason::Ended => "The device closed the connection.".into(),
        CloseReason::Failed(reason) | CloseReason::Lost(reason) => reason.clone(),
        CloseReason::Requested => "The session is closed.".into(),
        CloseReason::NotStarted => "Not connected yet.".into(),
        CloseReason::HostKeyChanged(_) => "The device's key has changed.".into(),
    }
}

impl Render for SessionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.files {
            Some(files) if self.connection.is_files_only() => files.clone().into_any_element(),
            _ => self.terminal.clone().into_any_element(),
        };
        let strip = self
            .strip(cx)
            .map(|strip| covers(div().w_full(), cx).child(strip));
        let closed = matches!(*self.status, Status::Closed(_));
        // At the top, because the newest lines are at the bottom.
        let pasting = (self.pasting.as_ref())
            .and_then(|pasting| paste::progress(pasting, &self.session, cx))
            .map(IntoElement::into_any_element);
        let log_failed = self.log_failed(cx).map(IntoElement::into_any_element);
        let find = (self.find.clone()).map(IntoElement::into_any_element);
        let file_failed = self.file_failed(cx).map(IntoElement::into_any_element);
        let logon_stopped = self.logon_stopped(cx).map(IntoElement::into_any_element);
        let problems = (log_failed.into_iter())
            .chain(file_failed)
            .chain(logon_stopped);
        let notes: Vec<_> = find.into_iter().chain(pasting).chain(problems).collect();
        let notes = (!notes.is_empty()).then(|| {
            div()
                .absolute()
                .top_0()
                .right(px(12.))
                .flex()
                .flex_col()
                .items_end()
                .gap_1()
                .children(notes.into_iter().map(|note| covers(div(), cx).child(note)))
        });
        // Only over the empty edge around the text, so that the device sees the same size.
        let frame = self.mark(cx).map(|mark| {
            let color = mark::color(mark);
            div().absolute().inset_0().border_2().border_color(color)
        });
        // While connected, the strip covers the terminal instead of shrinking it, so the device
        // sees one size. Afterwards it must not hide the last lines.
        let id = cx.entity_id();
        uses(div(), cx)
            .track_focus(&self.inside)
            .size_full()
            .relative()
            .findable(|| format!("pane {id}"))
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(content))
            .children(notes)
            .children(strip.map(|strip| {
                if closed {
                    strip.flex_none().max_h(relative(0.6))
                } else {
                    strip.absolute().bottom_0()
                }
            }))
            .children(frame)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use engine::Question;
    use gpui::{TestAppContext, VisualTestContext};
    use keychain::{Fake, Problem, Store as _};
    use settings::{Credential, SessionSettings};

    use super::*;
    use crate::ssh_server::{Device, PASSWORD, Running, USER};

    struct Tab(Entity<SessionView>);

    impl Render for Tab {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    /// A session with a device that takes a password, and a credential to log in with.
    struct Login {
        view: Entity<SessionView>,
        device: Running,
        keychain: Fake,
        _runtime: tokio::runtime::Runtime,
    }

    fn credential(id: &str) -> Credential {
        Credential {
            id: id.into(),
            name: id.into(),
            user: Some(USER.into()),
            ..Credential::default()
        }
    }

    fn open<'a>(
        password: Option<&str>,
        problem: Option<Problem>,
        cx: &'a mut TestAppContext,
    ) -> (Login, &'a mut VisualTestContext) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let device = runtime.block_on(Device::default().start());
        let mut saved = session("device", device.address.port(), Some("Lab"), None);
        saved.settings.user = Some("somebody".into());
        let passwords = [("Lab", password)];
        let (view, keychain, cx) = open_last(vec![saved], &passwords, problem, cx);
        let login = Login {
            view,
            device,
            keychain,
            _runtime: runtime,
        };
        (login, cx)
    }

    fn session(
        id: &str,
        port: u16,
        credential: Option<&str>,
        jump_host: Option<&str>,
    ) -> SavedSession {
        SavedSession {
            id: id.into(),
            name: id.into(),
            address: "127.0.0.1".into(),
            settings: SessionSettings {
                port: Some(port),
                credential: credential.map(Into::into),
                jump_host: jump_host.map(Into::into),
                ..SessionSettings::default()
            },
            ..SavedSession::default()
        }
    }

    /// Saves these sessions and credentials with their passwords, and opens the last session.
    fn open_last<'a>(
        sessions: Vec<SavedSession>,
        passwords: &[(&str, Option<&str>)],
        problem: Option<Problem>,
        cx: &'a mut TestAppContext,
    ) -> (Entity<SessionView>, Fake, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        let last = sessions.last().unwrap().clone();
        let keychain = cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Preferences::default());
            cx.set_global(Saved::default());
            cx.set_global(crate::window_state::WindowState::default());
            crate::theme::init(cx);
            crate::terminal_view::init(cx);
            saved::change(move |all| all.sessions.clone_from(&sessions), cx);
            cx.set_global(library::Library::default());
            let mut keychain = logins::set_fake(None, cx);
            for (id, password) in passwords {
                if let Some(password) = password {
                    let password = keychain::Secret::new((*password).into());
                    keychain.write(id, &password).unwrap();
                }
                logins::save(credential(id), None, cx).detach();
            }
            keychain
        });
        keychain.set_problem(problem);
        cx.run_until_parked();
        let (tab, cx) = cx.add_window_view(|window, cx| {
            let all = cx.global::<Saved>().sessions().clone();
            let opening = Opening::saved(&last, &all).unwrap();
            let size = Size {
                columns: 80,
                rows: 24,
            };
            Tab(SessionView::open(opening, size, window, cx).unwrap())
        });
        (tab.read_with(cx, |tab, _| tab.0.clone()), keychain, cx)
    }

    impl Login {
        fn wait(&self, cx: &mut VisualTestContext, until: impl Fn(&SessionView) -> bool) {
            let started = Instant::now();
            loop {
                cx.run_until_parked();
                let done = self.view.read_with(cx, |view, _| {
                    // The devices' keys are all new.
                    if let Some(asked) = view.session.question()
                        && matches!(asked.question, Question::NewHostKey { .. })
                    {
                        let trust = Answer::TrustKey { save: false };
                        let _ = view.session.answer(asked.id, trust);
                    }
                    until(view)
                });
                if done {
                    return;
                }
                let state = self.view.read_with(cx, |view, _| {
                    format!("{:?}, {:?}", view.status, view.session.question())
                });
                assert!(started.elapsed() < Duration::from_secs(20), "{state}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn wait_for(&self, status: TabStatus, cx: &mut VisualTestContext) {
            let connected = [TabStatus::Connected, TabStatus::NewOutput];
            self.wait(cx, |view| {
                view.tab_status == status
                    || connected.contains(&status) && connected.contains(&view.tab_status)
            });
        }

        /// Waits for the password question, and returns what we say about the saved password.
        fn wait_for_form(&self, cx: &mut VisualTestContext) -> String {
            self.wait(cx, |view| {
                // The form can still be the one of the question before.
                view.form.is_some()
                    && (view.session.question()).is_some_and(|asked| {
                        asked.id == view.login.asked && Asked::of(&asked.question).is_some()
                    })
            });
            (self.view).read_with(cx, |view, _| view.login.note.clone().unwrap_or_default())
        }

        /// How many passwords the device got, all for the credential's user.
        fn passwords(&self) -> usize {
            let seen = self.device.seen.borrow();
            let passwords = seen
                .logins
                .iter()
                .filter(|login| login.contains("password"));
            passwords
                .inspect(|login| assert_eq!(**login, format!("password {USER}")))
                .count()
        }

        fn reconnect(&self, cx: &mut VisualTestContext) {
            self.view.read_with(cx, |view, _| view.session.close());
            self.wait_for(TabStatus::Closed, cx);
            (self.view).update_in(cx, |view, window, cx| view.connect_again(window, cx));
        }
    }

    /// As far as the tab knows, because it also has to learn that the password was right.
    fn logged_on(login: &Login, cx: &mut VisualTestContext) {
        login.wait(cx, |view| {
            let logon = view.logon.clone();
            logon.is_some_and(|logon| match &logon.state {
                LogonState::Stopped(why) => panic!("step {}: {why}", logon.step),
                state => *state == LogonState::Done,
            })
        });
    }

    #[gpui::test]
    fn enable_works_by_itself_through_two_jump_hosts(cx: &mut TestAppContext) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let first = runtime.block_on(Device::default().start());
        let second = runtime.block_on(Device::default().start());
        let router = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = router.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut router = router.accept().unwrap().0;
            for (print, expected) in [
                ("r1>", "enable\r"),
                ("enable\r\nPassword: ", "s3cret\r"),
                ("\r\nr1#", "never"),
            ] {
                router.write_all(print.as_bytes()).unwrap();
                let mut typed = vec![0; expected.len()];
                router.read_exact(&mut typed).unwrap();
                assert_eq!(String::from_utf8_lossy(&typed), expected);
            }
        });
        let mut last = session("router", port, None, Some("two"));
        last.settings.protocol = Some(settings::Protocol::Telnet);
        let mut steps = logon::enable_login();
        steps[1].credential = Some("enable".into());
        last.settings.logon_steps = Some(steps);
        let sessions = vec![
            session("one", first.address.port(), Some("Lab"), None),
            session("two", second.address.port(), Some("Lab"), Some("one")),
            last,
        ];
        let passwords = [("Lab", Some(PASSWORD)), ("enable", Some("s3cret"))];
        let (view, keychain, cx) = open_last(sessions, &passwords, None, cx);
        let login = Login {
            view,
            device: second,
            keychain,
            _runtime: runtime,
        };
        logged_on(&login, cx);
        assert_eq!((login.passwords(), login.keychain.reads()), (1, 3));
    }

    /// Opens a TL1 device that lets everyone in over SSH.
    fn open_tl1<'a>(
        password: &str,
        cx: &'a mut TestAppContext,
    ) -> (Login, &'a mut VisualTestContext) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let device = Device {
            no_login: true,
            tl1: true,
            ..Device::default()
        };
        let device = runtime.block_on(device.start());
        let mut saved = session("tl1", device.address.port(), Some("Lab"), None);
        saved.settings.logon_steps = Some(logon::tl1_login());
        let (view, keychain, cx) = open_last(vec![saved], &[("Lab", Some(password))], None, cx);
        let login = Login {
            view,
            device,
            keychain,
            _runtime: runtime,
        };
        (login, cx)
    }

    #[gpui::test]
    fn a_tl1_login_is_sent_after_ssh_has_connected(cx: &mut TestAppContext) {
        let (login, cx) = open_tl1(PASSWORD, cx);
        logged_on(&login, cx);
        let typed = login.device.seen.borrow().typed.clone();
        let expected = format!("ACT-USER::{USER}:1::{PASSWORD};");
        assert_eq!(String::from_utf8_lossy(&typed), expected);
        // It was right, so it goes by itself the next time too.
        login.reconnect(cx);
        login.wait(cx, |_| login.keychain.reads() == 2);
        logged_on(&login, cx);
    }

    #[gpui::test]
    fn a_wrong_logon_password_is_sent_once(cx: &mut TestAppContext) {
        let (login, cx) = open_tl1("wrong", cx);
        let denied = |view: &SessionView| {
            let logon = view.logon.clone();
            logon.is_some_and(|l| matches!(l.state, LogonState::Stopped(LogonStop::Denied(_))))
        };
        login.wait(cx, denied);
        login.view.update(cx, |view, cx| {
            assert!(view.logon_stopped(cx).is_some());
            assert_eq!(*view.status, Status::Open);
        });
        login.reconnect(cx);
        let note = login.wait_for_form(cx);
        assert!(note.contains("wasn't sent again"), "{note}");

        // Refusing to answer stops the steps, and the terminal stays open.
        cx.simulate_keystrokes("escape");
        login.wait(cx, |view| {
            let logon = view.logon.clone();
            logon.is_some_and(|l| l.state == LogonState::Stopped(LogonStop::ByUser))
        });
        login.wait(cx, |view| view.form.is_none());
        login.view.update(cx, |view, cx| {
            assert!(view.logon_stopped(cx).is_none());
            assert_eq!(*view.status, Status::Open);
        });

        // One that is typed can be kept for the next time.
        login.reconnect(cx);
        login.wait_for_form(cx);
        let form = login.view.read_with(cx, |view, _| view.form.clone());
        form.unwrap().update(cx, |form, cx| form.set_keep(true, cx));
        cx.simulate_input(PASSWORD);
        cx.simulate_keystrokes("enter");
        logged_on(&login, cx);
        login.reconnect(cx);
        let logins = || {
            let typed = login.device.seen.borrow().typed.clone();
            String::from_utf8_lossy(&typed).matches(PASSWORD).count()
        };
        login.wait(cx, |_| logins() == 2);
        logged_on(&login, cx);
        assert_eq!(login.keychain.reads(), 1);
    }

    #[gpui::test]
    fn a_jump_host_is_not_blamed_for_what_comes_after_it(cx: &mut TestAppContext) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let jump = Device {
            forwards: false,
            ..Device::default()
        };
        let jump = runtime.block_on(jump.start());
        let sessions = vec![
            session("jump", jump.address.port(), Some("Lab"), None),
            session("device", 22, None, Some("jump")),
        ];
        let (view, keychain, cx) = open_last(sessions, &[("Lab", Some(PASSWORD))], None, cx);
        let login = Login {
            view,
            device: jump,
            keychain,
            _runtime: runtime,
        };
        login.wait(cx, |view| {
            matches!(*view.status, Status::Closed(CloseReason::Failed(_)))
        });
        assert_eq!(login.passwords(), 1);
        let asked = Asked::Password {
            device: format!("{USER}@{}", login.device.address),
        };
        cx.update(|_, cx| assert!(!cx.global::<Logins>().was_refused("Lab", &asked)));
    }

    #[gpui::test]
    fn a_saved_password_logs_in(cx: &mut TestAppContext) {
        let (login, cx) = open(Some(PASSWORD), None, cx);
        login.wait_for(TabStatus::Connected, cx);
        login.reconnect(cx);
        login.wait_for(TabStatus::Connected, cx);
        assert_eq!((login.passwords(), login.keychain.reads()), (2, 2));
    }

    #[gpui::test]
    fn a_wrong_saved_password_is_sent_once(cx: &mut TestAppContext) {
        let (login, cx) = open(Some("wrong"), None, cx);
        let note = login.wait_for_form(cx);
        assert_eq!(note, "The saved password \"Lab\" didn't work.");
        assert_eq!(login.passwords(), 1);

        // Reconnecting doesn't send it again either, unless the user wants that.
        login.reconnect(cx);
        let note = login.wait_for_form(cx);
        assert!(note.contains("wasn't sent again"), "{note}");
        assert_eq!(login.passwords(), 1);
        let form = login.view.read_with(cx, |view, _| view.form.clone());
        form.unwrap()
            .update(cx, |_, cx| cx.emit(QuestionFormEvent::UseSaved));
        login.wait(cx, |_| login.passwords() == 2);
        login.wait_for_form(cx);

        // A password that is typed can be kept, and then goes first.
        cx.simulate_input(PASSWORD);
        let form = login.view.read_with(cx, |view, _| view.form.clone());
        form.unwrap().update(cx, |form, cx| form.set_keep(true, cx));
        cx.simulate_keystrokes("enter");
        login.wait_for(TabStatus::Connected, cx);
        login.reconnect(cx);
        login.wait_for(TabStatus::Connected, cx);
        assert_eq!(login.passwords(), 4);

        // A new password in the keychain is used again.
        let changed = cx.update(|_, cx| {
            let lab = cx.global::<Logins>().credentials().get("Lab").cloned();
            let secret = keychain::Secret::new(PASSWORD.into());
            logins::save(lab.unwrap(), Some(secret), cx)
        });
        let saved = Rc::new(Cell::new(false));
        let is_saved = saved.clone();
        cx.spawn(async move |_| {
            changed.await.unwrap();
            saved.set(true);
        })
        .detach();
        let asked = Asked::Password {
            device: format!("{USER}@{}", login.device.address),
        };
        login.wait(cx, |_| is_saved.get());
        assert_eq!(login.keychain.secret("Lab").unwrap(), PASSWORD);
        cx.update(|_, cx| {
            logins::forget(&asked, cx);
            assert!(!cx.global::<Logins>().was_refused("Lab", &asked));
        });
        let reads = login.keychain.reads();
        login.reconnect(cx);
        login.wait_for(TabStatus::Connected, cx);
        assert_eq!((login.passwords(), login.keychain.reads()), (5, reads + 1));
    }

    #[gpui::test]
    fn what_is_typed_is_only_kept_when_asked_and_right(cx: &mut TestAppContext) {
        let (login, cx) = open(None, None, cx);
        let note = login.wait_for_form(cx);
        assert!(note.contains("doesn't have the password"), "{note}");
        let asked = Asked::Password {
            device: format!("{USER}@{}", login.device.address),
        };
        let kept = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.global::<Logins>().kept(&asked).is_some())
        };
        let form = login.view.read_with(cx, |view, _| view.form.clone());
        form.unwrap().update(cx, |form, cx| form.set_keep(true, cx));
        cx.simulate_input("wrong");
        cx.simulate_keystrokes("enter");
        login.wait(cx, |_| login.passwords() == 1);
        login.wait_for_form(cx);
        // The box starts off each time.
        cx.simulate_input(PASSWORD);
        cx.simulate_keystrokes("enter");
        login.wait_for(TabStatus::Connected, cx);
        assert!(!kept(cx));
    }

    #[gpui::test]
    fn without_a_keychain_the_user_is_asked(cx: &mut TestAppContext) {
        let missing = Problem::Missing("There is no keychain.".into());
        let (login, cx) = open(Some(PASSWORD), Some(missing), cx);
        assert_eq!(login.wait_for_form(cx), "There is no keychain.");
        cx.simulate_input(PASSWORD);
        cx.simulate_keystrokes("enter");
        login.wait_for(TabStatus::Connected, cx);
        assert_eq!(login.passwords(), 1);
    }
}
