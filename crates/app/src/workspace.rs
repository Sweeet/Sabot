//! The window: the title bar, the sidebar, the tabs and the session of the current tab.

use std::io;
use std::path::PathBuf;

use engine::{Clear, IdleText};
use gpui::{
    Anchor, AnyElement, App, AppContext as _, Context, CursorStyle, Div, DragMoveEvent, Entity,
    ExternalPaths, FocusHandle, Hsla, InteractiveElement as _, IntoElement, KeyBinding,
    MouseButton, ParentElement as _, Pixels, PlatformInput, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, WindowDecorations,
    WindowOptions, actions, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, TitleBar,
    button::{Button, ButtonVariants as _},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
    tooltip::Tooltip,
};
use settings::SavedSession;

use crate::connect_bar::{ConnectBar, ConnectBarEvent};
use crate::connection::Connection;
use crate::credentials_panel::CredentialsPanel;
use crate::files_panel::{FileBrowser, NoFiles};
use crate::form_values::Editing;
use crate::forwards::{ForwardForm, ForwardFormEvent, ForwardList};
use crate::import_panel::{ImportEvent, ImportPanel};
use crate::logins::{self, Logins};
use crate::panel::{small_button, strip};
use crate::preferences::{self, Preferences};
use crate::quick_connect::{QuickConnect, QuickConnectEvent};
use crate::saved::{self, Saved};
use crate::saved_output::OutputSaver;
use crate::session_log;
use crate::session_tree::{SessionTree, TreeEvent};
use crate::session_view::{SessionView, TabStatus};
use crate::settings_panel::{Dismiss, SettingsPanel};
use crate::sidebar::{self, Section, header_button, sidebar};
use crate::terminal_view::grid_size;
use crate::theme::{self, TEXT_SIZE};
use crate::window_state::{self, WindowState};

/// For key bindings.
pub const CONTEXT: &str = "Workspace";

pub const TITLE_BAR_HEIGHT: Pixels = px(30.);
const TAB_BAR_HEIGHT: Pixels = px(26.);
pub const STRIP_WIDTH: Pixels = px(36.);
const NARROWEST_SIDEBAR: f32 = 120.;
const WIDEST_SIDEBAR: f32 = 600.;
/// What is left for the terminals when a wide sidebar meets a narrow window.
const NARROWEST_TERMINALS: f32 = 200.;
const MAX_TAB_WIDTH: Pixels = px(220.);

actions!(
    workspace,
    [
        OpenQuickConnect,
        Connect,
        OpenSettings,
        OpenCredentials,
        FindSession,
        ToggleSidebar,
        CloseTab,
        NextTab,
        PreviousTab,
        ZoomIn,
        ZoomOut,
        ResetZoom,
        Find,
        ClearScreen,
        ClearScrollback,
        ClearBoth,
        SendTextFile,
        SearchWeb,
        SaveAllOutput
    ]
);

/// Shift is there because devices use Ctrl+K, Ctrl+W, Ctrl+F and Ctrl+L themselves. Nothing uses Ctrl+Tab.
const QUICK_CONNECT_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-k"
} else {
    "ctrl-shift-k"
};
/// Goes to the box in the title bar.
const CONNECT_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-o"
} else {
    "ctrl-shift-o"
};
const CLOSE_TAB_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-w"
} else {
    "ctrl-shift-w"
};
const FIND_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-f"
} else {
    "ctrl-shift-f"
};
const CLEAR_SCREEN_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-l"
} else {
    "ctrl-shift-l"
};
/// Devices get Ctrl+E without Shift.
const FIND_SESSION_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-shift-e"
} else {
    "ctrl-shift-e"
};
/// As people read them.
const QUICK_CONNECT_LABEL: &str = if cfg!(target_os = "macos") {
    "⌘K"
} else {
    "Ctrl+Shift+K"
};

const CONNECT_LABEL: &str = if cfg!(target_os = "macos") {
    "⌘O"
} else {
    "Ctrl+Shift+O"
};

const FIND_SESSION_LABEL: &str = if cfg!(target_os = "macos") {
    "⇧⌘E"
} else {
    "Ctrl+Shift+E"
};

const SETTINGS_LABEL: &str = if cfg!(target_os = "macos") {
    "⌘,"
} else {
    "Ctrl+,"
};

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

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(QUICK_CONNECT_KEYS, OpenQuickConnect, Some(CONTEXT)),
        KeyBinding::new(CONNECT_KEYS, Connect, Some(CONTEXT)),
        KeyBinding::new(FIND_SESSION_KEYS, FindSession, Some(CONTEXT)),
        KeyBinding::new(CLOSE_TAB_KEYS, CloseTab, Some(CONTEXT)),
        KeyBinding::new(main_key!("-,"), OpenSettings, Some(CONTEXT)),
        // Plus is on the same key as = on many keyboards. Ctrl+Shift+Minus stays with the device,
        // where it often means undo.
        KeyBinding::new(main_key!("-="), ZoomIn, Some(CONTEXT)),
        KeyBinding::new(main_key!("-+"), ZoomIn, Some(CONTEXT)),
        KeyBinding::new(main_key!("--"), ZoomOut, Some(CONTEXT)),
        KeyBinding::new(main_key!("-0"), ResetZoom, Some(CONTEXT)),
        KeyBinding::new(FIND_KEYS, Find, Some(CONTEXT)),
        KeyBinding::new(CLEAR_SCREEN_KEYS, ClearScreen, Some(CONTEXT)),
        KeyBinding::new("ctrl-tab", NextTab, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, Some(CONTEXT)),
    ]);
}

pub fn window_options() -> WindowOptions {
    WindowOptions {
        // Linux can leave the frame to us or draw its own. With its own there would be two title
        // bars.
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    }
}

struct Tab {
    view: Entity<SessionView>,
    _changes: Subscription,
}

/// What the icons at the bottom of the strip open.
#[derive(Clone)]
enum Panel {
    Settings(Entity<SettingsPanel>),
    Import(Entity<ImportPanel>),
    Credentials(Entity<CredentialsPanel>),
}

pub struct Workspace {
    tabs: Vec<Tab>,
    /// Always one of the tabs, if there are any.
    active: usize,
    quick_connect: Option<(Entity<QuickConnect>, Subscription)>,
    /// Never open together with Quick Connect.
    settings: Option<(Panel, Subscription)>,
    /// Like the settings, never open together with the others.
    forward_form: Option<(Entity<ForwardForm>, Subscription)>,
    sessions: Entity<SessionTree>,
    forwards: Entity<ForwardList>,
    connect_bar: Entity<ConnectBar>,
    /// For a tab without files beside it.
    no_files: Entity<NoFiles>,
    /// The tab whose menu was opened last, until the mouse comes back to it. Its tooltip would cover
    /// the menu.
    menu_tab: Option<usize>,
    tab_scroll: ScrollHandle,
    saver: Entity<OutputSaver>,
    /// Has the keyboard when nothing else does, so that shortcuts work.
    focus: FocusHandle,
    window_title: String,
}

/// A tab on its way to another place in the bar.
#[derive(Clone)]
struct DraggedTab {
    index: usize,
    name: SharedString,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let terminal = cx.global::<Preferences>().terminal();
        div()
            .px_3()
            .py_1()
            .text_size(TEXT_SIZE)
            .text_color(theme::text_on_terminal(terminal, cx))
            .bg(theme::terminal_background(terminal))
            .border_1()
            .border_color(cx.theme().border)
            .child(self.name.clone())
    }
}

/// The edge of the sidebar while it is dragged.
struct DraggedEdge;

