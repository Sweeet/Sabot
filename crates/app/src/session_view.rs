//! One session, shown in a tab: its terminal, and a strip that asks questions while it connects and says why it
//! closed.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use engine::{
    Clear, CloseReason, HostKeyChange, IdleText, LogStatus, PasteDelays, PasteProgress, Pattern,
    Session, Size, Status,
};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    Styled as _, Task, Window, div, prelude::FluentBuilder as _, px, relative,
};
use gpui_kit::component::{
    ActiveTheme as _,
    button::{Button, ButtonVariants as _},
};
use settings::SavedSession;

use crate::connection::Connection;
use crate::connection_log;
use crate::find::{FindBar, FindClosed};
use crate::keys;
use crate::panel::{key_line, panel, small_button, strip};
use crate::paste::{self, PasteForm, PasteFormEvent, Source};
use crate::preferences::Preferences;
use crate::question_form::{OldAlgorithmsAllowed, QuestionForm};
use crate::reconnect::{Countdown, Reconnect, may_come_back};
use crate::saved::{self, Saved};
use crate::session_log;
use crate::terminal_view::{PasteRequested, TerminalView};
use crate::text_file::{self, TextFile};
use crate::theme::FONT;

pub struct SessionView {
    connection: Connection,
    /// The ID of the saved session that it was opened from.
    saved: Option<String>,
    name: String,
    session: Session,
    terminal: Entity<TerminalView>,
    status: Arc<Status>,
    log: Arc<Vec<Arc<str>>>,
    form: Option<Entity<QuestionForm>>,
    paste_form: Option<Entity<PasteForm>>,
    find: Option<Entity<FindBar>>,
    /// What was looked for last.
    pattern: Pattern,
    /// Chosen in the preview for this tab. Otherwise the settings have them.
    paste_delays: Option<PasteDelays>,
    pasting: Option<Arc<PasteProgress>>,
    /// Why a text file wasn't sent.
    file_problem: Option<String>,
    /// Each connection gets a log.
    logs: bool,
    log_status: Option<Arc<LogStatus>>,
    /// Its tab is the one on screen.
    active: bool,
    /// How much output there was when it was last on screen.
    seen: u64,
    /// The last thing in here that had the keyboard before another tab was shown.
    focused: Option<FocusHandle>,
    tab_status: TabStatus,
    /// What a program in the terminal calls itself.
    title: Option<Arc<str>>,
    forgetting: Forgetting,
    show_log: bool,
    reconnect: Reconnect,
    _follow: Task<()>,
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

/// What became of the old key after "Forget the old key".
enum Forgetting {
    NotAsked,
    Running,
    Done,
    Failed(String),
}

impl SessionView {
    /// Starts a session that is on screen from the start and has the keyboard.
    pub fn open(
        mut connection: Connection,
        idle_text: Option<IdleText>,
        saved: Option<&SavedSession>,
        size: Size,
        window: &mut Window,
        cx: &mut App,
    ) -> io::Result<Entity<Self>> {
        connection.set_terminal_name(&cx.global::<Preferences>().terminal().name);
        let session = connection.open(size)?;
        session.set_idle_text(idle_text);
        Ok(cx.new(|cx| Self::new(connection, session, saved, size, window, cx)))
    }

