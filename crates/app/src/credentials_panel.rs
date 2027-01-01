//! The saved credentials: adding, changing and deleting them.

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseDownEvent, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _,
    button::ButtonVariants as _,
    input::{InputEvent, InputState},
};
use settings::{Credential, SecretKind, new_id};

use crate::logins::{self, Logins};
use crate::panel::small_button;
use crate::quick_connect::{choice_button, hint, row, small_input};
use crate::saved::{self, Saved};
use crate::settings_panel::Dismiss;
use crate::theme::TEXT_SIZE;
use crate::tree::sort_key;
use crate::workspace::TITLE_BAR_HEIGHT;

pub struct CredentialsPanel {
    focus: FocusHandle,
    form: Option<Form>,
    /// The ID of the one that waits for the user to confirm.
    deleting: Option<String>,
    error: Option<SharedString>,
    /// Waits for the keychain, which may ask the user something.
    working: bool,
    /// Grows when the user moves on, so that an answer that comes late changes nothing here.
    round: u64,
    _changes: [Subscription; 2],
}

struct Form {
    /// `None` for a new one.
    id: Option<String>,
    kind: SecretKind,
    name: Entity<InputState>,
    user: Entity<InputState>,
    secret: Entity<InputState>,
    _enter: Vec<Subscription>,
}

impl EventEmitter<Dismiss> for CredentialsPanel {}

