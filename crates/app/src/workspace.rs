//! The window: the title bar, the tabs and the session of the current tab.

use std::io;

use engine::{Clear, IdleText};
use gpui::{
    Anchor, AnyElement, App, AppContext as _, Context, CursorStyle, Div, Entity, FocusHandle, Hsla,
    InteractiveElement as _, IntoElement, KeyBinding, MouseButton, ParentElement as _, Pixels,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Window, WindowDecorations, WindowOptions, actions, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, TitleBar,
    button::{Button, ButtonVariants as _},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
    tooltip::Tooltip,
};

use crate::connection::Connection;
use crate::panel::{small_button, strip};
use crate::preferences::{self, Preferences};
use crate::quick_connect::{QuickConnect, QuickConnectEvent};
use crate::saved_output::OutputSaver;
use crate::session_log;
use crate::session_view::{SessionView, TabStatus};
use crate::settings_panel::{Dismiss, SettingsPanel};
use crate::terminal_view::grid_size;
use crate::theme::{self, TEXT_SIZE};

/// For key bindings.
pub const CONTEXT: &str = "Workspace";

pub const TITLE_BAR_HEIGHT: Pixels = px(30.);
const TAB_BAR_HEIGHT: Pixels = px(26.);
const MAX_TAB_WIDTH: Pixels = px(220.);

actions!(
    workspace,
    [
        OpenQuickConnect,
        OpenSettings,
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
        SaveAllOutput
    ]
);

