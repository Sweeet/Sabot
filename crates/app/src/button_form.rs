//! The form for a saved command, a list of them or a button set.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, Keystroke, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use settings::{
    ButtonList, ButtonPlace, ButtonSet, CommandText, Does, Key, Mark, SavedCommand, SetButton,
    new_id,
};

use crate::button_bar::color_mark;
use crate::library::{self, Library};
use crate::mark;
use crate::panel::small_button;
use crate::quick_connect::{choice_button, hint, row, small_input};
use crate::theme::{FONT, TEXT_SIZE};
use crate::workspace::actions;

/// What the form is for. Without an ID or a place it is a new one.
#[derive(Clone)]
pub enum EditButton {
    Command {
        id: Option<String>,
        /// The set that gets a button for a new one.
        into: Option<(String, ButtonPlace)>,
    },
    List {
        set: String,
        index: Option<usize>,
    },
    Set {
        id: Option<String>,
        /// The set whose buttons a new one starts with.
        copy: Option<String>,
    },
}

pub enum ButtonFormEvent {
    Closed,
    /// A new set was saved, with this ID.
    NewSet(String),
}

pub struct ButtonForm {
    what: EditButton,
    focus: FocusHandle,
    name: Entity<InputState>,
    text: Entity<InputState>,
    /// Otherwise it runs an app action.
    sends: bool,
    action: Option<String>,
    enter: bool,
    color: Mark,
    confirm: bool,
    key: Option<Key>,
    key_everywhere: bool,
    /// Takes the next key that is pressed.
    recording: Option<Subscription>,
    error: Option<SharedString>,
    _events: Vec<Subscription>,
}

impl EventEmitter<ButtonFormEvent> for ButtonForm {}

impl ButtonForm {
    pub fn new(what: EditButton, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let all = library::get(cx).clone();
        let command = match &what {
            EditButton::Command { id: Some(id), .. } => all.command(id).cloned(),
            _ => None,
        };
        let list = match &what {
            EditButton::List {
                set,
                index: Some(index),
            } => list_at(all.set(set), *index).cloned(),
            _ => None,
        };
        let name = match (&command, &list, &what) {
            (Some(command), ..) => command.name.clone(),
            (_, Some(list), _) => list.name.clone(),
            (.., EditButton::Set { id: Some(id), .. }) => {
                all.set(id).map(|set| set.name.clone()).unwrap_or_default()
            }
            (.., EditButton::Set { copy: Some(id), .. }) => {
                let name = all.set(id).map(|set| set.name.clone()).unwrap_or_default();
                let taken = |name: &str| all.sets.iter().any(|set| set.name == name);
                let mut names = (2..).map(|number| format!("{name} ({number})"));
                names.find(|name| !taken(name)).unwrap_or_default()
            }
            _ => String::new(),
        };
        let (text, enter, action) = match command.as_ref().map(|command| &command.does) {
            Some(Does::Send { text, enter }) => (text.clone(), *enter, None),
            Some(Does::Action(action)) => (String::new(), true, Some(action.clone())),
            None => (String::new(), true, None),
        };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let text = cx.new(|cx| InputState::new(window, cx).default_value(text));
        let events = [&name, &text].map(|input| {
            cx.subscribe_in(input, window, |this, _, event, _, cx| match event {
                InputEvent::PressEnter { .. } => this.save(cx),
                InputEvent::Change => this.changed(cx),
                // The next key is for the field.
                InputEvent::Focus => {
                    this.recording = None;
                    cx.notify();
                }
                _ => {}
            })
        });
        let mut events = Vec::from(events);
        events.push(cx.observe_global::<Library>(|_, cx| cx.notify()));
        name.update(cx, |name, cx| {
            name.focus(window, cx);
            name.select_all(window, cx);
        });
        let color = (command.as_ref().map(|command| command.color))
            .or(list.map(|list| list.color))
            .unwrap_or_default();
        Self {
            what,
            focus: cx.focus_handle(),
            name,
            text,
            sends: action.is_none(),
            action,
            enter,
            color,
            confirm: command.as_ref().is_some_and(|command| command.confirm),
            key_everywhere: (command.as_ref()).is_some_and(|command| command.key_everywhere),
            key: command.and_then(|command| command.key),
            recording: None,
            error: None,
            _events: events,
        }
    }

