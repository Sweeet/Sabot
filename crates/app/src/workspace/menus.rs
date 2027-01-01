//! The menu bar, and the menus of tabs and tab groups.

use engine::Clear;
use gpui::{
    App, Axis, Context, DismissEvent, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, WeakEntity, Window, anchored, deferred, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::base::actions::{SelectLeft, SelectRight};
use gpui_kit::component::{
    ActiveTheme as _,
    menu::{PopupMenu, PopupMenuItem},
};
use settings::Edge;

use super::Workspace;
use super::actions::{AppAction, Run, Tabs};
use crate::session_view::SessionView;

#[derive(Clone, Copy)]
pub enum Entry {
    Action(AppAction),
    Submenu(&'static str, &'static [Entry]),
    Separator,
}

use AppAction::{
    Clear as ClearWhat, CloneTab, Close, CloseDisconnected, CloseWindow, ConnectBar, Copy, CopyAll,
    Credentials, Disconnect, Find, FindSession, ForwardPort, FullScreen, Layouts, LockLayout,
    NewWindow, NextGroup, NextTab, OnlyTerminals, OpenLogFolder, OpenWebPage, Paste, PreviousTab,
    QuickConnect, Reconnect, RenameTab, Reset, ResetPanels, ResetZoom, SaveOutput, SearchWeb,
    SelectAll, SendBreak, SendTextFile, Settings, Split, ToggleButtonBar, ToggleCommandWindow,
    ToggleCommands, ToggleFiles, ToggleLog, ToggleSide, ZoomIn, ZoomOut,
};
use Entry::{Action, Separator, Submenu};

const FILE: &[Entry] = &[
    Action(ConnectBar),
    Action(QuickConnect),
    Action(FindSession),
    Action(NewWindow),
    Separator,
    Action(Reconnect(Tabs::All)),
    Action(Disconnect(Tabs::All)),
    Action(CloseDisconnected(Tabs::All)),
    Action(SaveOutput(Tabs::All)),
    Separator,
    Action(Credentials),
    Action(Settings),
    Separator,
    Action(Close(Tabs::This)),
    Action(CloseWindow),
];

const EDIT: &[Entry] = &[
    Action(Copy),
    Action(Paste),
    Separator,
    Action(SelectAll),
    Action(CopyAll),
    Separator,
    Action(Find),
    Action(SearchWeb),
    Separator,
    Action(ClearWhat(Clear::Screen)),
    Action(ClearWhat(Clear::History)),
    Action(ClearWhat(Clear::Both)),
];

const VIEW: &[Entry] = &[
    Action(ToggleSide(Edge::Left)),
    Action(ToggleSide(Edge::Right)),
    Action(ToggleSide(Edge::Below)),
    Action(ToggleFiles),
    Action(ToggleCommands),
    Action(ToggleButtonBar),
    Action(ToggleCommandWindow),
    Action(OnlyTerminals),
    Action(FullScreen),
    Separator,
    Action(LockLayout),
    Action(Layouts),
    Action(ResetPanels),
    Separator,
    Action(Split(Axis::Horizontal)),
    Action(Split(Axis::Vertical)),
    Separator,
    Action(ZoomIn),
    Action(ZoomOut),
    Action(ResetZoom),
    Separator,
    Action(NextTab),
    Action(PreviousTab),
    Action(NextGroup),
];

const SESSION: &[Entry] = &[
    Action(Reconnect(Tabs::This)),
    Action(Disconnect(Tabs::This)),
    Action(CloneTab),
    Action(RenameTab),
    Separator,
    Action(SaveOutput(Tabs::This)),
    Action(ToggleLog),
    Action(OpenLogFolder),
    Separator,
    Action(SendTextFile),
    Action(SendBreak),
    Action(Reset),
    Separator,
    Action(ForwardPort),
    Action(OpenWebPage),
];

const MENUS: [(&str, &[Entry]); 4] = [
    ("File", FILE),
    ("Edit", EDIT),
    ("View", VIEW),
    ("Session", SESSION),
];

/// Of a right click on a tab.
pub const TAB: &[Entry] = &[
    Action(Reconnect(Tabs::This)),
    Action(Disconnect(Tabs::This)),
    Submenu(
        "Disconnect others",
        &[
            Action(Disconnect(Tabs::Others)),
            Action(Disconnect(Tabs::Left)),
            Action(Disconnect(Tabs::Right)),
        ],
    ),
    Action(CloneTab),
    Action(RenameTab),
    Separator,
    Action(SaveOutput(Tabs::This)),
    Action(ToggleLog),
    Action(OpenLogFolder),
    Separator,
    Action(Close(Tabs::This)),
    Submenu(
        "Close others",
        &[
            Action(Close(Tabs::Others)),
            Action(Close(Tabs::Left)),
            Action(Close(Tabs::Right)),
        ],
    ),
];

/// Of the "..." button of a tab group.
pub const GROUP: &[Entry] = &[
    Action(Split(Axis::Vertical)),
    Separator,
    Action(Reconnect(Tabs::Group)),
    Action(Disconnect(Tabs::Group)),
    Action(CloseDisconnected(Tabs::Group)),
    Action(SaveOutput(Tabs::Group)),
    Separator,
    Action(Close(Tabs::Group)),
];

/// Adds the entries as they are now. They work on `from`, or on the tab in use without it.
pub fn fill(
    mut menu: PopupMenu,
    entries: &'static [Entry],
    workspace: &WeakEntity<Workspace>,
    from: Option<&WeakEntity<SessionView>>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    for entry in entries {
        menu = match *entry {
            Separator => menu.separator(),
            Submenu(name, entries) => {
                let (workspace, from) = (workspace.clone(), from.cloned());
                menu.submenu(name, window, cx, move |menu, window, cx| {
                    fill(menu, entries, &workspace, from.as_ref(), window, cx)
                })
            }
            Action(action) => match item(action, workspace, from, window, cx) {
                Some(item) => menu.item(item),
                None => menu,
            },
        };
    }
    menu
}

fn item(
    action: AppAction,
    workspace: &WeakEntity<Workspace>,
    from: Option<&WeakEntity<SessionView>>,
    window: &Window,
    cx: &App,
) -> Option<PopupMenuItem> {
    let open = workspace.upgrade()?;
    let open = open.read(cx);
    let from = match from {
        Some(from) => from.upgrade(),
        None => open.current.clone(),
    };
    let choice = open.choice(action, from.as_ref(), window, cx);
    let (name, hint) = (choice.name, choice.hint.map(SharedString::from));
    let (workspace, from) = (workspace.clone(), from.map(|from| from.downgrade()));
    let quiet = cx.theme().muted_foreground;
    let row = move |_: &mut Window, _: &mut App| {
        div()
            .flex()
            .flex_1()
            .items_center()
            .justify_between()
            .gap_6()
            .child(name)
            .children(hint.clone().map(|hint| {
                let hint = div().text_size(px(11.)).child(hint);
                hint.when(choice.enabled, |hint| hint.text_color(quiet))
            }))
    };
    let item = PopupMenuItem::element(row)
        .accessibility_label(name)
        .disabled(!choice.enabled)
        .checked(choice.checked)
        .on_click(move |_, window, cx| {
            let from = from.as_ref().and_then(WeakEntity::upgrade);
            // This fails when the window has closed.
            let _ = workspace.update(cx, |workspace, cx| workspace.run(action, from, window, cx));
        });
    Some(item)
}

/// The menus in the title bar. macOS has its own place for them.
pub struct MenuBar {
    workspace: WeakEntity<Workspace>,
    open: Option<Open>,
}

struct Open {
    index: usize,
    menu: Entity<PopupMenu>,
    /// What had the keyboard before.
    before: Option<FocusHandle>,
    _dismissed: Subscription,
}

impl MenuBar {
    pub fn new(workspace: WeakEntity<Workspace>) -> Self {
        Self {
            workspace,
            open: None,
        }
    }

    fn open(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let before = match self.open.take() {
            Some(open) => open.before,
            None => window.focused(cx),
        };
        let (_, entries) = MENUS[index];
        let (workspace, context) = (self.workspace.clone(), before.clone());
        let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
            let menu = match context {
                // It gets the keyboard back.
                Some(before) => menu.action_context(before),
                None => menu,
            };
            // The kit stops a long menu at half the window. This leaves only the window itself.
            let menu = menu.max_h(px(10_000.));
            fill(menu, entries, &workspace, None, window, cx)
        });
        let dismissed = cx.subscribe(&menu, |this, menu, _: &DismissEvent, cx| {
            if this.open.as_ref().is_some_and(|open| open.menu == menu) {
                this.open = None;
                cx.notify();
            }
        });
        gpui::Focusable::focus_handle(menu.read(cx), cx).focus(window, cx);
        self.open = Some(Open {
            index,
            menu,
            before,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Open {
            before: Some(before),
            ..
        }) = self.open.take()
        {
            before.focus(window, cx);
        }
        cx.notify();
    }

    fn step(&mut self, step: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = &self.open {
            self.open((open.index + step) % MENUS.len(), window, cx);
        }
    }

    fn title(
        &self,
        index: usize,
        name: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let menu = (self.open.as_ref()).and_then(|o| (o.index == index).then(|| o.menu.clone()));
        let is_open = menu.is_some();
        let hover = cx.theme().button_hover;
        div()
            .id(name)
            .relative()
            .flex()
            .items_center()
            .h(px(22.))
            .px_2()
            .rounded(px(3.))
            .when(is_open, |title| title.bg(hover))
            .hover(|style| style.bg(hover))
            .child(name)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    match this.open.as_ref().is_some_and(|open| open.index == index) {
                        true => this.close(window, cx),
                        false => this.open(index, window, cx),
                    }
                }),
            )
            // With one menu open, pointing at another shows that one.
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                if *hovered && this.open.as_ref().is_some_and(|open| open.index != index) {
                    this.open(index, window, cx);
                }
            }))
            .children(menu.map(|menu| {
                let menu = div().occlude().child(menu);
                let below = anchored().snap_to_window_with_margin(px(8.)).child(menu);
                deferred(div().absolute().top(px(24.)).left_0().child(below)).with_priority(1)
            }))
    }
}

