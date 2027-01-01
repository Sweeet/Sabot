//! Everything the app can do from a menu, a shortcut or a button, in one list, so that each is
//! built once. See "App actions" in docs/DESIGN.md.

use engine::Clear;
use gpui::{Action, App, AppContext as _, Axis, Context, Entity, KeyBinding, Keystroke, Window};
use gpui_kit::component::kbd::Kbd;
use settings::Edge;

use super::{CONTEXT, Place, Workspace, panels};
use crate::session_log;
use crate::session_view::{SessionView, TabStatus};
use crate::window_state;

/// Which tabs an action works on, as seen from one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tabs {
    This,
    /// The others in its group, and the ones there to its left and right.
    Others,
    Left,
    Right,
    Group,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppAction {
    Reconnect(Tabs),
    Disconnect(Tabs),
    Close(Tabs),
    CloseDisconnected(Tabs),
    /// One tab into a text file, and several into a zip.
    SaveOutput(Tabs),
    CloneTab,
    RenameTab,
    ToggleLog,
    OpenLogFolder,
    /// Horizontal puts the new group on the right, and vertical below.
    Split(Axis),

    Copy,
    Paste,
    SelectAll,
    CopyAll,
    Find,
    SearchWeb,
    Clear(Clear),
    SendTextFile,
    Reset,
    SendBreak,
    OpenWebPage,
    ForwardPort,
    ZoomIn,
    ZoomOut,
    ResetZoom,

    QuickConnect,
    /// The box in the title bar.
    ConnectBar,
    FindSession,
    Settings,
    Credentials,
    NewWindow,
    CloseWindow,
    /// Only in the menu bar of macOS. Elsewhere, the app ends with its last window.
    Quit,
    /// The panels at one edge of the terminals.
    ToggleSide(Edge),
    ToggleFiles,
    ToggleCommands,
    ToggleButtonBar,
    OnlyTerminals,
    LockLayout,
    /// Panels and tabs that were saved by name.
    Layouts,
    ResetPanels,
    FullScreen,
    NextTab,
    PreviousTab,
    /// Counted from 1, in the group in use.
    Tab(usize),
    NextGroup,
    ToggleCommandWindow,
}

/// Runs an action on the tab in use. Shortcuts send it, and so does the menu bar of macOS.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = sabot, no_json)]
pub struct Run(pub AppAction);

/// An action as a menu shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub name: &'static str,
    /// On the right: how many it affects, why it can't be used, or its shortcut.
    pub hint: Option<String>,
    pub enabled: bool,
    pub checked: bool,
}

/// Cmd on macOS and Ctrl elsewhere, with a key such as `-0`.
macro_rules! main_key {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd", $key)
        } else {
            concat!("ctrl", $key)
        }
    };
}
#[cfg(test)]
pub(super) use main_key;

/// Ctrl and Shift, or only Cmd on macOS. Shift is there because devices use Ctrl+K, Ctrl+W, Ctrl+F
/// and Ctrl+L themselves.
macro_rules! shift_key {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-shift-", $key)
        }
    };
}

pub const QUICK_CONNECT_KEYS: &str = shift_key!("k");
pub const CONNECT_KEYS: &str = shift_key!("o");
pub const FIND_KEYS: &str = shift_key!("f");
pub const CLEAR_SCREEN_KEYS: &str = shift_key!("l");
/// Devices get Ctrl+E without Shift.
pub const FIND_SESSION_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-shift-e"
} else {
    "ctrl-shift-e"
};
pub const COMMAND_WINDOW_KEYS: &str = shift_key!("j");
const FULL_SCREEN_KEYS: &str = if cfg!(target_os = "macos") {
    "ctrl-cmd-f"
} else {
    "f11"
};

