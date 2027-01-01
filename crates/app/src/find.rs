//! The box in the corner of a terminal for finding text in its screen and history.

use std::sync::Arc;

use engine::{Direction, Finding, Pattern, Session};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
};

use crate::theme::TEXT_SIZE;

/// The user is done with it.
pub struct FindClosed;

impl EventEmitter<FindClosed> for FindBar {}

pub struct FindBar {
    session: Session,
    text: Entity<InputState>,
    pattern: Pattern,
    finding: Option<Arc<Finding>>,
    _typed: Subscription,
}

impl FindBar {
    /// Starts with what was looked for last, which the first key replaces.
    pub fn new(
        session: Session,
        pattern: Pattern,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let last = pattern.text.clone();
        let text = cx.new(|cx| {
            let input = InputState::new(window, cx).default_value(last);
            input.placeholder("Find")
        });
        let typed = cx.subscribe(&text, |this, text, event, cx| match event {
            InputEvent::Change => {
                // Enter counts as a change too.
                let text = text.read(cx).value();
                if text != this.pattern.text {
                    this.pattern.text = text.to_string();
                    this.find();
                }
            }
            InputEvent::PressEnter { shift, .. } => this.session.find_next(match shift {
                true => Direction::Newer,
                false => Direction::Older,
            }),
            _ => {}
        });
        let mut changes = session.changes();
        cx.spawn(async move |this, cx| {
            while changes.changed().await {
                let updated = this.update(cx, |this, cx| {
                    let finding = this.session.finding();
                    if finding != this.finding {
                        this.finding = finding;
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        let this = Self {
            session,
            text,
            pattern,
            finding: None,
            _typed: typed,
        };
        this.find();
        this.focus(window, cx);
        this
    }

    pub fn pattern(&self) -> &Pattern {
        &self.pattern
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |text, cx| {
            text.focus(window, cx);
            text.select_all(window, cx);
        });
    }

    fn find(&self) {
        let pattern = (!self.pattern.text.is_empty()).then(|| self.pattern.clone());
        self.session.find(pattern);
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.emit(FindClosed);
            cx.stop_propagation();
        }
        // It was handled, and would now replace selected text.
        if event.keystroke.key == "enter" {
            cx.stop_propagation();
        }
    }

    /// What there is to say, and whether something is wrong.
    fn message(&self) -> Option<(SharedString, bool)> {
        Some(match &**self.finding.as_ref()? {
            Finding::Match { wrapped: false } => return None,
            Finding::Match { wrapped: true } => ("Continued from the other end".into(), false),
            Finding::Searching => ("Searching…".into(), false),
            Finding::Nothing => ("No matches".into(), true),
            Finding::Invalid(error) => (format!("Not a valid regex: {error}").into(), true),
        })
    }

    fn toggle(
        &self,
        id: &'static str,
        icon: IconName,
        name: &'static str,
        chosen: bool,
        change: fn(&mut Pattern),
        cx: &mut Context<Self>,
    ) -> Button {
        let accent = cx.theme().ring;
        icon_button(id, icon, name)
            .toggled(chosen)
            .when(chosen, |button| button.bg(accent.opacity(0.3)))
            .on_click(cx.listener(move |this, _, _, cx| {
                change(&mut this.pattern);
                this.find();
                cx.notify();
            }))
    }

    fn step(&self, id: &'static str, icon: IconName, name: &str, direction: Direction) -> Button {
        let session = self.session.clone();
        icon_button(id, icon, name).on_click(move |_, _, _| session.find_next(direction))
    }
}

fn icon_button(id: &'static str, icon: IconName, name: &str) -> Button {
    Button::new(id)
        .icon(Icon::new(icon).size(px(14.)))
        .ghost()
        .size(px(22.))
        .tooltip(name.to_owned())
        .accessibility_label(name.to_owned())
}

impl Render for FindBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let match_case = self.toggle(
            "match-case",
            IconName::CaseSensitive,
            "Match case",
            self.pattern.match_case,
            |pattern| pattern.match_case ^= true,
            cx,
        );
        let regex = self.toggle(
            "regex",
            IconName::Regex,
            "Regular expression",
            self.pattern.regex,
            |pattern| pattern.regex ^= true,
            cx,
        );
        let older = self.step(
            "older",
            IconName::ChevronUp,
            "Older match (Enter)",
            Direction::Older,
        );
        let newer = self.step(
            "newer",
            IconName::ChevronDown,
            "Newer match (Shift+Enter)",
            Direction::Newer,
        );
        let close = icon_button("close-find", IconName::Close, "Close (Escape)")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(FindClosed)));
        let theme = cx.theme();
        let message = self.message().map(|(message, wrong)| {
            let color = match wrong {
                true => theme.danger,
                false => theme.muted_foreground,
            };
            div().px_1().pb_1().text_color(color).child(message)
        });
        let input = Input::new(&self.text)
            .xsmall()
            .h(px(22.))
            .w(px(200.))
            .text_size(TEXT_SIZE)
            .aria_label("Find");
        div()
            .on_key_down(cx.listener(Self::key_down))
            .w(px(336.))
            .px_1()
            .bg(theme.background)
            .border_1()
            .border_t_0()
            .border_color(theme.border)
            .text_color(theme.foreground)
            .text_size(TEXT_SIZE)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(30.))
                    .child(input)
                    .child(match_case)
                    .child(regex)
                    .child(older)
                    .child(newer)
                    .child(close),
            )
            .children(message)
    }
}