impl Render for MenuBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let titles = MENUS.iter().enumerate();
        let titles: Vec<_> = titles
            .map(|(index, (name, _))| self.title(index, name, cx).into_any_element())
            .collect();
        div()
            .id("menu-bar")
            .flex()
            .flex_none()
            .items_center()
            // The title bar must not take the press for moving the window.
            .occlude()
            .on_action(cx.listener(|this, _: &SelectLeft, window, cx| {
                this.step(MENUS.len() - 1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectRight, window, cx| this.step(1, window, cx)))
            .children(titles)
    }
}

/// What the system's own menu bar on macOS shows, which only changes when this does.
#[derive(PartialEq)]
pub struct SystemMenus(Vec<(&'static str, Vec<Option<Item>>)>);

#[derive(PartialEq)]
struct Item {
    action: AppAction,
    name: &'static str,
    enabled: bool,
    checked: bool,
}

impl SystemMenus {
    pub fn new(workspace: &Workspace, window: &Window, cx: &App) -> Self {
        let item = |entry: &Entry| match *entry {
            Action(action) => {
                let choice = workspace.choice(action, workspace.current.as_ref(), window, cx);
                Some(Item {
                    action,
                    name: choice.name,
                    enabled: choice.enabled,
                    checked: choice.checked,
                })
            }
            _ => None,
        };
        let menus = MENUS.map(|(name, entries)| (name, entries.iter().map(item).collect()));
        Self(menus.into())
    }

    pub fn show(&self, cx: &App) {
        let menus = self.0.iter().map(|(name, items)| {
            let items = items.iter().map(|item| match item {
                Some(item) => gpui::MenuItem::action(item.name, Run(item.action))
                    .disabled(!item.enabled)
                    .checked(item.checked),
                None => gpui::MenuItem::separator(),
            });
            gpui::Menu::new(*name).items(items)
        });
        let quit = gpui::MenuItem::action(AppAction::Quit.name(), Run(AppAction::Quit));
        let app = gpui::Menu::new("Sabot").items([quit]);
        cx.set_menus(std::iter::once(app).chain(menus));
    }
}