    #[cfg(test)]
    pub fn type_name(&self, name: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        (self.name).update(cx, |input, cx| input.set_value(name, window, cx));
    }

    #[cfg(test)]
    pub fn type_text(&self, text: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        (self.text).update(cx, |input, cx| input.set_value(text, window, cx));
    }

    #[cfg(test)]
    pub fn error(&self) -> SharedString {
        self.error.clone().unwrap_or_default()
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
    }

    /// The sets that will have the command.
    fn sets(&self, cx: &App) -> Vec<ButtonSet> {
        let EditButton::Command { id, into } = &self.what else {
            return vec![];
        };
        let has = |set: &&ButtonSet| {
            id.as_ref().is_some_and(|id| set.has(id))
                || into.as_ref().is_some_and(|(into, _)| *into == set.id)
        };
        library::get(cx).sets.iter().filter(has).cloned().collect()
    }

    /// The command as it is in the form. The error is a sentence.
    fn command(&self, id: String, cx: &App) -> Result<SavedCommand, String> {
        let does = if self.sends {
            let text = self.text.read(cx).value().to_string();
            if text.is_empty() {
                return Err("Type what to send.".into());
            }
            CommandText::parse(&text).map_err(|error| {
                let mut error = error;
                if let Some(first) = error.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                format!("{error}.")
            })?;
            let enter = self.enter;
            Does::Send { text, enter }
        } else {
            Does::Action(self.action.clone().ok_or("Choose an app action.")?)
        };
        Ok(SavedCommand {
            id,
            name: self.name.read(cx).value().trim().to_owned(),
            confirm: self.confirm && self.sends,
            does,
            color: self.color,
            key: self.key.clone(),
            key_everywhere: self.key_everywhere && self.key.is_some(),
        })
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        match self.try_to_save(cx) {
            Ok(event) => cx.emit(event),
            Err(error) => {
                self.error = Some(error.into());
                cx.notify();
            }
        }
    }

