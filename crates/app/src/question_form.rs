//! Asks the user what the connection needs to know: whether to trust a key or allow
//! old algorithms, a login, or the passphrase of a key.

use std::sync::Arc;

use engine::{Answer, PendingQuestion, Question, Secret, Session};
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState},
};
use settings::SecretKind;

use crate::logins::Asked;
use crate::panel::{key_line, panel, small_button};
use crate::theme::{FONT, TEXT_SIZE, YELLOW};

pub enum QuestionFormEvent {
    /// A new connection to the same device needs them too. With the ID of the jump host, if it is
    /// one.
    OldAlgorithmsAllowed(Option<String>),
    /// This was sent, and should be kept until the app closes if it is right.
    Keep(Asked, Secret),
    /// Send the saved password after all.
    UseSaved,
}

impl EventEmitter<QuestionFormEvent> for QuestionForm {}

/// What the connection itself doesn't know.
pub struct Extras {
    /// The answer about old algorithms is kept with the saved session.
    pub is_saved: bool,
    /// Something about saved passwords.
    pub note: Option<String>,
    /// There is a saved password that wasn't sent.
    pub offers_saved: bool,
    /// What the jump host is called that asks, if it isn't the device itself.
    pub jump_host: Option<String>,
}

pub struct QuestionForm {
    session: Session,
    asked: Arc<PendingQuestion>,
    extras: Extras,
    /// Keep what is typed until the app closes.
    keep: bool,
    /// Holds the keyboard when there is no text to type.
    focus: FocusHandle,
    inputs: Vec<Entity<InputState>>,
    _enter: Vec<Subscription>,
}

impl QuestionForm {
    pub fn new(
        session: Session,
        asked: Arc<PendingQuestion>,
        extras: Extras,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let inputs: Vec<_> = match &asked.question {
            Question::NewHostKey { .. } | Question::AllowOldAlgorithms { .. } => vec![],
            Question::Login(login) => (login.prompts.iter())
                .map(|prompt| cx.new(|cx| InputState::new(window, cx).masked(!prompt.echo)))
                .collect(),
            Question::Passphrase { .. } => {
                vec![cx.new(|cx| InputState::new(window, cx).masked(true))]
            }
            Question::Logon(value) => {
                vec![cx.new(|cx| InputState::new(window, cx).masked(value.hidden))]
            }
        };
        let enter = (inputs.iter().enumerate())
            .map(|(index, input)| {
                cx.subscribe_in(input, window, move |this, _, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.enter(index, window, cx);
                    }
                })
            })
            .collect();
        let focus = cx.focus_handle();
        match inputs.first() {
            Some(input) => input.update(cx, |input, cx| input.focus(window, cx)),
            // Nothing is chosen yet, so Enter can't agree to anything by accident.
            None => focus.focus(window, cx),
        }
        Self {
            session,
            asked,
            extras,
            keep: false,
            focus,
            inputs,
            _enter: enter,
        }
    }

    pub fn id(&self) -> u64 {
        self.asked.id
    }

    pub fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        let inputs = self.inputs.iter().map(|input| input.read(cx));
        self.focus.is_focused(window)
            || inputs
                .into_iter()
                .any(|input| input.focus_handle(cx).is_focused(window))
    }

    /// Goes to the next prompt, or sends the answers from the last one.
    fn enter(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.inputs.get(index + 1) {
            Some(next) => next.update(cx, |input, cx| input.focus(window, cx)),
            None => self.send(cx),
        }
    }

    /// Sends what was typed.
    fn send(&mut self, cx: &mut Context<Self>) {
        let texts = self.inputs.iter();
        let mut texts = texts.map(|input| input.read(cx).value().as_ref().into());
        let answer = match &self.asked.question {
            Question::Passphrase { .. } => match texts.next() {
                Some(passphrase) => Answer::Passphrase(passphrase),
                None => return,
            },
            _ => Answer::Login(texts.collect()),
        };
        if self.keep
            && let Some(asked) = Asked::of(&self.asked.question)
        {
            let secret = match &answer {
                Answer::Login(texts) => texts.first(),
                Answer::Passphrase(passphrase) => Some(passphrase),
                _ => None,
            };
            if let Some(secret) = secret {
                cx.emit(QuestionFormEvent::Keep(asked, secret.clone()));
            }
        }
        self.answer(answer);
    }

    fn allow_old_algorithms(&mut self, cx: &mut Context<Self>) {
        self.answer(Answer::AllowOldAlgorithms);
        let jump_host = self.asked.jump_host.clone();
        cx.emit(QuestionFormEvent::OldAlgorithmsAllowed(jump_host));
    }

    fn answer(&self, answer: Answer) {
        // It fails if the connection ended meanwhile, and then the window says so.
        let _ = self.session.answer(self.asked.id, answer);
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            self.cancel();
            cx.stop_propagation();
        }
    }

    /// The terminal is open already when the logon steps ask, so it stays open.
    fn cancel(&self) {
        match self.asked.question {
            Question::Logon(_) => self.session.stop_logon(),
            _ => self.session.close(),
        }
    }

    /// For the title, where `device` is its address.
    fn who(&self, device: &str) -> String {
        match &self.extras.jump_host {
            Some(name) => format!("the jump host {name} ({device})"),
            None => device.into(),
        }
    }

    pub fn set_keep(&mut self, keep: bool, cx: &mut Context<Self>) {
        self.keep = keep;
        cx.notify();
    }

    fn note(&self) -> Option<impl IntoElement + use<>> {
        let note = self.extras.note.clone()?;
        Some(div().text_color(YELLOW).child(note))
    }

    /// For a question that is the same the next time.
    fn keep_box(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let asked = Asked::of(&self.asked.question)?;
        let label = match asked.kind() {
            SecretKind::Password => "Keep this password until Sabot closes",
            SecretKind::Passphrase => "Keep this passphrase until Sabot closes",
        };
        let keep = Checkbox::new("keep")
            .label(label)
            .checked(self.keep)
            .xsmall()
            .text_size(TEXT_SIZE)
            .on_change(cx.listener(|this, checked, _, cx| this.set_keep(*checked, cx)));
        Some(div().flex().child(keep))
    }

    fn saved_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let button = small_button("use-saved", "Use the saved one")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(QuestionFormEvent::UseSaved)));
        self.extras.offers_saved.then_some(button)
    }

    fn cancel_button(&self, cx: &mut Context<Self>) -> Button {
        small_button("cancel", "Cancel").on_click(cx.listener(|this, _, _, _| this.cancel()))
    }
}

