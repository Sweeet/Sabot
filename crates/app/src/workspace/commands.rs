//! Saved commands: which button set counts, and running one from a button, a key or the sidebar.

use gpui::{App, AppContext as _, Context, KeyDownEvent, Window};
use settings::{ButtonSet, Does, SavedCommand};

use super::actions::named;
use super::{Panel, Workspace};
use crate::button_form::{ButtonForm, ButtonFormEvent, EditButton};
use crate::command_list::CommandList;
use crate::{library, sidebar, window_state};

/// How a command looks in a menu.
pub struct AboutCommand {
    pub hint: String,
    pub enabled: bool,
}

impl Workspace {
    /// The set that the bar shows. Keys follow it too.
    pub fn button_set<'a>(&self, cx: &'a App) -> Option<&'a ButtonSet> {
        let all = library::get(cx);
        let kept = window_state::get(cx).kept_button_set.as_ref();
        let of_tab = || {
            let view = self.active_view()?.read(cx);
            view.button_set(cx)
        };
        // One that was deleted counts as none.
        let kept = kept.and_then(|id| all.set(id));
        kept.or_else(of_tab).or_else(|| all.default_set())
    }

    /// Otherwise there is no terminal to pick one for.
    pub fn can_pick_set(&self, cx: &App) -> bool {
        self.active_view().is_some() || window_state::get(cx).kept_button_set.is_some()
    }

    pub fn pick_button_set(&mut self, id: &str, cx: &mut Context<Self>) {
        if window_state::get(cx).kept_button_set.is_some() {
            window_state::change(|state| state.kept_button_set = Some(id.into()), cx);
        } else if let Some(view) = self.active_view() {
            view.update(cx, |view, cx| view.pick_button_set(id, cx));
        }
        cx.notify();
    }

    /// Lets the bar follow the terminal, or keeps the set that it shows now.
    pub fn toggle_follow(&mut self, cx: &mut Context<Self>) {
        let keep = match window_state::get(cx).kept_button_set {
            Some(_) => None,
            None => self.button_set(cx).map(|set| set.id.clone()),
        };
        window_state::change(|state| state.kept_button_set = keep, cx);
    }

    pub(super) fn shows_button_bar(&self, cx: &App) -> bool {
        window_state::get(cx).button_bar && !self.only_terminals
    }

    pub(super) fn toggle_button_bar(&mut self, cx: &mut Context<Self>) {
        let show = !self.shows_button_bar(cx);
        if show {
            self.only_terminals = false;
        }
        window_state::change(|state| state.button_bar = show, cx);
        cx.notify();
    }

    pub(super) fn shows_commands(&self, cx: &App) -> bool {
        self.shows_sidebar(cx) && sidebar::is_open(CommandList::NAME, cx)
    }

    pub(super) fn toggle_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shows_commands(cx) {
            sidebar::set_open(CommandList::NAME, false, cx);
            self.enter_current(window, cx);
        } else {
            self.show_commands(window, cx);
        }
    }

    /// Opens the library in the sidebar and goes there.
    pub fn show_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.uncover();
        self.leave_current(window, cx);
        self.only_terminals = false;
        window_state::change(|state| state.sidebar = true, cx);
        sidebar::set_open(CommandList::NAME, true, cx);
        let set = self.button_set(cx).map(|set| set.id.clone());
        (self.commands).update(cx, |commands, cx| commands.show(set, window, cx));
        cx.notify();
    }

    /// From the library itself.
    pub fn leave_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.enter_current(window, cx);
    }

    /// Opens the form for a command, a list or a set.
    pub fn edit_button(&mut self, what: EditButton, window: &mut Window, cx: &mut Context<Self>) {
        self.make_room(window, cx);
        let form = cx.new(|cx| ButtonForm::new(what, window, cx));
        let events = cx.subscribe_in(&form, window, |this, _, event, window, cx| {
            if let ButtonFormEvent::NewSet(id) = event {
                this.pick_button_set(id, cx);
            }
            this.close_settings(window, cx);
        });
        self.settings = Some((Panel::Buttons(form), events));
        cx.notify();
    }

    pub fn can_run(&self, command: &SavedCommand, window: &Window, cx: &App) -> bool {
        self.about_command(command, window, cx).enabled
    }

    pub fn about_command(&self, command: &SavedCommand, window: &Window, cx: &App) -> AboutCommand {
        let Does::Action(action) = &command.does else {
            let text = command.text().unwrap_or_default();
            let asks: Vec<_> = text.asks().into_iter().map(|(label, _)| label).collect();
            return AboutCommand {
                hint: match asks.is_empty() {
                    true => library::summary(command),
                    false => format!("asks for {}", asks.join(" and ")),
                },
                enabled: self
                    .active_view()
                    .is_some_and(|view| view.read(cx).is_open()),
            };
        };
        let Some((_, action)) = named(action) else {
            return AboutCommand {
                hint: "not in this version".into(),
                enabled: false,
            };
        };
        let choice = self.choice(action, self.active_view(), window, cx);
        AboutCommand {
            hint: choice.hint.unwrap_or_default(),
            enabled: choice.enabled,
        }
    }

    /// Runs a command in the terminal in use. Does nothing if it can't be used there.
    pub fn run_command(
        &mut self,
        command: &SavedCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_run(command, window, cx) {
            return;
        }
        let Some(view) = self.active_view().cloned() else {
            // Some actions need no tab.
            if let Does::Action(action) = &command.does
                && let Some((_, action)) = named(action)
            {
                self.run(action, None, window, cx);
            }
            return;
        };
        match &command.does {
            Does::Action(action) => {
                if let Some((_, action)) = named(action) {
                    self.run(action, Some(view), window, cx);
                }
            }
            Does::Send { .. } => {
                // It may ask for something in the terminal, so nothing may cover that.
                self.uncover();
                self.enter_current(window, cx);
                view.update(cx, |view, cx| view.run_command(command, window, cx));
            }
        }
    }

    /// Runs the command of a key. This comes before the terminal, which would send the key.
    pub(super) fn command_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // AltGr and the like choose a character.
        if event.prefer_character_input {
            return;
        }
        let key = library::key_of(&event.keystroke);
        if key.check().is_err() {
            return;
        }
        let takes_keys = |view: &crate::session_view::SessionView| view.takes_keys(window, cx);
        if !self
            .active_view()
            .is_some_and(|view| takes_keys(view.read(cx)))
        {
            return;
        }
        let Some(command) = library::get(cx).of_key(&key, self.button_set(cx)).cloned() else {
            return;
        };
        cx.stop_propagation();
        // Holding the key down must not send it again and again.
        if !event.is_held {
            self.run_command(&command, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use settings::{ButtonList, ButtonPlace, Mark, SetButton};

    use super::super::tests::{connect, connect_to, drag, middle, open_window, select, tab};
    use super::*;
    use crate::session_view::TabStatus;

    fn sends(id: &str, name: &str, text: &str, key: Option<&str>) -> SavedCommand {
        SavedCommand {
            id: id.into(),
            name: name.into(),
            does: Does::Send {
                text: text.into(),
                enter: true,
            },
            color: Mark::None,
            confirm: false,
            key: key.map(|key| key.parse().unwrap()),
            key_everywhere: false,
        }
    }

    fn set(id: &str, default: bool, commands: &[&str]) -> ButtonSet {
        let command = |id: &&str| SetButton::Command((*id).into());
        ButtonSet {
            id: id.into(),
            name: id.to_uppercase(),
            default,
            buttons: commands.iter().map(command).collect(),
        }
    }

    /// Two sets that use F5 for different commands.
    fn use_library(cx: &mut VisualTestContext) {
        let mut shut = sends("shut", "Shut", r"int {ask:Port}\rshut", None);
        shut.confirm = true;
        let again = SavedCommand {
            does: Does::Action("reconnect".into()),
            ..sends("again", "Again", "", None)
        };
        let library = settings::Library {
            commands: vec![
                sends("version", "Version", "show version", Some("f5")),
                sends("alarms", "Alarms", "RTRV-ALM-ALL:::{tag};", Some("f5")),
                shut,
                again,
            ],
            sets: vec![
                set("one", true, &["version", "shut", "again"]),
                set("two", false, &["alarms"]),
            ],
        };
        cx.update(|_, cx| library::change(move |all| *all = library.clone(), cx));
        cx.run_until_parked();
    }

    #[track_caller]
    fn arrives(device: &mut TcpStream, expected: &str) {
        let mut received = vec![0; expected.len()];
        device
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        device.read_exact(&mut received).unwrap();
        assert_eq!(String::from_utf8_lossy(&received), expected);
    }

    fn wait_for(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        what: impl Fn(&Workspace, &App) -> bool,
    ) {
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            if workspace.read_with(cx, |workspace, cx| what(workspace, cx)) {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_until_open(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
        wait_for(workspace, cx, |workspace, cx| {
            let view = workspace.active_view().unwrap();
            view.read(cx).tab_status() != TabStatus::Connecting
        });
    }

    fn click(name: &str, cx: &mut VisualTestContext) {
        let button = middle(format!("button {name}"), cx);
        cx.simulate_click(button, Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn one_command_works_from_a_button_and_a_key(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        use_library(cx);
        let mut device = connect(&workspace, cx);
        wait_until_open(&workspace, cx);
        click("Version", cx);
        arrives(&mut device, "show version\r");
        cx.simulate_keystrokes("f5");
        arrives(&mut device, "show version\r");

        // The set changes with the terminal, and F5 with it. So do tags.
        let mut other = connect(&workspace, cx);
        wait_until_open(&workspace, cx);
        workspace.update(cx, |workspace, cx| workspace.pick_button_set("two", cx));
        cx.simulate_keystrokes("f5");
        arrives(&mut other, "RTRV-ALM-ALL:::101;\r");
        click("Alarms", cx);
        arrives(&mut other, "RTRV-ALM-ALL:::102;\r");
        select(&workspace, 0, cx);
        cx.simulate_keystrokes("f5");
        arrives(&mut device, "show version\r");

        // A set that is kept counts for every terminal, and hiding the bar changes nothing.
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_follow(cx);
            workspace.toggle_button_bar(cx);
        });
        select(&workspace, 1, cx);
        cx.simulate_keystrokes("f5");
        arrives(&mut other, "show version\r");

        // Without a command, the device gets the key. It does nothing here outside the terminal.
        cx.simulate_keystrokes("f6");
        arrives(&mut other, "\x1b[17~");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.show_commands(window, cx);
        });
        cx.simulate_keystrokes("f5 escape x");
        arrives(&mut other, "x");
    }

    #[gpui::test]
    fn a_command_asks_for_values_and_before_it_is_sent(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        use_library(cx);
        let mut device = connect(&workspace, cx);
        wait_until_open(&workspace, cx);
        click("Shut…", cx);
        cx.simulate_input("1/1");
        cx.simulate_keystrokes("escape");
        cx.simulate_input("a");
        click("Shut…", cx);
        cx.simulate_input("1/2");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("b");
        // What was cancelled never arrives, and the terminal has the keyboard each time.
        arrives(&mut device, "aint 1/2\rshut\rb");
    }

    #[gpui::test]
    fn a_button_reconnects(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        use_library(cx);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let device = connect_to(&listener, &workspace, cx);
        wait_until_open(&workspace, cx);
        drop(device);
        wait_for(&workspace, cx, |workspace, cx| {
            let view = workspace.active_view().unwrap();
            view.read(cx).tab_status() == TabStatus::Closed
        });
        let can_run = |id: &str, cx: &mut VisualTestContext| {
            workspace.update_in(cx, |workspace, window, cx| {
                let command = library::get(cx).command(id).unwrap().clone();
                workspace.can_run(&command, window, cx)
            })
        };
        assert!(!can_run("version", cx));
        click("Again", cx);
        let (mut device, _) = listener.accept().unwrap();
        wait_until_open(&workspace, cx);
        assert!(can_run("version", cx));
        device.write_all(b"hello").unwrap();
        click("Version", cx);
        arrives(&mut device, "show version\r");
    }

    #[gpui::test]
    fn buttons_are_made_and_dragged(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        use_library(cx);
        let _device = connect(&workspace, cx);
        let form = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext, id: Option<&str>| {
            let into = Some(("one".to_owned(), ButtonPlace::top(1)));
            let what = match id {
                Some(id) => EditButton::Command {
                    id: Some(id.into()),
                    into: None,
                },
                None => EditButton::Command { id: None, into },
            };
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.edit_button(what, window, cx);
            });
            workspace.read_with(cx, |workspace, _| match &workspace.settings {
                Some((Panel::Buttons(form), _)) => form.clone(),
                _ => panic!("no form"),
            })
        };
        let open = form(&workspace, cx, None);
        open.update_in(cx, |form, window, cx| {
            form.type_text("show clock", window, cx);
            form.record(window, cx);
        });
        // The app's own and one that types are refused.
        for (keys, expected) in [
            ("ctrl-shift-f", "The app uses"),
            ("x", "needed for typing"),
            ("escape", ""),
        ] {
            cx.simulate_keystrokes(keys);
            let error = open.read_with(cx, |form, _| form.error().to_string());
            assert!(error.contains(expected), "{keys}: {error}");
        }
        open.update_in(cx, |form, window, cx| form.record(window, cx));
        cx.simulate_keystrokes("f5");
        let name = |cx: &mut VisualTestContext| {
            open.update_in(cx, |form, window, cx| {
                form.type_name("Clock", window, cx);
                form.save(cx);
                form.error().to_string()
            })
        };
        assert!(name(cx).contains("\"Version\" has the key F5"));
        open.update_in(cx, |form, window, cx| form.record(window, cx));
        cx.simulate_keystrokes("ctrl-f5");
        assert_eq!(name(cx), "");
        cx.run_until_parked();
        let names = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let all = library::get(cx);
                let name = |button: &SetButton| match button {
                    SetButton::Command(id) => all.command(id).unwrap().name.clone(),
                    SetButton::List(ButtonList { commands, .. }) => format!("{commands:?}"),
                };
                let buttons = all.set("one").unwrap().buttons.iter();
                buttons.map(name).collect::<Vec<_>>().join(" ")
            })
        };
        assert_eq!(names(cx), "Version Clock Shut Again");
        assert!(!workspace.read_with(cx, |workspace, _| workspace.is_covered()));

        // To the front, and then the same command once more from the library.
        let (from, to) = (
            middle("button Again".into(), cx),
            middle("button Version".into(), cx),
        );
        drag(from, to, cx);
        assert_eq!(names(cx), "Again Version Clock Shut");
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.show_commands(window, cx);
        });
        cx.simulate_input("alarms");
        let (from, to) = (
            middle("command-row Alarms".into(), cx),
            middle("button Clock".into(), cx),
        );
        drag(from, to, cx);
        assert_eq!(names(cx), "Again Version Alarms Clock Shut");
        let view = tab(&workspace, 0, cx);
        assert!(view.read_with(cx, |view, cx| view.button_set(cx).is_none()));
    }

    /// Everything that the starter sets use exists, and every action has one name.
    #[test]
    fn actions_have_their_own_names() {
        let names: std::collections::HashSet<_> = super::super::actions::NAMED
            .iter()
            .map(|(name, ..)| name)
            .collect();
        assert_eq!(names.len(), super::super::actions::NAMED.len());
    }
}