    fn try_to_save(&self, cx: &mut Context<Self>) -> Result<ButtonFormEvent, String> {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return Err("Type a name.".into());
        }
        let color = self.color;
        match self.what.clone() {
            EditButton::Command { id, into } => {
                let command = self.command(id.unwrap_or_else(new_id), cx)?;
                let sets = self.sets(cx);
                let sets: Vec<_> = sets.iter().map(|set| &*set.id).collect();
                if let Some(other) = library::get(cx).same_key(&command, &sets) {
                    let key = command.key.as_ref().map(library::key_label);
                    let key = key.unwrap_or_default();
                    return Err(format!("\"{}\" has the key {key} already.", other.name));
                }
                let change = move |all: &mut settings::Library| {
                    all.put_command(command.clone());
                    if let Some((set, place)) = &into {
                        all.change_set(set, |set| {
                            set.insert(SetButton::Command(command.id.clone()), *place);
                        });
                    }
                };
                library::change(change, cx);
            }
            EditButton::List { set, index } => {
                let change = move |all: &mut settings::Library| {
                    all.change_set(&set, |set| match index {
                        // The file may have been edited meanwhile.
                        Some(index) => {
                            if let Some(SetButton::List(list)) = set.buttons.get_mut(index) {
                                list.name = name.clone();
                                list.color = color;
                            }
                        }
                        None => set.buttons.push(SetButton::List(ButtonList {
                            name: name.clone(),
                            color,
                            commands: vec![],
                        })),
                    });
                };
                library::change(change, cx);
            }
            EditButton::Set { id: Some(id), .. } => {
                library::change(
                    move |all| all.change_set(&id, |set| set.name = name.clone()),
                    cx,
                );
            }
            EditButton::Set { id: None, copy } => {
                let all = library::get(cx);
                let set = ButtonSet {
                    id: new_id(),
                    name,
                    default: false,
                    buttons: (copy.as_deref().and_then(|id| all.set(id)))
                        .map(|set| set.buttons.clone())
                        .unwrap_or_default(),
                };
                let id = set.id.clone();
                library::change(move |all| all.put_set(set.clone()), cx);
                return Ok(ButtonFormEvent::NewSet(id));
            }
        }
        Ok(ButtonFormEvent::Closed)
    }

    /// The next key that is pressed becomes the command's key, also if the app uses it otherwise.
    pub fn record(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (this, own) = (cx.weak_entity(), window.window_handle());
        self.error = None;
        self.focus.focus(window, cx);
        self.recording = Some(cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != own {
                return;
            }
            cx.stop_propagation();
            // This fails when the form has closed.
            let _ = this.update(cx, |this, cx| this.recorded(&event.keystroke, cx));
        }));
        cx.notify();
    }

    fn recorded(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        let key = library::key_of(keystroke);
        cx.notify();
        if key.to_string() == "escape" {
            self.recording = None;
            return;
        }
        let taken = actions::taken(keystroke);
        self.error = match (key.check(), taken) {
            (Err(error), _) => Some(error.into()),
            (_, Some(action)) => {
                let action = action.trim_end_matches('…');
                let key = library::key_label(&key);
                Some(format!("The app uses {key} for \"{action}\".").into())
            }
            _ => None,
        };
        // Otherwise it waits for another one.
        if self.error.is_none() {
            self.key = Some(key);
            self.recording = None;
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(ButtonFormEvent::Closed),
            // It was handled, and would now count as typing.
            "enter" => {}
            _ => return,
        }
        cx.stop_propagation();
    }

    fn colors(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let marks = [Mark::None].into_iter().chain(Mark::COLORS);
        let buttons = marks.map(|color| {
            let (name, chosen) = (mark::label(color), color == self.color);
            let label = if color == Mark::None { name } else { "" };
            let button = choice_button(name, label, chosen, cx).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.color = color;
                    this.changed(cx);
                },
            ));
            match color_mark(color) {
                Some(mark) => button
                    .w(px(22.))
                    .px_0()
                    .tooltip(name)
                    .accessibility_label(name)
                    .child(mark),
                None => button,
            }
        });
        let buttons: Vec<_> = buttons.collect();
        div().flex().gap_0p5().children(buttons)
    }

    fn action_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let label = match self.action.as_deref() {
            None => "Choose".into(),
            Some(action) => match actions::named(action) {
                Some((label, _)) => label.to_owned(),
                None => format!("Unknown action \"{action}\""),
            },
        };
        let this = cx.weak_entity();
        Button::new("action")
            .label(label)
            .dropdown_caret(true)
            .xsmall()
            .h(px(22.))
            .px_2()
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.scrollable(true).max_h(px(320.));
                actions::NAMED.iter().fold(menu, |menu, (name, label, _)| {
                    let this = this.clone();
                    menu.item(PopupMenuItem::new(*label).on_click(move |_, _, cx| {
                        // This fails when the form has closed.
                        let _ = this.update(cx, |this, cx| {
                            this.action = Some((*name).into());
                            this.changed(cx);
                        });
                    }))
                })
            })
    }

    fn key_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let label = match (&self.recording, &self.key) {
            (Some(_), _) => "Press the key…".into(),
            (None, Some(key)) => library::key_label(key),
            (None, None) => "None".into(),
        };
        let key = choice_button("key", label, self.recording.is_some(), cx)
            .min_w(px(110.))
            .on_click(cx.listener(|this, _, window, cx| this.record(window, cx)));
        let clear = small_button("clear-key", "Clear")
            .disabled(self.key.is_none())
            .on_click(cx.listener(|this, _, _, cx| {
                this.key = None;
                this.recording = None;
                this.changed(cx);
            }));
        let keys = div().flex().gap_1().child(key).child(clear);
        let mut rows = vec![row("Key", cx).child(keys).into_any_element()];
        if self.key.is_some() {
            let places = [("With its button sets", false), ("In every terminal", true)];
            let places = places.map(|(label, everywhere)| {
                choice_button(label, label, self.key_everywhere == everywhere, cx).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.key_everywhere = everywhere;
                        this.changed(cx);
                    }),
                )
            });
            let places = div().flex().gap_1().children(places);
            rows.push(row("Key works", cx).child(places).into_any_element());
            if !self.key_everywhere && self.sets(cx).is_empty() {
                let about = "No button set has this command yet, so its key does nothing.";
                rows.push(row("", cx).child(hint(about, cx)).into_any_element());
            }
        }
        rows
    }

    fn command_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let kinds = [("Sends text", true), ("Runs an app action", false)];
        let kinds = kinds.map(|(label, sends)| {
            choice_button(label, label, self.sends == sends, cx).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.sends = sends;
                    this.changed(cx);
                },
            ))
        });
        let kinds = div().flex().gap_1().children(kinds);
        let mut rows = vec![row("Kind", cx).child(kinds).into_any_element()];
        let check = |id, label, checked, cx: &mut Context<Self>, put: fn(&mut Self, bool)| {
            let check = Checkbox::new(id)
                .label(label)
                .checked(checked)
                .xsmall()
                .text_size(TEXT_SIZE)
                .on_change(cx.listener(move |this, checked, _, cx| {
                    put(this, *checked);
                    this.changed(cx);
                }));
            row("", cx).child(check).into_any_element()
        };
        if self.sends {
            let text = small_input(&self.text, "Text").font_family(FONT);
            let about = "\\r is Enter, \\p waits a second, \\x03 is Ctrl+C, {ask:Port} asks for a \
                         value, and {tag} is a new number each time.";
            rows.extend([
                row("Text", cx).child(text).into_any_element(),
                row("", cx).child(hint(about, cx)).into_any_element(),
                check(
                    "enter",
                    "Press Enter after it",
                    self.enter,
                    cx,
                    |this, enter| {
                        this.enter = enter;
                    },
                ),
                check(
                    "confirm",
                    "Ask before sending",
                    self.confirm,
                    cx,
                    |this, confirm| {
                        this.confirm = confirm;
                    },
                ),
            ]);
        } else {
            let menu = self.action_menu(cx);
            rows.push(row("Action", cx).child(menu).into_any_element());
        }
        rows
    }
}

