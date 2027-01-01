//! The tab groups: how GPUI Kit's dock is drawn, which holds them and the lines between them.

use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, App, AppContext as _, Context, Div, Entity, Hsla, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Pixels, Render, SharedString,
    Stateful, StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::base::ResizeHandleContext;
use gpui_kit::base::dock::{
    DockAreaRenderer, DragPanel, DropIndicator, TabGroupContext, TabGroupRenderer,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName,
    button::{Button, ButtonVariants as _},
    menu::{ContextMenuExt as _, DropdownMenu as _},
    tooltip::Tooltip,
};

use super::actions::{AppAction, shortcut};
use super::{Workspace, keeps_the_keyboard, menus};
use crate::findable::Findable as _;
use crate::mark;
use crate::preferences::Preferences;
use crate::quick_connect::small_input;
use crate::session_view::{SessionView, TabStatus};
use crate::theme::{self, TEXT_SIZE};
use crate::window_state;

pub const BAR_HEIGHT: Pixels = px(26.);
const MAX_TAB_WIDTH: Pixels = px(220.);

/// Draws the dock. It calls this, and the workspace knows the rest.
#[derive(Clone)]
pub struct TabGroups {
    workspace: WeakEntity<Workspace>,
}

impl TabGroups {
    pub fn new(workspace: WeakEntity<Workspace>) -> Self {
        Self { workspace }
    }
}

impl DockAreaRenderer for TabGroups {
    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        Rc::new(self.clone())
    }

    fn render_split_handle(
        &self,
        handle: &ResizeHandleContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let theme = cx.theme();
        let locked = window_state::get(cx).locked;
        let color = match handle.is_active() && !locked {
            true => theme.ring,
            false => theme.border,
        };
        // The dock's lock doesn't stop this one. It covers what can be grabbed, which is wider than
        // the line.
        let lock = locked.then(|| div().absolute().inset_0().occlude().cursor_default());
        let line = div().size_full().bg(color).children(lock);
        Some(line.into_any_element())
    }
}

impl TabGroupRenderer for TabGroups {
    fn content_frame(
        &self,
        group: &TabGroupContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        let shown = group.panels().get(group.active_ix());
        let shown = shown.and_then(|panel| panel.as_any().downcast_ref::<Entity<SessionView>>());
        // The app's own, with nothing in the group.
        let terminal = match shown {
            Some(view) => &view.read(cx).settings(cx).terminal,
            None => cx.global::<Preferences>().terminal(),
        };
        div()
            .id("tab-group-content")
            .relative()
            .bg(theme::terminal_background(terminal))
    }

    fn render_tab_bar(&self, group: &TabGroupContext, _: &mut Window, cx: &mut App) -> AnyElement {
        let bar = (self.workspace).update(cx, |workspace, cx| workspace.tab_bar(group, cx));
        bar.map_or_else(|_| div().into_any_element(), IntoElement::into_any_element)
    }

    /// Where a dragged tab would go.
    fn render_drop_indicator(
        &self,
        indicator: DropIndicator,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let (place, accent) = (indicator.to(), cx.theme().ring);
        let indicator = div()
            .absolute()
            .left(place.origin().x)
            .top(place.origin().y)
            .w(place.size().width)
            .h(place.size().height)
            .bg(accent.opacity(0.15))
            .border_1()
            .border_color(accent);
        Some(indicator.into_any_element())
    }
}

