//! Copy and paste, and the box that shows several lines before they are sent.

use std::time::Duration;

use engine::{PasteDelays, PasteProgress, Session};
use gpui::{
    App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Styled as _,
    Subscription, Window, div, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::ButtonVariants as _,
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
};

use crate::panel::{panel, small_button};
use crate::theme::{FONT, TEXT_SIZE};

/// A paste that is done sooner doesn't show its progress.
pub const SHORT: Duration = Duration::from_millis(300);

/// How long to wait between characters and lines.
pub fn delays(settings: &settings::Paste, serial: bool) -> PasteDelays {
    let (character, line) = match serial {
        true => (
            settings.serial_character_delay_ms,
            settings.serial_line_delay_ms,
        ),
        false => (settings.character_delay_ms, settings.line_delay_ms),
    };
    PasteDelays {
        character: Duration::from_millis(character),
        line: Duration::from_millis(line),
        prompt: false,
    }
}

/// Which clipboard. Linux has a second one, for whatever was selected last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clipboard {
    Usual,
    Selection,
}

impl Clipboard {
    pub fn read(self, cx: &App) -> Option<String> {
        let usual = || cx.read_from_clipboard();
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let item = match self {
            Self::Usual => usual(),
            Self::Selection => cx.read_from_primary().or_else(usual),
        };
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let item = usual();
        item?.text().filter(|text| !text.is_empty())
    }

    pub fn write(self, text: String, cx: &App) {
        let item = ClipboardItem::new_string(text);
        match self {
            Self::Usual => cx.write_to_clipboard(item),
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            Self::Selection => cx.write_to_primary(item),
            #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
            Self::Selection => {}
        }
    }
}

/// Copies what is selected. `clipboards` are the ones it goes to.
pub fn copy(session: &Session, clipboards: &'static [Clipboard], cx: &App) {
    let copied = session.copy();
    cx.spawn(async move |cx| {
        // A double click on nothing selects a space, which must not replace what was copied.
        if let Some(text) = copied.await.filter(|text| !text.trim().is_empty()) {
            cx.update(|cx| {
                for clipboard in clipboards {
                    clipboard.write(text.clone(), cx);
                }
            });
        }
    })
    .detach();
}

pub enum PasteFormEvent {
    Paste { text: String, delays: PasteDelays },
    Cancel,
}

impl EventEmitter<PasteFormEvent> for PasteForm {}

/// Where the text comes from.
pub enum Source {
    Clipboard,
    /// The name of the file.
    File(String),
}

/// Shows text that is about to be sent, so that it can be checked and changed.
pub struct PasteForm {
    source: Source,
    text: Entity<TextareaState>,
    line_delay: Entity<InputState>,
    character_delay: Entity<InputState>,
    /// Each line waits for the device's prompt.
    prompt: bool,
    error: Option<&'static str>,
    /// Has the keyboard first, so that Enter pastes and Escape cancels.
    focus: FocusHandle,
    _events: Vec<Subscription>,
}