/// The first one of an action is the one that menus show.
const KEYS: &[(&str, AppAction)] = &[
    (QUICK_CONNECT_KEYS, AppAction::QuickConnect),
    (CONNECT_KEYS, AppAction::ConnectBar),
    (FIND_SESSION_KEYS, AppAction::FindSession),
    (shift_key!("n"), AppAction::NewWindow),
    (shift_key!("w"), AppAction::Close(Tabs::This)),
    (main_key!("-,"), AppAction::Settings),
    // Plus is on the same key as = on many keyboards. Ctrl+Shift+Minus stays with the device,
    // where it often means undo.
    (main_key!("-="), AppAction::ZoomIn),
    (main_key!("-+"), AppAction::ZoomIn),
    (main_key!("--"), AppAction::ZoomOut),
    (main_key!("-0"), AppAction::ResetZoom),
    (FIND_KEYS, AppAction::Find),
    (CLEAR_SCREEN_KEYS, AppAction::Clear(Clear::Screen)),
    (FULL_SCREEN_KEYS, AppAction::FullScreen),
    // Nothing on a device uses Ctrl+Tab.
    ("ctrl-tab", AppAction::NextTab),
    ("ctrl-shift-tab", AppAction::PreviousTab),
    ("ctrl-f6", AppAction::NextGroup),
    (COMMAND_WINDOW_KEYS, AppAction::ToggleCommandWindow),
];

/// The terminal handles these itself.
const IN_TERMINAL: &[(&str, AppAction)] = &[
    (shift_key!("c"), AppAction::Copy),
    (shift_key!("v"), AppAction::Paste),
    (shift_key!("b"), AppAction::SendBreak),
];

/// Alt and a number, because devices use Ctrl+Shift+6, and Ctrl+Alt types characters on many
/// keyboards.
const NUMBER_KEYS: [&str; 9] = if cfg!(target_os = "macos") {
    [
        "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9",
    ]
} else {
    [
        "alt-1", "alt-2", "alt-3", "alt-4", "alt-5", "alt-6", "alt-7", "alt-8", "alt-9",
    ]
};

/// What a user's own button or key can do: the name in the commands file, which must never change,
/// and what the user picks it by.
pub const NAMED: &[(&str, &str, AppAction)] = &[
    ("reconnect", "Reconnect", AppAction::Reconnect(Tabs::This)),
    (
        "disconnect",
        "Disconnect",
        AppAction::Disconnect(Tabs::This),
    ),
    ("clone_tab", "Clone tab", AppAction::CloneTab),
    ("rename_tab", "Rename tab", AppAction::RenameTab),
    ("close_tab", "Close tab", AppAction::Close(Tabs::This)),
    (
        "save_output",
        "Save output to file",
        AppAction::SaveOutput(Tabs::This),
    ),
    ("toggle_log", "Start or stop logging", AppAction::ToggleLog),
    (
        "open_log_folder",
        "Open log folder",
        AppAction::OpenLogFolder,
    ),
    (
        "split_right",
        "Split right",
        AppAction::Split(Axis::Horizontal),
    ),
    ("split_down", "Split down", AppAction::Split(Axis::Vertical)),
    (
        "reconnect_all",
        "Reconnect all disconnected",
        AppAction::Reconnect(Tabs::All),
    ),
    (
        "disconnect_all",
        "Disconnect all connected",
        AppAction::Disconnect(Tabs::All),
    ),
    (
        "close_disconnected",
        "Close all disconnected tabs",
        AppAction::CloseDisconnected(Tabs::All),
    ),
    (
        "save_all_output",
        "Save output of all tabs",
        AppAction::SaveOutput(Tabs::All),
    ),
    (
        "reconnect_group",
        "Reconnect this tab group",
        AppAction::Reconnect(Tabs::Group),
    ),
    (
        "disconnect_group",
        "Disconnect this tab group",
        AppAction::Disconnect(Tabs::Group),
    ),
    (
        "close_disconnected_group",
        "Close disconnected tabs of this group",
        AppAction::CloseDisconnected(Tabs::Group),
    ),
    (
        "save_group_output",
        "Save output of this tab group",
        AppAction::SaveOutput(Tabs::Group),
    ),
    (
        "close_group",
        "Close this tab group",
        AppAction::Close(Tabs::Group),
    ),
    (
        "disconnect_others",
        "Disconnect other tabs",
        AppAction::Disconnect(Tabs::Others),
    ),
    (
        "disconnect_left",
        "Disconnect tabs to the left",
        AppAction::Disconnect(Tabs::Left),
    ),
    (
        "disconnect_right",
        "Disconnect tabs to the right",
        AppAction::Disconnect(Tabs::Right),
    ),
    (
        "close_others",
        "Close other tabs",
        AppAction::Close(Tabs::Others),
    ),
    (
        "close_left",
        "Close tabs to the left",
        AppAction::Close(Tabs::Left),
    ),
    (
        "close_right",
        "Close tabs to the right",
        AppAction::Close(Tabs::Right),
    ),
    ("copy", "Copy", AppAction::Copy),
    ("paste", "Paste", AppAction::Paste),
    ("select_all", "Select all", AppAction::SelectAll),
    ("copy_all", "Select all and copy", AppAction::CopyAll),
    ("find", "Find", AppAction::Find),
    ("search_web", "Search the web", AppAction::SearchWeb),
    (
        "clear_screen",
        "Clear screen",
        AppAction::Clear(Clear::Screen),
    ),
    (
        "clear_scrollback",
        "Clear scrollback",
        AppAction::Clear(Clear::History),
    ),
    (
        "clear_both",
        "Clear screen and scrollback",
        AppAction::Clear(Clear::Both),
    ),
    ("send_text_file", "Send text file", AppAction::SendTextFile),
    ("send_break", "Send break", AppAction::SendBreak),
    ("reset_terminal", "Reset terminal", AppAction::Reset),
    ("open_files", "Files of the device", AppAction::ToggleFiles),
    (
        "open_web_page",
        "Open web page of this device",
        AppAction::OpenWebPage,
    ),
    ("forward_port", "Forward a port", AppAction::ForwardPort),
    ("quick_connect", "Quick Connect", AppAction::QuickConnect),
    (
        "command_window",
        "Command window",
        AppAction::ToggleCommandWindow,
    ),
    ("full_screen", "Full screen", AppAction::FullScreen),
];

