//! Asks the user what the connection needs to know: whether to trust a key or allow
//! old algorithms, a login, or the passphrase of a key.

use std::sync::Arc;

use engine::{Answer, PendingQuestion, Question, Session};
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
};

use crate::panel::{key_line, panel, small_button};
use crate::theme::FONT;

/// The user allowed old algorithms, which a new connection to the same device needs too.
pub struct OldAlgorithmsAllowed;

impl EventEmitter<OldAlgorithmsAllowed> for QuestionForm {}

pub struct QuestionForm {
    session: Session,
    asked: Arc<PendingQuestion>,
    /// The answer about old algorithms is kept with the saved session.
    is_saved: bool,
    /// Holds the keyboard when there is no text to type.
    focus: FocusHandle,
    inputs: Vec<Entity<InputState>>,
    _enter: Vec<Subscription>,
}

impl QuestionForm {
    pub fn new(
        session: Session,
        asked: Arc<PendingQuestion>,
        is_saved: bool,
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
            is_saved,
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
        self.answer(answer);
    }

    fn allow_old_algorithms(&mut self, cx: &mut Context<Self>) {
        self.answer(Answer::AllowOldAlgorithms);
        cx.emit(OldAlgorithmsAllowed);
    }

    fn answer(&self, answer: Answer) {
        // It fails if the connection ended meanwhile, and then the window says so.
        let _ = self.session.answer(self.asked.id, answer);
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            self.session.close();
            cx.stop_propagation();
        }
    }

    fn cancel_button(&self, cx: &mut Context<Self>) -> Button {
        small_button("cancel", "Cancel").on_click(cx.listener(|this, _, _, _| this.session.close()))
    }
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
                panel(format!("First connection to {device}"), cx)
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
                panel(format!("{device} needs old algorithms"), cx)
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
                    .when(self.is_saved, |panel| {
                        panel.child("Your choice is saved with this session.")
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
                    .children((self.inputs.iter()).map(|input| field("Passphrase".into(), input)))
                    .child(
                        buttons
                            .child(
                                small_button("unlock", "Unlock")
                                    .primary()
                                    .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                            )
                            .child(self.cancel_button(cx)),
                    )
            }
            Question::Login(login) => {
                let fields = login.prompts.iter().zip(&self.inputs);
                panel(format!("Log in to {}", login.device), cx)
                    .children(
                        (login.notice.clone())
                            .map(|notice| div().text_color(cx.theme().danger).child(notice)),
                    )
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
                    .child(
                        buttons
                            .child(
                                small_button("log-in", "Log in")
                                    .primary()
                                    .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                            )
                            .child(self.cancel_button(cx)),
                    )
            }
        };
        content
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
    }
}
