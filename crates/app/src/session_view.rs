//! One session: its terminal, and a strip that asks questions while it connects and says why it
//! closed.

use std::sync::Arc;

use engine::{CloseReason, HostKeyChange, Session, Size, Status};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Task, Window, div, prelude::FluentBuilder as _,
};
use gpui_kit::component::{
    ActiveTheme as _,
    button::{Button, ButtonVariants as _},
};

use crate::connection::Connection;
use crate::panel::{key_line, panel, small_button, strip};
use crate::question_form::QuestionForm;
use crate::terminal_view::{FONT, TerminalView};

pub struct SessionView {
    connection: Connection,
    session: Session,
    terminal: Entity<TerminalView>,
    status: Arc<Status>,
    log: Arc<Vec<Arc<str>>>,
    form: Option<Entity<QuestionForm>>,
    /// The device let us in, so a later end is not a failed login.
    opened: bool,
    forgetting: Forgetting,
    _follow: Task<()>,
}

/// What became of the old key after "Forget the old key".
enum Forgetting {
    NotAsked,
    Running,
    Done,
    Failed(String),
}

impl SessionView {
    pub fn new(
        connection: Connection,
        session: Session,
        size: Size,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let terminal = cx.new(|cx| {
            let view = TerminalView::new(session.clone(), size, window, cx);
            match connection.address() {
                Some(address) => view.with_title(address, window),
                None => view,
            }
        });
        Self {
            status: session.status(),
            log: session.connection_log(),
            _follow: Self::follow(&session, window, cx),
            connection,
            session,
            terminal,
            form: None,
            opened: false,
            forgetting: Forgetting::NotAsked,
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
            self.opened |= *status == Status::Open;
            (self.status, self.log) = (status, log);
            cx.notify();
        }

        let asked = self.session.question();
        let shown = self.form.as_ref().map(|form| form.read(cx).id());
        if asked.as_ref().map(|asked| asked.id) == shown {
            return;
        }
        self.form = asked.map(|asked| {
            let session = self.session.clone();
            cx.new(|cx| QuestionForm::new(session, asked, window, cx))
        });
        if self.form.is_none() {
            self.terminal
                .update(cx, |terminal, cx| terminal.focus(window, cx));
        }
        cx.notify();
    }

    fn connect_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let size = self.terminal.read(cx).grid();
        match self.connection.open(size) {
            Ok(session) => *self = Self::new(self.connection.clone(), session, size, window, cx),
            Err(error) => eprintln!("could not start a session: {error}"),
        }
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
        small_button("connect-again", "Connect again")
            .on_click(cx.listener(|this, _, window, cx| this.connect_again(window, cx)))
    }

    fn strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(form) = &self.form {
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
        // A local shell has nothing to connect to again.
        let again = address.is_some().then(|| self.connect_again_button(cx));
        let failed = matches!(reason, CloseReason::Failed(_));
        let row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .when(failed, |text| text.text_color(cx.theme().danger))
                    .child(message),
            )
            .children(again);
        let strip = strip(cx).child(row);
        Some(if failed && !self.opened {
            strip.children(self.log_lines(cx)).into_any_element()
        } else {
            strip.into_any_element()
        })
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

    fn log_lines(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let lines = self.log.iter().map(|line| div().child(line.to_string()));
        (!self.log.is_empty()).then(|| {
            div()
                .font_family(FONT)
                .text_color(cx.theme().muted_foreground)
                .children(lines)
        })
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
                "The connection was stopped before the login. The key changes when a device \
                 is replaced or reset. It also looks like this when someone intercepts the \
                 connection.",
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
                    "This app doesn't change that file. If the new key is right, remove the old \
                     one with this command, then connect again:",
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

fn closed_message(reason: &CloseReason) -> String {
    match reason {
        CloseReason::Exited { code: 0 } => "The program ended.".into(),
        CloseReason::Exited { code } => format!("The program ended with code {code}."),
        CloseReason::Ended => "The device closed the connection.".into(),
        CloseReason::Failed(reason) => reason.clone(),
        CloseReason::Requested => "The session is closed.".into(),
        CloseReason::HostKeyChanged(_) => "The device's key has changed.".into(),
    }
}

impl Render for SessionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let strip = self.strip(cx);
        // The strip covers the terminal instead of shrinking it, so the device sees one size.
        div()
            .size_full()
            .relative()
            .child(self.terminal.clone())
            .children(
                strip.map(|strip| div().absolute().bottom_0().w_full().occlude().child(strip)),
            )
    }
}