/// An action by its name in the commands file, with what the user picks it by.
pub fn named(name: &str) -> Option<(&'static str, AppAction)> {
    let action = NAMED.iter().find(|(known, _, _)| *known == name);
    action.map(|(_, label, action)| (*label, *action))
}

/// What one of the app's own shortcuts does, if this is one.
pub fn taken(keystroke: &Keystroke) -> Option<&'static str> {
    let is = |keys: &'static str| {
        Keystroke::parse(keys)
            .is_ok_and(|known| known.key == keystroke.key && known.modifiers == keystroke.modifiers)
    };
    let bound = || KEYS.iter().find(|(keys, _)| is(keys));
    let in_terminal = || IN_TERMINAL.iter().find(|(keys, _)| is(keys));
    if NUMBER_KEYS.into_iter().any(is) {
        return Some(AppAction::Tab(1).name());
    }
    bound()
        .or_else(in_terminal)
        .map(|(_, action)| action.name())
}

pub fn init(cx: &mut App) {
    let bind = |keys, action| KeyBinding::new(keys, Run(action), Some(CONTEXT));
    cx.bind_keys(KEYS.iter().map(|(keys, action)| bind(keys, *action)));
    let numbers = NUMBER_KEYS.into_iter().enumerate();
    cx.bind_keys(numbers.map(|(index, keys)| bind(keys, AppAction::Tab(index + 1))));
    if cfg!(target_os = "macos") {
        cx.bind_keys([bind("cmd-q", AppAction::Quit)]);
    }
}

/// An action's shortcut, as people read it.
pub fn shortcut(action: AppAction) -> Option<String> {
    let mut all = IN_TERMINAL.iter().chain(KEYS);
    let (keys, _) = all.find(|(_, bound)| *bound == action)?;
    Some(Kbd::format(&Keystroke::parse(keys).ok()?))
}

