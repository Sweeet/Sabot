//! The box in the title bar. It finds saved sessions, and connects to an address that is typed.

use std::net::IpAddr;

use gpui::{
    AnyElement, App, AppContext as _, Context, CursorStyle, Entity, EventEmitter, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, deferred, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    input::{Input, InputEvent, InputState, MoveDown, MoveUp},
};

use crate::connection::{Connection, Protocol, Settings};
use crate::session_tree::SessionTree;
use crate::theme::TEXT_SIZE;
use crate::tree::{Found, Tree};

const WIDTH: f32 = 320.;
const LIST_WIDTH: f32 = 440.;
/// More than these can't be told apart at a glance. Another word leaves fewer.
const MOST_SESSIONS: usize = 8;

pub enum ConnectBarEvent {
    /// Connect to the session with this ID.
    Open(SharedString),
    Connect(Box<Connection>),
    /// Show Quick Connect, with what was typed as the address.
    QuickConnect(SharedString),
    /// The user went here, by key or by mouse.
    Entered,
    /// Give the keyboard back to the terminal.
    Leave,
}

impl EventEmitter<ConnectBarEvent> for ConnectBar {}

#[derive(Clone)]
enum Choice {
    Session(Found),
    Address(Box<Connection>, &'static str),
    QuickConnect,
}

pub struct ConnectBar {
    input: Entity<InputState>,
    sessions: Entity<SessionTree>,
    /// What the choices were made for.
    typed: SharedString,
    choices: Vec<Choice>,
    /// Always one of the choices.
    selected: usize,
    /// The shortcut that goes here, as people read it.
    shortcut: &'static str,
}

impl ConnectBar {
    pub fn new(
        sessions: Entity<SessionTree>,
        shortcut: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx
            .new(|cx| InputState::new(window, cx).placeholder("Find a session or type an address"));
        cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            match event {
                InputEvent::Change => {
                    let typed = input.read(cx).value();
                    // Enter counts as a change too.
                    if typed != this.typed {
                        this.typed = typed;
                        this.selected = 0;
                        this.find(cx);
                    }
                }
                InputEvent::PressEnter { .. } => this.accept(this.selected, window, cx),
                InputEvent::Focus => cx.emit(ConnectBarEvent::Entered),
                InputEvent::Blur => {}
            }
            cx.notify();
        })
        .detach();
        cx.observe(&sessions, |this, _, cx| this.find(cx)).detach();
        Self {
            input,
            sessions,
            typed: SharedString::default(),
            choices: vec![Choice::QuickConnect],
            selected: 0,
            shortcut,
        }
    }

    /// The next key replaces what was typed before.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    pub fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        self.choices = choices(self.sessions.read(cx).tree(), &self.typed);
        self.selected = self.selected.min(self.choices.len() - 1);
        cx.notify();
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.input).update(cx, |input, cx| input.set_value("", window, cx));
        self.typed = SharedString::default();
        self.selected = 0;
        self.find(cx);
    }

    fn accept(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.choices.get(index).cloned() else {
            return;
        };
        cx.emit(match choice {
            Choice::Session(found) => ConnectBarEvent::Open(found.id),
            Choice::Address(connection, _) => ConnectBarEvent::Connect(connection),
            Choice::QuickConnect => ConnectBarEvent::QuickConnect(self.typed.clone()),
        });
        self.clear(window, cx);
    }

    fn move_by(&mut self, step: usize, cx: &mut Context<Self>) {
        self.selected = (self.selected + step) % self.choices.len();
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => {
                self.clear(window, cx);
                cx.emit(ConnectBarEvent::Leave);
                cx.stop_propagation();
            }
            // It was handled, and would now go to whatever has the keyboard next.
            "enter" => cx.stop_propagation(),
            _ => {}
        }
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (quiet, accent) = (theme.muted_foreground, theme.ring);
        let (name, detail, label) = match &self.choices[index] {
            Choice::Session(found) => {
                let detail = match found.place.is_empty() {
                    true => found.address.clone(),
                    false => format!("{}, in {}", found.address, found.place).into(),
                };
                (found.name.clone(), detail, found.label)
            }
            Choice::Address(connection, label) => {
                let address = connection.address().unwrap_or_default();
                (format!("Connect to {address}").into(), "".into(), *label)
            }
            Choice::QuickConnect => (
                "Quick Connect".into(),
                "All settings, serial ports and local shells".into(),
                "",
            ),
        };
        let selected = index == self.selected;
        div()
            .id(("choice", index))
            .flex()
            .items_center()
            .gap_2()
            .h(px(24.))
            .px_2()
            .cursor(CursorStyle::PointingHand)
            .when(selected, |row| row.bg(accent.opacity(0.2)))
            .when(!selected, |row| {
                row.hover(|style| style.bg(gpui::white().opacity(0.05)))
            })
            .child(div().flex_none().max_w(px(260.)).truncate().child(name))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(quiet)
                    .child(detail),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(quiet)
                    .child(label),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.accept(index, window, cx)))
            .into_any_element()
    }

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows: Vec<_> = (0..self.choices.len())
            .map(|index| self.row(index, cx))
            .collect();
        let theme = cx.theme();
        div()
            .absolute()
            .top(px(22.))
            .left(px((WIDTH - LIST_WIDTH) / 2.))
            .w(px(LIST_WIDTH))
            .occlude()
            .py_1()
            .bg(theme.popover)
            .text_color(theme.foreground)
            .border_1()
            .border_color(theme.window_border)
            .rounded(px(4.))
            // Otherwise the press would take the keyboard, and close the list before the click.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .children(rows)
    }
}

