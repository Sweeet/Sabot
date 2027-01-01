//! The window: the title bar, the sidebar, the tab groups with their sessions, and the status bar.

pub mod actions;
mod menus;
mod status_bar;
mod tab_groups;

use std::collections::HashMap;
use std::io;
use std::rc::Rc;

use engine::IdleText;
use gpui::{
    AnyElement, App, AppContext as _, Axis, Context, CursorStyle, Div, DragMoveEvent, Entity,
    EntityId, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, Pixels, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, WindowDecorations,
    WindowOptions, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::base::Placement;
use gpui_kit::base::dock::{
    DockArea, DockEvent, DockPlacement, InsertTarget, NodeId, PaneRef, PanelId,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, TitleBar,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, InputState},
};
use settings::SavedSession;

use crate::connection::Connection;
use crate::panel::{small_button, strip};
use crate::preferences::{self, Preferences};
use crate::quick_connect::{QuickConnect, QuickConnectEvent};
use crate::saved::{self, Saved};
use crate::session_tree::{SessionTree, TreeEvent};
use crate::session_view::{SessionView, Used};
use crate::settings_panel::{Dismiss, SettingsPanel};
use crate::sidebar::{self, Section, sidebar};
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

pub struct Workspace {
    /// Holds the tab groups and how they share the space. It knows each tab as a panel.
    dock: Entity<DockArea>,
    /// In the order that they were opened.
    tabs: Vec<Tab>,
    /// The tab in use. There is one if there are any tabs, and its group shows it.
    current: Option<Entity<SessionView>>,
    quick_connect: Option<(Entity<QuickConnect>, Subscription)>,
    /// Only one of Quick Connect, this and the question is open.
    settings: Option<(Entity<SettingsPanel>, Subscription)>,
    question: Option<Question>,
    renaming: Option<Renaming>,
    sessions: Entity<SessionTree>,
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
        cx.observe_global::<WindowState>(|_, cx| cx.notify())
            .detach();
        // The user may come back from changing a file in an editor.
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                preferences::reload(cx);
                saved::reload(cx);
            }
        })
        .detach();
        let sessions = cx.new(|cx| SessionTree::new(window, cx));
        cx.subscribe_in(&sessions, window, Self::tree_event)
            .detach();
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
            tabs: vec![],
            current: None,
            quick_connect: None,
            settings: None,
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

    fn active_view(&self) -> Option<&Entity<SessionView>> {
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
        self.open_tab(connection, idle_text, None, Place::End, window, cx)
    }

    fn open_tab(
        &mut self,
        connection: Connection,
        idle_text: Option<IdleText>,
        saved: Option<&SavedSession>,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        let mut grid = match self.active_view() {
            Some(view) => view.read(cx).grid(window, cx),
            None => {
                let mut area = window.viewport_size();
                area.width -= self.shown_sidebar(window, cx).unwrap_or_default();
                area.height -= TITLE_BAR_HEIGHT + tab_groups::BAR_HEIGHT;
                if !self.only_terminals {
                    area.width -= STRIP_WIDTH;
                    area.height -= status_bar::HEIGHT;
                }
                grid_size(area, window, cx)
            }
        };
        match place {
            Place::Beside(_, Axis::Horizontal) => grid.columns = (grid.columns / 2).max(1),
            Place::Beside(_, Axis::Vertical) => grid.rows = (grid.rows / 2).max(1),
            _ => {}
        }
        // The new one takes the keyboard as soon as it is made.
        self.leave_current(window, cx);
        let opened = SessionView::open(connection, idle_text, saved, grid, window, cx);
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
        let parts = view.read(cx).parts(cx);
        let opened = parts.and_then(|(connection, idle_text, saved)| {
            self.open_tab(connection, idle_text, saved.as_ref(), place, window, cx)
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
        let opened = Connection::from_saved(session).and_then(|(connection, idle_text)| {
            self.open_tab(connection, idle_text, Some(session), Place::End, window, cx)
                .map_err(|error| error.to_string())
        });
        match opened {
            Ok(()) => {
                self.quick_connect = None;
                self.settings = None;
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
            TreeEvent::Edit { session, is_new } => {
                self.edit_session((**session).clone(), *is_new, window, cx);
            }
            TreeEvent::Leave => self.enter_current(window, cx),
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
        self.quick_connect.is_some() || self.settings.is_some() || self.question.is_some()
    }

    fn uncover(&mut self) {
        self.quick_connect = None;
        self.settings = None;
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
            cx.notify();
        }
        view.update(cx, |view, cx| view.enter(window, cx));
    }

    /// Shows a tab and gives it the keyboard.
    fn select(&mut self, view: &Entity<SessionView>, window: &mut Window, cx: &mut Context<Self>) {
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
            return;
        }
        self.leave_current(window, cx);
        self.uncover();
        let form = cx.new(|cx| QuickConnect::new(window, cx));
        self.show_form(form, window, cx);
    }

    fn edit_session(
        &mut self,
        session: SavedSession,
        is_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current(window, cx);
        self.uncover();
        let form = cx.new(|cx| QuickConnect::edit(session, is_new, window, cx));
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
                this.edit_session(session.clone(), true, window, cx);
            }
            QuickConnectEvent::Save(session) => {
                let id = session.id.clone();
                let session = session.clone();
                saved::change(move |all| all.put_session(session.clone()), cx);
                this.close_quick_connect(window, cx);
                window_state::change(|state| state.sidebar = true, cx);
                (this.sessions).update(cx, |sessions, cx| sessions.reveal(&id, cx));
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
        if self.settings.is_some() {
            self.close_settings(window, cx);
            return;
        }
        self.leave_current(window, cx);
        self.uncover();
        let panel = cx.new(|cx| SettingsPanel::new(window, cx));
        let dismissed = cx.subscribe_in(&panel, window, |this, _, _: &Dismiss, window, cx| {
            this.close_settings(window, cx);
        });
        self.settings = Some((panel, dismissed));
        cx.notify();
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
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

    /// Something is wrong with the settings or the saved sessions.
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
        strips
    }

    /// The narrow strip at the left edge.
    fn icon_strip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown = self.shows_sidebar(cx);
        let theme = cx.theme();
        let (quiet, text) = (theme.muted_foreground, theme.foreground);
        let button = |id, icon, color| {
            Button::new(id)
                .icon(Icon::new(icon).size(px(16.)).text_color(color))
                .ghost()
                .size(px(28.))
                .tab_stop(false)
        };
        let color = if shown { text } else { quiet };
        let sessions = button("sessions-icon", IconName::SquareTerminal, color)
            .when(shown, |button| button.bg(gpui::white().opacity(0.07)))
            .tooltip(with_keys(
                "Sessions",
                AppAction::FindSession,
                " to find one",
            ))
            .accessibility_label("Sessions")
            .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)));
        let settings = button("settings", IconName::Settings, quiet)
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
            .child(sessions)
            .child(settings)
    }

    fn sidebar(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let width = self.shown_sidebar(window, cx)?;
        let sessions = Section {
            name: SessionTree::NAME,
            buttons: self
                .sessions
                .update(cx, |sessions, cx| sessions.buttons(cx)),
            body: self.sessions.clone().into(),
        };
        let sections = sidebar(vec![sessions], cx);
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
        let theme = cx.theme();
        let quiet = theme.muted_foreground;
        let form = self.quick_connect.as_ref().map(|(form, _)| form.read(cx));
        let is_connecting = form.is_some_and(|form| !form.is_editing());
        let search = div()
            .id("quick-connect-box")
            .occlude()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .w(px(320.))
            .h(px(20.))
            .px_2()
            .rounded(px(3.))
            .border_1()
            .border_color(if is_connecting {
                theme.ring
            } else {
                theme.border
            })
            .bg(theme.button)
            .text_color(quiet)
            .hover(|style| style.bg(cx.theme().button_hover))
            .cursor(CursorStyle::PointingHand)
            .child(Icon::new(IconName::Search).xsmall())
            .child(div().flex_1().child("Connect to an address or shell"))
            .child(
                div()
                    .text_size(px(10.5))
                    .children(shortcut(AppAction::QuickConnect)),
            )
            // The title bar must not take the press for moving the window.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(|this, _, window, cx| this.toggle_quick_connect(window, cx)));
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
            .child(search)
            .child(div().flex().flex_1().justify_end().child(layout));
        keeps_the_keyboard(div().flex_none().child(bar))
    }

    fn nothing_open(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .text_color(theme::text_on_terminal(cx).opacity(0.7))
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
        let form = (self.quick_connect.as_ref()).map(|(form, _)| form.clone().into_any_element());
        let panel = (self.settings.as_ref()).map(|(panel, _)| panel.clone().into_any_element());
        let question = self.question(cx).map(IntoElement::into_any_element);
        let overlay = form.or(panel).or(question).map(|overlay| {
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
                        div().flex_1().min_w_0().flex().flex_col().child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .bg(theme::terminal_background(cx))
                                .child(content),
                        ),
                    )
                    .children(overlay),
            )
            .children(self.problems(cx))
            .when(!self.only_terminals, |body| body.child(self.status_bar(cx)))
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    use engine::Clear;
    use gpui::{
        ClipboardItem, Modifiers, MouseDownEvent, MouseUpEvent, Point, TestAppContext,
        VisualTestContext, point,
    };

    use super::actions::{
        CLEAR_SCREEN_KEYS, FIND_KEYS, FIND_SESSION_KEYS, QUICK_CONNECT_KEYS, Tabs, main_key,
    };
    use super::tab_groups::BAR_HEIGHT;
    use super::*;
    use crate::connection::{Protocol, Settings};
    use crate::session_view::TabStatus;

    fn open_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Preferences::default());
            cx.set_global(Saved::default());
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
        connect_to(&TcpListener::bind("127.0.0.1:0").unwrap(), workspace, cx)
    }

    fn connect_to(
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

    fn tab(
        workspace: &Entity<Workspace>,
        index: usize,
        cx: &VisualTestContext,
    ) -> Entity<SessionView> {
        workspace.read_with(cx, |workspace, _| workspace.tabs[index].view.clone())
    }

    /// Runs an action on the tab in use, like a shortcut.
    fn run(action: AppAction, cx: &mut VisualTestContext) {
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

    fn select(workspace: &Entity<Workspace>, index: usize, cx: &mut VisualTestContext) {
        let view = tab(workspace, index, cx);
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.select(&view, window, cx)
        });
        cx.run_until_parked();
    }

    /// The middle of something that a test can find by name.
    #[track_caller]
    fn middle(name: String, cx: &mut VisualTestContext) -> Point<Pixels> {
        let bounds = cx.debug_bounds(name.clone().leak());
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

    fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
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
        assert!(cx.debug_bounds("reconnect-all").is_none());
        devices.truncate(1);
        let mut expected = [TabStatus::Closed; 4];
        expected[0] = TabStatus::Connected;
        wait_for(&workspace, &expected, cx);

        let link = middle("reconnect-all".into(), cx);
        cx.simulate_click(link, Modifiers::none());
        devices.extend((0..3).map(|_| listener.accept().unwrap().0));
        wait_for(&workspace, &[TabStatus::Connected; 4], cx);
        assert!(cx.debug_bounds("reconnect-all").is_none());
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
            all.put_session(session);
        };
        cx.update(|_, cx| saved::change(rename, cx));
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, cx| {
            assert_eq!(workspace.tabs[0].view.read(cx).name(), "lab-rtr-01");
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
    fn sessions_are_added_cloned_and_deleted(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let edit = |address: &str, cx: &mut VisualTestContext| {
            let session = SavedSession {
                id: "a".into(),
                address: address.into(),
                ..SavedSession::default()
            };
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.edit_session(session, true, window, cx);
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

    #[gpui::test]
    fn the_sidebar_hides_and_gives_its_room_away(cx: &mut TestAppContext) {
        let (workspace, cx) = open_window(cx);
        let _device = connect(&workspace, cx);
        wait_for(&workspace, &[TabStatus::Connected], cx);
        let columns = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            workspace.update_in(cx, |workspace, window, cx| {
                let view = workspace.active_view().unwrap().read(cx);
                view.grid(window, cx).columns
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
        assert!(name.starts_with("127.0.0.1 20") && name.ends_with(".log"));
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