impl AppAction {
    /// Which tabs it works on, if it is one for tabs.
    fn tabs(self) -> Option<Tabs> {
        match self {
            Self::Reconnect(tabs)
            | Self::Disconnect(tabs)
            | Self::Close(tabs)
            | Self::CloseDisconnected(tabs)
            | Self::SaveOutput(tabs) => Some(tabs),
            _ => None,
        }
    }

    /// Ends in "…" when it asks something first.
    pub fn name(self) -> &'static str {
        match self {
            Self::Reconnect(Tabs::This) => "Reconnect",
            Self::Reconnect(_) => "Reconnect all disconnected",
            Self::Disconnect(Tabs::This) => "Disconnect",
            Self::Disconnect(Tabs::Group | Tabs::All) => "Disconnect all connected…",
            Self::Close(Tabs::This) => "Close tab",
            Self::Close(Tabs::Group) => "Close tab group…",
            Self::Close(Tabs::All) => "Close all tabs…",
            Self::Disconnect(Tabs::Others) | Self::Close(Tabs::Others) => "All but this tab…",
            Self::Disconnect(Tabs::Left) | Self::Close(Tabs::Left) => "Tabs to the left…",
            Self::Disconnect(Tabs::Right) | Self::Close(Tabs::Right) => "Tabs to the right…",
            Self::CloseDisconnected(Tabs::All) => "Close all disconnected tabs",
            Self::CloseDisconnected(_) => "Close disconnected tabs",
            Self::SaveOutput(Tabs::This) => "Save output to file",
            Self::SaveOutput(Tabs::All) => "Save output of all tabs",
            Self::SaveOutput(_) => "Save output of these tabs",
            Self::CloneTab => "Clone tab",
            Self::RenameTab => "Rename…",
            Self::ToggleLog => "Start logging",
            Self::OpenLogFolder => "Open log folder",
            Self::Split(Axis::Horizontal) => "Split right",
            Self::Split(Axis::Vertical) => "Split down",
            Self::Copy => "Copy",
            Self::Paste => "Paste",
            Self::SelectAll => "Select all",
            Self::CopyAll => "Select all and copy",
            Self::Find => "Find",
            Self::SearchWeb => "Search the web",
            Self::Clear(Clear::Screen) => "Clear screen",
            Self::Clear(Clear::History) => "Clear scrollback",
            Self::Clear(Clear::Both) => "Clear both",
            Self::SendTextFile => "Send text file…",
            Self::Reset => "Reset terminal",
            Self::SendBreak => "Send break",
            Self::OpenWebPage => "Open web page of this device",
            Self::ForwardPort => "Forward a port…",
            Self::ZoomIn => "Larger text",
            Self::ZoomOut => "Smaller text",
            Self::ResetZoom => "Normal text size",
            Self::QuickConnect => "Quick Connect",
            Self::ConnectBar => "Find or connect",
            Self::FindSession => "Find a session",
            Self::Settings => "Settings",
            Self::Credentials => "Credentials",
            Self::NewWindow => "New window",
            Self::CloseWindow => "Close window",
            Self::Quit => "Quit Sabot",
            Self::ToggleSide(Edge::Left) => "Sidebar",
            Self::ToggleSide(Edge::Right) => "Panels on the right",
            Self::ToggleSide(Edge::Below) => "Panels below the terminals",
            Self::ToggleFiles => "Files of the device",
            Self::ToggleCommands => "Saved commands",
            Self::ToggleButtonBar => "Button bar",
            Self::OnlyTerminals => "Only the terminals",
            Self::LockLayout => "Lock layout",
            Self::Layouts => "Layouts…",
            Self::ResetPanels => "Reset panels",
            Self::FullScreen => "Full screen",
            Self::NextTab => "Next tab",
            Self::PreviousTab => "Previous tab",
            Self::Tab(_) => "Go to tab",
            Self::NextGroup => "Next tab group",
            Self::ToggleCommandWindow => "Command window",
        }
    }
}

fn count(number: usize, what: &str) -> String {
    match number {
        0 => "none".into(),
        1 => format!("1 {what}"),
        number => format!("{number} {what}s"),
    }
}

