//! The window: the title bar, the sidebar, the tab groups with their sessions, and the status bar.

pub mod actions;
mod commands;
mod menus;
mod send_targets;
mod status_bar;
mod tab_groups;

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;

use engine::IdleText;
use gpui::{
    AnyElement, App, AppContext as _, Axis, Context, CursorStyle, Div, DragMoveEvent, Entity,
    EntityId, ExternalPaths, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, ParentElement as _, Pixels, PlatformInput, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, WindowDecorations,
    WindowOptions, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::base::Placement;
use gpui_kit::base::dock::{
    DockArea, DockEvent, DockPlacement, InsertTarget, NodeId, PaneRef, PanelId,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, TitleBar,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, InputState},
};
use settings::Template;

use crate::button_bar::{self, ButtonBar};
use crate::button_form::ButtonForm;
use crate::command_list::CommandList;
use crate::command_window::{self, CommandWindow};
use crate::connect_bar::{ConnectBar, ConnectBarEvent};
use crate::connection::Connection;
use crate::credentials_panel::CredentialsPanel;
use crate::files_panel::{FileBrowser, NoFiles};
use crate::form_values::Editing;
use crate::forwards::{ForwardForm, ForwardFormEvent, ForwardList};
use crate::import_panel::{ImportEvent, ImportPanel};
use crate::library::{self, Library};
use crate::logins::{self, Logins};
use crate::opening::Opening;
use crate::panel::{small_button, strip};
use crate::preferences::{self, Preferences};
use crate::quick_connect::{QuickConnect, QuickConnectEvent};
use crate::saved::{self, Saved};
use crate::saved_output::OutputSaver;
use crate::session_tree::{SessionTree, TreeEvent};
use crate::session_view::{SessionView, Used};
use crate::settings_panel::{Dismiss, SettingsPanel};
use crate::sidebar::{self, Section, header_button, sidebar};
use crate::template_list::{TemplateList, TemplateListEvent};
use crate::terminal_view::grid_size;
use crate::theme::{self, TEXT_SIZE};
use crate::window_state::{self, WindowState};
use actions::{AppAction, Run, live, shortcut};
use menus::{MenuBar, SystemMenus};
use tab_groups::TabGroups;

/// For key bindings.
pub const CONTEXT: &str = "Workspace";

pub const TITLE_BAR_HEIGHT: Pixels = px(30.);
pub const STRIP_WIDTH: Pixels = px(36.);
const NARROWEST_SIDEBAR: f32 = 120.;
const WIDEST_SIDEBAR: f32 = 600.;
/// What is left for the terminals when a wide sidebar meets a narrow window.
const NARROWEST_TERMINALS: f32 = 200.;

pub fn init(cx: &mut App) {
    actions::init(cx);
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
    _events: [Subscription; 2],
}

/// A tab group, as it is on screen.
struct Group {
    node: NodeId,
    tabs: Vec<Entity<SessionView>>,
    /// Which of them it shows.
    shown: usize,
}

/// Where a new tab goes.
enum Place {
    /// The end of the group in use.
    End,
    /// The same group as this tab.
    After(Entity<SessionView>),
    /// A new group beside the one of this tab.
    Beside(Entity<SessionView>, Axis),
}

/// Waits for a yes.
struct Question {
    action: AppAction,
    tabs: Vec<Entity<SessionView>>,
    text: String,
    button: &'static str,
    focus: FocusHandle,
}

struct Renaming {
    tab: Entity<SessionView>,
    input: Entity<InputState>,
    _events: Subscription,
}

/// What the icons at the bottom of the strip open.
#[derive(Clone)]
enum Panel {
    Settings(Entity<SettingsPanel>),
    Import(Entity<ImportPanel>),
    Credentials(Entity<CredentialsPanel>),
    Buttons(Entity<ButtonForm>),
}

