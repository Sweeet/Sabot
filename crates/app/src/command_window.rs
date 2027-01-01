//! The command window: a box for a command that goes to one session or to many. See task 3.3 in
//! docs/specs/M3.md.

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::base::dock::NodeId;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Enter, InputEvent, MoveDown, MoveUp, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    tooltip::Tooltip,
};

use crate::findable::Findable as _;
use crate::panel::small_button;
use crate::paste::SHORT;
use crate::session_view::SessionView;
use crate::theme::{FONT, TEXT_SIZE};

/// With the heading.
pub const HEIGHT: Pixels = px(116.);
/// Earlier commands that are kept.
const KEPT: usize = 200;

/// Who gets the command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Target {
    /// The tab in use.
    #[default]
    This,
    All,
    OnScreen,
    Group(NodeId),
}

/// A target and the tabs that it stands for now.
#[derive(Clone)]
pub struct Reach {
    pub target: Target,
    pub name: SharedString,
    pub tabs: Vec<Entity<SessionView>>,
}

impl Reach {
    /// Who can get a command now, and who can't and why.
    fn split(&self, cx: &gpui::App) -> (Vec<Entity<SessionView>>, Vec<(String, &'static str)>) {
        let (mut get, mut left_out) = (vec![], vec![]);
        for tab in &self.tabs {
            match tab.read(cx).takes_no_commands() {
                None => get.push(tab.clone()),
                Some(why) => left_out.push((tab.read(cx).name().to_owned(), why)),
            }
        }
        (get, left_out)
    }
}

pub enum CommandWindowEvent {
    /// The box got the keyboard.
    Entered,
    /// Back to the terminal.
    Leave,
}

impl EventEmitter<CommandWindowEvent> for CommandWindow {}

pub struct CommandWindow {
    text: Entity<TextareaState>,
    target: Target,
    /// Every target there is, as the workspace last said.
    reaches: Vec<Reach>,
    /// Who gets the command, as it was last drawn. Nobody else does.
    counted: Vec<Entity<SessionView>>,
    /// Who got the last one.
    sent_to: Vec<WeakEntity<SessionView>>,
    /// How sending went, until something else is typed.
    note: Option<String>,
    /// Oldest first. Never written to a file, because one can be a password.
    earlier: Vec<String>,
    /// Which of them is in the box, and what was typed there before.
    recalled: Option<(usize, String)>,
}

fn sessions(count: usize) -> String {
    match count {
        1 => "1 session".into(),
        count => format!("{count} sessions"),
    }
}

impl CommandWindow {
    /// The section's heading.
    pub const NAME: &str = "Command window";

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .submit_on_enter(true)
                .placeholder("Type a command. Enter sends it, and Shift+Enter starts a new line.")
        });
        cx.subscribe_in(&text, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
            InputEvent::Focus => cx.emit(CommandWindowEvent::Entered),
            InputEvent::Change => {
                this.note = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        Self {
            text,
            target: Target::default(),
            reaches: vec![],
            counted: vec![],
            sent_to: vec![],
            note: None,
            earlier: vec![],
            recalled: None,
        }
    }

    /// The workspace draws again whenever a tab changes, so this only has to be right by then.
    pub fn show(&mut self, reaches: Vec<Reach>) {
        self.reaches = reaches;
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |text, cx| text.focus(window, cx));
    }

    pub fn has_keyboard(&self, window: &Window, cx: &gpui::App) -> bool {
        gpui::Focusable::focus_handle(self.text.read(cx), cx).is_focused(window)
    }

    pub fn aim(&mut self, target: Target, cx: &mut Context<Self>) {
        self.target = target;
        self.note = None;
        cx.notify();
    }

    fn reach(&self) -> Option<&Reach> {
        (self.reaches.iter()).find(|reach| reach.target == self.target)
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text.read(cx).value().to_string();
        // Enter alone can confirm a question on a device.
        if text.trim().is_empty() {
            return;
        }
        let mut got = vec![];
        for tab in &self.counted {
            // It can have closed since it was counted.
            let view = tab.read(cx);
            if view.takes_no_commands().is_none() && view.type_command(&text, cx) {
                got.push(tab.downgrade());
            }
        }
        cx.notify();
        if got.is_empty() {
            self.note = Some("Nothing was sent, because no session here can get it.".into());
            return;
        }
        self.note = Some(match self.counted.len() - got.len() {
            0 => format!("Sent to {}.", sessions(got.len())),
            closed => format!("Sent to {}. {closed} closed before.", sessions(got.len())),
        });
        self.sent_to = got;
        self.recalled = None;
        if self.earlier.last() != Some(&text) {
            self.earlier.push(text);
            let extra = self.earlier.len().saturating_sub(KEPT);
            self.earlier.drain(..extra);
        }
        self.text
            .update(cx, |text, cx| text.set_value("", window, cx));
    }

    /// Those that are still being sent the last command, if that takes long enough to notice.
    pub fn sending(&self, cx: &gpui::App) -> Vec<Entity<SessionView>> {
        let tabs = self.sent_to.iter().filter_map(WeakEntity::upgrade);
        tabs.filter(|tab| {
            let started = tab.read(cx).sending_since();
            started.is_some_and(|started| started.elapsed() >= SHORT)
        })
        .collect()
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        for tab in self.sent_to.drain(..).filter_map(|tab| tab.upgrade()) {
            tab.read(cx).stop_sending();
        }
        self.note = Some("Stopped. Lines that were sent before stay sent.".into());
        cx.notify();
    }

    /// Puts an earlier command into the box. Returns whether there was one to go to.
    fn recall(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (line, lines) = {
            let text = self.text.read(cx);
            let lines = text.value().matches('\n').count();
            (text.cursor_position().line as usize, lines)
        };
        let at_edge = if older { line == 0 } else { line == lines };
        if !at_edge {
            return false;
        }
        let place = self.recalled.as_ref().map(|(place, _)| *place);
        let next = match (place, older) {
            (None, true) => self.earlier.len().checked_sub(1),
            (Some(place), true) => place.checked_sub(1),
            (None, false) => None,
            (Some(place), false) => Some(place + 1),
        };
        let Some(next) = next else {
            return false;
        };
        let typed = match self.recalled.take() {
            Some((_, typed)) => typed,
            None => self.text.read(cx).value().to_string(),
        };
        let text = match self.earlier.get(next) {
            Some(command) => {
                self.recalled = Some((next, typed));
                command.clone()
            }
            // Past the newest one is what was typed before.
            None => typed,
        };
        self.note = None;
        self.text.update(cx, |state, cx| {
            let last = text.rsplit('\n').next().unwrap_or_default();
            let end = (text.matches('\n').count(), last.encode_utf16().count());
            state.set_value(text, window, cx);
            let end = gpui_kit::component::input::Position::new(end.0 as u32, end.1 as u32);
            state.set_cursor_position(end, window, cx);
        });
        cx.notify();
        true
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.emit(CommandWindowEvent::Leave);
            cx.stop_propagation();
        }
    }

    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.counted.len()
    }

    #[cfg(test)]
    pub fn typed(&self, cx: &gpui::App) -> String {
        self.text.read(cx).value().to_string()
    }

    fn target_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let name = match self.reach() {
            Some(reach) => reach.name.clone(),
            None => "Choose who gets it".into(),
        };
        Button::new("command-target")
            .label(name)
            .dropdown_caret(true)
            .xsmall()
            .h(px(22.))
            .px_2()
            .tab_stop(false)
            .dropdown_menu(move |menu, _, cx| {
                let Some(window) = this.upgrade() else {
                    return menu;
                };
                let (chosen, reaches) = {
                    let window = window.read(cx);
                    (window.target, window.reaches.clone())
                };
                let quiet = cx.theme().muted_foreground;
                let menu = menu.scrollable(true).max_h(px(320.));
                reaches.into_iter().fold(menu, |menu, reach| {
                    let (this, target) = (this.clone(), reach.target);
                    let count = reach.split(cx).0.len();
                    let name = reach.name.clone();
                    let row = move |_: &mut Window, _: &mut gpui::App| {
                        div()
                            .flex()
                            .flex_1()
                            .items_center()
                            .justify_between()
                            .gap_6()
                            .child(name.clone())
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(quiet)
                                    .child(sessions(count)),
                            )
                    };
                    let item = PopupMenuItem::element(row)
                        .accessibility_label(reach.name)
                        .checked(target == chosen)
                        .on_click(move |_, window, cx| {
                            // This fails when the window has closed.
                            let _ = this.update(cx, |this, cx| {
                                this.aim(target, cx);
                                this.focus(window, cx);
                            });
                        });
                    menu.item(item)
                })
            })
    }
}