/// What can be done with the text, best first. Quick Connect is always the last one.
fn choices(tree: &Tree, typed: &str) -> Vec<Choice> {
    let typed = typed.trim();
    if typed.is_empty() {
        return vec![Choice::QuickConnect];
    }
    let found = tree.find(typed, MOST_SESSIONS);
    let addresses = [(Protocol::Ssh, "SSH"), (Protocol::Telnet, "Telnet")];
    let addresses = addresses.into_iter().filter_map(|(protocol, label)| {
        let settings = Settings {
            protocol,
            ..Settings::default()
        };
        let connection = settings.connect_to(typed).ok()?;
        Some(Choice::Address(Box::new(connection), label))
    });
    // Otherwise Enter after 192.0.2.1 would open a session for 192.0.2.10.
    let address_first = is_surely_address(typed) && !found.first().is_some_and(|best| best.exact);
    let sessions = found.into_iter().map(Choice::Session);
    let mut choices: Vec<_> = match address_first {
        true => addresses.chain(sessions).collect(),
        false => sessions.chain(addresses).collect(),
    };
    choices.push(Choice::QuickConnect);
    choices
}

/// Any word can be the name of a device, but these can't be much else.
fn is_surely_address(typed: &str) -> bool {
    typed.contains(['@', ':']) || typed.parse::<IpAddr>().is_ok()
}

impl Render for ConnectBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.has_keyboard(window, cx);
        let list = active.then(|| deferred(self.list(cx)).with_priority(1));
        let theme = cx.theme();
        let quiet = theme.muted_foreground;
        let input = Input::new(&self.input)
            .appearance(false)
            .xsmall()
            .h(px(18.))
            .px_0()
            .text_size(TEXT_SIZE)
            .aria_label("Find a session or type an address");
        div()
            .id("connect-bar")
            .occlude()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .w(px(WIDTH))
            .h(px(20.))
            .px_2()
            .rounded(px(3.))
            .border_1()
            .border_color(if active { theme.ring } else { theme.border })
            .bg(theme.button)
            .text_color(quiet)
            .text_size(TEXT_SIZE)
            .on_key_down(cx.listener(Self::key_down))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.move_by(1, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.move_by(this.choices.len() - 1, cx);
            }))
            .child(Icon::new(IconName::Search).xsmall())
            .child(div().flex_1().min_w_0().child(input))
            .when(!active, |bar| {
                bar.child(div().text_size(px(10.5)).child(self.shortcut))
            })
            .children(list)
    }
}

#[cfg(test)]
mod tests {
    use settings::{Folder, SavedSession, Sessions};

    use super::*;

    fn shown(typed: &str) -> Vec<String> {
        let session = |name: &str, address: &str, folder: Option<&str>| SavedSession {
            id: name.into(),
            name: name.into(),
            address: address.into(),
            folder: folder.map(Into::into),
            ..SavedSession::default()
        };
        let mut sessions = vec![
            session("lab-rtr-10", "192.0.2.10", None),
            session("lab-rtr-2", "192.0.2.2", None),
            session("old-lab", "192.0.2.3", None),
            session("switch", "192.0.2.4", Some("lab")),
        ];
        sessions.extend((0..20).map(|index| session(&format!("host{index}"), "unused", None)));
        let tree = Tree::new(&Sessions {
            folders: vec![Folder {
                id: "lab".into(),
                name: "Lab".into(),
                parent: None,
                ..Default::default()
            }],
            sessions,
        });
        let choices = choices(&tree, typed);
        let describe = |choice: Choice| match choice {
            Choice::Session(found) => found.name.to_string(),
            Choice::Address(connection, label) => {
                format!("{label} {}", connection.address().unwrap())
            }
            Choice::QuickConnect => "more".into(),
        };
        choices.into_iter().map(describe).collect()
    }

    #[test]
    fn the_best_choice_comes_first() {
        assert_eq!(shown(" "), ["more"]);
        // Names that start with it, then other names, then the rest.
        assert_eq!(
            shown("LAB"),
            [
                "lab-rtr-2",
                "lab-rtr-10",
                "old-lab",
                "switch",
                "SSH LAB",
                "Telnet LAB",
                "more"
            ]
        );
        assert_eq!(shown("lab 2.10"), ["lab-rtr-10", "more"]);
        // Only a session with exactly this address comes before the address.
        assert_eq!(
            shown("192.0.2.1"),
            ["SSH 192.0.2.1", "Telnet 192.0.2.1", "lab-rtr-10", "more"]
        );
        assert_eq!(
            shown("192.0.2.2")[..2],
            ["lab-rtr-2".to_owned(), "SSH 192.0.2.2".into()]
        );
        assert_eq!(shown("admin@device:830"), ["SSH admin@device:830", "more"]);
        assert_eq!(shown("host").len(), MOST_SESSIONS + 3);
    }
}