/// A tab on its way to another place.
struct DraggedTab {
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

impl Workspace {
    /// The tab of the panel at `index` in its group.
    fn tab(
        &self,
        group: &TabGroupContext,
        index: usize,
        tab: Entity<SessionView>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = tab.entity_id();
        let active = index == group.active_ix();
        let in_use = self.current.as_ref() == Some(&tab);
        let renaming = (self.renaming.as_ref())
            .and_then(|renaming| (renaming.tab == tab).then(|| renaming.input.clone()));
        let view = tab.read(cx);
        let status = view.tab_status();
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
        let marked = view.mark(cx);
        if let Some(mark) = marked {
            tooltip = format!("{tooltip}, marked {}", mark::name(mark));
        }
        let logging = log.map(|_| {
            Icon::new(IconName::FileText)
                .size(px(12.))
                .text_color(theme::YELLOW)
        });
        let terminal = &view.settings(cx).terminal;
        let on_terminal = theme::text_on_terminal(terminal, cx);
        let background = theme::terminal_background(terminal);
        let theme = cx.theme();
        let (background, behind, hover) = match marked {
            Some(mark) => (
                mark::tint(mark, background, mark::CURRENT_TAB),
                Some(mark::tint(mark, theme.background, mark::OTHER_TAB)),
                mark::tint(mark, theme.background, mark::HOVERED_TAB),
            ),
            None => (background, None, gpui::white().opacity(0.05)),
        };
        let (text, quiet, accent) = (theme.foreground, theme.muted_foreground, theme.ring);
        let stands_out = active || matches!(status, TabStatus::NewOutput | TabStatus::NeedsAnswer);
        let dragged = group.drag_panel(index, cx).filter(|_| group.is_draggable());
        let dragged_name = name.clone();
        let dropped_on = group.clone();
        let (pressed, closed, middle) = (tab.clone(), tab.clone(), tab);
        let close = Button::new(("close-tab", id))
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
                this.close(std::slice::from_ref(&closed), window, cx);
            }));
        let name = match renaming {
            Some(input) => div()
                .w(px(130.))
                // The press is for the text, not for the tab.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.renaming = None;
                        this.enter_current(window, cx);
                    }
                }))
                .child(small_input(&input, "Name")),
            None => div().min_w_0().truncate().child(name),
        };
        div()
            .id(("tab", id))
            .group("tab")
            .relative()
            .findable(|| format!("tab {id}"))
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
                    let line = div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(px(1.))
                        .bg(accent);
                    tab.bg(background)
                        // Marks the tab that the user is typing in.
                        .when(in_use, |tab| tab.child(line))
                } else {
                    tab.when_some(behind, |tab, behind| tab.bg(behind))
                        .hover(move |style| style.bg(hover))
                }
            })
            .child(status_mark(status, cx))
            .children(marked.map(|mark| mark::sign(mark, px(12.))))
            .child(name)
            .children(logging)
            .child(close)
            .when(self.menu_tab != Some(id), |tab| {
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
                    this.menu_tab = Some(id);
                    cx.notify();
                }),
            )
            // On the press, like other apps, so that switching feels instant.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    // Otherwise the press would take the keyboard away again.
                    window.prevent_default();
                    this.select(&pressed, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    this.close(std::slice::from_ref(&middle), window, cx);
                }),
            )
            .when_some(dragged, |tab, dragged| {
                tab.on_drag(dragged, move |_, _, _, cx| {
                    let name = dragged_name.clone();
                    cx.new(|_| DraggedTab { name })
                })
            })
            .drag_over::<DragPanel>(move |style, _, _, _| style.border_color(accent))
            .on_drop(move |dragged: &DragPanel, window, cx| {
                cx.stop_propagation();
                dropped_on.drop_panel(dragged.clone(), Some(index), true, window, cx);
            })
    }

    fn tab_bar(&mut self, group: &TabGroupContext, cx: &mut Context<Self>) -> Div {
        let panels = group.panels().iter();
        let views = panels.filter_map(|panel| panel.as_any().downcast_ref::<Entity<SessionView>>());
        let views: Vec<_> = views.cloned().collect();
        let Some(shown) = views.get(group.active_ix()).cloned() else {
            return div();
        };
        let count = views.len();
        let tabs: Vec<_> = (views.into_iter().enumerate())
            .map(|(index, view)| {
                let (workspace, from) = (cx.weak_entity(), view.downgrade());
                self.tab(group, index, view, cx)
                    .context_menu(move |menu, window, cx| {
                        menus::fill(menu, menus::TAB, &workspace, Some(&from), window, cx)
                    })
                    .into_any_element()
            })
            .collect();
        let small = |id, icon| {
            Button::new(id)
                .icon(Icon::new(icon).size(px(14.)))
                .ghost()
                .size(px(22.))
                .tab_stop(false)
        };
        let keys = shortcut(AppAction::QuickConnect).unwrap_or_default();
        let from = shown.clone();
        let add = small("new-tab", IconName::Plus)
            .tooltip(format!("Quick Connect ({keys})"))
            .accessibility_label("Quick Connect")
            .on_click(cx.listener(move |this, _, window, cx| {
                // The new tab belongs here.
                this.use_tab(&from, window, cx);
                this.toggle_quick_connect(window, cx);
            }));
        let from = shown.clone();
        let split = small("split-right", IconName::PanelRight)
            .tooltip(match count {
                1 => "Split right, with a second connection",
                _ => "Split right",
            })
            .accessibility_label("Split right")
            .on_click(cx.listener(move |this, _, window, cx| {
                let split = AppAction::Split(gpui::Axis::Horizontal);
                this.run(split, Some(from.clone()), window, cx);
            }));
        let (workspace, from) = (cx.weak_entity(), shown.downgrade());
        let more = small("group-menu", IconName::Ellipsis)
            .tooltip("More for these tabs")
            .accessibility_label("More for these tabs")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                menus::fill(menu, menus::GROUP, &workspace, Some(&from), window, cx)
            });
        let scroll = self.tab_scrolls.entry(group.node()).or_default();
        let (at_end, accent) = (group.clone(), cx.theme().ring);
        keeps_the_keyboard(div())
            .flex()
            .flex_none()
            .items_center()
            .h(BAR_HEIGHT)
            .w_full()
            .bg(cx.theme().background)
            .child(
                div()
                    .id("tabs")
                    .flex()
                    .h_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .track_scroll(scroll)
                    .children(tabs),
            )
            .child(div().flex_none().px_1().child(add))
            .child(
                // The rest of the bar takes tabs too.
                div()
                    .id("after-tabs")
                    .flex_1()
                    .h_full()
                    .drag_over::<DragPanel>(move |style, _, _, _| style.bg(accent.opacity(0.15)))
                    .on_drop(move |dragged: &DragPanel, window, cx| {
                        cx.stop_propagation();
                        at_end.drop_panel(dragged.clone(), Some(count), true, window, cx);
                    }),
            )
            .child(div().flex().flex_none().px_1().child(split).child(more))
    }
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