impl Render for CommandWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reach = self.reach().cloned();
        let (get, left_out) = reach
            .as_ref()
            .map_or_else(Default::default, |reach| reach.split(cx));
        let names: Vec<_> = (get.iter())
            .map(|tab| tab.read(cx).name().to_owned())
            .collect();
        let count = get.len();
        self.counted = get;
        let sending = self.sending(cx).len();

        let who = match &reach {
            None => "That tab group is gone.".into(),
            Some(_) if count + left_out.len() == 0 => "No session is open.".into(),
            Some(_) if left_out.is_empty() => format!("{}: {}", sessions(count), names.join(", ")),
            Some(_) => {
                let all = sessions(count + left_out.len());
                match count {
                    0 => format!("0 of {all}"),
                    _ => format!("{count} of {all}: {}", names.join(", ")),
                }
            }
        };
        let mut everyone = names;
        everyone.extend((left_out.iter()).map(|(name, why)| format!("Left out: {name}, {why}")));
        let everyone = SharedString::from(everyone.join("\n"));

        let line = match (&self.note, sending) {
            (_, 1..) => format!("Sending to {}…", sessions(sending)),
            (Some(note), _) => note.clone(),
            (None, _) => who,
        };
        let theme = cx.theme();
        let warn = !left_out.is_empty() && self.note.is_none() && sending == 0;
        let color = match warn {
            true => theme.foreground,
            false => theme.muted_foreground,
        };
        let line = div()
            .id("command-receivers")
            .flex_1()
            .min_w(px(60.))
            .truncate()
            .text_color(color)
            .child(line)
            .when(!everyone.is_empty(), |line| {
                line.tooltip(move |window, cx| {
                    let everyone = everyone.clone();
                    Tooltip::element(move |_, _| {
                        let names = everyone.lines().map(|name| div().child(name.to_owned()));
                        div().flex().flex_col().children(names)
                    })
                    .build(window, cx)
                })
            });
        let send = match sending {
            0 => small_button("send-command", format!("Send to {count}"))
                .primary()
                .disabled(count == 0)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.send(window, cx);
                    this.focus(window, cx);
                })),
            _ => small_button("stop-command", "Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px_2()
            .pb_2()
            .text_size(TEXT_SIZE)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(self.target_menu(cx))
                    .child(line)
                    .child(send.tab_stop(false)),
            )
            .child(
                div()
                    .relative()
                    .findable(|| "command-box".into())
                    .flex_1()
                    .min_h_0()
                    .on_key_down(cx.listener(Self::key_down))
                    // The box passes it on after it has sent, and then it would type a line break.
                    .on_action(|_: &Enter, _, _| {})
                    .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                        if this.recall(true, window, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                        if this.recall(false, window, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        Textarea::new(&self.text)
                            .h(gpui::relative(1.))
                            .font_family(FONT)
                            .text_size(TEXT_SIZE)
                            .aria_label("Command to send"),
                    ),
            )
    }
}