/// Shift is there because devices use Ctrl+K, Ctrl+W, Ctrl+F and Ctrl+L themselves. Nothing uses Ctrl+Tab.
const QUICK_CONNECT_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-k"
} else {
    "ctrl-shift-k"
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
/// As people read them.
const QUICK_CONNECT_LABEL: &str = if cfg!(target_os = "macos") {
    "⌘K"
} else {
    "Ctrl+Shift+K"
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

pub struct Workspace {
    tabs: Vec<Tab>,
    /// Always one of the tabs, if there are any.
    active: usize,
    quick_connect: Option<(Entity<QuickConnect>, Subscription)>,
    /// Never open together with Quick Connect.
    settings: Option<(Entity<SettingsPanel>, Subscription)>,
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
        div()
            .px_3()
            .py_1()
            .text_size(TEXT_SIZE)
            .text_color(theme::text_on_terminal(cx))
            .bg(theme::terminal_background(cx))
            .border_1()
            .border_color(cx.theme().border)
            .child(self.name.clone())
    }
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        cx.observe_global::<Preferences>(|_, cx| cx.notify())
            .detach();
        // The user may come back from changing the settings file in an editor.
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                preferences::reload(cx);
            }
        })
        .detach();
        let saver = cx.new(|_| OutputSaver::default());
        // The tab bar makes room for it.
        cx.observe(&saver, |_, _, cx| cx.notify()).detach();
        Self {
            tabs: vec![],
            active: 0,
            quick_connect: None,
            settings: None,
            menu_tab: None,
            tab_scroll: ScrollHandle::new(),
            saver,
            focus,
            window_title: String::new(),
        }
    }

    fn active_view(&self) -> Option<&Entity<SessionView>> {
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
        let grid = match self.active_view() {
            Some(view) => view.read(cx).grid(window, cx),
            None => {
                let mut area = window.viewport_size();
                area.height -= TITLE_BAR_HEIGHT + TAB_BAR_HEIGHT;
                grid_size(area, window, cx)
            }
        };
        self.hide_active(window, cx);
        let view = SessionView::open(connection, idle_text, grid, window, cx)?;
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

    fn hide_active(&self, window: &Window, cx: &mut App) {
        if let Some(view) = self.active_view() {
            view.update(cx, |view, cx| view.hide(window, cx));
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
            return;
        }
        self.settings = None;
        self.hide_active(window, cx);
        let form = cx.new(|cx| QuickConnect::new(window, cx));
        let events = cx.subscribe_in(&form, window, |this, form, event, window, cx| match event {
            QuickConnectEvent::Dismiss => this.close_quick_connect(window, cx),
            QuickConnectEvent::Connect(connection, idle_text) => {
                match this.open((**connection).clone(), idle_text.clone(), window, cx) {
                    Ok(()) => this.quick_connect = None,
                    Err(error) => form.update(cx, |form, cx| form.fail(error.to_string(), cx)),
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
        if self.settings.is_some() {
            self.close_settings(window, cx);
            return;
        }
        self.quick_connect = None;
        self.hide_active(window, cx);
        let panel = cx.new(|cx| SettingsPanel::new(window, cx));
        let dismissed = cx.subscribe_in(&panel, window, |this, _, _: &Dismiss, window, cx| {
            this.close_settings(window, cx);
        });
        self.settings = Some((panel, dismissed));
        cx.notify();
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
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
            && let Some(view) = self.active_view()
        {
            view.clone()
                .update(cx, |view, cx| view.open_find(window, cx));
        }
    }

    fn clear(&self, what: Clear, cx: &App) {
        if let Some(view) = self.active_view() {
            view.read(cx).clear(what);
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
            .tooltip("Find, clear and save")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let can_clear = workspace.upgrade().is_some_and(|workspace| {
                    let view = workspace.read(cx).active_view();
                    view.is_some_and(|view| view.read(cx).can_clear())
                });
                let can_save = workspace.upgrade().is_some_and(|workspace| {
                    let workspace = workspace.read(cx);
                    !workspace.tabs.is_empty() && !workspace.saver.read(cx).is_busy()
                });
                menu.menu("Find", Box::new(Find))
                    .separator()
                    .menu_with_disabled("Clear screen", Box::new(ClearScreen), !can_clear)
                    .menu_with_disabled("Clear scrollback", Box::new(ClearScrollback), !can_clear)
                    .menu_with_disabled("Clear both", Box::new(ClearBoth), !can_clear)
                    .separator()
                    .menu_with_disabled(
                        "Save output of all tabs",
                        Box::new(SaveAllOutput),
                        !can_save,
                    )
            })
    }

    /// Something is wrong with the settings.
    fn problem(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let problem = cx.global::<Preferences>().problem()?.clone();
        let open = small_button("open-settings-file", "Open settings file")
            .on_click(|_, _, cx| preferences::open_file(cx));
        let dismiss = small_button("dismiss", "Dismiss")
            .on_click(|_, _, cx| preferences::dismiss_problem(cx));
        let text = div().flex_1().min_w_0().child(problem);
        let row = div().flex().items_center().gap_2();
        Some(keeps_the_keyboard(strip(cx)).child(row.child(text).child(open).child(dismiss)))
    }

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let quiet = theme.muted_foreground;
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
            .border_color(if self.quick_connect.is_some() {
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
            .child(div().text_size(px(10.5)).child(QUICK_CONNECT_LABEL))
            // The title bar must not take the press for moving the window.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(|this, _, window, cx| this.toggle_quick_connect(window, cx)));
        let settings = Button::new("settings")
            .icon(Icon::new(IconName::Settings).size(px(14.)))
            .ghost()
            .size(px(22.))
            .tab_stop(false)
            .tooltip(format!("Settings ({SETTINGS_LABEL})"))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_settings(window, cx)));
        // The title bar must not take the press for moving the window.
        let settings = div()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(settings);
        let bar = TitleBar::new()
            .h(TITLE_BAR_HEIGHT)
            .bg(cx.theme().background)
            .text_size(TEXT_SIZE)
            .child(div().flex_1().text_color(quiet).child("Sabot"))
            .child(search)
            .child(div().flex_1().flex().justify_end().pr_1().child(settings));
        keeps_the_keyboard(div().flex_none().child(bar))
    }

    fn tab(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.tabs[index].view.read(cx);
        let status = view.tab_status();
        let active = index == self.active;
        let name = SharedString::from(view.connection().name());
        let place = view.connection().address().unwrap_or(name.to_string());
        let log = view.log_path().map(|path| path.display().to_string());
        let mut tooltip = format!("{place}: {}", describe(status));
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
                    .when(active, |icon| icon.text_color(theme::text_on_terminal(cx))),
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
                (true, _) => theme::text_on_terminal(cx),
                (false, true) => text,
                (false, false) => quiet,
            })
            .map(|tab| {
                if active {
                    tab.bg(theme::terminal_background(cx)).child(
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
                    view.read_with(cx, |view, _| (view.log_path().is_some(), view.can_log()));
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
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .text_color(theme::text_on_terminal(cx).opacity(0.7))
            .child("Nothing is open")
            .child(format!("{QUICK_CONNECT_LABEL} opens Quick Connect"))
            .into_any_element()
    }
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
        let form = (self.quick_connect.as_ref()).map(|(form, _)| form.clone().into_any_element());
        let panel = (self.settings.as_ref()).map(|(panel, _)| panel.clone().into_any_element());
        let overlay = form.or(panel).map(|overlay| {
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
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.toggle_settings(window, cx);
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
            .child(self.title_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .flex_col()
                    // Saving goes on after the last tab was closed.
                    .when(
                        !self.tabs.is_empty() || !self.saver.read(cx).is_idle(),
                        |body| body.child(self.tab_bar(cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .bg(theme::terminal_background(cx))
                            .child(content),
                    )
                    .children(overlay),
            )
            .children(self.problem(cx))
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    use gpui::{
        ClipboardItem, Modifiers, MouseDownEvent, MouseUpEvent, Point, TestAppContext,
        VisualTestContext, point,
    };

    use super::*;
    use crate::connection::{Protocol, Settings};

    fn open_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Preferences::default());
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
        point(px(10.), TITLE_BAR_HEIGHT + TAB_BAR_HEIGHT + px(16.))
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
}