pub struct Workspace {
    /// Holds the tab groups and how they share the space. It knows each tab as a panel.
    dock: Entity<DockArea>,
    /// In the order that they were opened.
    tabs: Vec<Tab>,
    /// The tab in use. There is one if there are any tabs, and its group shows it.
    current: Option<Entity<SessionView>>,
    quick_connect: Option<(Entity<QuickConnect>, Subscription)>,
    /// Only one of Quick Connect, this, the form below and the question is open.
    settings: Option<(Panel, Subscription)>,
    forward_form: Option<(Entity<ForwardForm>, Subscription)>,
    question: Option<Question>,
    renaming: Option<Renaming>,
    sessions: Entity<SessionTree>,
    templates: Entity<TemplateList>,
    forwards: Entity<ForwardList>,
    commands: Entity<CommandList>,
    button_bar: Entity<ButtonBar>,
    connect_bar: Entity<ConnectBar>,
    command_window: Entity<CommandWindow>,
    /// For a tab without files beside it.
    no_files: Entity<NoFiles>,
    saver: Entity<OutputSaver>,
    menu_bar: Entity<MenuBar>,
    system_menus: Option<SystemMenus>,
    /// Hides everything else that can be hidden, until it is turned off or the window closes.
    only_terminals: bool,
    /// The tab whose menu was opened last, until the mouse comes back to it. Its tooltip would cover
    /// the menu.
    menu_tab: Option<EntityId>,
    /// How far the tabs of each group are scrolled.
    tab_scrolls: HashMap<NodeId, ScrollHandle>,
    /// Has the keyboard when nothing else does, so that shortcuts work.
    focus: FocusHandle,
    window_title: String,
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
        cx.observe_global::<Library>(|_, cx| cx.notify()).detach();
        cx.observe_global::<WindowState>(|_, cx| cx.notify())
            .detach();
        // The user may come back from changing a file in an editor.
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                preferences::reload(cx);
                saved::reload(cx);
                logins::reload(cx);
                library::reload(cx);
            }
        })
        .detach();
        let sessions = cx.new(|cx| SessionTree::new(window, cx));
        cx.subscribe_in(&sessions, window, Self::tree_event)
            .detach();
        let templates = cx.new(TemplateList::new);
        cx.subscribe_in(&templates, window, Self::template_event)
            .detach();
        let saver = cx.new(|_| OutputSaver::default());
        // The status bar makes room for it.
        cx.observe(&saver, |_, _, cx| cx.notify()).detach();
        let keys = shortcut(AppAction::ConnectBar).unwrap_or_default();
        let connect_bar = cx.new(|cx| ConnectBar::new(sessions.clone(), keys, window, cx));
        cx.subscribe_in(&connect_bar, window, Self::connect_bar_event)
            .detach();
        let command_window = Self::new_command_window(window, cx);
        let look = Rc::new(TabGroups::new(cx.weak_entity()));
        let dock = cx.new(|cx| DockArea::new("terminals", None, window, cx).with_renderer(look));
        cx.subscribe_in(&dock, window, |this, _, event, window, cx| {
            if let DockEvent::LayoutChanged = event {
                this.layout_changed(window, cx);
            }
        })
        .detach();
        status_bar::tick(window, cx);
        let workspace = cx.weak_entity();
        Self {
            dock,
            sessions,
            templates,
            tabs: vec![],
            current: None,
            quick_connect: None,
            settings: None,
            forward_form: None,
            forwards: cx.new(|_| ForwardList::new()),
            commands: cx.new(|cx| CommandList::new(workspace.clone(), window, cx)),
            button_bar: cx.new(|_| ButtonBar::new(workspace.clone())),
            connect_bar,
            command_window,
            no_files: cx.new(|_| NoFiles { why: "" }),
            saver,
            question: None,
            renaming: None,
            menu_bar: cx.new(|_| MenuBar::new(workspace)),
            system_menus: None,
            only_terminals: false,
            menu_tab: None,
            tab_scrolls: HashMap::new(),
            focus,
            window_title: String::new(),
        }
    }

    pub fn active_view(&self) -> Option<&Entity<SessionView>> {
        self.current.as_ref()
    }

    /// From left to right and from top to bottom.
    fn groups(&self, cx: &App) -> Vec<Group> {
        let mut groups = vec![];
        let Some(layout) = self.dock.read(cx).layout(DockPlacement::Center) else {
            return groups;
        };
        layout.root().walk(&mut |node| {
            if let PaneRef::Tabs { panels, active_ix } = node.kind() {
                let view = |panel: &PanelId| {
                    let tab = self.tabs.iter().find(|tab| panel_id(&tab.view) == *panel);
                    tab.map(|tab| tab.view.clone())
                };
                groups.push(Group {
                    node: node.id(),
                    tabs: panels.iter().filter_map(view).collect(),
                    shown: active_ix,
                });
            }
        });
        groups
    }

    fn group_of(&self, tab: Option<&Entity<SessionView>>, cx: &App) -> Option<Group> {
        let tab = tab?;
        let mut groups = self.groups(cx).into_iter();
        groups.find(|group| group.tabs.contains(tab))
    }

    /// Opens a connection in a new tab at the end, and shows it.
    pub fn open(
        &mut self,
        connection: Connection,
        idle_text: Option<IdleText>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        let opening = Opening::plain(connection, idle_text);
        self.open_tab(opening, Place::End, window, cx)
    }

    fn open_tab(
        &mut self,
        opening: Opening,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        let settings = (cx.global::<Preferences>()).for_session(&opening.settings);
        let area = self.active_view().and_then(|view| view.read(cx).area(cx));
        let area = area.unwrap_or_else(|| {
            let mut area = window.viewport_size();
            area.width -= self.shown_sidebar(window, cx).unwrap_or_default();
            area.height -= TITLE_BAR_HEIGHT + tab_groups::BAR_HEIGHT;
            if !self.only_terminals {
                area.width -= STRIP_WIDTH;
                area.height -= status_bar::HEIGHT;
            }
            if self.shows_button_bar(cx) {
                area.height -= button_bar::height(cx);
            }
            if self.shows_command_window(cx) {
                area.height -= command_window::HEIGHT;
            }
            area
        });
        let mut grid = grid_size(area, &settings, window, cx);
        match place {
            Place::Beside(_, Axis::Horizontal) => grid.columns = (grid.columns / 2).max(1),
            Place::Beside(_, Axis::Vertical) => grid.rows = (grid.rows / 2).max(1),
            _ => {}
        }
        // The new one takes the keyboard as soon as it is made.
        self.leave_current(window, cx);
        let opened = SessionView::open(opening, grid, window, cx);
        let view = match opened {
            Ok(view) => view,
            Err(error) => {
                self.enter_current(window, cx);
                return Err(error);
            }
        };
        let events = [
            cx.observe(&view, |_, _, cx| cx.notify()),
            cx.subscribe_in(&view, window, |this, view, _: &Used, window, cx| {
                this.use_tab(view, window, cx);
            }),
        ];
        self.tabs.push(Tab {
            view: view.clone(),
            _events: events,
        });
        self.place(&view, place, window, cx);
        self.current = Some(view.clone());
        self.scroll_to(&view, cx);
        cx.notify();
        Ok(())
    }

    /// Puts a new tab into the dock, which would otherwise add it to the first group.
    fn place(
        &self,
        view: &Entity<SessionView>,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (beside, place) = match place {
            Place::End => (self.current.clone(), None),
            Place::After(tab) => (Some(tab), None),
            Place::Beside(tab, axis) => (Some(tab), Some(placement(axis))),
        };
        let home = self.group_of(beside.as_ref(), cx);
        let shown: Vec<_> = (self.groups(cx).iter())
            .map(|group| (group.node, panel_id(&group.tabs[group.shown])))
            .collect();
        self.dock.update(cx, |dock, cx| {
            dock.add_panel(view.clone(), DockPlacement::Center, None, window, cx);
            let Some(Group { node, .. }) = home else {
                return;
            };
            let target = match place {
                None => InsertTarget::Tabs {
                    node,
                    ix: None,
                    activate: true,
                },
                Some(placement) => InsertTarget::Split {
                    node,
                    placement,
                    size: None,
                },
            };
            dock.move_panel(panel_id(view), target, window, cx);
            // The group that it was added to first shows its own tab again.
            for (group, panel) in shown {
                if place.is_some() || group != node {
                    dock.select_panel(panel, window, cx);
                }
            }
        });
    }

    /// Opens another tab to the same device.
    fn clone_tab(
        &mut self,
        view: &Entity<SessionView>,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opened = view.read(cx).opening(cx).and_then(|opening| {
            self.open_tab(opening, place, window, cx)
                .map_err(|error| error.to_string())
        });
        if let Err(error) = opened {
            let name = view.read(cx).name();
            saved::show_problem(format!("Could not open \"{name}\" again. {error}"), cx);
        }
    }

    /// Moves a tab into a new group beside its own. The only tab of a group stays, and a second
    /// one to the same device is opened.
    fn split(
        &mut self,
        view: &Entity<SessionView>,
        axis: Axis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(group) = self.group_of(Some(view), cx) else {
            return;
        };
        if group.tabs.len() == 1 {
            self.clone_tab(view, Place::Beside(view.clone(), axis), window, cx);
            return;
        }
        self.dock.update(cx, |dock, cx| {
            dock.split_at(group.node, panel_id(view), placement(axis), window, cx);
        });
        self.select(view, window, cx);
    }

    /// Tabs were added, moved, closed or selected.
    fn layout_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let groups = self.groups(cx);
        for group in &groups {
            for (place, tab) in group.tabs.iter().enumerate() {
                let on_screen = place == group.shown;
                tab.update(cx, |view, cx| view.set_on_screen(on_screen, window, cx));
            }
        }
        (self.tab_scrolls).retain(|node, _| groups.iter().any(|group| group.node == *node));
        cx.notify();
    }

    fn open_saved(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let sessions = cx.global::<Saved>().sessions().clone();
        let Some(session) = sessions.session(id) else {
            return;
        };
        let opened = Opening::saved(session, &sessions).and_then(|opening| {
            self.open_tab(opening, Place::End, window, cx)
                .map_err(|error| error.to_string())
        });
        match opened {
            Ok(()) => {
                self.uncover();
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
            TreeEvent::ConnectLike(template) => {
                self.open_quick_connect(Some((**template).clone()), "", window, cx);
            }
            TreeEvent::Leave => self.enter_current(window, cx),
        }
    }

    fn template_event(
        &mut self,
        _: &Entity<TemplateList>,
        event: &TemplateListEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TemplateListEvent::Use(template) => {
                self.open_quick_connect(Some((**template).clone()), "", window, cx);
            }
            TemplateListEvent::Edit(what) => self.edit(what.clone(), window, cx),
            TemplateListEvent::Leave => self.enter_current(window, cx),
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
            ConnectBarEvent::Connect(opening) => {
                match self.open_tab((**opening).clone(), Place::End, window, cx) {
                    Ok(()) => self.uncover(),
                    Err(error) => saved::show_problem(format!("Could not connect. {error}"), cx),
                }
            }
            ConnectBarEvent::QuickConnect(address) => {
                self.open_quick_connect(None, address, window, cx);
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
            None => self.enter_current(window, cx),
        }
    }

    /// The list would cover them. A session that is being edited stays.
    fn close_forms(&mut self, cx: &App) -> bool {
        let edits =
            |(form, _): &mut (Entity<QuickConnect>, Subscription)| form.read(cx).is_editing();
        let edited = self.quick_connect.take_if(edits);
        let covered = self.is_covered();
        self.uncover();
        self.quick_connect = edited;
        covered
    }

    fn go_to_connect_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_forms(cx);
        self.leave_current(window, cx);
        (self.connect_bar).update(cx, |bar, cx| bar.focus(window, cx));
    }

    /// From the shortcut, which gives the keyboard back when it is already there.
    fn toggle_connect_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.connect_bar.read(cx).has_keyboard(window, cx) {
            true => self.leave_connect_bar(window, cx),
            false => self.go_to_connect_bar(window, cx),
        }
    }

    /// The sidebar's width, unless it is hidden.
    fn shown_sidebar(&self, window: &Window, cx: &App) -> Option<Pixels> {
        let state = window_state::get(cx);
        let room = f32::from(window.viewport_size().width - STRIP_WIDTH) - NARROWEST_TERMINALS;
        let widest = room.clamp(NARROWEST_SIDEBAR, WIDEST_SIDEBAR);
        self.shows_sidebar(cx)
            .then(|| px(state.sidebar_width.clamp(NARROWEST_SIDEBAR, widest)))
    }

    fn shows_sidebar(&self, cx: &App) -> bool {
        window_state::get(cx).sidebar && !self.only_terminals
    }

    fn shows_files(&self, cx: &App) -> bool {
        self.shows_sidebar(cx) && sidebar::is_open(FileBrowser::NAME, cx)
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let show = !self.shows_sidebar(cx);
        if show {
            self.only_terminals = false;
        }
        window_state::change(|state| state.sidebar = show, cx);
        // What had the keyboard may be gone.
        if !show {
            self.enter_current(window, cx);
        }
        cx.notify();
    }

    fn toggle_only_terminals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.only_terminals ^= true;
        if self.only_terminals {
            self.enter_current(window, cx);
        }
        cx.notify();
    }

    pub fn find_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.uncover();
        self.leave_current(window, cx);
        self.only_terminals = false;
        window_state::change(|state| state.sidebar = true, cx);
        sidebar::set_open(SessionTree::NAME, true, cx);
        (self.sessions).update(cx, |sessions, cx| sessions.focus_filter(window, cx));
        cx.notify();
    }

    /// Whether something in front of the terminals has the keyboard.
    fn is_covered(&self) -> bool {
        self.quick_connect.is_some()
            || self.settings.is_some()
            || self.forward_form.is_some()
            || self.question.is_some()
    }

    fn uncover(&mut self) {
        self.quick_connect = None;
        self.settings = None;
        self.forward_form = None;
        self.question = None;
    }

    /// Something else gets the keyboard.
    fn leave_current(&self, window: &Window, cx: &mut App) {
        if let Some(view) = &self.current {
            view.update(cx, |view, cx| view.leave(window, cx));
        }
    }

    /// Gives the keyboard to the tab in use, unless something covers it.
    fn enter_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_covered() {
            return;
        }
        match self.current.clone() {
            Some(view) => {
                self.scroll_to(&view, cx);
                view.update(cx, |view, cx| view.enter(window, cx));
            }
            None => self.focus.focus(window, cx),
        }
        cx.notify();
    }

    /// The user did something in this tab, which its group shows.
    fn use_tab(&mut self, view: &Entity<SessionView>, window: &mut Window, cx: &mut Context<Self>) {
        // It can have been closed since.
        if !self.tabs.iter().any(|tab| tab.view == *view) {
            return;
        }
        if self.current.as_ref() != Some(view) {
            self.leave_current(window, cx);
            self.current = Some(view.clone());
            // It belongs to its tab.
            self.forward_form = None;
            cx.notify();
        }
        view.update(cx, |view, cx| view.enter(window, cx));
    }

    /// Shows a tab and gives it the keyboard.
    pub(super) fn select(
        &mut self,
        view: &Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.current.as_ref() != Some(view) {
            self.leave_current(window, cx);
            self.current = Some(view.clone());
            self.uncover();
        }
        (self.dock).update(cx, |dock, cx| {
            dock.select_panel(panel_id(view), window, cx);
        });
        self.enter_current(window, cx);
    }

    /// Goes to a tab this far to the right in the group in use, or to the left.
    fn select_next(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(group) = self.group_of(self.current.as_ref(), cx) {
            let next = (group.shown as isize + step).rem_euclid(group.tabs.len() as isize);
            self.select(&group.tabs[next as usize], window, cx);
        }
    }

    fn next_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let groups = self.groups(cx);
        let uses =
            |group: &Group| (self.current.as_ref()).is_some_and(|tab| group.tabs.contains(tab));
        if let Some(place) = groups.iter().position(uses) {
            let next = &groups[(place + 1) % groups.len()];
            self.select(&next.tabs[next.shown], window, cx);
        }
    }

    /// The sessions end with their tabs.
    fn close(&mut self, tabs: &[Entity<SessionView>], window: &mut Window, cx: &mut Context<Self>) {
        let before = self.groups(cx);
        let home = (before.iter())
            .position(|group| (self.current.as_ref()).is_some_and(|tab| group.tabs.contains(tab)));
        self.tabs.retain(|tab| !tabs.contains(&tab.view));
        self.dock.update(cx, |dock, cx| {
            for tab in tabs {
                dock.remove_panel(tab.clone(), window, cx);
            }
        });
        let gone = |tab: &Entity<SessionView>| tabs.contains(tab);
        if self.current.as_ref().is_some_and(gone) {
            // The group stays in use if it has a tab left, then the nearest one before it.
            let home = home.unwrap_or_default();
            let after = self.groups(cx);
            let near = before[..=home].iter().rev().chain(&before[home + 1..]);
            let next = (near.filter_map(|group| after.iter().find(|left| left.node == group.node)))
                .next()
                .map(|group| group.tabs[group.shown].clone());
            self.current = next;
            self.forward_form = None;
            self.enter_current(window, cx);
        }
        cx.notify();
    }

    fn scroll_to(&mut self, view: &Entity<SessionView>, cx: &App) {
        if let Some(group) = self.group_of(Some(view), cx)
            && let Some(place) = group.tabs.iter().position(|tab| tab == view)
        {
            let scroll = self.tab_scrolls.entry(group.node).or_default();
            scroll.scroll_to_item(place);
        }
    }

    /// Lets the user type another name in the tab.
    fn rename_tab(
        &mut self,
        tab: Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(&tab, window, cx);
        self.leave_current(window, cx);
        let name = tab.read(cx).name().to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.finish_renaming(cx);
                this.enter_current(window, cx);
            }
            InputEvent::Blur => this.finish_renaming(cx),
            _ => {}
        });
        self.renaming = Some(Renaming {
            tab,
            input,
            _events: events,
        });
        cx.notify();
    }

    fn finish_renaming(&mut self, cx: &mut Context<Self>) {
        if let Some(Renaming { tab, input, .. }) = self.renaming.take() {
            let name = input.read(cx).value().trim().to_owned();
            if !name.is_empty() && name != tab.read(cx).name() {
                tab.update(cx, |view, cx| view.rename(name, cx));
            }
            cx.notify();
        }
    }

    /// Asks before an action on several tabs, of which some are live.
    fn ask(
        &mut self,
        action: AppAction,
        tabs: Vec<Entity<SessionView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live = live(&tabs, cx);
        let (text, button) = match action {
            AppAction::Disconnect(_) => (
                format!("Disconnect {live} sessions? Their tabs stay open."),
                "Disconnect",
            ),
            _ => {
                let ends = match live {
                    1 => "1 session that is still connected ends".to_owned(),
                    live => format!("{live} sessions that are still connected end"),
                };
                (
                    format!("Close {} tabs? {ends} with them.", tabs.len()),
                    "Close",
                )
            }
        };
        self.leave_current(window, cx);
        self.uncover();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.question = Some(Question {
            action,
            tabs,
            text,
            button,
            focus,
        });
        cx.notify();
    }

    fn answer(&mut self, yes: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut question) = self.question.take() else {
            return;
        };
        if yes {
            let is_open =
                |view: &Entity<SessionView>| self.tabs.iter().any(|tab| tab.view == *view);
            question.tabs.retain(is_open);
            self.run_on(question.action, &question.tabs, window, cx);
        }
        self.enter_current(window, cx);
    }

    fn question(&self, cx: &mut Context<Self>) -> Option<Div> {
        let question = self.question.as_ref()?;
        let yes = small_button("yes", question.button)
            .danger()
            .on_click(cx.listener(|this, _, window, cx| this.answer(true, window, cx)));
        let no = small_button("no", "Cancel")
            .on_click(cx.listener(|this, _, window, cx| this.answer(false, window, cx)));
        let theme = cx.theme();
        let question = div()
            .track_focus(&question.focus)
            .occlude()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.input)
            .child(question.text.clone())
            .child(div().flex().justify_end().gap_2().child(yes).child(no))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let yes = match event.keystroke.key.as_str() {
                    "enter" => true,
                    "escape" => false,
                    _ => return,
                };
                cx.stop_propagation();
                this.answer(yes, window, cx);
            }));
        Some(question)
    }

    pub fn toggle_quick_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_connect.is_some() {
            self.close_quick_connect(window, cx);
        } else {
            self.open_quick_connect(None, "", window, cx);
        }
    }

    /// Without a template, it starts with the default one.
    fn open_quick_connect(
        &mut self,
        template: Option<Template>,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.make_room(window, cx);
        let template =
            template.unwrap_or_else(|| cx.global::<Saved>().sessions().default_template());
        let form = cx.new(|cx| QuickConnect::new(template, address, window, cx));
        self.show_form(form, window, cx);
    }

    /// For a form or a panel, which covers the terminal. Only one is open.
    fn make_room(&mut self, window: &Window, cx: &mut App) {
        self.leave_current(window, cx);
        self.uncover();
    }

    fn edit(&mut self, what: Editing, window: &mut Window, cx: &mut Context<Self>) {
        self.make_room(window, cx);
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
            QuickConnectEvent::Connect(opening) => {
                if let Some(session) = opening.saved.clone() {
                    let id = session.id.clone();
                    saved::change(move |all| all.put_session(session.clone()), cx);
                    (this.sessions).update(cx, |sessions, cx| sessions.reveal(&id, cx));
                }
                match this.open_tab((**opening).clone(), Place::End, window, cx) {
                    Ok(()) => this.quick_connect = None,
                    Err(error) => form.update(cx, |form, cx| form.fail(error.to_string(), cx)),
                }
            }
            QuickConnectEvent::Save(edit) => {
                let change = edit.clone();
                saved::change(move |all| change.apply(all), cx);
                this.close_quick_connect(window, cx);
                window_state::change(|state| state.sidebar = true, cx);
                if let Editing::Template { template, .. } = &edit.what {
                    sidebar::set_open(TemplateList::NAME, true, cx);
                    (this.templates).update(cx, |list, cx| list.select(&template.id, cx));
                } else if let Some(id) = edit.id() {
                    (this.sessions).update(cx, |sessions, cx| sessions.reveal(id, cx));
                }
            }
        });
        self.quick_connect = Some((form, events));
        cx.notify();
    }

    fn close_quick_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_connect = None;
        self.enter_current(window, cx);
    }

    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.settings, Some((Panel::Settings(_), _))) {
            self.close_settings(window, cx);
            return;
        }
        self.make_room(window, cx);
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
        self.make_room(window, cx);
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
        self.make_room(window, cx);
        let panel = cx.new(|cx| CredentialsPanel::new(window, cx));
        let dismissed = cx.subscribe_in(&panel, window, |this, _, _: &Dismiss, window, cx| {
            this.close_settings(window, cx);
        });
        self.settings = Some((Panel::Credentials(panel), dismissed));
        cx.notify();
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.enter_current(window, cx);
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
        self.make_room(window, cx);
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
        self.enter_current(window, cx);
    }

    fn find(&self, window: &mut Window, cx: &mut Context<Self>) {
        // What covers the terminal has the keyboard.
        if !self.is_covered()
            && let Some(view) = self.active_view()
        {
            view.clone()
                .update(cx, |view, cx| view.open_find(window, cx));
        }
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
        if let Some(problem) = library::problem(cx).cloned() {
            let open = small_button("open-commands-file", "Open commands file")
                .on_click(|_, _, cx| preferences::open_commands_file(cx));
            let dismiss = small_button("dismiss-commands", "Dismiss")
                .on_click(|_, _, cx| library::dismiss_problem(cx));
            strips.push(problem_strip(problem, open, dismiss, cx));
        }
        strips
    }

    /// The narrow strip at the left edge.
    fn icon_strip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown = self.shows_sidebar(cx);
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
            .tooltip(with_keys(
                "Sessions",
                AppAction::FindSession,
                " to find one",
            ))
            .accessibility_label("Sessions")
            .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)));
        let files_shown = self.shows_files(cx);
        let color = if files_shown { text } else { quiet };
        let files = button("files-icon", IconName::Folder.into(), color)
            .when(files_shown, |button| button.bg(gpui::white().opacity(0.07)))
            .tooltip("Files of the device")
            .accessibility_label("Files")
            .on_click(cx.listener(|this, _, window, cx| this.toggle_files(window, cx)));
        let commands_shown = self.shows_commands(cx);
        let color = if commands_shown { text } else { quiet };
        let commands = button(
            "commands-icon",
            gpui_kit::assets::IconName::SquareMenu,
            color,
        )
        .when(commands_shown, |button| {
            button.bg(gpui::white().opacity(0.07))
        })
        .tooltip("Saved commands")
        .accessibility_label("Saved commands")
        .on_click(cx.listener(|this, _, window, cx| this.toggle_commands(window, cx)));
        let credentials = button("credentials", gpui_kit::assets::IconName::KeyRound, quiet)
            .tooltip("Credentials")
            .accessibility_label("Credentials")
            .on_click(cx.listener(|this, _, window, cx| this.toggle_credentials(window, cx)));
        let settings = button("settings", IconName::Settings.into(), quiet)
            .tooltip(with_keys("Settings", AppAction::Settings, ""))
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
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(sessions)
                    .child(files)
                    .child(commands),
            )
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
        let shown = self.shows_files(cx);
        self.only_terminals = false;
        window_state::change(|state| state.sidebar = true, cx);
        sidebar::set_open(FileBrowser::NAME, !shown, cx);
        if self.is_covered() {
            return;
        }
        let files = (self.active_view()).and_then(|view| view.read(cx).files_beside().cloned());
        match files {
            Some(files) if !shown => {
                self.leave_current(window, cx);
                files.update(cx, |files, cx| files.focus(window, cx));
            }
            _ => self.enter_current(window, cx),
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
        let add = header_button("new-template", IconName::Plus, "New template").on_click(
            cx.listener(|this, _, _, cx| {
                (this.templates).update(cx, |templates, cx| templates.add(cx));
            }),
        );
        let templates = Section {
            name: TemplateList::NAME,
            buttons: vec![add.into_any_element()],
            body: self.templates.clone().into(),
            tall: false,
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
        let commands = Section {
            name: CommandList::NAME,
            buttons: (self.commands).update(cx, |commands, cx| commands.buttons(cx)),
            body: self.commands.clone().into(),
            tall: true,
        };
        let sections = sidebar(
            vec![
                sessions,
                templates,
                self.files_section(cx),
                forwards,
                commands,
            ],
            cx,
        );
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
        let menus = match cfg!(target_os = "macos") {
            // The system shows them at the top of the screen.
            true => div().text_color(quiet).child("Sabot"),
            false => div().child(self.menu_bar.clone()),
        };
        let button = |id, icon, action: AppAction| {
            let keys = shortcut(action).map_or(String::new(), |keys| format!(" ({keys})"));
            Button::new(id)
                .icon(Icon::new(icon).size(px(14.)))
                .ghost()
                .size(px(22.))
                .tab_stop(false)
                .tooltip(format!("{}{keys}", action.name()))
                .accessibility_label(action.name())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run(action, this.current.clone(), window, cx);
                }))
        };
        let layout = div()
            .flex()
            .flex_none()
            .gap_1()
            .px_1()
            .occlude()
            .child(button(
                "toggle-sidebar",
                IconName::PanelLeft,
                AppAction::ToggleSidebar,
            ))
            .child(button(
                "only-terminals",
                IconName::Maximize,
                AppAction::OnlyTerminals,
            ));
        let bar = TitleBar::new()
            .h(TITLE_BAR_HEIGHT)
            .bg(cx.theme().background)
            .text_size(TEXT_SIZE)
            .child(div().flex().flex_1().child(menus))
            .child(self.connect_bar.clone())
            .child(div().flex().flex_1().justify_end().child(layout));
        keeps_the_keyboard(div().flex_none().child(bar))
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
            .children(
                shortcut(AppAction::QuickConnect).map(|keys| format!("{keys} opens Quick Connect")),
            )
            .into_any_element()
    }
}