impl Render for DraggedEdge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        cx.observe_global::<Preferences>(|_, cx| cx.notify())
            .detach();
        cx.observe_global::<Saved>(|_, cx| cx.notify()).detach();
        cx.observe_global::<Logins>(|_, cx| cx.notify()).detach();
        cx.observe_global::<WindowState>(|_, cx| cx.notify())
            .detach();
        // The user may come back from changing a file in an editor.
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                preferences::reload(cx);
                saved::reload(cx);
                logins::reload(cx);
            }
        })
        .detach();
        let saver = cx.new(|_| OutputSaver::default());
        // The tab bar makes room for it.
        cx.observe(&saver, |_, _, cx| cx.notify()).detach();
        let sessions = cx.new(|cx| SessionTree::new(window, cx));
        cx.subscribe_in(&sessions, window, Self::tree_event)
            .detach();
        let connect_bar = cx.new(|cx| ConnectBar::new(sessions.clone(), CONNECT_LABEL, window, cx));
        cx.subscribe_in(&connect_bar, window, Self::connect_bar_event)
            .detach();
        Self {
            connect_bar,
            sessions,
            no_files: cx.new(|_| NoFiles { why: "" }),
            tabs: vec![],
            active: 0,
            quick_connect: None,
            settings: None,
            forward_form: None,
            forwards: cx.new(|_| ForwardList::new()),
            menu_tab: None,
            tab_scroll: ScrollHandle::new(),
            saver,
            focus,
            window_title: String::new(),
        }
    }

    pub fn active_view(&self) -> Option<&Entity<SessionView>> {
        self.tabs.get(self.active).map(|tab| &tab.view)
    }

    /// Opens a connection in a new tab at the end, and shows it.
    pub fn open(
        &mut self,
        connection: Connection,
        idle_text: Option<IdleText>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        self.open_tab(connection, idle_text, None, window, cx)
    }

    fn open_tab(
        &mut self,
        connection: Connection,
        idle_text: Option<IdleText>,
        saved: Option<&SavedSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        let own = saved.map(|saved| cx.global::<Saved>().sessions().settings_of(saved));
        let settings = (cx.global::<Preferences>()).for_session(&own.unwrap_or_default());
        let area = self.active_view().and_then(|view| view.read(cx).area(cx));
        let area = area.unwrap_or_else(|| {
            let mut area = window.viewport_size();
            area.width -= STRIP_WIDTH + self.shown_sidebar(window, cx).unwrap_or_default();
            area.height -= TITLE_BAR_HEIGHT + TAB_BAR_HEIGHT;
            area
        });
        let grid = grid_size(area, &settings, window, cx);
        self.hide_active(window, cx);
        let view = SessionView::open(connection, idle_text, saved, grid, window, cx)?;
        let changes = cx.observe(&view, |_, _, cx| cx.notify());
        self.tabs.push(Tab {
            view,
            _changes: changes,
        });
        self.active = self.tabs.len() - 1;
        self.tab_scroll.scroll_to_item(self.active);
        cx.notify();
        Ok(())
    }

    fn open_saved(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let sessions = cx.global::<Saved>().sessions().clone();
        let Some(session) = sessions.session(id) else {
            return;
        };
        let opened =
            Connection::from_saved(session, &sessions).and_then(|(connection, idle_text)| {
                self.open_tab(connection, idle_text, Some(session), window, cx)
                    .map_err(|error| error.to_string())
            });
        match opened {
            Ok(()) => {
                self.quick_connect = None;
                self.settings = None;
                self.forward_form = None;
            }
            Err(error) => {
                let problem = format!("Could not open \"{}\". {error}", session.name);
                saved::show_problem(problem, cx);
            }
        }
    }

    fn tree_event(
        &mut self,
        _: &Entity<SessionTree>,
        event: &TreeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TreeEvent::Open(id) => self.open_saved(id, window, cx),
            TreeEvent::Edit(what) => self.edit(what.clone(), window, cx),
            TreeEvent::Import { file, folder } => {
                let folder = folder.as_ref().map(ToString::to_string);
                self.import(file.clone(), folder, window, cx);
            }
            TreeEvent::Leave if self.quick_connect.is_some() || self.settings.is_some() => {}
            TreeEvent::Leave => self.show_active(window, cx),
        }
    }

    fn connect_bar_event(
        &mut self,
        _: &Entity<ConnectBar>,
        event: &ConnectBarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ConnectBarEvent::Open(id) => self.open_saved(id, window, cx),
            ConnectBarEvent::Connect(connection) => {
                match self.open((**connection).clone(), None, window, cx) {
                    Ok(()) => {
                        self.quick_connect = None;
                        self.settings = None;
                    }
                    Err(error) => saved::show_problem(format!("Could not connect. {error}"), cx),
                }
            }
            ConnectBarEvent::QuickConnect(address) => {
                self.open_quick_connect(address, window, cx);
            }
            // By mouse. The shortcut has done this before.
            ConnectBarEvent::Entered => {
                if self.close_forms(cx) {
                    self.go_to_connect_bar(window, cx);
                }
            }
            ConnectBarEvent::Leave => self.leave_connect_bar(window, cx),
        }
    }

    fn leave_connect_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.quick_connect {
            Some((form, _)) => form.update(cx, |form, cx| form.focus(window, cx)),
            None => self.show_active(window, cx),
        }
    }

    /// The list would cover them. A session that is being edited stays.
    fn close_forms(&mut self, cx: &App) -> bool {
        let is_connecting =
            |(form, _): &mut (Entity<QuickConnect>, Subscription)| !form.read(cx).is_editing();
        self.quick_connect.take_if(is_connecting).is_some() | self.settings.take().is_some()
    }

    fn go_to_connect_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_forms(cx);
        if self.quick_connect.is_none() {
            self.show_active(window, cx);
        }
        (self.connect_bar).update(cx, |bar, cx| bar.focus(window, cx));
    }

    /// The sidebar's width, unless it is hidden.
    fn shown_sidebar(&self, window: &Window, cx: &App) -> Option<Pixels> {
        let state = window_state::get(cx);
        let room = f32::from(window.viewport_size().width - STRIP_WIDTH) - NARROWEST_TERMINALS;
        let widest = room.clamp(NARROWEST_SIDEBAR, WIDEST_SIDEBAR);
        (state.sidebar).then(|| px(state.sidebar_width.clamp(NARROWEST_SIDEBAR, widest)))
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window_state::change(|state| state.sidebar ^= true, cx);
        // What had the keyboard may be gone.
        if !window_state::get(cx).sidebar
            && self.quick_connect.is_none()
            && self.settings.is_none()
            && self.forward_form.is_none()
        {
            self.show_active(window, cx);
        }
    }

    pub fn find_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let covered = self.quick_connect.take().is_some() | self.settings.take().is_some();
        if covered {
            self.show_active(window, cx);
        }
        window_state::change(|state| state.sidebar = true, cx);
        sidebar::set_open(SessionTree::NAME, true, cx);
        (self.sessions).update(cx, |sessions, cx| sessions.focus_filter(window, cx));
        cx.notify();
    }

    fn hide_active(&self, window: &Window, cx: &mut App) {
        if let Some(view) = self.active_view() {
            let files = view.read(cx).files_beside();
            let elsewhere = self.sessions.read(cx).has_keyboard(window, cx)
                || self.connect_bar.read(cx).has_keyboard(window, cx)
                || files.is_some_and(|files| files.read(cx).has_keyboard(window, cx));
            view.update(cx, |view, cx| view.hide(elsewhere, window, cx));
        }
    }

    /// Shows the active tab and gives it the keyboard.
    fn show_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_view() {
            Some(view) => view.clone().update(cx, |view, cx| view.show(window, cx)),
            None => self.focus.focus(window, cx),
        }
        self.tab_scroll.scroll_to_item(self.active);
        cx.notify();
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index != self.active && index < self.tabs.len() {
            self.quick_connect = None;
            self.settings = None;
            self.forward_form = None;
            self.hide_active(window, cx);
            self.active = index;
            self.show_active(window, cx);
        }
    }

    fn select_next(&mut self, step: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            self.select((self.active + step) % self.tabs.len(), window, cx);
        }
    }

    /// The session ends with its tab.
    fn close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if index == self.active {
            self.forward_form = None;
            self.active = index.min(self.tabs.len().saturating_sub(1));
            self.show_active(window, cx);
        } else if index < self.active {
            self.active -= 1;
        }
        cx.notify();
    }

    fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = match self.active {
            active if active == from => to,
            active if from < active && active <= to => active - 1,
            active if to <= active && active < from => active + 1,
            active => active,
        };
        cx.notify();
    }

    pub fn toggle_quick_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_connect.is_some() {
            self.close_quick_connect(window, cx);
        } else {
            self.open_quick_connect("", window, cx);
        }
    }

    fn open_quick_connect(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.forward_form = None;
        self.hide_active(window, cx);
        let form = cx.new(|cx| QuickConnect::new(address, window, cx));
        self.show_form(form, window, cx);
    }

    fn edit(&mut self, what: Editing, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.forward_form = None;
        if self.quick_connect.is_none() {
            self.hide_active(window, cx);
        }
        let form = cx.new(|cx| QuickConnect::edit(what, window, cx));
        self.show_form(form, window, cx);
    }

    fn show_form(
        &mut self,
        form: Entity<QuickConnect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let events = cx.subscribe_in(&form, window, |this, form, event, window, cx| match event {
            QuickConnectEvent::Dismiss => this.close_quick_connect(window, cx),
            QuickConnectEvent::Connect(connection, idle_text) => {
                match this.open((**connection).clone(), idle_text.clone(), window, cx) {
                    Ok(()) => this.quick_connect = None,
                    Err(error) => form.update(cx, |form, cx| form.fail(error.to_string(), cx)),
                }
            }
            QuickConnectEvent::SaveAs(session) => {
                let (session, is_new) = (session.clone(), true);
                this.edit(Editing::Session { session, is_new }, window, cx);
            }
            QuickConnectEvent::Save(edit) => {
                let change = edit.clone();
                saved::change(move |all| change.apply(all), cx);
                this.close_quick_connect(window, cx);
                window_state::change(|state| state.sidebar = true, cx);
                if let Some(id) = edit.id() {
                    (this.sessions).update(cx, |sessions, cx| sessions.reveal(id, cx));
                }
            }
        });
        self.quick_connect = Some((form, events));
        cx.notify();
    }

    fn close_quick_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_connect = None;
        self.show_active(window, cx);
    }

    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.settings, Some((Panel::Settings(_), _))) {
            self.close_settings(window, cx);
            return;
        }
        self.make_room_for_panel(window, cx);
        let panel = cx.new(|cx| SettingsPanel::new(window, cx));
        let dismissed = cx.subscribe_in(&panel, window, |this, _, _: &Dismiss, window, cx| {
            this.close_settings(window, cx);
        });
        self.settings = Some((Panel::Settings(panel), dismissed));
        cx.notify();
    }

    /// Shows what is in a file, before any of it is saved.
    fn import(
        &mut self,
        file: PathBuf,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.make_room_for_panel(window, cx);
        let panel = cx.new(|cx| ImportPanel::new(file, folder, window, cx));
        let events = cx.subscribe_in(&panel, window, |this, _, event, window, cx| {
            this.close_settings(window, cx);
            if let ImportEvent::Imported { folder } = event {
                window_state::change(|state| state.sidebar = true, cx);
                sidebar::set_open(SessionTree::NAME, true, cx);
                if let Some(folder) = folder {
                    (this.sessions).update(cx, |sessions, cx| sessions.reveal(folder, cx));
                }
            }
        });
        self.settings = Some((Panel::Import(panel), events));
        cx.notify();
    }

    fn toggle_credentials(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.settings, Some((Panel::Credentials(_), _))) {
            self.close_settings(window, cx);
            return;
        }
        self.make_room_for_panel(window, cx);
        let panel = cx.new(|cx| CredentialsPanel::new(window, cx));
        let dismissed = cx.subscribe_in(&panel, window, |this, _, _: &Dismiss, window, cx| {
            this.close_settings(window, cx);
        });
        self.settings = Some((Panel::Credentials(panel), dismissed));
        cx.notify();
    }

    fn make_room_for_panel(&mut self, window: &Window, cx: &mut App) {
        // What is open already has hidden the terminal.
        let form = self.quick_connect.take().is_some() | self.forward_form.take().is_some();
        if !form && self.settings.is_none() {
            self.hide_active(window, cx);
        }
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.show_active(window, cx);
    }

    /// Asks for a port to forward through the current tab.
    fn toggle_forward_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.forward_form.is_some() {
            self.close_forward_form(window, cx);
            return;
        }
        let Some(view) = self.active_view().cloned() else {
            return;
        };
        self.quick_connect = None;
        self.settings = None;
        self.hide_active(window, cx);
        let (name, is_saved) =
            view.read_with(cx, |view, cx| (view.name().to_owned(), view.is_saved(cx)));
        let form = cx.new(|cx| ForwardForm::new(name, is_saved, window, cx));
        // It closes when another tab comes to the front.
        let events = cx.subscribe_in(&form, window, move |this, _, event, window, cx| {
            if let ForwardFormEvent::Add { forward, keep } = event {
                view.update(cx, |view, cx| view.add_forward(forward.clone(), *keep, cx));
            }
            this.close_forward_form(window, cx);
        });
        self.forward_form = Some((form, events));
        cx.notify();
    }

    fn close_forward_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.forward_form = None;
        self.show_active(window, cx);
    }

    fn zoom(&self, steps: Option<i32>, cx: &mut Context<Self>) {
        if let Some(view) = self.active_view() {
            view.clone().update(cx, |view, cx| view.zoom(steps, cx));
        }
    }

    fn find(&self, window: &mut Window, cx: &mut Context<Self>) {
        // Quick Connect and the settings cover the terminal, and have the keyboard.
        if self.quick_connect.is_none()
            && self.settings.is_none()
            && self.forward_form.is_none()
            && let Some(view) = self.active_view()
        {
            view.clone()
                .update(cx, |view, cx| view.open_find(window, cx));
        }
    }

    fn send_text_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_view().cloned() else {
            return;
        };
        if !view.read(cx).is_open() {
            return;
        }
        // The preview takes the keyboard, so no form may cover it.
        let covered = self.quick_connect.take().is_some()
            | self.settings.take().is_some()
            | self.forward_form.take().is_some();
        if covered {
            self.show_active(window, cx);
        }
        view.update(cx, |view, cx| view.choose_text_file(window, cx));
    }

    fn clear(&self, what: Clear, cx: &App) {
        if let Some(view) = self.active_view() {
            view.read(cx).clear(what);
        }
    }

    fn search_web(&self, cx: &mut Context<Self>) {
        if let Some(view) = self.active_view() {
            view.clone().update(cx, |view, cx| view.search_web(cx));
        }
    }

    fn save_all_output(&self, cx: &mut Context<Self>) {
        let tabs = self.tabs.iter().map(|tab| tab.view.downgrade()).collect();
        self.saver.update(cx, |saver, cx| saver.save_all(tabs, cx));
    }

    /// What can be done with the terminal in use, and with all of them.
    fn terminal_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let workspace = cx.weak_entity();
        Button::new("terminal-menu")
            .icon(Icon::new(IconName::Ellipsis).size(px(14.)))
            .ghost()
            .size(px(22.))
            .tab_stop(false)
            .tooltip("Find, clear, send, save and search the web")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let workspace = workspace.upgrade();
                let workspace = workspace.as_ref().map(|workspace| workspace.read(cx));
                let can_save =
                    workspace.is_some_and(|w| !w.tabs.is_empty() && !w.saver.read(cx).is_busy());
                let view = workspace.and_then(Self::active_view);
                let view = view.map(|view| view.read(cx));
                let can_clear = view.is_some_and(SessionView::can_clear);
                let can_search = view.is_some_and(SessionView::has_selection);
                let is_open = view.is_some_and(SessionView::is_open);
                menu.menu("Find", Box::new(Find))
                    .separator()
                    .menu_with_disabled("Clear screen", Box::new(ClearScreen), !can_clear)
                    .menu_with_disabled("Clear scrollback", Box::new(ClearScrollback), !can_clear)
                    .menu_with_disabled("Clear both", Box::new(ClearBoth), !can_clear)
                    .separator()
                    .menu_with_disabled("Send text file…", Box::new(SendTextFile), !is_open)
                    .menu_with_disabled("Search the web", Box::new(SearchWeb), !can_search)
                    .separator()
                    .menu_with_disabled(
                        "Save output of all tabs",
                        Box::new(SaveAllOutput),
                        !can_save,
                    )
            })
    }

    /// Something is wrong with one of the files.
    fn problems(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let mut strips = vec![];
        if let Some(problem) = cx.global::<Preferences>().problem().cloned() {
            let open = small_button("open-settings-file", "Open settings file")
                .on_click(|_, _, cx| preferences::open_file(cx));
            let dismiss = small_button("dismiss", "Dismiss")
                .on_click(|_, _, cx| preferences::dismiss_problem(cx));
            strips.push(problem_strip(problem, open, dismiss, cx));
        }
        if let Some(problem) = cx.global::<Saved>().problem().cloned() {
            let open = small_button("open-sessions-file", "Open sessions file")
                .on_click(|_, _, cx| preferences::open_sessions_file(cx));
            let dismiss = small_button("dismiss-sessions", "Dismiss")
                .on_click(|_, _, cx| saved::dismiss_problem(cx));
            strips.push(problem_strip(problem, open, dismiss, cx));
        }
        if let Some(problem) = cx.global::<Logins>().problem().cloned() {
            let open = small_button("open-credentials-file", "Open credentials file")
                .on_click(|_, _, cx| preferences::open_credentials_file(cx));
            let dismiss = small_button("dismiss-credentials", "Dismiss")
                .on_click(|_, _, cx| logins::dismiss_problem(cx));
            strips.push(problem_strip(problem, open, dismiss, cx));
        }
        strips
    }

    /// The narrow strip at the left edge.
    fn icon_strip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown = window_state::get(cx).sidebar;
        let theme = cx.theme();
        let (quiet, text) = (theme.muted_foreground, theme.foreground);
        let button = |id, icon: gpui_kit::assets::IconName, color| {
            Button::new(id)
                .icon(Icon::new(icon).size(px(16.)).text_color(color))
                .ghost()
                .size(px(28.))
                .tab_stop(false)
        };
        let color = if shown { text } else { quiet };
        let sessions = button("sessions-icon", IconName::SquareTerminal.into(), color)
            .when(shown, |button| button.bg(gpui::white().opacity(0.07)))
            .tooltip(format!("Sessions ({FIND_SESSION_LABEL} to find one)"))
            .accessibility_label("Sessions")
            .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)));
        let files_shown = shown && sidebar::is_open(FileBrowser::NAME, cx);
        let color = if files_shown { text } else { quiet };
        let files = button("files-icon", IconName::Folder.into(), color)
            .when(files_shown, |button| button.bg(gpui::white().opacity(0.07)))
            .tooltip("Files of the device")
            .accessibility_label("Files")
            .on_click(cx.listener(|this, _, window, cx| this.toggle_files(window, cx)));
        let credentials = button("credentials", gpui_kit::assets::IconName::KeyRound, quiet)
            .tooltip("Credentials")
            .accessibility_label("Credentials")
            .on_click(cx.listener(|this, _, window, cx| this.toggle_credentials(window, cx)));
        let settings = button("settings", IconName::Settings.into(), quiet)
            .tooltip(format!("Settings ({SETTINGS_LABEL})"))
            .accessibility_label("Settings")
            .on_click(cx.listener(|this, _, window, cx| this.toggle_settings(window, cx)));
        keeps_the_keyboard(div())
            .flex()
            .flex_none()
            .flex_col()
            .items_center()
            .justify_between()
            .w(STRIP_WIDTH)
            .h_full()
            .py_1()
            .bg(theme.background)
            .border_r_1()
            .border_color(theme.border)
            .child(div().flex().flex_col().gap_1().child(sessions).child(files))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(credentials)
                    .child(settings),
            )
    }

    /// The files of the active tab.
    fn files_section(&self, cx: &mut Context<Self>) -> Section {
        let view = self.active_view().map(|view| view.read(cx));
        let files = view.and_then(|view| view.files_beside().cloned());
        let why = match view.map(SessionView::connection) {
            Some(connection) if connection.is_files_only() => "This tab shows the files itself.",
            Some(_) => "Only SSH connections have files.",
            None => "Connect over SSH to see the files of a device.",
        };
        let (buttons, body) = match files {
            Some(files) => (
                files.update(cx, |files, cx| files.buttons(cx)),
                files.into(),
            ),
            None => {
                self.no_files.update(cx, |no_files, _| no_files.why = why);
                (vec![], self.no_files.clone().into())
            }
        };
        Section {
            name: FileBrowser::NAME,
            buttons,
            body,
            tall: true,
        }
    }

    /// Opens the files beside the terminal and goes there, or folds them away.
    fn toggle_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = window_state::get(cx);
        let shown = state.sidebar && sidebar::is_open(FileBrowser::NAME, cx);
        window_state::change(|state| state.sidebar = true, cx);
        sidebar::set_open(FileBrowser::NAME, !shown, cx);
        if self.quick_connect.is_some() || self.settings.is_some() || self.forward_form.is_some() {
            return;
        }
        let files = (self.active_view()).and_then(|view| view.read(cx).files_beside().cloned());
        match files {
            Some(files) if !shown => files.update(cx, |files, cx| files.focus(window, cx)),
            _ => self.show_active(window, cx),
        }
    }

    fn sidebar(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let width = self.shown_sidebar(window, cx)?;
        let sessions = Section {
            name: SessionTree::NAME,
            buttons: (self.sessions)
                .update(cx, |sessions, cx| sessions.buttons(cx))
                .into_iter()
                .map(IntoElement::into_any_element)
                .collect(),
            body: self.sessions.clone().into(),
            tall: true,
        };
        let active = self.active_view().cloned();
        self.forwards
            .update(cx, |list, cx| list.show(active.as_ref(), cx));
        let can_forward = active.is_some_and(|view| view.read(cx).can_forward());
        let add = header_button("new-forward", IconName::Plus, "Forward a port")
            .disabled(!can_forward)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_forward_form(window, cx)));
        let forwards = Section {
            name: ForwardList::NAME,
            buttons: vec![add.into_any_element()],
            body: self.forwards.clone().into(),
            tall: false,
        };
        let sections = sidebar(vec![sessions, self.files_section(cx), forwards], cx);
        let (border, accent) = (cx.theme().border, cx.theme().ring);
        // Wider than the line that it is over, so that it can be grabbed.
        let edge = div()
            .id("sidebar-edge")
            .absolute()
            .top_0()
            .right(px(-3.))
            .w(px(6.))
            .h_full()
            .cursor(CursorStyle::ResizeLeftRight)
            .occlude()
            .hover(|style| style.bg(accent.opacity(0.4)))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_drag(DraggedEdge, |_, _, _, cx| cx.new(|_| DraggedEdge));
        Some(
            div()
                .relative()
                .flex_none()
                .w(width)
                .h_full()
                .border_r_1()
                .border_color(border)
                .child(sections)
                .child(gpui::deferred(edge)),
        )
    }

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let quiet = cx.theme().muted_foreground;
        let bar = TitleBar::new()
            .h(TITLE_BAR_HEIGHT)
            .bg(cx.theme().background)
            .text_size(TEXT_SIZE)
            .child(div().flex_1().text_color(quiet).child("Sabot"))
            .child(self.connect_bar.clone())
            .child(div().flex_1());
        keeps_the_keyboard(div().flex_none().child(bar))
    }

    fn tab(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.tabs[index].view.read(cx);
        let status = view.tab_status();
        let active = index == self.active;
        let name = SharedString::from(view.name().to_owned());
        let place = view.connection().address().unwrap_or(name.to_string());
        let log = view.log_path().map(|path| path.display().to_string());
        let mut tooltip = format!("{place}: {}", describe(status));
        if view.is_waiting() {
            tooltip.push_str(", trying again soon");
        }
        if let Some(path) = &log {
            tooltip = format!("{tooltip}, logging to {path}");
        }
        let logging = log.map(|_| {
            Icon::new(IconName::FileText)
                .size(px(12.))
                .text_color(theme::YELLOW)
        });
        let menu_view = self.tabs[index].view.downgrade();
        let saver = self.saver.clone();
        let terminal = &view.settings(cx).terminal;
        let on_terminal = theme::text_on_terminal(terminal, cx);
        let background = theme::terminal_background(terminal);
        let theme = cx.theme();
        let (text, quiet, accent) = (theme.foreground, theme.muted_foreground, theme.ring);
        let stands_out = active || matches!(status, TabStatus::NewOutput | TabStatus::NeedsAnswer);
        let dragged = DraggedTab {
            index,
            name: name.clone(),
        };
        let close = Button::new(("close-tab", index))
            .icon(
                Icon::new(IconName::Close)
                    .size(px(12.))
                    .when(active, |icon| icon.text_color(on_terminal)),
            )
            .ghost()
            .size(px(18.))
            .tab_stop(false)
            .accessibility_label(format!("Close {name}"))
            .when(!active, |button| {
                button
                    .invisible()
                    .group_hover("tab", |style| style.visible())
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.close(index, window, cx);
            }));
        div()
            .id(("tab", index))
            .group("tab")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .h_full()
            .max_w(MAX_TAB_WIDTH)
            .pl_2p5()
            .pr_1()
            .border_r_1()
            .border_color(cx.theme().border)
            .text_color(match (active, stands_out) {
                (true, _) => on_terminal,
                (false, true) => text,
                (false, false) => quiet,
            })
            .map(|tab| {
                if active {
                    tab.bg(background).child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .w_full()
                            .h(px(1.))
                            .bg(accent),
                    )
                } else {
                    tab.hover(|style| style.bg(gpui::white().opacity(0.05)))
                }
            })
            .child(status_mark(status, cx))
            .child(div().min_w_0().truncate().child(name))
            .children(logging)
            .child(close)
            .when(self.menu_tab != Some(index), |tab| {
                tab.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered && this.menu_tab.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.menu_tab = Some(index);
                    cx.notify();
                }),
            )
            // On the press, like other apps, so that switching feels instant.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    // Otherwise the press would take the keyboard away again.
                    window.prevent_default();
                    this.select(index, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| this.close(index, window, cx)),
            )
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .drag_over::<DraggedTab>(move |style, _, _, _| style.border_color(accent))
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                this.move_tab(dragged.index, index, cx);
            }))
            .context_menu(move |menu, _, cx| {
                let Some(view) = menu_view.upgrade() else {
                    return menu;
                };
                let (logs, can_log) =
                    view.read_with(cx, |view, _| (view.log_path().is_some(), view.is_open()));
                let label = if logs {
                    "Stop logging"
                } else {
                    "Start logging"
                };
                let saved = view.clone();
                let toggle = PopupMenuItem::new(label)
                    .disabled(!can_log)
                    .on_click(move |_, _, cx| view.update(cx, |view, cx| view.toggle_log(cx)));
                let open = PopupMenuItem::new("Open log folder")
                    .on_click(|_, _, cx| session_log::open_folder(cx));
                let (is_busy, saver) = (saver.read(cx).is_busy(), saver.clone());
                let save = PopupMenuItem::new("Save output to file")
                    .disabled(is_busy)
                    .on_click(move |_, _, cx| {
                        saver.update(cx, |saver, cx| saver.save_one(&saved, cx));
                    });
                menu.item(save).separator().item(toggle).item(open)
            })
    }

    fn tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs: Vec<_> = (0..self.tabs.len())
            .map(|index| self.tab(index, cx).into_any_element())
            .collect();
        let add = Button::new("new-tab")
            .icon(Icon::new(IconName::Plus).size(px(14.)))
            .ghost()
            .size(px(22.))
            .tab_stop(false)
            .tooltip(format!("Quick Connect ({QUICK_CONNECT_LABEL})"))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_quick_connect(window, cx)));
        keeps_the_keyboard(div())
            .flex()
            .flex_none()
            .items_center()
            .h(TAB_BAR_HEIGHT)
            .w_full()
            .bg(cx.theme().background)
            .child(
                div()
                    .id("tabs")
                    .flex()
                    .h_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .track_scroll(&self.tab_scroll)
                    .children(tabs),
            )
            .child(div().flex_none().px_1().child(add))
            .child(div().flex_1())
            .child(div().flex_none().child(self.saver.clone()))
            .child(div().flex_none().px_1().child(self.terminal_menu(cx)))
    }

    fn nothing_open(&self, cx: &mut Context<Self>) -> AnyElement {
        let terminal = cx.global::<Preferences>().terminal();
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .text_color(theme::text_on_terminal(terminal, cx).opacity(0.7))
            .child("Nothing is open")
            .child(format!("{QUICK_CONNECT_LABEL} opens Quick Connect"))
            .into_any_element()
    }
}