/// Whether the user has to say yes first, because several tabs lose something.
fn asks(action: AppAction, tabs: &[Entity<SessionView>], cx: &App) -> bool {
    match action {
        AppAction::Disconnect(_) => tabs.len() > 1,
        AppAction::Close(_) => tabs.len() > 1 && live(tabs, cx) > 0,
        _ => false,
    }
}

/// How many of these tabs have a connection.
pub(super) fn live(tabs: &[Entity<SessionView>], cx: &App) -> usize {
    let live = |tab: &&Entity<SessionView>| tab.read(cx).tab_status() != TabStatus::Closed;
    tabs.iter().filter(live).count()
}

impl Workspace {
    /// The tabs that an action would change, seen from one tab.
    pub(super) fn affected(
        &self,
        action: AppAction,
        from: Option<&Entity<SessionView>>,
        cx: &App,
    ) -> Vec<Entity<SessionView>> {
        let Some(tabs) = action.tabs() else {
            return vec![];
        };
        let group = || {
            let groups = self.groups(cx).into_iter();
            let mut groups = groups.filter_map(|group| {
                let place = group.tabs.iter().position(|tab| Some(tab) == from)?;
                Some((group.tabs, place))
            });
            groups.next().unwrap_or_default()
        };
        let mut tabs = match tabs {
            Tabs::This => from.cloned().into_iter().collect(),
            Tabs::All => (self.groups(cx).into_iter())
                .flat_map(|group| group.tabs)
                .collect(),
            Tabs::Group => group().0,
            Tabs::Others => {
                let (mut tabs, place) = group();
                if place < tabs.len() {
                    tabs.remove(place);
                }
                tabs
            }
            Tabs::Left => {
                let (mut tabs, place) = group();
                tabs.truncate(place);
                tabs
            }
            Tabs::Right => {
                let (tabs, place) = group();
                tabs.into_iter().skip(place + 1).collect()
            }
        };
        tabs.retain(|tab| {
            let closed = tab.read(cx).tab_status() == TabStatus::Closed;
            match action {
                AppAction::SaveOutput(_) => tab.read(cx).has_terminal(),
                AppAction::Reconnect(_) | AppAction::CloseDisconnected(_) => closed,
                AppAction::Disconnect(_) => !closed,
                _ => true,
            }
        });
        tabs
    }