impl PasteForm {
    pub fn new(
        source: Source,
        text: &str,
        delays: PasteDelays,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
        let mut number = |delay: Duration| {
            let milliseconds = delay.as_millis().to_string();
            cx.new(|cx| InputState::new(window, cx).default_value(milliseconds))
        };
        let (line_delay, character_delay) = (number(delays.line), number(delays.character));
        let mut events: Vec<_> = [&line_delay, &character_delay]
            .map(|input| {
                cx.subscribe(input, |this, _, event, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.paste(cx);
                    }
                })
            })
            .into();
        // For the line count.
        events.push(cx.observe(&text, |_, _, cx| cx.notify()));
        Self {
            source,
            text,
            line_delay,
            character_delay,
            prompt: delays.prompt,
            error: None,
            focus: cx.focus_handle(),
            _events: events,
        }
    }

    /// What should have the keyboard first.
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let delay = |input: &Entity<InputState>| {
            let milliseconds = input.read(cx).value().trim().parse().ok();
            (milliseconds.filter(|delay| *delay <= settings::Paste::LONGEST_DELAY_MS))
                .map(Duration::from_millis)
        };
        let (Some(line), Some(character)) = (delay(&self.line_delay), delay(&self.character_delay))
        else {
            self.error = Some("A delay is a number of milliseconds from 0 to 60000.");
            cx.notify();
            return;
        };
        cx.emit(PasteFormEvent::Paste {
            text: self.text.read(cx).value().to_string(),
            delays: PasteDelays {
                character,
                line,
                prompt: self.prompt,
            },
        });
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        match key.key.as_str() {
            "escape" => cx.emit(PasteFormEvent::Cancel),
            // In the text, Enter starts a new line.
            "enter" if key.modifiers.secondary(cx) || self.focus.is_focused(window) => {
                // The key that opened the box can still be down.
                if !event.is_held {
                    self.paste(cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for PasteForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = count_lines(&self.text.read(cx).value());
        let lines = match count {
            1 => "1 line".into(),
            count => format!("{count} lines"),
        };
        let (title, button, hint) = match &self.source {
            Source::Clipboard => (
                format!("Paste {lines}?"),
                "Paste",
                "Enter pastes, Escape cancels. Click the text to change it.",
            ),
            Source::File(name) => (
                format!("Send {lines} from {name}?"),
                "Send",
                "Enter sends, Escape cancels. Click the text to change it.",
            ),
        };
        let delay = |input, label| {
            let input = Input::new(input).xsmall().h(px(24.)).text_size(TEXT_SIZE);
            input.w(px(60.)).aria_label(label)
        };
        let prompt = Checkbox::new("wait-for-prompt")
            .label("Wait for a prompt after each line")
            .checked(self.prompt)
            .xsmall()
            .text_size(TEXT_SIZE)
            .on_change(cx.listener(|this, checked, _, cx| {
                this.prompt = *checked;
                cx.notify();
            }));
        let theme = cx.theme();
        let error = (self.error).map(|error| div().text_color(theme.danger).child(error));
        let quiet = theme.muted_foreground;
        panel(title, cx)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .child(
                Textarea::new(&self.text)
                    .h(px(180.))
                    .font_family(FONT)
                    .text_size(TEXT_SIZE)
                    .aria_label("Text to send"),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .text_color(quiet)
                    .child("Wait")
                    .child(delay(&self.line_delay, "Delay after each line"))
                    .child("ms after each line and")
                    .child(delay(&self.character_delay, "Delay after each character"))
                    .child("ms after each character"),
            )
            // As wide as its text, so that the focus ring is too.
            .child(div().flex().child(prompt))
            .children(error)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pt_1()
                    .child(
                        small_button("paste", button)
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.paste(cx))),
                    )
                    .child(
                        small_button("cancel", "Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(PasteFormEvent::Cancel))),
                    )
                    .child(div().text_color(quiet).child(hint)),
            )
    }
}

fn count_lines(text: &str) -> usize {
    text.lines().count().max(1)
}

/// How far a long paste is, with a way to stop it.
pub fn progress(
    paste: &PasteProgress,
    session: &Session,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    if paste.started.elapsed() < SHORT {
        return None;
    }
    let session = session.clone();
    let cancel = small_button("cancel-paste", "Cancel")
        .tab_stop(false)
        .on_click(move |_, _, _| session.cancel_paste());
    let mut text = format!("Sending: {} of {} lines", paste.lines_sent, paste.lines);
    if paste.waits_for_prompt {
        text += ". The next one waits for a prompt.";
    }
    Some(
        div()
            .flex()
            .items_center()
            .gap_2()
            .pl_3()
            .pr_1()
            .py_1()
            .bg(cx.theme().background)
            .border_1()
            .border_t_0()
            .border_color(cx.theme().border)
            .text_color(cx.theme().foreground)
            .text_size(TEXT_SIZE)
            .child(text)
            .child(cancel),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_lines_as_people_do() {
        for (text, lines) in [("a", 1), ("a\n", 1), ("a\nb", 2), ("a\n\nb\n", 3), ("", 1)] {
            assert_eq!(count_lines(text), lines, "{text:?}");
        }
    }

    #[test]
    fn serial_has_its_own_delays() {
        let settings = settings::Paste::default();
        assert_eq!(delays(&settings, false), PasteDelays::default());
        assert_eq!(delays(&settings, true).line, Duration::from_millis(50));
    }
}