impl CredentialsPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            focus,
            form: None,
            deleting: None,
            error: None,
            working: false,
            round: 0,
            _changes: [
                cx.observe_global::<Logins>(|_, cx| cx.notify()),
                cx.observe_global::<Saved>(|_, cx| cx.notify()),
            ],
        }
    }

    /// Opens the form for a credential, or for a new one.
    fn edit(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let credentials = cx.global::<Logins>().credentials().clone();
        let old = id.as_deref().and_then(|id| credentials.get(id));
        let old = old.cloned().unwrap_or_default();
        let mut field = |placeholder: &'static str, value: String, masked: bool| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
                    .masked(masked)
            })
        };
        let name = field("", old.name, false);
        let user = field("Optional", old.user.unwrap_or_default(), false);
        let unchanged = if id.is_some() { "Unchanged" } else { "" };
        let secret = field(unchanged, String::new(), true);
        let enter = [&name, &user, &secret].map(|input| {
            cx.subscribe_in(input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.save(window, cx),
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            })
        });
        name.update(cx, |name, cx| name.focus(window, cx));
        self.form = Some(Form {
            id,
            kind: old.kind,
            name,
            user,
            secret,
            _enter: enter.into(),
        });
        self.deleting = None;
        self.error = None;
        cx.notify();
    }

    fn close_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form = None;
        self.error = None;
        self.working = false;
        self.round += 1;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(form) = &self.form else {
            return;
        };
        let name = form.name.read(cx).value().trim().to_owned();
        let user = form.user.read(cx).value().trim().to_owned();
        // Spaces count here.
        let secret = keychain::Secret::new(form.secret.read(cx).value().to_string());
        let secret = Some(secret).filter(|secret| !secret.is_empty());
        let credentials = cx.global::<Logins>().credentials();
        let old = form.id.as_deref().and_then(|id| credentials.get(id));
        let same_name = |other: &&Credential| {
            other.name.to_lowercase() == name.to_lowercase() && Some(&other.id) != form.id.as_ref()
        };
        let error = if name.is_empty() {
            Some("Type a name.".into())
        } else if let Some(other) = credentials.all.iter().find(same_name) {
            Some(format!("There is a credential \"{}\" already.", other.name))
        } else if secret.is_none() && old.is_none_or(|old| old.kind != form.kind) {
            Some(match form.kind {
                SecretKind::Password => "Type the password.".into(),
                SecretKind::Passphrase => "Type the passphrase.".into(),
            })
        } else {
            None
        };
        if let Some(error) = error {
            self.error = Some(error.into());
            cx.notify();
            return;
        }
        let credential = Credential {
            id: form.id.clone().unwrap_or_else(new_id),
            name,
            // A key file has no user.
            user: Some(user).filter(|user| !user.is_empty() && form.kind == SecretKind::Password),
            kind: form.kind,
            ..Credential::default()
        };
        let saving = logins::save(credential, secret, cx);
        self.wait_for(saving, window, cx);
    }

    fn delete(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.working {
            let deleting = logins::delete(id, cx);
            self.wait_for(deleting, window, cx);
        }
    }

    fn wait_for(
        &mut self,
        work: Task<Result<(), String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        self.working = true;
        let round = self.round;
        // Closing the panel doesn't stop half of it.
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            // This fails when the panel has closed.
            let _ = this.update_in(cx, |this, window, cx| match result {
                _ if this.round != round => {}
                Ok(()) => {
                    this.deleting = None;
                    this.close_form(window, cx);
                }
                Err(error) => {
                    this.working = false;
                    this.error = Some(error.into());
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" if self.form.is_some() => self.close_form(window, cx),
            "escape" if self.deleting.take().is_some() => {
                self.error = None;
                cx.notify();
            }
            "escape" => cx.emit(Dismiss),
            // It was handled, and would now count as typing.
            "enter" => {}
            _ => return,
        }
        cx.stop_propagation();
    }

    fn mouse_down_outside(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A click beside it must not throw away what was typed. The title bar moves the window.
        if self.form.is_none() && event.position.y > TITLE_BAR_HEIGHT {
            cx.emit(Dismiss);
        }
    }

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let credentials = cx.global::<Logins>().credentials().clone();
        let mut all: Vec<_> = credentials.all.iter().collect();
        all.sort_by_cached_key(|credential| sort_key(&credential.name));
        let rows: Vec<_> = (all.iter().enumerate())
            .map(|(place, credential)| self.credential(place, credential, cx).into_any_element())
            .collect();
        div()
            .id("credentials")
            .flex()
            .flex_col()
            .max_h(px(360.))
            .overflow_y_scroll()
            .children(rows)
    }

    fn credential(
        &self,
        place: usize,
        credential: &Credential,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let about = match (credential.kind, &credential.user) {
            (SecretKind::Passphrase, _) => "Key passphrase".into(),
            (SecretKind::Password, Some(user)) => user.clone(),
            (SecretKind::Password, None) => "Any user name".into(),
        };
        let quiet = cx.theme().muted_foreground;
        let (id, edited) = (credential.id.clone(), credential.id.clone());
        let edit =
            small_button("edit", "Edit").on_click(cx.listener(move |this, _, window, cx| {
                this.edit(Some(edited.clone()), window, cx);
            }));
        let ask = small_button("delete", "Delete").on_click(cx.listener(move |this, _, _, cx| {
            this.deleting = Some(id.clone());
            this.error = None;
            cx.notify();
        }));
        let line = div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(28.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(credential.name.clone()),
            )
            .child(div().min_w_0().truncate().text_color(quiet).child(about))
            .child(edit)
            .child(ask);
        let confirmation = (self.deleting.as_ref() == Some(&credential.id))
            .then(|| self.confirmation(credential, cx));
        div()
            .id(("credential", place))
            .flex_none()
            .child(line)
            .children(confirmation)
    }

    fn confirmation(
        &self,
        credential: &Credential,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let name = &credential.name;
        let (sessions, templates) = (cx.global::<Saved>().sessions()).count_using(&credential.id);
        let what = match saved::users(sessions, templates) {
            None => format!("Delete \"{name}\"? No saved session uses it."),
            Some(users) => match sessions + templates {
                1 => format!("Delete \"{name}\"? {users} uses it, and will ask instead."),
                _ => format!("Delete \"{name}\"? {users} use it, and will ask instead."),
            },
        };
        let id = credential.id.clone();
        let delete = small_button("really-delete", "Delete")
            .danger()
            .loading(self.working)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.delete(id.clone(), window, cx);
            }));
        let keep = small_button("keep", "Cancel").on_click(cx.listener(|this, _, _, cx| {
            this.deleting = None;
            this.error = None;
            cx.notify();
        }));
        div()
            .flex()
            .items_center()
            .gap_2()
            .pb_2()
            .child(div().flex_1().min_w_0().child(what))
            .child(delete)
            .child(keep)
    }

    fn form(&self, form: &Form, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let kinds = [
            ("Password", SecretKind::Password),
            ("Key passphrase", SecretKind::Passphrase),
        ];
        let kinds = kinds.map(|(label, kind)| {
            choice_button(label, label, kind == form.kind, cx).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(form) = &mut this.form {
                        form.kind = kind;
                    }
                    this.error = None;
                    cx.notify();
                },
            ))
        });
        let is_password = form.kind == SecretKind::Password;
        let (label, about) = match form.kind {
            SecretKind::Password => (
                "Password",
                "Without a user name, each session uses its own.",
            ),
            SecretKind::Passphrase => (
                "Passphrase",
                "Unlocks a key file on this computer. It is never sent to a device.",
            ),
        };
        let heading = match form.id {
            Some(_) => "Edit credential",
            None => "New credential",
        };
        let save = small_button("save", "Save")
            .primary()
            .loading(self.working)
            .disabled(self.working)
            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)));
        let cancel = small_button("cancel", "Cancel")
            .on_click(cx.listener(|this, _, window, cx| this.close_form(window, cx)));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(heading))
            .child(row("Name", cx).child(small_input(&form.name, "Name")))
            .child(row("Kind", cx).child(div().flex().gap_1().children(kinds)))
            .when(is_password, |rows| {
                rows.child(row("User name", cx).child(small_input(&form.user, "User name")))
            })
            .child(row(label, cx).child(small_input(&form.secret, label).mask_toggle()))
            .child(row("", cx).child(hint(about, cx)))
            .child(div().flex().justify_end().gap_2().child(cancel).child(save))
    }
}