fn panel_id(view: &Entity<SessionView>) -> PanelId {
    PanelId::from(view.entity_id())
}

fn placement(axis: Axis) -> Placement {
    match axis {
        Axis::Horizontal => Placement::Right,
        Axis::Vertical => Placement::Bottom,
    }
}

/// A tooltip with an action's shortcut.
fn with_keys(text: &str, action: AppAction, after: &str) -> String {
    let keys = shortcut(action).unwrap_or_default();
    format!("{text} ({keys}{after})")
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

        if cfg!(target_os = "macos") && window.is_window_active() {
            let menus = SystemMenus::new(self, window, cx);
            if self.system_menus.as_ref() != Some(&menus) {
                menus.show(cx);
                self.system_menus = Some(menus);
            }
        }

        let content = match self.active_view() {
            Some(_) => self.dock.clone().into_any_element(),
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
            Panel::Buttons(form) => form.into_any_element(),
        });
        let forward = (self.forward_form.as_ref()).map(|(form, _)| form.clone().into_any_element());
        let question = self.question(cx).map(IntoElement::into_any_element);
        let overlay = form.or(panel).or(forward).or(question).map(|overlay| {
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
            .on_action(cx.listener(|this, Run(action): &Run, window, cx| {
                this.run(*action, this.current.clone(), window, cx);
            }))
            .capture_key_down(cx.listener(Self::command_key))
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
            .when(!self.only_terminals || !window.is_fullscreen(), |body| {
                body.child(self.title_bar(cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .when(!self.only_terminals, |body| body.child(self.icon_strip(cx)))
                    .children(self.sidebar(window, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().flex_1().min_h_0().bg(background).child(content))
                            .when(self.shows_button_bar(cx), |column| {
                                column.child(self.button_bar.clone())
                            })
                            .children(self.command_area(window, cx)),
                    )
                    .children(overlay),
            )
            .children(self.problems(cx))
            // It says where output was saved, also when everything else is hidden.
            .when(
                !self.only_terminals || !self.saver.read(cx).is_idle(),
                |body| body.child(self.status_bar(cx)),
            )
    }
}

#[cfg(test)]
pub mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    use engine::Clear;
    use gpui::{
        ClipboardItem, Modifiers, MouseDownEvent, MouseUpEvent, Point, TestAppContext,
        VisualTestContext, point,
    };

    use settings::SavedSession;

    use super::actions::{
        CLEAR_SCREEN_KEYS, CONNECT_KEYS, FIND_KEYS, FIND_SESSION_KEYS, QUICK_CONNECT_KEYS, Tabs,
        main_key,
    };
    use super::tab_groups::BAR_HEIGHT;
    use settings::Mark;

    use super::*;
    use crate::connection::{Protocol, Settings};
    use crate::session_view::TabStatus;

    pub fn open_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Preferences::default());
            cx.set_global(Saved::default());
            logins::set_fake(None, cx);
            cx.set_global(Library::default());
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
    pub(super) fn connect(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> TcpStream {
        connect_to(&TcpListener::bind("127.0.0.1:0").unwrap(), workspace, cx)
    }

    pub(super) fn connect_to(
        listener: &TcpListener,
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> TcpStream {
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

    pub(super) fn tab(
        workspace: &Entity<Workspace>,
        index: usize,
        cx: &VisualTestContext,
    ) -> Entity<SessionView> {
        workspace.read_with(cx, |workspace, _| workspace.tabs[index].view.clone())
    }

    /// Runs an action on the tab in use, like a shortcut.
    pub(super) fn run(action: AppAction, cx: &mut VisualTestContext) {
        cx.dispatch_action(Run(action));
        cx.run_until_parked();
    }

    /// Runs an action on one of the tabs, like its menu.
    fn run_on(
        workspace: &Entity<Workspace>,
        action: AppAction,
        index: usize,
        cx: &mut VisualTestContext,
    ) {
        let from = tab(workspace, index, cx);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.run(action, Some(from), window, cx);
        });
        cx.run_until_parked();
    }

    pub(super) fn select(workspace: &Entity<Workspace>, index: usize, cx: &mut VisualTestContext) {
        let view = tab(workspace, index, cx);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.select(&view, window, cx)
        });
        cx.run_until_parked();
    }

    /// The middle of something that a test can find by name.
    #[track_caller]
    pub(super) fn middle(name: String, cx: &mut VisualTestContext) -> Point<Pixels> {
        cx.run_until_parked();
        let bounds = crate::findable::last_bounds(&name);
        bounds.unwrap_or_else(|| panic!("no {name}")).center()
    }

    #[track_caller]
    fn tab_at(
        workspace: &Entity<Workspace>,
        index: usize,
        cx: &mut VisualTestContext,
    ) -> Point<Pixels> {
        let id = tab(workspace, index, cx).entity_id();
        middle(format!("tab {id}"), cx)
    }

    /// The middle of the terminal of a tab that is on screen.
    #[track_caller]
    fn pane(
        workspace: &Entity<Workspace>,
        index: usize,
        cx: &mut VisualTestContext,
    ) -> Point<Pixels> {
        let id = tab(workspace, index, cx).entity_id();
        middle(format!("pane {id}"), cx)
    }

    pub(super) fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
        let left = MouseButton::Left;
        cx.simulate_mouse_down(from, left, Modifiers::none());
        cx.simulate_mouse_move(from + point(px(5.), px(5.)), left, Modifiers::none());
        // The places to drop it appear when the drag has begun.
        cx.simulate_mouse_move(to, left, Modifiers::none());
        cx.simulate_mouse_move(to, left, Modifiers::none());
        cx.simulate_mouse_up(to, left, Modifiers::none());
        cx.run_until_parked();
    }

    /// The tabs of each group, by the order that they were opened in.
    fn groups(workspace: &Entity<Workspace>, cx: &VisualTestContext) -> Vec<Vec<usize>> {
        workspace.read_with(cx, |workspace, cx| {
            let place = |view: &Entity<SessionView>| {
                workspace
                    .tabs
                    .iter()
                    .position(|tab| tab.view == *view)
                    .unwrap()
            };
            let groups = workspace.groups(cx).into_iter();
            groups
                .map(|group| group.tabs.iter().map(place).collect())
                .collect()
        })
    }

    fn in_use(workspace: &Entity<Workspace>, cx: &VisualTestContext) -> Option<usize> {
        workspace.read_with(cx, |workspace, _| {
            let current = workspace.current.as_ref()?;
            workspace.tabs.iter().position(|tab| tab.view == *current)
        })
    }

    #[gpui::test]
    fn two_devices_sit_side_by_side(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let mut devices: Vec<_> = (0..2).map(|_| connect(&workspace, cx)).collect();
        wait_for(&workspace, &[TabStatus::Connected; 2], cx);
        let columns = |index: usize, cx: &mut VisualTestContext| {
            let view = tab(&workspace, index, cx);
            view.update_in(cx, |view, window, cx| view.grid(window, cx).columns)
        };
        let whole = columns(1, cx);

        // Dragged to the right edge of the terminal.
        let (from, mut edge) = (tab_at(&workspace, 0, cx), pane(&workspace, 1, cx));
        edge.x = cx.update(|window, _| window.viewport_size().width) - px(20.);
        drag(from, edge, cx);
        assert_eq!(groups(&workspace, cx), [[1], [0]]);
        assert_eq!(in_use(&workspace, cx), Some(0));
        for index in 0..2 {
            let half = columns(index, cx);
            assert!(half.abs_diff(whole / 2) < 4, "{half} of {whole}");
        }

        // Both are on screen, so neither has unseen output.
        devices[1].write_all(b"alarm").unwrap();
        let other = tab(&workspace, 1, cx);
        let started = Instant::now();
        while !other.read_with(cx, |view, _| view.has_shown_output()) {
            assert!(started.elapsed() < Duration::from_secs(20), "no output");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
        wait_for(&workspace, &[TabStatus::Connected; 2], cx);

        // Keys go to the one that was clicked, or that was switched to.
        cx.simulate_input("a");
        expect(&mut devices[0], "a");
        let pane = pane(&workspace, 1, cx);
        cx.simulate_click(pane, Modifiers::none());
        cx.simulate_input("b");
        expect(&mut devices[1], "b");
        cx.simulate_keystrokes("ctrl-f6");
        cx.simulate_input("c");
        expect(&mut devices[0], "c");

        // A new tab opens in the group in use, and closing it stays there.
        devices.push(connect(&workspace, cx));
        assert_eq!(groups(&workspace, cx), [vec![1], vec![0, 2]]);
        run(AppAction::Close(Tabs::This), cx);
        cx.simulate_input("d");
        expect(&mut devices[0], "d");
        // The last tab of a group takes the group with it.
        run(AppAction::Close(Tabs::This), cx);
        assert_eq!(groups(&workspace, cx), [[0]]);
        cx.simulate_input("e");
        expect(&mut devices[1], "e");
        assert_eq!(columns(0, cx), whole);
    }

    #[gpui::test]
    fn splitting_moves_a_tab_or_connects_again(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let _first = connect_to(&listener, &workspace, cx);
        run(AppAction::Split(Axis::Horizontal), cx);
        let mut second = listener.accept().unwrap().0;
        assert_eq!(groups(&workspace, cx), [[0], [1]]);
        cx.simulate_input("b");
        expect(&mut second, "b");

        run(AppAction::CloneTab, cx);
        let mut third = listener.accept().unwrap().0;
        assert_eq!(groups(&workspace, cx), [vec![0], vec![1, 2]]);
        run(AppAction::Split(Axis::Vertical), cx);
        assert_eq!(groups(&workspace, cx), [[0], [1], [2]]);
        cx.simulate_input("c");
        expect(&mut third, "c");
        // Next to the one on the left, not at the end.
        select(&workspace, 0, cx);
        run(AppAction::CloneTab, cx);
        let _fourth = listener.accept().unwrap().0;
        assert_eq!(groups(&workspace, cx), [vec![0, 3], vec![1], vec![2]]);
    }

    #[gpui::test]
    fn every_dropped_tab_reconnects_with_one_click(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut devices: Vec<_> = (0..4)
            .map(|_| connect_to(&listener, &workspace, cx))
            .collect();
        wait_for(&workspace, &[TabStatus::Connected; 4], cx);
        run_on(&workspace, AppAction::Split(Axis::Vertical), 0, cx);
        devices.truncate(1);
        let mut expected = [TabStatus::Closed; 4];
        expected[0] = TabStatus::Connected;
        wait_for(&workspace, &expected, cx);

        let link = middle("reconnect-all".into(), cx);
        cx.simulate_click(link, Modifiers::none());
        devices.extend((0..3).map(|_| listener.accept().unwrap().0));
        wait_for(&workspace, &[TabStatus::Connected; 4], cx);
        // The keyboard stays where it was.
        cx.simulate_input("a");
        expect(&mut devices[0], "a");
    }

    #[gpui::test]
    fn actions_on_several_tabs_count_them_and_ask(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let mut devices: Vec<_> = (0..5).map(|_| connect(&workspace, cx)).collect();
        wait_for(&workspace, &[TabStatus::Connected; 5], cx);
        run_on(&workspace, AppAction::Split(Axis::Horizontal), 4, cx);
        devices.truncate(4);
        drop(devices.remove(0));
        let (closed, open) = (TabStatus::Closed, TabStatus::Connected);
        wait_for(&workspace, &[closed, open, open, open, closed], cx);

        // Seen from the tab at place 2 of 4 in its group.
        let hint = |action, cx: &mut VisualTestContext| {
            let from = tab(&workspace, 2, cx);
            let choice = workspace.update_in(cx, |workspace, window, cx| {
                workspace.choice(action, Some(&from), window, cx)
            });
            (choice.hint.unwrap_or_default(), choice.enabled)
        };
        for (action, expected) in [
            (AppAction::Reconnect(Tabs::Group), "1 session"),
            (AppAction::Reconnect(Tabs::All), "2 sessions"),
            (AppAction::Disconnect(Tabs::Group), "3 sessions"),
            (AppAction::Disconnect(Tabs::Others), "2 sessions"),
            (AppAction::Disconnect(Tabs::Left), "1 session"),
            (AppAction::Close(Tabs::Left), "2 tabs"),
            (AppAction::Close(Tabs::Right), "1 tab"),
            (AppAction::CloseDisconnected(Tabs::All), "2 tabs"),
        ] {
            assert_eq!(hint(action, cx), (expected.into(), true), "{action:?}");
        }
        let (reason, enabled) = hint(AppAction::Reconnect(Tabs::This), cx);
        assert_eq!((&*reason, enabled), ("already connected", false));

        // Escape leaves everything as it was, and the keyboard goes back.
        let asks = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |workspace, _| workspace.question.is_some())
        };
        select(&workspace, 1, cx);
        run_on(&workspace, AppAction::Disconnect(Tabs::Others), 2, cx);
        assert!(asks(cx));
        cx.simulate_keystrokes("escape");
        assert!(!asks(cx));
        cx.simulate_input("a");
        expect(&mut devices[0], "a");
        assert_eq!(statuses(&workspace, cx), [closed, open, open, open, closed]);

        run_on(&workspace, AppAction::Disconnect(Tabs::Others), 2, cx);
        cx.simulate_keystrokes("enter");
        wait_for(&workspace, &[closed, closed, open, closed, closed], cx);
        // Closing tabs without a connection loses nothing, so it doesn't ask.
        run(AppAction::CloseDisconnected(Tabs::Group), cx);
        assert!(!asks(cx));
        assert_eq!(statuses(&workspace, cx), [open, closed]);
        run(AppAction::Close(Tabs::All), cx);
        assert!(asks(cx));
        cx.simulate_keystrokes("enter");
        assert!(statuses(&workspace, cx).is_empty());
    }

    #[gpui::test]
    fn only_the_terminals_are_left(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let mut devices: Vec<_> = (0..3).map(|_| connect(&workspace, cx)).collect();
        wait_for(&workspace, &[TabStatus::Connected; 3], cx);
        let grid = |cx: &mut VisualTestContext| {
            let view = tab(&workspace, 2, cx);
            view.update_in(cx, |view, window, cx| view.grid(window, cx))
        };
        let normal = grid(cx);
        run(AppAction::OnlyTerminals, cx);
        let most = grid(cx);
        assert!(most.columns > normal.columns && most.rows > normal.rows);
        // A number goes to its tab, and keeps the keyboard there.
        cx.simulate_keystrokes(match cfg!(target_os = "macos") {
            true => "cmd-1",
            false => "alt-1",
        });
        cx.simulate_input("a");
        expect(&mut devices[0], "a");
        select(&workspace, 2, cx);
        run(AppAction::OnlyTerminals, cx);
        assert_eq!(grid(cx), normal);
    }

    #[gpui::test]
    fn a_tab_takes_another_name(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let mut device = connect(&workspace, cx);
        let _other = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected; 2], cx);
        let name = |cx: &mut VisualTestContext| {
            tab(&workspace, 0, cx).read_with(cx, |view, _| view.name().to_owned())
        };
        let before = name(cx);
        run_on(&workspace, AppAction::RenameTab, 0, cx);
        cx.simulate_input("wrong");
        cx.simulate_keystrokes("escape");
        assert_eq!(name(cx), before);
        run_on(&workspace, AppAction::RenameTab, 0, cx);
        cx.simulate_input("core 1");
        cx.simulate_keystrokes("enter");
        assert_eq!(name(cx), "core 1");
        cx.simulate_input("a");
        expect(&mut device, "a");
    }

    fn statuses(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<TabStatus> {
        workspace.read_with(cx, |workspace, cx| {
            let tabs = workspace.tabs.iter();
            tabs.map(|tab| tab.view.read(cx).tab_status()).collect()
        })
    }

    /// The sessions run on their own threads, in real time.
    pub(super) fn wait_for(
        workspace: &Entity<Workspace>,
        expected: &[TabStatus],
        cx: &mut VisualTestContext,
    ) {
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

        select(&workspace, 2, cx);
        expected[2] = Connected;
        wait_for(&workspace, &expected, cx);

        // Keys go to the tab on screen.
        cx.simulate_input("hi");
        let mut typed = [0; 2];
        devices[2].read_exact(&mut typed).unwrap();
        assert_eq!(&typed, b"hi");

        // Closing a tab hangs up.
        run(AppAction::Close(Tabs::This), cx);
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
        // Open, Edit, Clone, Connect to another address, Save as template, New session, New folder,
        // Rename, Delete.
        menu(0., "down down down down down down down enter", cx);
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
    fn a_folder_marks_its_open_sessions(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let settings = settings::SessionSettings {
            protocol: Some(settings::Protocol::Telnet),
            port: Some(listener.local_addr().unwrap().port()),
            ..Default::default()
        };
        save_folder("Live", settings.clone(), cx);
        save_device("a", "rtr", "127.0.0.1", cx);
        cx.update(|_, cx| {
            saved::change(
                |all| {
                    all.move_to("a", Some("Live"));
                },
                cx,
            );
        });
        cx.run_until_parked();
        cx.simulate_keystrokes(FIND_SESSION_KEYS);
        cx.simulate_input("rtr");
        cx.simulate_keystrokes("enter");
        let _device = listener.accept().unwrap().0;
        wait_for(&workspace, &[TabStatus::Connected], cx);
        let state = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            workspace.read_with(cx, |workspace, cx| {
                let view = workspace.active_view().unwrap().read(cx);
                (view.mark(cx), view.grid_now())
            })
        };
        let (none, size) = state(cx);
        assert_eq!(none, None);
        let marked = |mark| settings::SessionSettings {
            mark: Some(mark),
            ..settings.clone()
        };
        // The line around the terminal takes no room from it.
        save_folder("Live", marked(Mark::Red), cx);
        assert_eq!(state(cx), (Some(Mark::Red), size));
        save_folder("Live", marked(Mark::None), cx);
        assert_eq!(state(cx), (None, size));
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
    fn jump_hosts_and_logon_steps_are_edited(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        for name in ["gw", "inner", "rtr"] {
            save_device(name, name, "192.0.2.1", cx);
        }
        let make_ssh = |all: &mut settings::Sessions| {
            for session in &mut all.sessions {
                session.settings = settings::SessionSettings::default();
            }
        };
        cx.update(|_, cx| saved::change(make_ssh, cx));
        let edit = |id: &str, cx: &mut VisualTestContext| {
            let session = Box::new(sessions(cx).session(id).unwrap().clone());
            workspace.update_in(cx, |workspace, window, cx| {
                let is_new = false;
                workspace.edit(Editing::Session { session, is_new }, window, cx);
            });
            workspace.read_with(cx, |workspace, _| {
                workspace.quick_connect.as_ref().unwrap().0.clone()
            })
        };
        let choose = |form: &Entity<QuickConnect>, name: &str, cx: &mut VisualTestContext| {
            form.update_in(cx, |form, window, cx| form.pick_jump_host(window, cx));
            cx.run_until_parked();
            cx.simulate_input(name);
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
        };
        let is_open = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_some())
        };
        let accept = |form: &Entity<QuickConnect>, cx: &mut VisualTestContext| {
            form.update(cx, |form, cx| form.accept(cx));
            cx.run_until_parked();
        };
        let jump_host = |id: &str, cx: &mut VisualTestContext| {
            sessions(cx).session(id).unwrap().settings.jump_host.clone()
        };

        let form = edit("inner", cx);
        choose(&form, "gw", cx);
        accept(&form, cx);
        assert!(!is_open(cx));
        assert_eq!(jump_host("inner", cx).as_deref(), Some("gw"));
        // One that leads back is refused, and the form stays.
        let form = edit("gw", cx);
        choose(&form, "inner", cx);
        accept(&form, cx);
        assert!(is_open(cx));
        assert_eq!(jump_host("gw", cx), None);
        // Escape closes only the box that finds one.
        form.update_in(cx, |form, window, cx| form.pick_jump_host(window, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        assert!(is_open(cx));
        cx.simulate_keystrokes("escape");
        assert!(!is_open(cx));

        let form = edit("rtr", cx);
        let rows = form.read_with(cx, |form, _| form.step_rows());
        rows.update_in(cx, |rows, window, cx| {
            rows.add(vec![crate::logon::step("login:", "{user}\\")], window, cx);
        });
        cx.run_until_parked();
        rows.update_in(cx, |rows, window, cx| {
            rows.add(crate::logon::enable_login(), window, cx);
        });
        cx.run_until_parked();
        accept(&form, cx);
        let steps = sessions(cx)
            .session("rtr")
            .unwrap()
            .settings
            .logon_steps
            .clone();
        let steps = steps.unwrap();
        assert_eq!((&*steps[0].send, &*steps[1].send), ("{user}\\", "enable\r"));
        assert_eq!(steps.len(), 4);
    }

    fn save_template(name: &str, settings: settings::SessionSettings, cx: &mut VisualTestContext) {
        let template = Template {
            id: name.into(),
            name: name.into(),
            settings,
            ..Template::default()
        };
        cx.update(|_, cx| saved::change(move |all| all.put_template(template.clone()), cx));
        cx.run_until_parked();
    }

    /// Waits for a question of the tab, and returns what it says about a saved login.
    fn wait_for_question(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Option<String> {
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            if let Some(question) = view.read_with(cx, |view, cx| view.question(cx)) {
                return question;
            }
            let state = view.read_with(cx, |view, _| view.connection_state());
            assert!(started.elapsed() < Duration::from_secs(20), "{state}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn a_template_logs_in_to_any_address(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        // Otherwise no field hears that it has the keyboard.
        cx.update(|window, _| window.activate_window());
        let login = settings::Credential {
            id: "lab".into(),
            name: "Lab".into(),
            user: Some("noc".into()),
            ..settings::Credential::default()
        };
        let secret = Some(keychain::Secret::new("s3cret".into()));
        cx.update(|_, cx| logins::save(login, secret, cx).detach());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let template = settings::SessionSettings {
            protocol: Some(settings::Protocol::Telnet),
            port: Some(port),
            credential: Some("lab".into()),
            logon_steps: Some(vec![crate::logon::step("", "{user}:{password};")]),
            ..settings::SessionSettings::default()
        };
        save_template("TL1 over Telnet", template, cx);
        save_template("Router", settings::SessionSettings::default(), cx);

        // Enter goes from the template to the address. Shift+Tab, which goes back, needs the kit's
        // own window.
        run(AppAction::QuickConnect, cx);
        let form = workspace.read_with(cx, |workspace, _| {
            workspace.quick_connect.as_ref().unwrap().0.clone()
        });
        form.update_in(cx, |form, window, cx| form.pick_template(window, cx));
        cx.run_until_parked();
        cx.simulate_input("tl1");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("127.0.0.1");
        cx.simulate_keystrokes("enter");
        let mut device = accept(&listener, &workspace, cx);
        let note = wait_for_question(&tab(&workspace, 0, cx), cx).unwrap();
        assert!(
            note.contains(&format!("never sent to 127.0.0.1:{port}")),
            "{note}"
        );
        tab(&workspace, 0, cx).update_in(cx, |view, window, cx| view.use_saved(window, cx));
        cx.run_until_parked();
        expect_logon(&mut device, &workspace, cx);

        // The next time it goes by itself. With "Save session", it is a session from now on.
        save_folder(
            "Site",
            settings::SessionSettings {
                port: Some(port),
                ..Default::default()
            },
            cx,
        );
        cx.update(|_, cx| saved::change(|all| all.use_by_default(Some("TL1 over Telnet")), cx));
        run(AppAction::QuickConnect, cx);
        let form = workspace.read_with(cx, |workspace, _| {
            workspace.quick_connect.as_ref().unwrap().0.clone()
        });
        form.update_in(cx, |form, window, cx| {
            form.set_save(true, window, cx);
            form.move_to(Some("Site".into()), window, cx);
        });
        cx.simulate_input("127.0.0.1");
        cx.simulate_keystrokes("enter");
        let mut device = accept(&listener, &workspace, cx);
        expect_logon(&mut device, &workspace, cx);
        let all = sessions(cx);
        let [saved] = &all.sessions[..] else {
            panic!("{all:?}");
        };
        assert_eq!((&*saved.name, &*saved.address), ("127.0.0.1", "127.0.0.1"));
        assert_eq!(saved.folder.as_deref(), Some("Site"));
        // The folder's port is for SSH, so this one is still needed.
        assert_eq!(saved.settings.port, Some(port));
        assert_eq!(saved.settings.credential.as_deref(), Some("lab"));
        assert!(tab(&workspace, 1, cx).read_with(cx, |view, cx| view.is_saved(cx)));

        // Somebody else doesn't get this password.
        run(AppAction::QuickConnect, cx);
        let form = workspace.read_with(cx, |workspace, _| {
            workspace.quick_connect.as_ref().unwrap().0.clone()
        });
        form.update_in(cx, |form, window, cx| {
            form.type_into(settings::Setting::User, "admin", window, cx);
        });
        cx.simulate_input("127.0.0.1");
        cx.simulate_keystrokes("enter");
        let _device = accept(&listener, &workspace, cx);
        assert_eq!(wait_for_question(&tab(&workspace, 2, cx), cx), None);
    }

    /// Shows why nothing connects, instead of waiting forever.
    fn accept(
        listener: &TcpListener,
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> TcpStream {
        listener.set_nonblocking(true).unwrap();
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            if let Ok((device, _)) = listener.accept() {
                device.set_nonblocking(false).unwrap();
                return device;
            }
            let form = workspace.read_with(cx, |workspace, cx| {
                let form = workspace.quick_connect.as_ref()?;
                form.0.read(cx).error()
            });
            let status = statuses(workspace, cx);
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{form:?}, {status:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The login goes out by itself. The keychain has a thread of its own, so this keeps the app
    /// running meanwhile.
    fn expect_logon(
        device: &mut TcpStream,
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) {
        device.set_nonblocking(true).unwrap();
        let (started, mut all) = (Instant::now(), vec![]);
        while !String::from_utf8_lossy(&all).ends_with("noc:s3cret;") {
            cx.run_until_parked();
            let mut some = [0; 200];
            if let Ok(count) = device.read(&mut some) {
                all.extend(&some[..count]);
            }
            let text = String::from_utf8_lossy(&all);
            let status = statuses(workspace, cx);
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{text:?}, {status:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn a_session_becomes_a_template(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        save_device("a", "tl1 device", "192.0.2.1", cx);
        let add_login = |all: &mut settings::Sessions| {
            let mut session = all.session("a").unwrap().clone();
            session.settings.credential = Some("lab".into());
            all.put_session(session);
        };
        cx.update(|_, cx| saved::change(add_login, cx));
        cx.run_until_parked();
        let before = sessions(cx).sessions;
        let menu = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_mouse_down(tree_row(0), MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(tree_row(0), MouseButton::Right, Modifiers::none());
            cx.run_until_parked();
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
        };
        let is_open = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_some())
        };
        // Open, Edit, Clone, Connect to another address, Save as template. It asks about the login.
        menu("down down down down down enter", cx);
        assert!(!is_open(cx));
        (workspace.read_with(cx, |workspace, _| workspace.sessions.clone()))
            .update(cx, |tree, cx| tree.finish_copy(false, cx));
        cx.run_until_parked();
        cx.simulate_input("TL1");
        cx.simulate_keystrokes("enter");
        assert!(!is_open(cx));
        let all = sessions(cx);
        assert_eq!(all.sessions, before);
        let [template] = &all.templates[..] else {
            panic!("{all:?}");
        };
        assert_eq!(template.name, "TL1");
        assert_eq!(template.settings.protocol, Some(settings::Protocol::Telnet));
        assert_eq!(template.settings.credential, None);
        cx.update(|_, cx| assert!(sidebar::is_open(TemplateList::NAME, cx)));

        // Another address with the same settings, and nothing is saved.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        menu("down down down down enter", cx);
        cx.simulate_input(&listener.local_addr().unwrap().to_string());
        cx.simulate_keystrokes("enter");
        let _device = listener.accept().unwrap().0;
        assert_eq!(sessions(cx), all);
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
        run(AppAction::Close(Tabs::This), cx);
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
        run(AppAction::ToggleSidebar, cx);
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
        run(AppAction::SaveOutput(Tabs::All), cx);
        let mut devices: Vec<_> = (0..3).map(|_| connect(&workspace, cx)).collect();
        for (index, device) in devices.iter_mut().enumerate() {
            select(&workspace, index, cx);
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

        // Into the same file.
        workspace.update(cx, |workspace, cx| {
            workspace.saver.update(cx, |saver, cx| saver.dismiss(cx));
        });
        cx.run_until_parked();
        run(AppAction::SaveOutput(Tabs::All), cx);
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
    fn tabs_are_dragged_and_closed(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let _devices: Vec<_> = (0..5).map(|_| connect(&workspace, cx)).collect();
        for (from, to, order) in [
            (0, 2, [1, 2, 0, 3, 4]),
            (4, 1, [4, 1, 2, 0, 3]),
            (1, 1, [4, 1, 2, 0, 3]),
        ] {
            let (from_at, to) = (tab_at(&workspace, from, cx), tab_at(&workspace, to, cx));
            drag(from_at, to, cx);
            assert_eq!(groups(&workspace, cx), [order]);
            assert_eq!(in_use(&workspace, cx), Some(from));
        }
        // Closing others leaves it there.
        for (close, left) in [(0, 0), (1, 0)] {
            run_on(&workspace, AppAction::Close(Tabs::This), close, cx);
            assert_eq!(in_use(&workspace, cx), Some(left));
        }
        for left in (0..3).rev() {
            run(AppAction::Close(Tabs::This), cx);
            let tabs = workspace.read_with(cx, |workspace, _| workspace.tabs.len());
            assert_eq!(tabs, left);
        }
        // Shortcuts still work with nothing open.
        run(AppAction::Close(Tabs::This), cx);
        run(AppAction::QuickConnect, cx);
        assert!(workspace.read_with(cx, |workspace, _| workspace.quick_connect.is_some()));
    }

    #[gpui::test]
    fn zoom_changes_one_tab_and_the_settings_change_all(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let _devices: Vec<_> = (0..2).map(|_| connect(&workspace, cx)).collect();
        let rows = |tab: usize, cx: &mut VisualTestContext| {
            select(&workspace, tab, cx);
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
            TITLE_BAR_HEIGHT + BAR_HEIGHT + px(16.),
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

    #[track_caller]
    pub(super) fn expect(device: &mut TcpStream, expected: &str) {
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

    /// Sends a file like the menu does.
    fn send_file(path: &std::path::Path, cx: &mut VisualTestContext) {
        run(AppAction::SendTextFile, cx);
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
        });
        run(AppAction::SendTextFile, cx);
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
        run(AppAction::Settings, cx);
        assert!(workspace.read_with(cx, |workspace, _| workspace.settings.is_some()));
        run(AppAction::Settings, cx);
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

        run(AppAction::Clear(Clear::History), cx);
        wait_for_screen(&workspace, cx, |s| {
            s.lines[0] == "$" && s.history_lines == 0
        });
        cx.simulate_input("k");
        expect(&mut device, "k");

        // Finding from the menu leaves the keyboard in the box. macOS has its own menus.
        match cfg!(target_os = "macos") {
            true => run(AppAction::Find, cx),
            false => {
                let file = point(px(20.), TITLE_BAR_HEIGHT / 2.);
                cx.simulate_click(file, Modifiers::none());
                cx.simulate_keystrokes("right up up up up enter");
                cx.run_until_parked();
            }
        }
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
        run(AppAction::SearchWeb, cx);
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