/// A name such as "the jump host Lab" can start it.
fn sentence(who: &str, what: &str) -> String {
    let who = match who.strip_prefix("the ") {
        Some(rest) => format!("The {rest}"),
        None => who.into(),
    };
    format!("{who} {what}")
}

fn field(label: String, input: &Entity<InputState>) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().min_w(px(80.)).child(label.clone()))
        .child(
            div()
                .w(px(280.))
                .child(Input::new(input).small().aria_label(label)),
        )
}

impl Render for QuestionForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let buttons = div().flex().gap_2().pt_1();
        let quiet = cx.theme().muted_foreground;
        let content = match &self.asked.question {
            Question::NewHostKey { device, key } => {
                let trust = |id, label, save| {
                    small_button(id, label).on_click(
                        cx.listener(move |this, _, _, _| this.answer(Answer::TrustKey { save })),
                    )
                };
                panel(format!("First connection to {}", self.who(device)), cx)
                    .child("Check that this is the right device's key. No login has been sent yet.")
                    .child(key_line("Key", key, cx))
                    .child(
                        buttons
                            .child(trust("save", "Trust and save", true).primary())
                            .child(trust("once", "Connect once", false))
                            .child(self.cancel_button(cx)),
                    )
            }
            Question::AllowOldAlgorithms { device, needed } => {
                let names: Vec<&str> = needed.iter().map(|old| &*old.name).collect();
                panel(sentence(&self.who(device), "needs old algorithms"), cx)
                    .child(
                        "They are weak, so someone on the network may be able to read the session. \
                         Allow them only if you have to.",
                    )
                    .child(
                        div()
                            .font_family(FONT)
                            .text_color(quiet)
                            .child(names.join(", ")),
                    )
                    .when(self.extras.is_saved, |panel| {
                        panel.child(match self.extras.jump_host {
                            Some(_) => "Your choice is saved with the jump host.",
                            None => "Your choice is saved with this session.",
                        })
                    })
                    .child(
                        buttons
                            .child(small_button("allow", "Allow and connect").on_click(
                                cx.listener(|this, _, _, cx| this.allow_old_algorithms(cx)),
                            ))
                            .child(self.cancel_button(cx)),
                    )
            }
            Question::Passphrase { file, wrong } => {
                let name = file.file_name().unwrap_or(file.as_os_str());
                panel(format!("Unlock the key {}", name.to_string_lossy()), cx)
                    .when(*wrong, |panel| {
                        panel.child(
                            div()
                                .text_color(cx.theme().danger)
                                .child("That is not its passphrase. Try again."),
                        )
                    })
                    .child(
                        div().text_color(quiet).child(
                            "The passphrase is only used here. It isn't sent to the device.",
                        ),
                    )
                    .children(self.note())
                    .children((self.inputs.iter()).map(|input| field("Passphrase".into(), input)))
                    .children(self.keep_box(cx))
                    .child(
                        buttons
                            .child(
                                small_button("unlock", "Unlock")
                                    .primary()
                                    .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                            )
                            .children(self.saved_button(cx))
                            .child(self.cancel_button(cx)),
                    )
            }
            Question::Login(login) => {
                let fields = login.prompts.iter().zip(&self.inputs);
                panel(format!("Log in to {}", self.who(&login.device)), cx)
                    .children(
                        (login.notice.clone())
                            .map(|notice| div().text_color(cx.theme().danger).child(notice)),
                    )
                    .children(self.note())
                    .when(!login.instructions.is_empty(), |panel| {
                        let lines = login.instructions.lines().map(str::to_owned);
                        panel.child(
                            div()
                                .text_color(quiet)
                                .children(lines.map(|line| div().child(line))),
                        )
                    })
                    .children(fields.map(|(prompt, input)| {
                        field(prompt.text.trim_end_matches(':').to_owned(), input)
                    }))
                    .children(self.keep_box(cx))
                    .child(
                        buttons
                            .child(
                                small_button("log-in", "Log in")
                                    .primary()
                                    .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                            )
                            .children(self.saved_button(cx))
                            .child(self.cancel_button(cx)),
                    )
            }
            Question::Logon(value) => {
                let what = match value.hidden {
                    true => "The logon steps need a password",
                    false => "The logon steps need a user name",
                };
                panel(what, cx)
                    .children(self.note())
                    .children((self.inputs.iter()).map(|input| field(value.text.clone(), input)))
                    .children(self.keep_box(cx))
                    .child(
                        buttons
                            .child(
                                small_button("send", "Send")
                                    .primary()
                                    .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                            )
                            .children(self.saved_button(cx))
                            .child(
                                small_button("cancel", "Stop the steps")
                                    .on_click(cx.listener(|this, _, _, _| this.cancel())),
                            ),
                    )
            }
        };
        content
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
    }
}