fn problem_strip(problem: SharedString, open: Button, dismiss: Button, cx: &App) -> Div {
    let text = div().flex_1().min_w_0().child(problem);
    let row = div().flex().items_center().gap_2();
    keeps_the_keyboard(strip(cx)).child(row.child(text).child(open).child(dismiss))
}

/// For bars: a press on them would otherwise take the keyboard from the terminal.
fn keeps_the_keyboard(bar: Div) -> Div {
    bar.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
}

fn describe(status: TabStatus) -> &'static str {
    match status {
        TabStatus::Connecting => "connecting",
        TabStatus::NeedsAnswer => "needs an answer",
        TabStatus::Connected => "connected",
        TabStatus::NewOutput => "new output",
        TabStatus::Closed => "closed",
    }
}

/// Filled while the device can be used and hollow otherwise, so that color isn't the only
/// difference.
fn status_mark(status: TabStatus, cx: &App) -> Div {
    let theme = cx.theme();
    let mark = div().flex_none().size(px(7.)).rounded_full();
    let hollow = |color: Hsla| mark_ring(color);
    match status {
        TabStatus::Connecting => hollow(theme::YELLOW.into()),
        TabStatus::NeedsAnswer => div()
            .flex_none()
            .w(px(7.))
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(theme::YELLOW)
            .child("?"),
        TabStatus::Connected => mark.bg(theme::GREEN),
        TabStatus::NewOutput => mark.bg(theme.ring),
        TabStatus::Closed => hollow(theme.danger),
    }
}