    /// What a menu or a button shows for an action, seen from one tab.
    pub fn choice(
        &self,
        action: AppAction,
        from: Option<&Entity<SessionView>>,
        window: &Window,
        cx: &App,
    ) -> Choice {
        let mut choice = Choice {
            name: action.name(),
            hint: shortcut(action),
            enabled: true,
            checked: false,
        };
        let view = from.map(|view| view.read(cx));
        if let Some(tabs) = action.tabs() {
            let affected = self.affected(action, from, cx);
            let number = affected.len();
            choice.enabled = number > 0;
            if number > 0 && !asks(action, &affected, cx) {
                choice.name = choice.name.trim_end_matches('…');
            }
            if tabs != Tabs::This {
                let what = match action {
                    AppAction::Reconnect(_) | AppAction::Disconnect(_) => "session",
                    _ => "tab",
                };
                choice.hint = Some(count(number, what));
            } else if number == 0 && view.is_some() {
                choice.hint = Some(match action {
                    AppAction::Reconnect(_) => "already connected".into(),
                    AppAction::SaveOutput(_) => "no terminal".into(),
                    _ => "not connected".into(),
                });
            }
            if let AppAction::SaveOutput(_) = action
                && self.saver.read(cx).is_busy()
            {
                choice.enabled = false;
                choice.hint = Some("already saving".into());
            }
            return choice;
        }
        match action {
            AppAction::CloneTab | AppAction::RenameTab => choice.enabled = view.is_some(),
            AppAction::Find
            | AppAction::SelectAll
            | AppAction::CopyAll
            | AppAction::Reset
            | AppAction::ZoomIn
            | AppAction::ZoomOut
            | AppAction::ResetZoom => {
                choice.enabled = view.is_some_and(SessionView::has_terminal);
            }
            AppAction::ForwardPort => choice.enabled = view.is_some_and(SessionView::can_forward),
            AppAction::ToggleLog => {
                choice.enabled = view.is_some_and(SessionView::is_open);
                if view.is_some_and(|view| view.log_path().is_some()) {
                    choice.name = "Stop logging";
                }
            }
            AppAction::Split(_) => {
                let alone = self.group_of(from, cx).is_some_and(|g| g.tabs.len() == 1);
                choice.enabled = view.is_some();
                if alone {
                    choice.hint = Some("connects again".into());
                }
            }
            AppAction::Copy | AppAction::SearchWeb => {
                choice.enabled = view.is_some_and(SessionView::has_selection);
            }
            AppAction::Paste | AppAction::SendTextFile | AppAction::SendBreak => {
                choice.enabled = view.is_some_and(SessionView::is_open);
            }
            AppAction::Clear(_) => choice.enabled = view.is_some_and(SessionView::can_clear),
            AppAction::OpenWebPage => {
                choice.enabled = view.is_some_and(|view| view.connection().web_page().is_some());
            }
            AppAction::NextTab | AppAction::PreviousTab => {
                choice.enabled = self
                    .group_of(from, cx)
                    .is_some_and(|group| group.tabs.len() > 1);
            }
            AppAction::NextGroup => choice.enabled = self.groups(cx).len() > 1,
            AppAction::ToggleSide(edge) => {
                choice.checked = self.shows_side(edge, cx);
                if !panels::any_at(edge, cx) {
                    choice.enabled = false;
                    choice.hint = Some("no panels there".into());
                }
            }
            AppAction::LockLayout => choice.checked = window_state::get(cx).locked,
            AppAction::ToggleFiles => choice.checked = self.shows_files(cx),
            AppAction::ToggleCommands => choice.checked = self.shows_commands(cx),
            AppAction::ToggleButtonBar => choice.checked = self.shows_button_bar(cx),
            AppAction::OnlyTerminals => choice.checked = self.only_terminals,
            AppAction::FullScreen => choice.checked = window.is_fullscreen(),
            AppAction::ToggleCommandWindow => choice.checked = self.shows_command_window(cx),
            _ => {}
        }
        // A second connection to a serial port is always refused.
        let connects = matches!(action, AppAction::CloneTab)
            || matches!(action, AppAction::Split(_))
                && self.group_of(from, cx).is_some_and(|g| g.tabs.len() == 1);
        if connects && view.is_some_and(|view| view.connection().is_serial()) {
            choice.enabled = false;
            choice.hint = Some("the port is in use".into());
        }
        choice
    }

    /// Runs an action from one tab, unless it can't be used. One that could do harm on several
    /// tabs asks first.
    pub fn run(
        &mut self,
        action: AppAction,
        from: Option<Entity<SessionView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.choice(action, from.as_ref(), window, cx).enabled {
            return;
        }
        let tabs = self.affected(action, from.as_ref(), cx);
        if asks(action, &tabs, cx) {
            self.ask(action, tabs, window, cx);
        } else if action.tabs().is_some() {
            self.run_on(action, &tabs, window, cx);
        } else {
            self.run_one(action, from, window, cx);
        }
    }

