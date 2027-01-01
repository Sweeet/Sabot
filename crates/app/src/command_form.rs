//! Asks for the values of a command, or whether to send it at all.

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Styled as _,
    Subscription, Window, div, px,
};
use gpui_kit::component::{
    ActiveTheme as _,
    button::ButtonVariants as _,
    input::{InputEvent, InputState},
};
use settings::{CommandText, SavedCommand};

use crate::library;
use crate::panel::{panel, small_button};
use crate::quick_connect::small_input;
use crate::theme::FONT;

pub enum CommandFormEvent {
    Send(Vec<(String, String)>),
    Cancel,
}

pub struct CommandForm {
    command: SavedCommand,
    text: CommandText,
    /// What is asked for, by name.
    values: Vec<(String, Entity<InputState>)>,
    /// Has the keyboard if nothing is asked for.
    focus: FocusHandle,
    _events: Vec<Subscription>,
}

impl EventEmitter<CommandFormEvent> for CommandForm {}

impl CommandForm {
    pub fn new(
        command: SavedCommand,
        text: CommandText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let values: Vec<_> = (text.asks().into_iter())
            .map(|(label, start)| {
                let input = cx.new(|cx| {
                    let mut input = InputState::new(window, cx).default_value(start.to_owned());
                    input.select_all(window, cx);
                    input
                });
                (label.to_owned(), input)
            })
            .collect();
        let events = (values.iter().enumerate())
            .map(|(index, (_, input))| {
                let event = move |this: &mut Self,
                                  _: &Entity<InputState>,
                                  event: &InputEvent,
                                  window: &mut Window,
                                  cx: &mut Context<Self>| {
                    match event {
                        InputEvent::PressEnter { .. } => match this.values.get(index + 1) {
                            Some((_, next)) => {
                                next.update(cx, |next, cx| next.focus(window, cx));
                            }
                            None => this.send(cx),
                        },
                        // What is going to be sent is shown.
                        InputEvent::Change => cx.notify(),
                        _ => {}
                    }
                };
                cx.subscribe_in(input, window, event)
            })
            .collect();
        Self {
            command,
            text,
            values,
            focus: cx.focus_handle(),
            _events: events,
        }
    }

    /// What should have the keyboard first.
    pub fn first_focus(&self, cx: &App) -> FocusHandle {
        match self.values.first() {
            Some((_, input)) => input.focus_handle(cx),
            None => self.focus.clone(),
        }
    }

    fn answers(&self, cx: &App) -> Vec<(String, String)> {
        let answer = |(label, input): &(String, Entity<InputState>)| {
            (label.clone(), input.read(cx).value().to_string())
        };
        self.values.iter().map(answer).collect()
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        cx.emit(CommandFormEvent::Send(self.answers(cx)));
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(CommandFormEvent::Cancel),
            // The key that opened this can still be down.
            "enter" if self.focus.is_focused(window) && !event.is_held => self.send(cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for CommandForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let quiet = cx.theme().muted_foreground;
        let title = match self.command.confirm {
            true => format!("Send \"{}\"?", self.command.name),
            false => self.command.name.clone(),
        };
        let values = self.values.iter().map(|(label, input)| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(110.))
                        .flex_none()
                        .truncate()
                        .text_color(quiet)
                        .child(label.clone()),
                )
                .child(
                    small_input(input, "Value")
                        .aria_label(label.clone())
                        .w(px(260.)),
                )
        });
        let sent = library::written_out(&self.text, &self.answers(cx));
        let send = small_button("send-command", "Send")
            .primary()
            .on_click(cx.listener(|this, _, _, cx| this.send(cx)));
        let cancel = small_button("cancel-command", "Cancel")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(CommandFormEvent::Cancel)));
        let hint = "Enter sends, Escape cancels.";
        panel(title, cx)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .children(values)
            .child(div().font_family(FONT).text_color(quiet).child(sent))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pt_1()
                    .child(send)
                    .child(cancel)
                    .child(div().text_color(quiet).child(hint)),
            )
    }
}