fn mark_ring(color: Hsla) -> Div {
    div()
        .flex_none()
        .size(px(7.))
        .rounded_full()
        .border_1()
        .border_color(color)
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.active_view() {
            Some(view) => view.read(cx).title(),
            None => "Sabot".into(),
        };
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }

        let content = match self.active_view() {
            Some(view) => view.clone().into_any_element(),
            None if self.quick_connect.is_some() => div().into_any_element(),
            None => self.nothing_open(cx),
        };
        // The app's own, with nothing open.
        let background = theme::terminal_background(match self.active_view() {
            Some(view) => &view.read(cx).settings(cx).terminal,
            None => cx.global::<Preferences>().terminal(),
        });
        let form = (self.quick_connect.as_ref()).map(|(form, _)| form.clone().into_any_element());
        let panel = (self.settings.as_ref()).map(|(panel, _)| match panel.clone() {
            Panel::Settings(panel) => panel.into_any_element(),
            Panel::Import(panel) => panel.into_any_element(),
            Panel::Credentials(panel) => panel.into_any_element(),
        });
        let forward = (self.forward_form.as_ref()).map(|(form, _)| form.clone().into_any_element());
        let overlay = form.or(panel).or(forward).map(|overlay| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(overlay)
        });
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_size(TEXT_SIZE)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &OpenQuickConnect, window, cx| {
                this.toggle_quick_connect(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Connect, window, cx| {
                // Gives the keyboard back when it is already there.
                if this.connect_bar.read(cx).has_keyboard(window, cx) {
                    this.leave_connect_bar(window, cx);
                } else {
                    this.go_to_connect_bar(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.toggle_settings(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenCredentials, window, cx| {
                this.toggle_credentials(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindSession, window, cx| {
                this.find_session(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                this.toggle_sidebar(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(Some(1), cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(Some(-1), cx)))
            .on_action(cx.listener(|this, _: &ResetZoom, _, cx| this.zoom(None, cx)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.find(window, cx)))
            .on_action(cx.listener(|this, _: &ClearScreen, _, cx| this.clear(Clear::Screen, cx)))
            .on_action(
                cx.listener(|this, _: &ClearScrollback, _, cx| this.clear(Clear::History, cx)),
            )
            .on_action(cx.listener(|this, _: &ClearBoth, _, cx| this.clear(Clear::Both, cx)))
            .on_action(cx.listener(|this, _: &SendTextFile, window, cx| {
                this.send_text_file(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SearchWeb, _, cx| this.search_web(cx)))
            .on_action(cx.listener(|this, _: &SaveAllOutput, _, cx| this.save_all_output(cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                this.close(this.active, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                this.select_next(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                this.select_next(this.tabs.len().saturating_sub(1), window, cx);
            }))
            .on_drag_move(|event: &DragMoveEvent<ExternalPaths>, window, cx| {
                // After a key, GPUI 0.3.0 takes nothing for hovered until the mouse moves, and
                // files that are dragged in don't count. The drop would be lost.
                if window.last_input_was_keyboard() {
                    let moved = event.event.clone();
                    window.defer(cx, move |window, cx| {
                        window.dispatch_event(PlatformInput::MouseMove(moved), cx);
                    });
                }
            })
            .on_drag_move(cx.listener(|_, event: &DragMoveEvent<DraggedEdge>, _, cx| {
                let width = event.event.position.x - STRIP_WIDTH;
                let width = f32::from(width).clamp(NARROWEST_SIDEBAR, WIDEST_SIDEBAR);
                window_state::change(|state| state.sidebar_width = width.round(), cx);
            }))
            .child(self.title_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .child(self.icon_strip(cx))
                    .children(self.sidebar(window, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            // Saving goes on after the last tab was closed.
                            .when(
                                !self.tabs.is_empty() || !self.saver.read(cx).is_idle(),
                                |body| body.child(self.tab_bar(cx)),
                            )
                            .child(div().flex_1().min_h_0().bg(background).child(content)),
                    )
                    .children(overlay),
            )
            .children(self.problems(cx))
    }
}

#[cfg(test)]
pub mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    use gpui::{
        ClipboardItem, Modifiers, MouseDownEvent, MouseUpEvent, Point, TestAppContext,
        VisualTestContext, point,
    };

    use super::*;
    use crate::connection::{Protocol, Settings};

    pub fn open_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Preferences::default());
            cx.set_global(Saved::default());
            logins::set_fake(None, cx);
            cx.set_global(WindowState::default());
            theme::init(cx);
            crate::terminal_view::init(cx);
            init(cx);
        });
        let (workspace, cx) = cx.add_window_view(Workspace::new);
        cx.run_until_parked();
        (workspace, cx)
    }

    /// Opens a tab to a device that the test plays itself.
    fn connect(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> TcpStream {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let telnet = Settings {
            protocol: Protocol::Telnet,
            ..Settings::default()
        };
        let address = listener.local_addr().unwrap().to_string();
        let connection = telnet.connect_to(&address).unwrap();
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open(connection, None, window, cx).unwrap();
        });
        listener.accept().unwrap().0
    }

    fn statuses(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<TabStatus> {
        workspace.read_with(cx, |workspace, cx| {
            let tabs = workspace.tabs.iter();
            tabs.map(|tab| tab.view.read(cx).tab_status()).collect()
        })
    }

    /// The sessions run on their own threads, in real time.
    fn wait_for(workspace: &Entity<Workspace>, expected: &[TabStatus], cx: &mut VisualTestContext) {
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            let now = statuses(workspace, cx);
            if now == expected {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "{now:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn ten_tabs_show_what_their_connections_do(cx: &mut TestAppContext) {
        use TabStatus::{Closed, Connected, NewOutput};

        let (workspace, cx) = open_window(cx);
        let mut devices: Vec<_> = (0..10).map(|_| connect(&workspace, cx)).collect();
        let mut expected = [Connected; 10];
        wait_for(&workspace, &expected, cx);

        // The last tab is on screen, so its output is not news.
        for index in [2, 9] {
            devices[index].write_all(b"alarm").unwrap();
        }
        expected[2] = NewOutput;
        wait_for(&workspace, &expected, cx);
        // Output that comes after switching away would be news.
        let last = workspace.read_with(cx, |workspace, _| workspace.tabs[9].view.clone());
        let started = Instant::now();
        while !last.read_with(cx, |view, _| view.has_shown_output()) {
            assert!(started.elapsed() < Duration::from_secs(20), "no output");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
        drop(devices.remove(5));
        expected[5] = Closed;
        wait_for(&workspace, &expected, cx);

        workspace.update_in(cx, |workspace, window, cx| workspace.select(2, window, cx));
        expected[2] = Connected;
        wait_for(&workspace, &expected, cx);

        // Keys go to the tab on screen.
        cx.simulate_input("hi");
        let mut typed = [0; 2];
        devices[2].read_exact(&mut typed).unwrap();
        assert_eq!(&typed, b"hi");

        // Closing a tab hangs up.
        cx.dispatch_action(CloseTab);
        assert_eq!(devices[2].read(&mut typed).unwrap(), 0);
        assert_eq!(statuses(&workspace, cx).len(), 9);
    }

    fn save_device(id: &str, name: &str, address: &str, cx: &mut VisualTestContext) {
        let session = SavedSession {
            id: id.into(),
            name: name.into(),
            address: address.into(),
            settings: settings::SessionSettings {
                protocol: Some(settings::Protocol::Telnet),
                ..settings::SessionSettings::default()
            },
            ..SavedSession::default()
        };
        cx.update(|_, cx| saved::change(move |all| all.put_session(session.clone()), cx));
        cx.run_until_parked();
    }

    fn sessions(cx: &mut VisualTestContext) -> settings::Sessions {
        cx.update(|_, cx| settings::Sessions::clone(cx.global::<Saved>().sessions()))
    }

    #[gpui::test]
    fn a_saved_session_is_found_and_opened_without_the_mouse(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        save_device("b", "other", "192.0.2.1", cx);
        save_device("a", "lab-rtr", "127.0.0.1", cx);
        cx.simulate_keystrokes(FIND_SESSION_KEYS);
        cx.simulate_input("LAB");

        // The address changes before it is opened, and its name afterwards.
        let with_port = move |all: &mut settings::Sessions| {
            let mut session = all.session("a").unwrap().clone();
            session.settings.port = Some(port);
            all.put_session(session);
        };
        cx.update(|_, cx| saved::change(with_port, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        let mut device = listener.accept().unwrap().0;
        wait_for(&workspace, &[TabStatus::Connected], cx);
        cx.simulate_input("hi");
        expect(&mut device, "hi");

        let rename = |all: &mut settings::Sessions| {
            let mut session = all.session("a").unwrap().clone();
            session.name = "lab-rtr-01".into();
            session.settings.local_echo = Some(settings::Echo::On);
            session.folder = Some("f".into());
            all.put_folder(settings::Folder {
                id: "f".into(),
                name: "Lab".into(),
                parent: None,
                ..Default::default()
            });
            all.put_session(session);
        };
        cx.update(|_, cx| saved::change(rename, cx));
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, cx| {
            let view = workspace.tabs[0].view.read(cx);
            assert_eq!(view.name(), "lab-rtr-01");
            // Files are named after it too.
            let labels = view.labels(cx);
            assert_eq!(labels.session.as_deref(), Some("lab-rtr-01"));
            assert_eq!(labels.folders, ["Lab"]);
            assert_eq!(labels.address, format!("127.0.0.1:{port}"));
        });
        // Reconnecting uses the session as it is now.
        drop(device);
        wait_for(&workspace, &[TabStatus::Closed], cx);
        workspace.update_in(cx, |workspace, window, cx| {
            let view = workspace.active_view().unwrap().clone();
            view.update(cx, |view, cx| view.connect_again(window, cx));
        });
        let mut device = listener.accept().unwrap().0;
        wait_for(&workspace, &[TabStatus::Connected], cx);
        cx.simulate_input("echo");
        expect(&mut device, "echo");
        wait_for_screen(&workspace, cx, |screen| {
            screen.lines.iter().any(|line| line.contains("echo"))
        });

        // A tab that was left from the sidebar has the keyboard when it is back.
        cx.simulate_keystrokes(FIND_SESSION_KEYS);
        cx.simulate_keystrokes("enter");
        let _other = listener.accept().unwrap().0;
        cx.simulate_keystrokes("ctrl-tab");
        cx.simulate_input("back");
        expect(&mut device, "back");
    }

    #[gpui::test]
    fn the_title_bar_connects_to_sessions_and_addresses(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        save_device("a", "lab-rtr", "127.0.0.1", cx);
        save_device("b", "lab-sw", "192.0.2.1", cx);
        let with_port = move |all: &mut settings::Sessions| {
            let mut session = all.session("a").unwrap().clone();
            session.settings.port = Some(address.port());
            all.put_session(session);
        };
        cx.update(|_, cx| saved::change(with_port, cx));
        cx.run_until_parked();

        // A click works as well as the shortcut, and the arrow keys go around.
        let width = cx.update(|window, _| window.viewport_size().width);
        let middle = point(width / 2., TITLE_BAR_HEIGHT / 2.);
        cx.simulate_click(middle, Modifiers::none());
        cx.simulate_input("LAB");
        cx.simulate_keystrokes("down up enter");
        let mut device = listener.accept().unwrap().0;
        wait_for(&workspace, &[TabStatus::Connected], cx);
        cx.simulate_input("hi");
        expect(&mut device, "hi");

        // The address is surely one. SSH is first, and Telnet below it.
        cx.simulate_keystrokes(CONNECT_KEYS);
        cx.simulate_input(&address.to_string());
        cx.simulate_keystrokes("down enter");
        let mut other = listener.accept().unwrap().0;
        wait_for(&workspace, &[TabStatus::Connected; 2], cx);
        cx.simulate_input("there");
        expect(&mut other, "there");

        // The row below the mouse. The first is SSH, and the third is Quick Connect.
        cx.simulate_keystrokes(CONNECT_KEYS);
        cx.simulate_input("device");
        cx.run_until_parked();
        let third = middle + point(px(0.), px(10. + 2. + 4. + 24. * 2.5));
        cx.simulate_click(third, Modifiers::none());
        assert!(workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_some()));
        // Going to the box closes it, and Escape leads back to the terminal.
        cx.simulate_keystrokes(CONNECT_KEYS);
        cx.run_until_parked();
        assert!(workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_none()));
        cx.simulate_input("typed here");
        cx.simulate_keystrokes("escape");
        cx.simulate_input("again");
        expect(&mut other, "again");
        cx.simulate_keystrokes("ctrl-tab");
        cx.simulate_input("back");
        expect(&mut device, "back");
    }

    #[gpui::test]
    fn a_lost_connection_comes_back_by_itself(cx: &mut TestAppContext) {
        use TabStatus::{Closed, Connected};

        let (workspace, cx) = open_window(cx);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        save_device("a", "rtr", "127.0.0.1", cx);
        let reconnect = move |all: &mut settings::Sessions| {
            let mut session = all.session("a").unwrap().clone();
            session.settings.port = Some(address.port());
            session.settings.auto_reconnect = Some(true);
            all.put_session(session);
        };
        cx.update(|_, cx| saved::change(reconnect, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_saved("a", window, cx);
        });
        let device = listener.accept().unwrap().0;
        wait_for(&workspace, &[Connected], cx);

        let view = workspace.read_with(cx, |workspace, _| workspace.tabs[0].view.clone());
        let is_waiting = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            view.read_with(cx, |view, _| view.is_waiting())
        };
        // Nobody answers the first try.
        drop((device, listener));
        wait_for(&workspace, &[Closed], cx);
        assert!(is_waiting(cx));
        let second = Duration::from_secs(1);
        let pass = |seconds: usize, cx: &mut VisualTestContext| {
            for _ in 0..seconds {
                cx.executor().advance_clock(second);
                cx.run_until_parked();
            }
        };
        pass(4, cx);
        assert!(is_waiting(cx));
        pass(1, cx);
        let started = Instant::now();
        while !is_waiting(cx) {
            assert!(started.elapsed() < Duration::from_secs(20), "it gave up");
            std::thread::sleep(Duration::from_millis(5));
        }
        // The device is back before the second one.
        let listener = TcpListener::bind(address).unwrap();
        pass(9, cx);
        assert!(is_waiting(cx));
        pass(1, cx);
        let mut device = listener.accept().unwrap().0;
        wait_for(&workspace, &[Connected], cx);
        cx.simulate_input("hi");
        expect(&mut device, "hi");

        // Stop leaves it closed, and so does closing it by hand.
        drop(device);
        wait_for(&workspace, &[Closed], cx);
        view.update(cx, |view, cx| view.stop_trying(cx));
        pass(100, cx);
        assert_eq!(statuses(&workspace, cx), [Closed]);
        view.update_in(cx, |view, window, cx| view.connect_again(window, cx));
        let _device = listener.accept().unwrap().0;
        wait_for(&workspace, &[Connected], cx);
        view.read_with(cx, |view, _| view.disconnect());
        wait_for(&workspace, &[Closed], cx);
        assert!(!is_waiting(cx));
    }

    #[gpui::test]
    fn sessions_are_added_cloned_and_deleted(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let edit = |address: &str, cx: &mut VisualTestContext| {
            let session = SavedSession {
                id: "a".into(),
                address: address.into(),
                ..SavedSession::default()
            };
            workspace.update_in(cx, |workspace, window, cx| {
                let (session, is_new) = (Box::new(session), true);
                workspace.edit(Editing::Session { session, is_new }, window, cx);
            });
            cx.simulate_input("rtr");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
        };
        // Without an address, the form stays.
        edit("", cx);
        assert!(workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_some()));
        edit("admin@192.0.2.1:830", cx);
        assert!(workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_none()));
        let all = sessions(cx);
        let saved = all.session("a").unwrap();
        assert_eq!((&*saved.name, &*saved.address), ("rtr", "192.0.2.1"));
        assert_eq!(saved.settings.user.as_deref(), Some("admin"));
        assert_eq!(saved.settings.port, Some(830));

        // A new folder takes its name at once. Its row is the first one.
        let row = |place: f32| {
            let top = TITLE_BAR_HEIGHT + px(24. + 20. + 4.);
            point(STRIP_WIDTH + px(60.), top + px(20. * place + 10.))
        };
        let menu = |place: f32, keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_mouse_down(row(place), MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(row(place), MouseButton::Right, Modifiers::none());
            cx.run_until_parked();
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
        };
        // Open, Edit, Clone, New session, New folder, Rename, Delete.
        menu(0., "down down down down down enter", cx);
        cx.simulate_input("Lab");
        cx.simulate_keystrokes("enter");
        let all = sessions(cx);
        assert_eq!(all.folders.len(), 1);
        assert_eq!(all.folders[0].name, "Lab");
        let lab = all.folders[0].id.clone();

        // Dropped on the folder, which stays closed.
        let left = MouseButton::Left;
        cx.simulate_mouse_down(row(1.), left, Modifiers::none());
        cx.simulate_mouse_move(row(1.) + point(px(5.), px(-5.)), left, Modifiers::none());
        cx.simulate_mouse_move(row(0.), left, Modifiers::none());
        cx.simulate_mouse_up(row(0.), left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(sessions(cx).count_in(&lab), 1);

        // Right opens the folder, and Down goes to the session.
        cx.simulate_click(row(0.), Modifiers::none());
        menu(1., "down down down enter", cx);
        let name = workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_some());
        assert!(name, "the clone is not in the editor");
        assert_eq!(sessions(cx).sessions.len(), 1);
        cx.simulate_keystrokes("enter");
        let all = sessions(cx);
        assert_eq!(all.count_in(&lab), 2);
        let mut names: Vec<_> = all.sessions.iter().map(|session| &*session.name).collect();
        names.sort();
        assert_eq!(names, ["rtr", "rtr (2)"]);

        // Deleting the folder asks first.
        cx.simulate_mouse_down(row(0.), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(row(0.), MouseButton::Right, Modifiers::none());
        cx.simulate_keystrokes("escape");
        menu(0., "up enter", cx);
        cx.simulate_keystrokes("escape");
        assert_eq!(sessions(cx), all);
        menu(0., "up enter", cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(sessions(cx), settings::Sessions::default());
    }

    /// The middle of a row in the tree.
    fn tree_row(place: usize) -> Point<Pixels> {
        let top = TITLE_BAR_HEIGHT + px(24. + 20. + 4.);
        point(STRIP_WIDTH + px(60.), top + px(20. * place as f32 + 10.))
    }

    fn save_folder(id: &str, settings: settings::SessionSettings, cx: &mut VisualTestContext) {
        let folder = settings::Folder {
            id: id.into(),
            name: id.into(),
            settings,
            ..settings::Folder::default()
        };
        let change = move |all: &mut settings::Sessions| {
            all.put_folder(folder.clone());
        };
        cx.update(|_, cx| saved::change(change, cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_folder_changes_its_sessions(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let settings = settings::SessionSettings {
            protocol: Some(settings::Protocol::Telnet),
            port: Some(port),
            backspace: Some(settings::Backspace::CtrlH),
            font_size: Some(26.),
            ..Default::default()
        };
        save_folder("Lab", settings.clone(), cx);
        save_device("a", "rtr", "127.0.0.1", cx);
        cx.update(|_, cx| {
            saved::change(
                |all| {
                    all.move_to("a", Some("Lab"));
                },
                cx,
            );
        });
        cx.run_until_parked();
        cx.simulate_keystrokes(FIND_SESSION_KEYS);
        cx.simulate_input("rtr");
        cx.simulate_keystrokes("enter");
        let mut device = listener.accept().unwrap().0;
        wait_for(&workspace, &[TabStatus::Connected], cx);
        cx.simulate_keystrokes("backspace");
        expect(&mut device, "\x08");

        // What doesn't need a new connection changes at once.
        let rows = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            workspace.read_with(cx, |workspace, cx| {
                workspace.active_view().unwrap().read(cx).rows(cx)
            })
        };
        let few = rows(cx);
        let settings = settings::SessionSettings {
            backspace: None,
            font_size: Some(13.),
            ..settings
        };
        save_folder("Lab", settings, cx);
        assert!(rows(cx) > few + 5);
        cx.simulate_keystrokes("backspace");
        expect(&mut device, "\x7f");
    }

    #[gpui::test]
    fn several_sessions_are_edited_together(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        for name in ["a", "b", "c", "d"] {
            save_device(name, name, "192.0.2.1", cx);
        }
        let before = sessions(cx);
        let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
        cx.simulate_click(tree_row(0), Modifiers::none());
        cx.simulate_click(tree_row(2), Modifiers::shift());
        cx.simulate_click(tree_row(1), secondary);
        cx.simulate_click(tree_row(3), secondary);
        // A right click keeps the selection: a, c and d.
        cx.simulate_mouse_down(tree_row(3), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(tree_row(3), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        let form = workspace.read_with(cx, |workspace, _| {
            workspace.quick_connect.as_ref().unwrap().0.clone()
        });
        form.update_in(cx, |form, window, cx| {
            form.type_into(settings::Setting::Port, "99999", window, cx);
            form.type_into(settings::Setting::FontSize, "15", window, cx);
        });
        let accept = |cx: &mut VisualTestContext| {
            form.update(cx, |form, cx| form.accept(cx));
            cx.run_until_parked();
        };
        // A mistake keeps the form open and changes nothing.
        accept(cx);
        assert_eq!(sessions(cx), before);
        form.update_in(cx, |form, window, cx| {
            form.type_into(settings::Setting::Port, "3083", window, cx);
        });
        accept(cx);
        assert!(workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_none()));
        let mut expected = before;
        for index in [0, 2, 3] {
            let settings = &mut expected.sessions[index].settings;
            (settings.port, settings.font_size) = (Some(3083), Some(15.));
        }
        assert_eq!(sessions(cx), expected);
    }

    #[gpui::test]
    fn forwards_are_added_saved_and_removed(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        // It never answers, so the forwards wait.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let session = SavedSession {
            id: "a".into(),
            name: "gateway".into(),
            address: "127.0.0.1".into(),
            settings: settings::SessionSettings {
                port: Some(listener.local_addr().unwrap().port()),
                forwards: Some(vec!["8080 to 192.0.2.1:80".parse().unwrap()]),
                ..settings::SessionSettings::default()
            },
            ..SavedSession::default()
        };
        cx.update(|_, cx| saved::change(move |all| all.put_session(session.clone()), cx));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_saved("a", window, cx);
        });
        let view = workspace.read_with(cx, |workspace, _| workspace.tabs[0].view.clone());
        let wait_for_forwards = |expected: &[&str], cx: &mut VisualTestContext| {
            let started = Instant::now();
            loop {
                cx.run_until_parked();
                let now: Vec<_> = view.read_with(cx, |view, _| {
                    let all = view.forwards().iter();
                    all.map(|known| crate::forwards::to_saved(&known.forward).to_string())
                        .collect()
                });
                if now == expected {
                    return;
                }
                assert!(started.elapsed() < Duration::from_secs(20), "{now:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait_for_forwards(&["8080 to 192.0.2.1:80"], cx);

        let open_form = |cx: &mut VisualTestContext| {
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.toggle_forward_form(window, cx);
            });
            cx.run_until_parked();
        };
        let is_open = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |workspace, _| workspace.forward_form.is_some())
        };
        open_form(cx);
        cx.simulate_input("192.0.2.2");
        cx.simulate_keystrokes("enter");
        assert!(is_open(cx), "a target without a port was taken");
        cx.simulate_keystrokes("escape");
        assert!(!is_open(cx));
        open_form(cx);
        cx.simulate_input("https://192.0.2.2/login");
        cx.simulate_keystrokes("enter");
        assert!(!is_open(cx));
        let both = ["8080 to 192.0.2.1:80", "any to 192.0.2.2:443"];
        wait_for_forwards(&both, cx);

        // Only what was asked for is saved.
        let saved = |cx: &mut VisualTestContext| {
            let forwards = sessions(cx).session("a").unwrap().settings.forwards.clone();
            let forwards = forwards.into_iter().flatten();
            forwards.map(|one| one.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(saved(cx), both[..1]);
        let kept = crate::forwards::from_saved(&"device 90 to [::1]:90".parse().unwrap());
        view.update(cx, |view, cx| view.add_forward(kept.unwrap(), true, cx));
        assert_eq!(saved(cx), [both[0], "device 90 to [::1]:90"]);
        let first = view.read_with(cx, |view, _| view.forwards()[0].id);
        view.update(cx, |view, cx| view.remove_forward(first, cx));
        assert_eq!(saved(cx), ["device 90 to [::1]:90"]);
        wait_for_forwards(&["any to 192.0.2.2:443", "device 90 to [::1]:90"], cx);

        // Editing the session keeps them.
        workspace.update_in(cx, |workspace, window, cx| {
            let session = cx
                .global::<Saved>()
                .sessions()
                .session("a")
                .unwrap()
                .clone();
            let what = Editing::Session {
                session: Box::new(session),
                is_new: false,
            };
            workspace.edit(what, window, cx);
        });
        cx.simulate_input("renamed");
        cx.simulate_keystrokes("enter");
        assert_eq!(sessions(cx).session("a").unwrap().name, "renamed");
        assert_eq!(saved(cx), ["device 90 to [::1]:90"]);

        // The form belongs to its tab.
        open_form(cx);
        cx.dispatch_action(CloseTab);
        assert!(!is_open(cx));
    }

    #[gpui::test]
    fn the_sidebar_hides_and_gives_its_room_away(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let _device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        let columns = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            workspace.update_in(cx, |workspace, window, cx| {
                let area = workspace.active_view().unwrap().read(cx).area(cx);
                grid_size(area.unwrap(), &Default::default(), window, cx).columns
            })
        };
        let normal = columns(cx);
        cx.dispatch_action(ToggleSidebar);
        let wide = columns(cx);
        assert!(wide > normal + 20, "{normal} to {wide}");
        // Finding a session shows it again, and closes what covers the terminal.
        cx.simulate_keystrokes(QUICK_CONNECT_KEYS);
        cx.simulate_keystrokes(FIND_SESSION_KEYS);
        assert!(workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_none()));
        assert_eq!(columns(cx), normal);

        let left = MouseButton::Left;
        let edge = point(STRIP_WIDTH + px(190.), px(300.));
        cx.simulate_mouse_down(edge, left, Modifiers::none());
        cx.simulate_mouse_move(edge + point(px(20.), px(0.)), left, Modifiers::none());
        cx.simulate_mouse_move(edge + point(px(100.), px(0.)), left, Modifiers::none());
        cx.simulate_mouse_up(edge + point(px(100.), px(0.)), left, Modifiers::none());
        assert!(columns(cx) < normal);
        cx.update(|_, cx| assert_eq!(window_state::get(cx).sidebar_width, 290.));
    }

    #[gpui::test]
    fn each_connection_can_be_logged(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (workspace, cx) = open_window(cx);
        let path = folder.path().to_owned();
        let change = move |settings: &mut settings::Settings| {
            settings.log.every_connection = true;
            settings.log.folder = path.to_str().unwrap().into();
        };
        cx.update(|_, cx| preferences::change(change, cx));
        let mut device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        let view = workspace.read_with(cx, |workspace, _| workspace.tabs[0].view.clone());
        let wait_for_log = |on: bool, cx: &mut VisualTestContext| {
            let started = Instant::now();
            loop {
                cx.run_until_parked();
                let path = view.read_with(cx, |view, _| view.log_path().map(Into::into));
                if path.is_some() == on {
                    return path.unwrap_or_default();
                }
                assert!(started.elapsed() < Duration::from_secs(20), "log: {path:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let first: std::path::PathBuf = wait_for_log(true, cx);
        let name = first.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("127.0.0.1-") && name.contains(" 20") && name.ends_with(".log"));
        device.write_all(b"hello\r\n").unwrap();
        let started = Instant::now();
        while std::fs::read_to_string(&first).unwrap() != "hello\n" {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "nothing logged"
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        // Stopped by hand, and started again.
        view.update(cx, |view, cx| view.toggle_log(cx));
        wait_for_log(false, cx);
        view.update(cx, |view, cx| view.toggle_log(cx));
        assert_ne!(wait_for_log(true, cx), first);
        drop(device);
        wait_for(&workspace, &[TabStatus::Closed], cx);
        wait_for_log(false, cx);
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    /// Chooses a file in `folder`, and returns it once it is there.
    fn wait_until_saved(
        workspace: &Entity<Workspace>,
        folder: &std::path::Path,
        cx: &mut VisualTestContext,
    ) -> std::path::PathBuf {
        let started = Instant::now();
        while !cx.did_prompt_for_new_path() {
            cx.run_until_parked();
            assert!(started.elapsed() < Duration::from_secs(20), "no dialog");
        }
        cx.simulate_new_path_selection(|_| Some(folder.join("saved")));
        loop {
            cx.run_until_parked();
            let saver = workspace.read_with(cx, |workspace, _| workspace.saver.clone());
            if let Some(path) = saver.read_with(cx, |saver, _| saver.saved().map(Into::into)) {
                return path;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "nothing saved");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn one_tab_or_all_can_be_saved(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (workspace, cx) = open_window(cx);
        let path = folder.path().join("logs").to_str().unwrap().to_owned();
        let change = move |settings: &mut settings::Settings| settings.log.folder = path.clone();
        cx.update(|_, cx| preferences::change(change, cx));
        // Without a tab there is nothing to save.
        cx.dispatch_action(SaveAllOutput);
        let mut devices: Vec<_> = (0..3).map(|_| connect(&workspace, cx)).collect();
        for (index, device) in devices.iter_mut().enumerate() {
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.select(index, window, cx)
            });
            let text = format!("{index}\r\n< ACT-USER::TEST:1::SECRET;\r\n");
            print(&workspace, device, &text, &index.to_string(), cx);
        }
        let expected = |index: usize| format!("{index}\n< ACT-USER::TEST:1::****;\n");

        workspace.update(cx, |workspace, cx| {
            let tab = workspace.tabs[1].view.clone();
            (workspace.saver).update(cx, |saver, cx| saver.save_one(&tab, cx));
        });
        let saved = wait_until_saved(&workspace, folder.path(), cx);
        // Printing on a new screen left an empty line above it.
        let text = std::fs::read_to_string(&saved).unwrap();
        assert_eq!(text.trim_start(), expected(1));

        // Into the same file. The last item in the menu is "Save output of all tabs".
        workspace.update(cx, |workspace, cx| {
            workspace.saver.update(cx, |saver, cx| saver.dismiss(cx));
        });
        cx.run_until_parked();
        let width = cx.update(|window, _| window.viewport_size().width);
        let menu = point(width - px(15.), TITLE_BAR_HEIGHT + TAB_BAR_HEIGHT / 2.);
        cx.simulate_click(menu, Modifiers::none());
        cx.simulate_keystrokes("up enter");
        let saved = wait_until_saved(&workspace, folder.path(), cx);
        let mut zip = zip::ZipArchive::new(std::fs::File::open(saved).unwrap()).unwrap();
        assert_eq!(zip.len(), 3);
        for index in 0..3 {
            let mut file = zip.by_index(index).unwrap();
            let name = file.name().unwrap().into_owned();
            assert!(
                name.starts_with("127.0.0.1-") && name.ends_with(".txt"),
                "{name}"
            );
            let mut text = String::new();
            file.read_to_string(&mut text).unwrap();
            assert_eq!(text.trim_start(), expected(index));
        }
        let files = std::fs::read_dir(folder.path()).unwrap().count();
        assert_eq!(files, 2, "a temporary file was left behind");
    }

    #[gpui::test]
    fn the_bell_flashes_and_the_keys_follow_the_settings(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        cx.update(|_, cx| {
            let change = |settings: &mut settings::Settings| {
                settings.terminal.name = "vt220".into();
                settings.keys.backspace = settings::Backspace::CtrlH;
            };
            preferences::change(change, cx);
        });
        let mut device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        cx.simulate_keystrokes("home backspace shift-f3");
        let mut typed = [0; 10];
        device.read_exact(&mut typed).unwrap();
        assert_eq!(&typed, b"\x1b[1~\x08\x1b[25~");

        let is_flashing = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            workspace.read_with(cx, |workspace, cx| {
                workspace.tabs[0].view.read(cx).is_flashing(cx)
            })
        };
        assert!(!is_flashing(cx));
        device.write_all(b"\x07").unwrap();
        let started = Instant::now();
        while !is_flashing(cx) {
            assert!(started.elapsed() < Duration::from_secs(20), "no flash");
            std::thread::sleep(Duration::from_millis(5));
        }
        cx.executor().advance_clock(Duration::from_secs(1));
        assert!(!is_flashing(cx));
    }

    #[gpui::test]
    fn the_same_tab_stays_on_screen_when_others_move(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let _devices: Vec<_> = (0..5).map(|_| connect(&workspace, cx)).collect();
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.select(2, window, cx);
            let shown = workspace.active_view().unwrap().clone();
            for (from, to) in [(0, 4), (4, 0), (2, 3), (3, 1), (1, 1), (0, 9)] {
                workspace.move_tab(from, to, cx);
                assert_eq!(workspace.active_view(), Some(&shown), "{from} to {to}");
            }
            workspace.close(0, window, cx);
            assert_eq!(workspace.active_view(), Some(&shown));
            workspace.close(3, window, cx);
            assert_eq!(workspace.active_view(), Some(&shown));
        });
        for left in (0..3).rev() {
            cx.dispatch_action(CloseTab);
            let tabs = workspace.read_with(cx, |workspace, _| workspace.tabs.len());
            assert_eq!(tabs, left);
        }
        // Shortcuts still work with nothing open.
        cx.dispatch_action(CloseTab);
        cx.dispatch_action(OpenQuickConnect);
        assert!(workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_some()));
    }

    #[gpui::test]
    fn zoom_changes_one_tab_and_the_settings_change_all(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let _devices: Vec<_> = (0..2).map(|_| connect(&workspace, cx)).collect();
        let rows = |tab: usize, cx: &mut VisualTestContext| {
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.select(tab, window, cx)
            });
            cx.run_until_parked();
            workspace.read_with(cx, |workspace, cx| {
                workspace.tabs[tab].view.read(cx).rows(cx)
            })
        };
        let normal = rows(1, cx);
        assert_eq!(rows(0, cx), normal);
        for _ in 0..100 {
            cx.simulate_keystrokes(main_key!("-="));
        }
        // One step back from the largest size has to show at once.
        let largest = rows(0, cx);
        cx.simulate_keystrokes(main_key!("--"));
        assert!(largest <= rows(0, cx) && rows(0, cx) < normal);
        assert_eq!(rows(1, cx), normal);

        // A new tab isn't zoomed, and starts at the size it will have.
        rows(0, cx);
        let _device = connect(&workspace, cx);
        let first =
            workspace.read_with(cx, |workspace, cx| workspace.tabs[2].view.read(cx).rows(cx));
        assert_eq!((first, rows(2, cx)), (normal, normal));

        rows(0, cx);
        cx.simulate_keystrokes(main_key!("-0"));
        assert_eq!(rows(0, cx), normal);
        cx.update(|_, cx| preferences::change(|settings| settings.terminal.font_size = 26., cx));
        for tab in 0..3 {
            assert!(rows(tab, cx) < normal);
        }
    }

    #[gpui::test]
    fn quick_connect_gives_the_keyboard_back(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let mut device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        cx.simulate_keystrokes(QUICK_CONNECT_KEYS);
        cx.simulate_input("address");
        cx.simulate_keystrokes("escape");
        assert!(workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_none()));
        cx.simulate_input("k");
        let mut typed = [0];
        device.read_exact(&mut typed).unwrap();
        assert_eq!(&typed, b"k");
    }

    /// In the first line of the terminal, near its left edge.
    fn first_cell() -> Point<Pixels> {
        point(
            STRIP_WIDTH + px(190. + 10.),
            TITLE_BAR_HEIGHT + TAB_BAR_HEIGHT + px(16.),
        )
    }

    fn click(cx: &mut VisualTestContext, button: MouseButton, held: Modifiers, clicks: usize) {
        cx.simulate_event(MouseDownEvent {
            button,
            position: first_cell(),
            modifiers: held,
            click_count: clicks,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button,
            position: first_cell(),
            modifiers: held,
            click_count: clicks,
        });
    }

    fn set_clipboard(cx: &mut VisualTestContext, text: &str) {
        let item = ClipboardItem::new_string(text.into());
        cx.update(|_, cx| cx.write_to_clipboard(item));
    }

    fn wait_for_clipboard(cx: &mut VisualTestContext, expected: &str) {
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            let item = cx.update(|_, cx| cx.read_from_clipboard());
            let text = item.and_then(|item| item.text());
            if text.as_deref() == Some(expected) {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "{text:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Prints on a new screen, and waits until it is there.
    fn print(
        workspace: &Entity<Workspace>,
        device: &mut TcpStream,
        text: &str,
        shown: &str,
        cx: &mut VisualTestContext,
    ) {
        device.write_all(b"\x1b[2J\x1b[H").unwrap();
        device.write_all(text.as_bytes()).unwrap();
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            let screen = workspace.read_with(cx, |workspace, cx| {
                workspace.active_view().unwrap().read(cx).screen()
            });
            if screen.lines[0] == shown {
                return;
            }
            let lines = &screen.lines;
            assert!(started.elapsed() < Duration::from_secs(20), "{lines:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn expect(device: &mut TcpStream, expected: &str) {
        let limit = Some(Duration::from_secs(20));
        device.set_read_timeout(limit).unwrap();
        let mut received = vec![0; expected.len()];
        device.read_exact(&mut received).unwrap();
        assert_eq!(String::from_utf8_lossy(&received), expected);
    }

    #[gpui::test]
    fn selecting_copies(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let mut device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        let text = "show version now";
        print(&workspace, &mut device, text, text, cx);

        let left = MouseButton::Left;
        click(cx, left, Modifiers::none(), 2);
        wait_for_clipboard(cx, "show");
        click(cx, left, Modifiers::none(), 3);
        wait_for_clipboard(cx, text);
        // Dragging selects up to the mouse, and a click alone copies nothing.
        set_clipboard(cx, "before");
        click(cx, left, Modifiers::none(), 1);
        let end = first_cell() + point(px(600.), px(0.));
        cx.simulate_mouse_down(first_cell(), left, Modifiers::none());
        cx.simulate_mouse_move(end, left, Modifiers::none());
        cx.run_until_parked();
        wait_for_clipboard(cx, "before");
        cx.simulate_mouse_up(end, left, Modifiers::none());
        wait_for_clipboard(cx, text);

        // A program that wants the mouse gets it, unless Shift is held.
        print(&workspace, &mut device, "\x1b[?1000;1006hmenu", "menu", cx);
        click(cx, left, Modifiers::none(), 2);
        expect(&mut device, "\x1b[<0;1;1M\x1b[<0;1;1m");
        click(cx, left, Modifiers::shift(), 2);
        wait_for_clipboard(cx, "menu");
    }

    #[gpui::test]
    fn several_lines_are_shown_before_they_are_pasted(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let mut device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        let keys = match cfg!(target_os = "macos") {
            true => "cmd-v",
            false => "ctrl-shift-v",
        };

        set_clipboard(cx, "one line");
        cx.simulate_keystrokes(keys);
        expect(&mut device, "one line");
        click(cx, MouseButton::Right, Modifiers::none(), 1);
        expect(&mut device, "one line");

        // Cancelled, then pasted.
        set_clipboard(cx, "first\r\nsecond\n");
        cx.simulate_keystrokes(keys);
        cx.simulate_keystrokes("escape");
        cx.simulate_input("typed");
        expect(&mut device, "typed");
        cx.simulate_keystrokes(keys);
        cx.simulate_keystrokes("enter");
        expect(&mut device, "first\rsecond\r");
        cx.simulate_input("typed");
        expect(&mut device, "typed");

        // Now with the check box for prompts, which comes after the text and the two delays.
        cx.simulate_keystrokes(keys);
        for _ in 0..4 {
            cx.update(|window, cx| window.focus_next(cx));
            cx.run_until_parked();
        }
        cx.simulate_keystrokes("space");
        let keystroke = gpui::Keystroke::parse("space").unwrap();
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        let paste = match cfg!(target_os = "macos") {
            true => "cmd-enter",
            false => "ctrl-enter",
        };
        cx.simulate_keystrokes(paste);
        expect(&mut device, "first\r");
        device
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let mut early = [0];
        assert!(device.read(&mut early).is_err(), "sent early: {early:?}");
        device.write_all(b"\r\nr1# ").unwrap();
        expect(&mut device, "second\r");
    }

    /// Picks a file from the menu.
    fn send_file(path: &std::path::Path, cx: &mut VisualTestContext) {
        let width = cx.update(|window, _| window.viewport_size().width);
        let menu = point(width - px(15.), TITLE_BAR_HEIGHT + TAB_BAR_HEIGHT / 2.);
        cx.simulate_click(menu, Modifiers::none());
        cx.simulate_keystrokes("up up enter");
        cx.simulate_path_prompt_response(|_| Some(vec![path.into()]));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_text_file_is_shown_and_then_typed(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        cx.update(|_, cx| preferences::change(|settings| settings.paste.line_delay_ms = 10, cx));
        let mut device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        // The program would like to be told about pastes.
        print(&workspace, &mut device, "\x1b[?2004h$ ", "$", cx);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("router.cfg");
        let lines = 20;
        let config: String = (0..lines).map(|i| format!("vlan {i}\r\n")).collect();
        std::fs::write(&file, &config).unwrap();

        // Cancelled, then sent.
        send_file(&file, cx);
        cx.simulate_keystrokes("escape");
        cx.simulate_input("typed");
        expect(&mut device, "typed");
        send_file(&file, cx);
        let started = Instant::now();
        cx.simulate_keystrokes("enter");
        expect(&mut device, &config.replace("\r\n", "\r"));
        assert!(started.elapsed() >= Duration::from_millis(10 * (lines - 1)));

        // One line is shown too, because the file could be the wrong one.
        std::fs::write(&file, "reload").unwrap();
        send_file(&file, cx);
        cx.simulate_keystrokes("escape");
        cx.simulate_input("typed");
        expect(&mut device, "typed");

        // A form that covers the terminal makes room for it.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.toggle_forward_form(window, cx);
            workspace.send_text_file(window, cx);
        });
        assert!(workspace.read_with(cx, |workspace, _| workspace.forward_form.is_none()));
        cx.simulate_path_prompt_response(|_| Some(vec![file]));
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        expect(&mut device, "reload");
    }

    #[gpui::test]
    fn a_text_file_waits_for_its_own_tab(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let mut first = connect(&workspace, cx);
        let mut second = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected; 2], cx);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("router.cfg");
        std::fs::write(&file, "vlan 1\n").unwrap();

        // The other tab comes to the front while the file picker is open.
        let view = workspace.read_with(cx, |workspace, _| workspace.tabs[1].view.clone());
        view.update_in(cx, |view, window, cx| view.choose_text_file(window, cx));
        cx.simulate_keystrokes("ctrl-tab");
        cx.simulate_path_prompt_response(|_| Some(vec![file]));
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        expect(&mut first, "\r");
        cx.simulate_keystrokes("ctrl-tab enter");
        expect(&mut second, "vlan 1\r");
    }

    /// Opens the menu beside the heading of the sessions and presses these keys.
    fn sessions_menu(keys: &str, cx: &mut VisualTestContext) {
        let width = cx.update(|_, cx| window_state::get(cx).sidebar_width);
        let menu = point(STRIP_WIDTH + px(width - 15.), TITLE_BAR_HEIGHT + px(12.));
        cx.simulate_click(menu, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn an_exported_folder_can_be_imported_again(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("Lab devices.toml");
        save_device("a", "lab-rtr", "192.0.2.1", cx);
        save_device("b", "other", "192.0.2.2", cx);

        // The second item exports everything.
        sessions_menu("down down enter", cx);
        cx.simulate_new_path_selection(|_| Some(file.clone()));
        cx.run_until_parked();

        // The first one imports. Escape changes nothing.
        let before = sessions(cx);
        for key in ["escape", "enter"] {
            sessions_menu("down enter", cx);
            cx.simulate_path_prompt_response(|_| Some(vec![file.clone()]));
            cx.run_until_parked();
            assert!(workspace.read_with(cx, |workspace, _| workspace.settings.is_some()));
            assert_eq!(sessions(cx), before);
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert!(workspace.read_with(cx, |workspace, _| workspace.settings.is_none()));
        }
        let after = sessions(cx);
        assert_eq!(after.sessions.len(), 4);
        // It is named after the file.
        assert_eq!(after.folders[0].name, "Lab devices");
        assert_eq!(after.count_in(&after.folders[0].id), 2);

        // Again, there is nothing to add, so Enter does nothing.
        sessions_menu("down enter", cx);
        cx.simulate_path_prompt_response(|_| Some(vec![file.clone()]));
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert!(workspace.read_with(cx, |workspace, _| workspace.settings.is_some()));
        assert_eq!(sessions(cx), after);
        cx.simulate_keystrokes("escape");
    }

    #[gpui::test]
    fn a_file_that_cannot_be_imported_changes_nothing(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("notes.csv");
        for text in ["", "one,two\nthree,four\n"] {
            std::fs::write(&file, text).unwrap();
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.import(file.clone(), None, window, cx);
            });
            cx.run_until_parked();
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert_eq!(sessions(cx), settings::Sessions::default());
            assert!(workspace.read_with(cx, |workspace, _| workspace.settings.is_some()));
        }
        // The settings take the place of an import, and close from there.
        cx.dispatch_action(OpenSettings);
        assert!(workspace.read_with(cx, |workspace, _| workspace.settings.is_some()));
        cx.dispatch_action(OpenSettings);
        assert!(workspace.read_with(cx, |workspace, _| workspace.settings.is_none()));
    }

    /// Waits for the screen of the tab in use.
    #[track_caller]
    fn wait_for_screen(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        matches: impl Fn(&engine::Screen) -> bool,
    ) {
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            let screen = workspace.read_with(cx, |workspace, cx| {
                workspace.active_view().unwrap().read(cx).screen()
            });
            if matches(&screen) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{:?}, {:?}",
                screen.selection,
                screen.matches
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn find_takes_the_keyboard_and_gives_it_back(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        // Without a tab there is nothing to search.
        cx.simulate_keystrokes(FIND_KEYS);
        let mut device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        let text = "link up\r\nlink down\r\n";
        print(&workspace, &mut device, text, "link up", cx);

        // Which line has the current match, with both marked.
        let current = |line: &'static str| {
            move |screen: &engine::Screen| {
                let row = screen.selection.iter().position(|row| !row.is_empty());
                screen.matches.iter().flatten().count() == 2
                    && row.is_some_and(|row| screen.lines[row] == line)
            }
        };
        cx.simulate_keystrokes(FIND_KEYS);
        cx.simulate_input("LINK");
        wait_for_screen(&workspace, cx, current("link down"));
        cx.simulate_keystrokes("enter");
        wait_for_screen(&workspace, cx, current("link up"));
        cx.simulate_keystrokes("shift-enter");
        wait_for_screen(&workspace, cx, current("link down"));

        // A click in the box isn't one in the terminal below it.
        let width = cx.update(|window, _| window.viewport_size().width);
        let input = point(width - px(300.), first_cell().y);
        cx.simulate_click(input, Modifiers::none());
        cx.simulate_keystrokes("enter");
        wait_for_screen(&workspace, cx, current("link up"));

        // The match stays selected, to copy it.
        cx.simulate_keystrokes("escape");
        wait_for_screen(&workspace, cx, |screen| {
            screen.matches.is_empty() && !screen.selection.is_empty()
        });
        cx.simulate_input("k");
        expect(&mut device, "k");

        // The next search starts with the last text, which typing replaces.
        cx.simulate_keystrokes(FIND_KEYS);
        wait_for_screen(&workspace, cx, |s| s.matches.iter().flatten().count() == 2);
        cx.simulate_input("down");
        wait_for_screen(&workspace, cx, |s| s.matches.iter().flatten().count() == 1);
    }

    #[gpui::test]
    fn clearing_works_from_the_menu_and_by_key(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let mut device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        let text = "one\r\ntwo\r\n$ ";
        print(&workspace, &mut device, text, "one", cx);
        cx.simulate_keystrokes(CLEAR_SCREEN_KEYS);
        wait_for_screen(&workspace, cx, |s| {
            s.lines[0] == "$" && s.history_lines >= 2
        });

        // The third item is "Clear scrollback".
        let width = cx.update(|window, _| window.viewport_size().width);
        let menu = point(width - px(15.), TITLE_BAR_HEIGHT + TAB_BAR_HEIGHT / 2.);
        cx.simulate_click(menu, Modifiers::none());
        cx.simulate_keystrokes("down down down enter");
        wait_for_screen(&workspace, cx, |s| {
            s.lines[0] == "$" && s.history_lines == 0
        });
        cx.simulate_input("k");
        expect(&mut device, "k");

        // Finding from the menu leaves the keyboard in the box.
        cx.simulate_click(menu, Modifiers::none());
        cx.simulate_keystrokes("down enter");
        cx.simulate_input("$");
        wait_for_screen(&workspace, cx, |s| s.matches.iter().flatten().count() == 1);
    }

    #[gpui::test]
    fn links_and_searches_open_in_the_browser(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let mut device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        // Also where a program uses the mouse.
        let text = "https://example.com/a?b=c d";
        let output = format!("\x1b[?1000;1006h{text}");
        print(&workspace, &mut device, &output, text, cx);
        let main = cx.update(|_, cx| Modifiers::secondary_key(cx));
        click(cx, MouseButton::Left, Modifiers::none(), 1);
        expect(&mut device, "\x1b[<0;1;1M\x1b[<0;1;1m");
        assert_eq!(cx.opened_url(), None);
        click(cx, MouseButton::Left, main, 1);
        assert_eq!(cx.opened_url().unwrap(), "https://example.com/a?b=c");
        // Letting go somewhere else opens nothing, and the device hears nothing of it.
        device
            .write_all(b"\x1b]8;;https://b.com\x07b\x1b]8;;\x07")
            .unwrap();
        wait_for_screen(&workspace, cx, |screen| screen.links.len() == 2);
        cx.simulate_mouse_down(first_cell(), MouseButton::Left, main);
        let end = first_cell() + point(px(400.), px(0.));
        cx.simulate_mouse_up(end, MouseButton::Left, main);
        assert_eq!(cx.opened_url().unwrap(), "https://example.com/a?b=c");
        cx.simulate_input("k");
        expect(&mut device, "k");

        print(
            &workspace,
            &mut device,
            "\x1b[?1000l50% up\r\n",
            "50% up",
            cx,
        );
        click(cx, MouseButton::Left, Modifiers::none(), 3);
        wait_for_screen(&workspace, cx, |screen| !screen.selection.is_empty());
        cx.dispatch_action(SearchWeb);
        let started = Instant::now();
        let expected = "https://www.google.com/search?q=50%25%20up";
        while cx.opened_url().as_deref() != Some(expected) {
            assert!(started.elapsed() < Duration::from_secs(20), "no search");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn highlights_follow_the_settings(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let mut device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        print(&workspace, &mut device, "is down", "is down", cx);
        let toggle = |cx: &mut VisualTestContext| {
            let list = settings::STARTER_LISTS[0].to_owned();
            cx.update(|_, cx| preferences::toggle_highlights(list, cx));
        };
        // Off, and on again.
        toggle(cx);
        wait_for_screen(&workspace, cx, |screen| screen.runs[0].len() == 1);
        toggle(cx);
        wait_for_screen(&workspace, cx, |screen| screen.runs[0].len() == 2);
    }
}