    fn new(
        connection: Connection,
        session: Session,
        saved: Option<&SavedSession>,
        size: Size,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = saved.map_or_else(|| connection.name(), |saved| saved.name.clone());
        let saved = saved.map(|saved| saved.id.clone());
        if saved.is_some() {
            cx.observe_global::<Saved>(|this, cx| {
                // A session that was deleted keeps its last name here.
                if let Some(name) = this.saved_session(cx).map(|saved| saved.name.clone())
                    && name != this.name
                {
                    this.name = name;
                    cx.notify();
                }
            })
            .detach();
        }
        let terminal = cx.new(|cx| TerminalView::new(session.clone(), size, window, cx));
        cx.subscribe_in(&terminal, window, |this, _, event, window, cx| {
            let PasteRequested(text) = event;
            this.paste(text, window, cx);
        })
        .detach();
        Self::choose_keys(&connection, &terminal, cx);
        let logs = cx.global::<Preferences>().log().every_connection;
        if logs {
            start_log(&session, &name, cx);
        }
        Self {
            saved,
            name,
            logs,
            log_status: None,
            status: session.status(),
            log: session.connection_log(),
            _follow: Self::follow(&session, window, cx),
            paste_delays: None,
            paste_form: None,
            find: None,
            pattern: Pattern::default(),
            pasting: None,
            file_problem: None,
            connection,
            session,
            terminal,
            form: None,
            active: true,
            seen: 0,
            focused: None,
            tab_status: TabStatus::Connecting,
            title: None,
            forgetting: Forgetting::NotAsked,
            show_log: false,
            reconnect: Reconnect::default(),
        }
    }

    /// The keys go with the terminal that the device was told about when it connected.
    fn choose_keys(connection: &Connection, terminal: &Entity<TerminalView>, cx: &mut App) {
        let name = &cx.global::<Preferences>().terminal().name;
        let vt = keys::is_vt(name) && !connection.is_local();
        terminal.update(cx, |terminal, _| terminal.use_vt_keys(vt));
    }

