//! The command window's place in the window, and the tabs that it can send to.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement as _, ParentElement as _,
    Styled as _, Window, div,
};
use gpui_kit::component::ActiveTheme as _;

use super::Workspace;
use crate::command_window::{self, CommandWindow, CommandWindowEvent, Reach, Target};
use crate::session_view::SessionView;
use crate::sidebar::{self, Section, sidebar};

impl Workspace {
    pub(super) fn new_command_window(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<CommandWindow> {
        let command_window = cx.new(|cx| CommandWindow::new(window, cx));
        cx.subscribe_in(&command_window, window, |this, _, event, window, cx| {
            match event {
                // Otherwise a login question of the tab in use would take the keyboard.
                CommandWindowEvent::Entered => this.leave_current(window, cx),
                CommandWindowEvent::Leave => this.enter_current(window, cx),
            }
        })
        .detach();
        command_window
    }

    pub(super) fn shows_command_window(&self, cx: &App) -> bool {
        sidebar::is_open(CommandWindow::NAME, cx) && !self.only_terminals
    }

    /// Opens it and goes there, or hides it when it has the keyboard.
    pub(super) fn toggle_command_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_keyboard = self.command_window.read(cx).has_keyboard(window, cx);
        if self.shows_command_window(cx) && has_keyboard {
            sidebar::set_open(CommandWindow::NAME, false, cx);
            self.enter_current(window, cx);
            return;
        }
        self.uncover();
        self.leave_current(window, cx);
        self.only_terminals = false;
        sidebar::set_open(CommandWindow::NAME, true, cx);
        (self.command_window).update(cx, |commands, cx| commands.focus(window, cx));
        cx.notify();
    }

    /// Everything that a command can be sent to, as it is now.
    fn reaches(&self, cx: &App) -> Vec<Reach> {
        let groups = self.groups(cx);
        let reach = |target, name: &str, tabs| Reach {
            target,
            name: name.to_owned().into(),
            tabs,
        };
        let all = groups.iter().flat_map(|group| group.tabs.clone());
        let on_screen = (groups.iter()).filter_map(|group| group.tabs.get(group.shown).cloned());
        let mut reaches = vec![
            reach(
                Target::This,
                "This session",
                self.current.clone().into_iter().collect(),
            ),
            reach(Target::All, "All sessions", all.collect()),
            reach(
                Target::OnScreen,
                "Sessions on screen",
                on_screen.collect::<Vec<Entity<SessionView>>>(),
            ),
        ];
        for (place, group) in groups.into_iter().enumerate() {
            let first = group.tabs.first().map(|tab| tab.read(cx).name());
            let name = match (first, group.tabs.len()) {
                (Some(first), 1) => format!("Tab group {}: {first}", place + 1),
                (Some(first), count) => {
                    format!("Tab group {}: {first} and {} more", place + 1, count - 1)
                }
                (None, _) => continue,
            };
            reaches.push(reach(Target::Group(group.node), &name, group.tabs));
        }
        reaches
    }

    pub(super) fn command_section(&self, cx: &mut Context<Self>) -> Section {
        let reaches = self.reaches(cx);
        (self.command_window).update(cx, |commands, _| commands.show(reaches));
        Section {
            name: CommandWindow::NAME,
            buttons: vec![],
            body: self.command_window.clone().into(),
            tall: false,
        }
    }