fn list_at(set: Option<&ButtonSet>, index: usize) -> Option<&ButtonList> {
    match set?.buttons.get(index)? {
        SetButton::List(list) => Some(list),
        SetButton::Command(_) => None,
    }
}

impl Render for ButtonForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows =
            vec![(row("Name", cx).child(small_input(&self.name, "Name"))).into_any_element()];
        let heading = match &self.what {
            EditButton::Command { id, .. } => {
                rows.extend(self.command_rows(cx));
                rows.push(row("Color", cx).child(self.colors(cx)).into_any_element());
                rows.extend(self.key_rows(cx));
                let sets = self.sets(cx);
                if id.is_some() && sets.len() > 1 {
                    let names: Vec<_> = sets.iter().map(|set| &*set.name).collect();
                    let about = format!("The change counts in {}.", names.join(", "));
                    rows.push(row("", cx).child(hint(about, cx)).into_any_element());
                }
                id.as_ref().map_or("New command", |_| "Edit command")
            }
            EditButton::List { index, .. } => {
                rows.push(row("Color", cx).child(self.colors(cx)).into_any_element());
                index.map_or("New list", |_| "Edit list")
            }
            EditButton::Set { id, .. } => {
                id.as_ref().map_or("New button set", |_| "Edit button set")
            }
        };
        let save = small_button("save", "Save")
            .primary()
            .on_click(cx.listener(|this, _, _, cx| this.save(cx)));
        let cancel = small_button("cancel", "Cancel")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ButtonFormEvent::Closed)));
        let theme = cx.theme();
        let error = (self.error.clone()).map(|error| div().text_color(theme.danger).child(error));
        div()
            .track_focus(&self.focus)
            .occlude()
            .on_key_down(cx.listener(Self::key_down))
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
            .child(div().font_weight(FontWeight::SEMIBOLD).child(heading))
            .children(rows)
            .children(error)
            .child(div().flex().justify_end().gap_2().child(cancel).child(save))
    }
}