    fn saved_session<'a>(&self, cx: &'a App) -> Option<&'a SavedSession> {
        cx.global::<Saved>()
            .sessions()
            .session(self.saved.as_deref()?)
    }

    /// What its tab is called.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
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

    pub fn is_open(&self) -> bool {
        *self.status == Status::Open
    }

    /// Reconnecting starts another log if there was one.
    pub fn toggle_log(&mut self, cx: &App) {
        self.logs = self.log_path().is_none();
        match self.logs {
            true => start_log(&self.session, &self.name, cx),
            false => self.session.stop_log(),
        }
    }

    #[cfg(test)]
    pub fn screen(&self) -> Arc<engine::Screen> {
        self.session.screen()
    }

    #[cfg(test)]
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

    /// The size that another terminal in the same place should start with.
    pub fn grid(&self, window: &Window, cx: &App) -> Size {
        self.terminal.read(cx).unzoomed_grid(window, cx)
    }

    /// Makes the text larger or smaller by this many steps, or resets it.
    pub fn zoom(&self, steps: Option<i32>, cx: &mut App) {
        (self.terminal).update(cx, |terminal, cx| terminal.zoom(steps, cx));
    }

    /// Its tab was shown.
    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active = true;
        match self.focused.take() {
            Some(focused) => focused.focus(window, cx),
            None => {
                // A form that is made again takes the keyboard.
                self.form = None;
                self.focus_terminal(window, cx);
            }
        }
        self.update(window, cx);
        cx.notify();
    }

    /// Another tab was shown. `elsewhere` means that something outside this tab had the keyboard.
    pub fn hide(&mut self, elsewhere: bool, window: &Window, cx: &App) {
        // Quick Connect hides it before the next tab does, and then has the keyboard.
        if self.active {
            self.active = false;
            self.focused = window.focused(cx).filter(|_| !elsewhere);
        }
    }

    fn focus_terminal(&self, window: &mut Window, cx: &mut Context<Self>) {
        (self.terminal).update(cx, |terminal, cx| terminal.focus(window, cx));
    }

    /// Opens the box for finding text, or goes back to it.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            this.focus_terminal(window, cx);
            cx.notify();
        })
        .detach();
        self.find = Some(find);
        cx.notify();
    }

    pub fn clear(&self, what: Clear) {
        self.session.clear(what);
    }

    /// A full-screen program has no history, and wouldn't know that its screen is gone.
    pub fn can_clear(&self) -> bool {
        !self.session.screen().modes.alternate_screen
    }

    /// Sends one line at once, and shows several first.
    fn paste(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Like keys, nothing goes to a device that isn't ready.
        if *self.session.status() != Status::Open {
            return;
        }
        // One line with a line break counts too, because it would press Enter.
        if !cx.global::<Preferences>().paste().preview_lines || !text.contains(['\r', '\n']) {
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
        match self.active {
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
            this.focus_terminal(window, cx);
            cx.notify();
        })
        .detach();
        self.paste_form = Some(form);
        cx.notify();
    }

    fn paste_delays(&self, cx: &App) -> PasteDelays {
        self.paste_delays.unwrap_or_else(|| {
            let settings = cx.global::<Preferences>().paste();
            paste::delays(settings, self.connection.is_serial())
        })
    }

    fn send_paste(&self, text: &str, cx: &App) {
        self.terminal.read(cx).show_newest();
        // This fails only when the session has closed, and then the window says so.
        let _ = self.session.paste(text, self.paste_delays(cx));
    }

    fn current_tab_status(&self) -> TabStatus {
        match *self.status {
            Status::Closed(_) => TabStatus::Closed,
            _ if self.session.question().is_some() => TabStatus::NeedsAnswer,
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
            let just_closed =
                !Arc::ptr_eq(&status, &self.status) && matches!(*status, Status::Closed(_));
            (self.status, self.log) = (status, log);
            if just_closed {
                self.closed(window, cx);
            }
            cx.notify();
        }
        if *self.status == Status::Open {
            self.reconnect.opened(cx.background_executor().now());
        }
        let log_status = self.session.log();
        if log_status != self.log_status {
            self.log_status = log_status;
            cx.notify();
        }
        let pasting = self.session.paste_progress();
        if pasting != self.pasting {
            self.pasting = pasting;
            cx.notify();
        }
        // Its text has nowhere to go.
        let closed = matches!(*self.status, Status::Closed(_));
        if closed && self.paste_form.take().is_some() {
            if self.active {
                self.focus_terminal(window, cx);
            } else {
                self.focused = None;
            }
            cx.notify();
        }
        if self.active {
            self.seen = self.session.received();
        }
        let asked = self.session.question();
        if asked.is_some() {
            self.reconnect.asked();
        }
        let tab_status = self.current_tab_status();
        let screen = self.session.screen();
        if (tab_status, &screen.title) != (self.tab_status, &self.title) {
            self.tab_status = tab_status;
            self.title = screen.title.clone();
            cx.notify();
        }
        // A new form takes the keyboard, so it waits until its tab is shown.
        if !self.active {
            return;
        }

        let shown = self.form.as_ref().map(|form| form.read(cx).id());
        if asked.as_ref().map(|asked| asked.id) == shown {
            return;
        }
        // A connection that starts by itself must not take the keyboard from somebody who types
        // in the sidebar, for example. What they type could be sent as a password.
        let terminal_is_used = self.terminal.read(cx).has_keyboard(window);
        let form_is_used =
            (self.form.as_ref()).is_some_and(|form| form.read(cx).has_keyboard(window, cx));
        let used_elsewhere = (window.focused(cx))
            .filter(|_| self.reconnect.is_trying() && !terminal_is_used && !form_is_used);
        self.form = asked.map(|asked| {
            let session = self.session.clone();
            let is_saved = self.saved_session(cx).is_some();
            let form = cx.new(|cx| QuestionForm::new(session, asked, is_saved, window, cx));
            // It lives as long as the form.
            cx.subscribe(&form, |this, _, _: &OldAlgorithmsAllowed, cx| {
                this.connection.allow_old_algorithms();
                if let Some(id) = this.saved.clone() {
                    let allow = move |all: &mut settings::Sessions| {
                        if let Some(mut session) = all.session(&id).cloned() {
                            session.settings.old_algorithms = Some(true);
                            all.put_session(session);
                        }
                    };
                    saved::change(allow, cx);
                }
            })
            .detach();
            form
        });
        if let Some(used) = used_elsewhere {
            used.focus(window, cx);
        } else if self.form.is_none() {
            self.focus_terminal(window, cx);
        }
        cx.notify();
    }

    /// Asked for by the user. While the tab is waiting to connect again, this is the next try.
    pub fn connect_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_log = false;
        self.terminal.read(cx).show_newest();
        self.start_connection(self.is_waiting(), cx);
        self.focus_terminal(window, cx);
    }

    /// Whether it will connect again by itself.
    pub fn is_waiting(&self) -> bool {
        self.reconnect.countdown.is_some()
    }

    fn closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Status::Closed(reason) = &*self.status else {
            return;
        };
        let wanted = (self.saved_session(cx))
            .is_some_and(|saved| saved.settings.auto_reconnect == Some(true));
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
        self.forgetting = Forgetting::NotAsked;
        // It may have been edited. If it can't be used now, the old one still can.
        if let Some(Ok((connection, idle_text))) =
            self.saved_session(cx).map(Connection::from_saved)
        {
            self.connection = connection;
            self.session.set_idle_text(idle_text);
        }
        if self.logs {
            start_log(&self.session, &self.name, cx);
        }
        let name = &cx.global::<Preferences>().terminal().name;
        self.connection.set_terminal_name(name);
        Self::choose_keys(&self.connection, &self.terminal, cx);
        self.connection.open_again(&self.session);
        cx.notify();
    }

    fn forget_old_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Connection::Ssh(ssh) = self.connection.clone() else {
            return;
        };
        self.forgetting = Forgetting::Running;
        let forgotten = cx.background_spawn(async move { ssh.known_hosts.forget(&ssh.address) });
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
        small_button("reconnect", "Reconnect")
            .on_click(cx.listener(|this, _, window, cx| this.connect_again(window, cx)))
    }

    fn strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(form) = &self.form {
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
        let step = self.log.last().map(|step| step.to_string());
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

fn start_log(session: &Session, name: &str, cx: &App) {
    let (folder, device) = (session_log::folder(cx), name.to_owned());
    session.start_log(move || session_log::create(folder, &device));
}

fn closed_message(reason: &CloseReason) -> String {
    match reason {
        CloseReason::Exited { code: 0 } => "The program ended.".into(),
        CloseReason::Exited { code } => format!("The program ended with code {code}."),
        CloseReason::Ended => "The device closed the connection.".into(),
        CloseReason::Failed(reason) | CloseReason::Lost(reason) => reason.clone(),
        CloseReason::Requested => "The session is closed.".into(),
        CloseReason::HostKeyChanged(_) => "The device's key has changed.".into(),
    }
}

impl Render for SessionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let strip = self
            .strip(cx)
            .map(|strip| div().w_full().occlude().child(strip));
        let closed = matches!(*self.status, Status::Closed(_));
        // At the top, because the newest lines are at the bottom.
        let pasting = (self.pasting.as_ref())
            .and_then(|pasting| paste::progress(pasting, &self.session, cx))
            .map(IntoElement::into_any_element);
        let log_failed = self.log_failed(cx).map(IntoElement::into_any_element);
        let find = (self.find.clone()).map(IntoElement::into_any_element);
        let file_failed = self.file_failed(cx).map(IntoElement::into_any_element);
        let problems = log_failed.into_iter().chain(file_failed);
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
                .children(notes.into_iter().map(|note| div().occlude().child(note)))
        });
        // While connected, the strip covers the terminal instead of shrinking it, so the device
        // sees one size. Afterwards it must not hide the last lines.
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(self.terminal.clone()))
            .children(notes)
            .children(strip.map(|strip| {
                if closed {
                    strip.flex_none().max_h(relative(0.6))
                } else {
                    strip.absolute().bottom_0()
                }
            }))
    }
}