impl Render for CredentialsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_empty = cx.global::<Logins>().credentials().all.is_empty();
        let content = match &self.form {
            Some(form) => self.form(form, cx).into_any_element(),
            None => {
                let add = small_button("new-credential", "New credential")
                    .on_click(cx.listener(|this, _, window, cx| this.edit(None, window, cx)));
                let heading = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Credentials"))
                    .child(add);
                let empty = is_empty.then(|| {
                    hint(
                        "Save a login once and use it in many sessions. When it changes, you \
                         change it in one place.",
                        cx,
                    )
                });
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(heading)
                    .children(empty)
                    .when(!is_empty, |panel| panel.child(self.list(cx)))
                    .into_any_element()
            }
        };
        let theme = cx.theme();
        let error = (self.error.clone()).map(|error| div().text_color(theme.danger).child(error));
        let place = if cfg!(windows) {
            "Passwords are kept in Windows Credential Manager, never in a file."
        } else if cfg!(target_os = "macos") {
            "Passwords are kept in the macOS keychain, never in a file."
        } else {
            "Passwords are kept in this desktop's keychain, never in a file."
        };
        div()
            .track_focus(&self.focus)
            .occlude()
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down_out(cx.listener(Self::mouse_down_outside))
            .w(px(460.))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .bg(theme.popover)
            .text_color(theme.foreground)
            .text_size(TEXT_SIZE)
            .border_1()
            .border_t_0()
            .border_color(theme.window_border)
            .rounded_b(px(4.))
            .child(content)
            .children(error)
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.window_border)
                    .child(hint(place, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::{TestAppContext, VisualTestContext};
    use keychain::Problem;

    use super::*;
    use crate::preferences::Preferences;

    fn wait(
        panel: &Entity<CredentialsPanel>,
        cx: &mut VisualTestContext,
        until: impl Fn(&CredentialsPanel) -> bool,
    ) {
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            if panel.read_with(cx, |panel, _| until(panel)) {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[gpui::test]
    fn credentials_are_added_changed_and_deleted(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let keychain = cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Preferences::default());
            cx.set_global(Saved::default());
            crate::theme::init(cx);
            logins::set_fake(None, cx)
        });
        let (panel, cx) = cx.add_window_view(CredentialsPanel::new);
        let all = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.global::<Logins>().credentials().all.clone())
        };
        let error = |cx: &mut VisualTestContext| {
            let error = panel.read_with(cx, |panel, _| panel.error.clone());
            error.unwrap_or_default().to_string()
        };

        panel.update_in(cx, |panel, window, cx| panel.edit(None, window, cx));
        cx.simulate_input("Lab");
        cx.simulate_keystrokes("enter");
        assert_eq!(error(cx), "Type the password.");
        let secret = |cx: &mut VisualTestContext| {
            panel.update_in(cx, |panel, window, cx| {
                let secret = panel.form.as_ref().unwrap().secret.clone();
                secret.update(cx, |secret, cx| secret.focus(window, cx));
            });
        };
        secret(cx);
        cx.simulate_input(" s3cret ");
        keychain.set_problem(Some(Problem::Refused("Locked.".into())));
        cx.simulate_keystrokes("enter");
        wait(&panel, cx, |panel| panel.error.is_some());
        // What was typed is still there.
        assert_eq!((error(cx).as_str(), all(cx).len()), ("Locked.", 0));
        keychain.set_problem(None);
        cx.simulate_keystrokes("enter");
        wait(&panel, cx, |panel| panel.form.is_none());
        let lab = all(cx).remove(0);
        assert_eq!((&*lab.name, &lab.user), ("Lab", &None));
        assert_eq!(keychain.secret(&lab.id).as_deref(), Some(" s3cret "));

        // The same name again, and then a change that leaves the password alone.
        panel.update_in(cx, |panel, window, cx| panel.edit(None, window, cx));
        cx.simulate_input("lab");
        cx.simulate_keystrokes("enter");
        assert!(error(cx).contains("already"));
        cx.simulate_keystrokes("escape");
        panel.update_in(cx, |panel, window, cx| {
            panel.edit(Some(lab.id.clone()), window, cx);
        });
        cx.simulate_input("New ");
        cx.simulate_keystrokes("enter");
        wait(&panel, cx, |panel| panel.form.is_none());
        assert!(all(cx)[0].name.contains("New"));
        assert_eq!(keychain.secret(&lab.id).as_deref(), Some(" s3cret "));

        // A password never turns into a passphrase, or the other way around.
        panel.update_in(cx, |panel, window, cx| {
            panel.edit(Some(lab.id.clone()), window, cx);
            panel.form.as_mut().unwrap().kind = SecretKind::Passphrase;
            panel.save(window, cx);
        });
        assert_eq!(error(cx), "Type the passphrase.");

        panel.update_in(cx, |panel, window, cx| {
            panel.close_form(window, cx);
            panel.delete(lab.id.clone(), window, cx);
        });
        let started = Instant::now();
        while !all(cx).is_empty() {
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(2));
            cx.run_until_parked();
        }
        assert!(keychain.is_empty());
    }
}