    /// Runs an action for tabs on these ones, without asking.
    pub(super) fn run_on(
        &mut self,
        action: AppAction,
        tabs: &[Entity<SessionView>],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            AppAction::Reconnect(_) => {
                for tab in tabs {
                    tab.update(cx, |view, cx| view.connect_again(window, cx));
                }
            }
            AppAction::Disconnect(_) => {
                for tab in tabs {
                    tab.read(cx).disconnect();
                }
            }
            AppAction::SaveOutput(Tabs::This) => {
                for tab in tabs {
                    self.saver.update(cx, |saver, cx| saver.save_one(tab, cx));
                }
            }
            AppAction::SaveOutput(_) => {
                let tabs = tabs.iter().map(Entity::downgrade).collect();
                self.saver.update(cx, |saver, cx| saver.save_all(tabs, cx));
            }
            _ => self.close(tabs, window, cx),
        }
    }

    fn run_one(
        &mut self,
        action: AppAction,
        from: Option<Entity<SessionView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            AppAction::OpenLogFolder => session_log::open_folder(cx),
            AppAction::QuickConnect => self.toggle_quick_connect(window, cx),
            AppAction::ConnectBar => self.toggle_connect_bar(window, cx),
            AppAction::FindSession => self.find_session(window, cx),
            AppAction::Settings => self.toggle_settings(window, cx),
            AppAction::Credentials => self.toggle_credentials(window, cx),
            AppAction::NewWindow => crate::open_window(None, false, None, cx),
            AppAction::CloseWindow => window.remove_window(),
            AppAction::Quit => cx.quit(),
            AppAction::ToggleSide(edge) => self.toggle_side(edge, window, cx),
            AppAction::LockLayout => {
                window_state::change(|state| state.locked ^= true, cx);
            }
            AppAction::ResetPanels => self.reset_panels(window, cx),
            AppAction::Layouts => self.toggle_layouts(window, cx),
            AppAction::ToggleFiles => self.toggle_files(window, cx),
            AppAction::ToggleCommands => self.toggle_commands(window, cx),
            AppAction::ToggleButtonBar => self.toggle_button_bar(cx),
            AppAction::ForwardPort => self.toggle_forward_form(window, cx),
            AppAction::OnlyTerminals => self.toggle_only_terminals(window, cx),
            AppAction::FullScreen => window.toggle_fullscreen(),
            AppAction::NextTab => self.select_next(1, window, cx),
            AppAction::PreviousTab => self.select_next(-1, window, cx),
            AppAction::Tab(number) => {
                let group = self.group_of(self.current.as_ref(), cx);
                let tab = group.and_then(|group| group.tabs.get(number - 1).cloned());
                if let Some(tab) = tab {
                    self.select(&tab, window, cx);
                }
            }
            AppAction::NextGroup => self.next_group(window, cx),
            AppAction::ToggleCommandWindow => self.toggle_command_window(window, cx),
            _ => {}
        }
        // The others need a tab.
        let Some(view) = from else {
            return;
        };
        match action {
            AppAction::CloneTab => {
                self.clone_tab(&view, Place::After(view.clone()), window, cx);
            }
            AppAction::RenameTab => self.rename_tab(view, window, cx),
            AppAction::Split(axis) => self.split(&view, axis, window, cx),
            AppAction::Find => self.find(window, cx),
            AppAction::ToggleLog => cx.update_entity(&view, |view, cx| view.toggle_log(cx)),
            AppAction::SearchWeb => view.update(cx, |view, cx| view.search_web(cx)),
            AppAction::Copy => view.read(cx).copy(cx),
            AppAction::Paste => view.update(cx, |view, cx| view.paste_clipboard(window, cx)),
            AppAction::SelectAll => view.read(cx).select_all(),
            AppAction::CopyAll => {
                view.read(cx).select_all();
                view.read(cx).copy(cx);
            }
            AppAction::Clear(what) => view.read(cx).clear(what),
            AppAction::SendTextFile => {
                // The preview takes the keyboard, so nothing may cover it.
                if self.is_covered() {
                    self.uncover();
                    self.enter_current(window, cx);
                }
                view.update(cx, |view, cx| view.choose_text_file(window, cx));
            }
            AppAction::Reset => view.read(cx).reset(),
            AppAction::SendBreak => view.read(cx).send_break(),
            AppAction::OpenWebPage => {
                if let Some(page) = view.read(cx).connection().web_page() {
                    cx.open_url(&page);
                }
            }
            AppAction::ZoomIn => view.update(cx, |view, cx| view.zoom(Some(1), cx)),
            AppAction::ZoomOut => view.update(cx, |view, cx| view.zoom(Some(-1), cx)),
            AppAction::ResetZoom => view.update(cx, |view, cx| view.zoom(None, cx)),
            _ => {}
        }
    }
}