    /// Under the terminals. Nothing of it shows while it is closed.
    pub(super) fn command_area(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.shows_command_window(cx) {
            // A click on its heading closed it.
            if self.command_window.read(cx).has_keyboard(window, cx) {
                cx.defer_in(window, |this, window, cx| this.enter_current(window, cx));
            }
            return None;
        }
        let section = self.command_section(cx);
        let area = div()
            .flex_none()
            .h(command_window::HEIGHT)
            .border_t_1()
            .border_color(cx.theme().border)
            .child(sidebar(vec![section], cx));
        Some(area.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    use gpui::{Axis, TestAppContext, VisualTestContext};
    use settings::{Protocol, SavedSession, SavedStep, SessionSettings};

    use super::super::actions::{AppAction, COMMAND_WINDOW_KEYS, Tabs};
    use super::super::tests::{connect, expect, open_window, run, select, tab, wait_for};
    use super::*;
    use crate::preferences;
    use crate::saved::{self, Saved};
    use crate::session_view::TabStatus;

    /// A window with this many connected tabs, and the command window with the keyboard.
    fn open_with(
        tabs: usize,
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, Vec<TcpStream>, &mut VisualTestContext) {
        let (workspace, cx) = open_window(cx);
        // Otherwise no field hears that it has the keyboard.
        cx.update(|window, _| window.activate_window());
        let devices = (0..tabs).map(|_| connect(&workspace, cx)).collect();
        wait_for(&workspace, &vec![TabStatus::Connected; tabs], cx);
        cx.simulate_keystrokes(COMMAND_WINDOW_KEYS);
        (workspace, devices, cx)
    }

    fn aim(workspace: &Entity<Workspace>, target: Target, cx: &mut VisualTestContext) {
        workspace.update(cx, |workspace, cx| {
            (workspace.command_window).update(cx, |commands, cx| commands.aim(target, cx));
        });
        cx.run_until_parked();
    }

    /// How many sessions the Send button says.
    fn count(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, cx| {
            workspace.command_window.read(cx).count()
        })
    }

    fn typed(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
        workspace.read_with(cx, |workspace, cx| {
            workspace.command_window.read(cx).typed(cx)
        })
    }

    fn group_of(workspace: &Entity<Workspace>, index: usize, cx: &VisualTestContext) -> Target {
        let view = tab(workspace, index, cx);
        workspace.read_with(cx, |workspace, cx| {
            Target::Group(workspace.group_of(Some(&view), cx).unwrap().node)
        })
    }

    fn send(command: &str, cx: &mut VisualTestContext) {
        cx.simulate_input(command);
        cx.simulate_keystrokes("enter");
    }

    /// Nothing more has arrived. Call it after another device has what was sent.
    fn expect_nothing(device: &mut TcpStream) {
        device
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let error = device.read(&mut [0; 64]).unwrap_err();
        assert!(matches!(
            error.kind(),
            ErrorKind::WouldBlock | ErrorKind::TimedOut
        ));
    }

    #[gpui::test]
    fn each_target_gets_the_command_once(cx: &mut TestAppContext) {
        let (workspace, mut devices, cx) = open_with(4, cx);
        // Tabs 0 to 2 are in one group, which shows 2, and tab 3 is beside them.
        run(AppAction::Split(Axis::Horizontal), cx);
        cx.simulate_keystrokes(COMMAND_WINDOW_KEYS);

        let (left, right) = (group_of(&workspace, 0, cx), group_of(&workspace, 3, cx));
        for (target, expected) in [
            (Target::This, vec![3]),
            (Target::All, vec![0, 1, 2, 3]),
            (Target::OnScreen, vec![2, 3]),
            (left, vec![0, 1, 2]),
            (right, vec![3]),
        ] {
            aim(&workspace, target, cx);
            assert_eq!(count(&workspace, cx), expected.len(), "{target:?}");
            send("show clock", cx);
            assert_eq!(typed(&workspace, cx), "");
            for (index, device) in devices.iter_mut().enumerate() {
                if expected.contains(&index) {
                    expect(device, "show clock\r");
                }
            }
            devices.iter_mut().for_each(expect_nothing);
        }

        // "This session" follows the tab in use, and a chosen group doesn't.
        aim(&workspace, Target::This, cx);
        select(&workspace, 1, cx);
        cx.simulate_keystrokes(COMMAND_WINDOW_KEYS);
        send("one", cx);
        expect(&mut devices[1], "one\r");
        aim(&workspace, right, cx);
        send("two", cx);
        expect(&mut devices[3], "two\r");

        // A group that is gone is nobody, and not somebody else.
        select(&workspace, 3, cx);
        run(AppAction::Close(Tabs::This), cx);
        cx.simulate_keystrokes(COMMAND_WINDOW_KEYS);
        assert_eq!(count(&workspace, cx), 0);
        send("three", cx);
        assert_eq!(typed(&workspace, cx), "three");
        devices[..3].iter_mut().for_each(expect_nothing);
    }

    #[gpui::test]
    fn sessions_that_cannot_take_it_are_left_out(cx: &mut TestAppContext) {
        let (workspace, mut devices, cx) = open_with(2, cx);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let steps = vec![SavedStep {
            wait_for: "Password:".into(),
            send: "secret\r".into(),
            ..SavedStep::default()
        }];
        let saved = SavedSession {
            id: "steps".into(),
            name: "steps".into(),
            address: "127.0.0.1".into(),
            settings: SessionSettings {
                protocol: Some(Protocol::Telnet),
                port: Some(listener.local_addr().unwrap().port()),
                logon_steps: Some(steps),
                ..SessionSettings::default()
            },
            ..SavedSession::default()
        };
        cx.update(|_, cx| saved::change(move |all| all.sessions.push(saved.clone()), cx));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| cx.global::<Saved>().sessions().session("steps").is_some()));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_saved("steps", window, cx);
        });
        devices.push(listener.accept().unwrap().0);
        drop(devices.remove(0));
        aim(&workspace, Target::All, cx);
        let started = Instant::now();
        while count(&workspace, cx) != 1 {
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        cx.simulate_keystrokes(COMMAND_WINDOW_KEYS);
        // Enter alone sends nothing.
        cx.simulate_keystrokes("enter");
        send("show version", cx);
        expect(&mut devices[0], "show version\r");

        // Once its steps are done, it gets commands too.
        devices[1].write_all(b"Password: ").unwrap();
        expect(&mut devices[1], "secret\r");
        while count(&workspace, cx) != 2 {
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        send("show alarms", cx);
        for device in &mut devices {
            expect(device, "show alarms\r");
        }
    }

    #[gpui::test]
    fn several_lines_keep_each_delay_and_can_be_stopped(cx: &mut TestAppContext) {
        let (workspace, mut devices, cx) = open_with(2, cx);
        aim(&workspace, Target::All, cx);
        let line = |cx: &mut VisualTestContext, lines: &[&str]| {
            for (place, line) in lines.iter().enumerate() {
                if place > 0 {
                    cx.simulate_keystrokes("shift-enter");
                }
                cx.simulate_input(line);
            }
            cx.simulate_keystrokes("enter");
        };
        line(cx, &["conf t", "end"]);
        for device in &mut devices {
            expect(device, "conf t\rend\r");
        }

        cx.update(|_, cx| {
            preferences::change(|settings| settings.paste.line_delay_ms = 60_000, cx);
        });
        cx.run_until_parked();
        line(cx, &["first", "second"]);
        for device in &mut devices {
            expect(device, "first\r");
        }
        let started = Instant::now();
        let sending = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            workspace.read_with(cx, |workspace, cx| {
                workspace.command_window.read(cx).sending(cx).len()
            })
        };
        while sending(cx) != 2 {
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        workspace.update(cx, |workspace, cx| {
            (workspace.command_window).update(cx, |commands, cx| commands.stop(cx));
        });
        while (0..2).any(|index| {
            tab(&workspace, index, cx).read_with(cx, |view, _| view.sending_since().is_some())
        }) {
            assert!(started.elapsed() < Duration::from_secs(20));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        devices.iter_mut().for_each(expect_nothing);
    }

    #[gpui::test]
    fn earlier_commands_come_back(cx: &mut TestAppContext) {
        let (workspace, mut devices, cx) = open_with(1, cx);
        for command in ["one", "two", "two"] {
            send(command, cx);
        }
        expect(&mut devices[0], "one\rtwo\rtwo\r");
        cx.simulate_input("thr");
        for (key, expected) in [
            ("up", "two"),
            ("up", "one"),
            ("up", "one"),
            ("down", "two"),
            ("down", "thr"),
            ("down", "thr"),
        ] {
            cx.simulate_keystrokes(key);
            assert_eq!(typed(&workspace, cx), expected, "{key}");
        }
        // The cursor is at the end, so typing goes on there.
        send("ee", cx);
        expect(&mut devices[0], "three\r");
    }

    #[gpui::test]
    fn the_keyboard_goes_there_and_back(cx: &mut TestAppContext) {
        let (workspace, mut devices, cx) = open_with(1, cx);
        let shown = |cx: &VisualTestContext| {
            workspace.read_with(cx, |workspace, cx| workspace.shows_command_window(cx))
        };
        cx.simulate_input("a");
        cx.simulate_keystrokes("escape");
        cx.simulate_input("b");
        expect(&mut devices[0], "b");
        assert!(shown(cx));
        // Back to it with what was typed, then away.
        cx.simulate_keystrokes(COMMAND_WINDOW_KEYS);
        assert_eq!(typed(&workspace, cx), "a");
        cx.simulate_keystrokes(COMMAND_WINDOW_KEYS);
        assert!(!shown(cx));
        cx.simulate_input("c");
        expect(&mut devices[0], "c");

        // Closed by a click on its heading.
        cx.simulate_keystrokes(COMMAND_WINDOW_KEYS);
        cx.update(|_, cx| sidebar::set_open(CommandWindow::NAME, false, cx));
        cx.run_until_parked();
        cx.simulate_input("d");
        expect(&mut devices[0], "d");
    }
}
