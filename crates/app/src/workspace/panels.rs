//! The panels at the edges of the terminals: where they are, and how they are moved and resized.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Axis, Bounds, Context, CursorStyle, Div, DragMoveEvent,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Point, Render,
    SharedString, Size, Stateful, StatefulInteractiveElement as _, Styled as _, Window, canvas,
    div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName,
    menu::{ContextMenuExt as _, PopupMenuItem},
};
use settings::{Edge, Panels};

use super::{STRIP_WIDTH, TITLE_BAR_HEIGHT, Workspace, status_bar};
use crate::button_bar;
use crate::command_list::CommandList;
use crate::command_window::CommandWindow;
use crate::files_panel::FileBrowser;
use crate::findable::Findable as _;
use crate::forwards::ForwardList;
use crate::session_tree::SessionTree;
use crate::session_view::SessionView;
use crate::sidebar::{self, HEADER_HEIGHT, Section, header, header_button};
use crate::template_list::TemplateList;
use crate::theme::{self, TEXT_SIZE};
use crate::window_state;

/// Every panel, and where it is until somebody moves it. [`Workspace::section`] makes them.
const ALL: [(&str, Edge); 6] = [
    (SessionTree::NAME, Edge::Left),
    (TemplateList::NAME, Edge::Left),
    (FileBrowser::NAME, Edge::Left),
    (ForwardList::NAME, Edge::Left),
    (CommandList::NAME, Edge::Left),
    (CommandWindow::NAME, Edge::Below),
];

const NARROWEST: f32 = 120.;
const WIDEST: f32 = 600.;
const LOWEST: f32 = 60.;
const HIGHEST: f32 = 800.;
/// What is left for the terminals when wide panels meet a small window.
const NARROWEST_TERMINALS: f32 = 200.;
const LOWEST_TERMINALS: f32 = 100.;
/// Of a panel that shares its side, with its heading.
const SMALLEST_SHARE: f32 = 60.;
/// Of the open panels that aren't tall, except the first, which takes what is left.
const OTHER_PANELS_HEIGHT: f32 = 200.;
/// How much of the terminals, from each edge, takes a dragged panel to that edge.
const LANDING_ZONE: f32 = 0.25;

/// Where a dragged panel would go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Landing {
    edge: Edge,
    /// Before the panel that is at this place now.
    place: usize,
    /// What is tinted.
    mark: Bounds<Pixels>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Part {
    /// Everything between the title bar and the status bar.
    Body,
    Terminals,
    Side(Edge),
    Panel(&'static str),
}

/// Where the parts of the window were drawn last.
#[derive(Clone, Default)]
pub(super) struct Places(Rc<RefCell<HashMap<Part, Bounds<Pixels>>>>);

impl Places {
    /// Notes the place of the element that this is put into, which must be `relative`.
    pub fn note(&self, part: Part) -> impl IntoElement + use<> {
        let places = self.0.clone();
        let note = move |bounds, _: &mut _, _: &mut _| {
            places.borrow_mut().insert(part, bounds);
        };
        canvas(note, |_, _, _, _| {}).absolute().inset_0()
    }

    fn get(&self, part: Part) -> Option<Bounds<Pixels>> {
        self.0.borrow().get(&part).copied()
    }
}

/// Something at the edges of the window that is being dragged.
#[derive(Clone, Copy)]
enum Dragged {
    Panel(&'static str),
    /// The inner edge of a side.
    Edge(Edge),
    /// The line between two open panels.
    Line {
        before: &'static str,
        after: &'static str,
    },
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Self::Panel(name) = self else {
            return div();
        };
        div()
            .px_3()
            .py_1()
            .text_size(TEXT_SIZE)
            .text_color(cx.theme().foreground)
            .bg(theme::SIDEBAR)
            .border_1()
            .border_color(cx.theme().border)
            .child(*name)
    }
}

fn home(name: &str) -> Edge {
    let panel = ALL.iter().find(|(panel, _)| *panel == name);
    panel.map_or(Edge::Left, |(_, home)| *home)
}

fn panels(cx: &App) -> &Panels {
    &window_state::get(cx).panels
}

pub fn edge_of(name: &str, cx: &App) -> Edge {
    panels(cx).edge_of(name, home(name))
}

/// The panels that show at an edge, in order.
fn shown_at(edge: Edge, cx: &App) -> Vec<&'static str> {
    let mut here = panels(cx).at(edge, &ALL);
    // Nothing of this one shows until it is asked for, not even its heading.
    here.retain(|name| *name != CommandWindow::NAME || sidebar::is_open(name, cx));
    here
}

/// Whether there is a panel at this edge, also while the edge is hidden.
pub fn any_at(edge: Edge, cx: &App) -> bool {
    !shown_at(edge, cx).is_empty()
}

fn any_open_at(edge: Edge, cx: &App) -> bool {
    let here = shown_at(edge, cx);
    here.into_iter().any(|name| sidebar::is_open(name, cx))
}

/// How the panels at an edge are lined up.
fn axis(edge: Edge) -> Axis {
    match edge {
        Edge::Left | Edge::Right => Axis::Vertical,
        Edge::Below => Axis::Horizontal,
    }
}

/// From `start` to `end` along an axis.
fn span(bounds: Bounds<Pixels>, axis: Axis) -> (f32, f32) {
    match axis {
        Axis::Horizontal => (bounds.left().into(), bounds.right().into()),
        Axis::Vertical => (bounds.top().into(), bounds.bottom().into()),
    }
}

fn along(point: Point<Pixels>, axis: Axis) -> f32 {
    match axis {
        Axis::Horizontal => point.x.into(),
        Axis::Vertical => point.y.into(),
    }
}

impl Workspace {
    fn section(&self, name: &'static str, cx: &mut Context<Self>) -> Section {
        match name {
            TemplateList::NAME => {
                let add = header_button("new-template", IconName::Plus, "New template").on_click(
                    cx.listener(|this, _, _, cx| {
                        (this.templates).update(cx, |templates, cx| templates.add(cx));
                    }),
                );
                Section {
                    buttons: vec![add.into_any_element()],
                    body: self.templates.clone().into(),
                    tall: false,
                }
            }
            FileBrowser::NAME => self.files_section(cx),
            CommandWindow::NAME => self.command_section(cx),
            CommandList::NAME => Section {
                buttons: (self.commands).update(cx, |commands, cx| commands.buttons(cx)),
                body: self.commands.clone().into(),
                tall: true,
            },
            ForwardList::NAME => {
                let active = self.active_view().cloned();
                self.forwards
                    .update(cx, |list, cx| list.show(active.as_ref(), cx));
                let can_forward = active.is_some_and(|view| view.read(cx).can_forward());
                let add = header_button("new-forward", IconName::Plus, "Forward a port")
                    .disabled(!can_forward)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.toggle_forward_form(window, cx)),
                    );
                Section {
                    buttons: vec![add.into_any_element()],
                    body: self.forwards.clone().into(),
                    tall: false,
                }
            }
            _ => Section {
                buttons: (self.sessions)
                    .update(cx, |sessions, cx| sessions.buttons(cx))
                    .into_iter()
                    .map(IntoElement::into_any_element)
                    .collect(),
                body: self.sessions.clone().into(),
                tall: true,
            },
        }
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
            buttons,
            body,
            tall: true,
        }
    }

    pub(super) fn shows_side(&self, edge: Edge, cx: &App) -> bool {
        !self.only_terminals && panels(cx).side(edge).shown && any_at(edge, cx)
    }

    /// Whether its body is on screen.
    pub(super) fn shows_panel(&self, name: &str, cx: &App) -> bool {
        self.shows_side(edge_of(name, cx), cx) && sidebar::is_open(name, cx)
    }

    pub(super) fn shows_files(&self, cx: &App) -> bool {
        self.shows_panel(FileBrowser::NAME, cx)
    }

    /// The width of a side, or its height below the terminals. `None` while it is hidden.
    fn side_size(&self, edge: Edge, window: &Window, cx: &App) -> Option<Pixels> {
        if !self.shows_side(edge, cx) {
            return None;
        }
        let size = panels(cx).side(edge).size;
        let window = window.viewport_size();
        let width = f32::from(window.width - STRIP_WIDTH) - NARROWEST_TERMINALS;
        let left = || size_within(panels(cx).left.size, NARROWEST, WIDEST, width);
        Some(px(match edge {
            Edge::Left => left(),
            Edge::Right => {
                let left = self.shows_side(Edge::Left, cx).then(left);
                size_within(size, NARROWEST, WIDEST, width - left.unwrap_or_default())
            }
            // Only the headings.
            Edge::Below if !any_open_at(edge, cx) => return Some(HEADER_HEIGHT + px(1.)),
            Edge::Below => {
                let bars = TITLE_BAR_HEIGHT + status_bar::HEIGHT;
                let room = f32::from(window.height - bars) - LOWEST_TERMINALS;
                size_within(size, LOWEST, HIGHEST, room)
            }
        }))
    }

    /// What the tab groups have, before they are drawn.
    pub(super) fn room_for_tabs(&self, window: &Window, cx: &App) -> Size<Pixels> {
        let size = |edge| self.side_size(edge, window, cx).unwrap_or_default();
        let mut room = window.viewport_size();
        room.width -= size(Edge::Left) + size(Edge::Right);
        room.height -= TITLE_BAR_HEIGHT + size(Edge::Below);
        if !self.only_terminals {
            room.width -= STRIP_WIDTH;
            room.height -= status_bar::HEIGHT;
        }
        if self.shows_button_bar(cx) {
            room.height -= button_bar::height(cx);
        }
        room
    }

    pub(super) fn toggle_side(&mut self, edge: Edge, window: &mut Window, cx: &mut Context<Self>) {
        let show = !self.shows_side(edge, cx);
        if show {
            self.only_terminals = false;
        }
        window_state::change(|state| state.panels.side_mut(edge).shown = show, cx);
        // What had the keyboard may be gone.
        if !show {
            self.enter_current(window, cx);
        }
        cx.notify();
    }

    /// Unfolds a panel, and shows the side where it is.
    pub(super) fn show_panel(&mut self, name: &'static str, cx: &mut Context<Self>) {
        self.only_terminals = false;
        let edge = edge_of(name, cx);
        window_state::change(|state| state.panels.side_mut(edge).shown = true, cx);
        sidebar::set_open(name, true, cx);
        cx.notify();
    }

    /// Puts all panels back where they start. What is open stays open.
    pub(super) fn reset_panels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window_state::change(
            |state| {
                state.panels = Panels {
                    open: std::mem::take(&mut state.panels.open),
                    ..Panels::default()
                };
            },
            cx,
        );
        self.enter_current(window, cx);
    }

    fn move_panel(&mut self, name: &str, edge: Edge, place: usize, cx: &mut Context<Self>) {
        window_state::change(|state| state.panels.put(name, edge, place, &ALL), cx);
        cx.notify();
    }

    /// The panels at one edge.
    pub(super) fn side(
        &self,
        edge: Edge,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let size = self.side_size(edge, window, cx)?;
        let axis = axis(edge);
        let names = shown_at(edge, cx);
        let is_open = |name: &&str, cx: &App| sidebar::is_open(name, cx);
        let first = names.iter().position(|name| is_open(name, cx));
        let shares = panels(cx).shares.clone();
        let shared = (names.iter()).any(|name| is_open(name, cx) && shares.contains_key(*name));
        let locked = window_state::get(cx).locked;
        let border = cx.theme().border;
        let mut before = None;
        let mut parts = vec![];
        for (place, name) in names.iter().copied().enumerate() {
            let section = self.section(name, cx);
            let open = is_open(&name, cx);
            let share = shares.get(name).copied();
            let body = open.then(|| div().flex_1().min_h_0().min_w_0().child(section.body));
            let heading = |folds| self.heading(name, edge, locked, folds, cx);
            let header = header(name, open, section.buttons, heading, cx);
            let line = (before.filter(|_| open && !locked))
                .map(|before| gpui::deferred(line(before, name, axis, cx)));
            if open {
                before = Some(name);
            }
            let part = div()
                .relative()
                .flex()
                .flex_col()
                .min_w_0()
                .min_h_0()
                .map(|part| match axis {
                    Axis::Vertical => part.w_full(),
                    Axis::Horizontal => part.h_full(),
                })
                .map(|part| match open {
                    false => part.flex_none(),
                    true if shared => {
                        let usual = match section.tall {
                            true => OTHER_PANELS_HEIGHT * 1.5,
                            false => OTHER_PANELS_HEIGHT,
                        };
                        part.flex_1().flex_grow(share.unwrap_or(usual))
                    }
                    true if axis == Axis::Horizontal => part.flex_1(),
                    true if section.tall || Some(place) == first => part.flex_1(),
                    true => part.flex_none().h(px(OTHER_PANELS_HEIGHT)),
                })
                .when(place > 0, |part| {
                    let part = part.border_color(border);
                    match axis {
                        Axis::Vertical => part.border_t_1(),
                        Axis::Horizontal => part.border_l_1(),
                    }
                })
                .child(self.places.note(Part::Panel(name)))
                .child(header)
                .children(body)
                .children(line)
                .findable(|| format!("panel {name}"));
            parts.push(part);
        }
        let parts = div()
            .size_full()
            .flex()
            .bg(theme::SIDEBAR)
            .text_size(TEXT_SIZE)
            .map(|side| match axis {
                // Folded ones end up at the bottom.
                Axis::Vertical => side.flex_col().justify_end(),
                Axis::Horizontal => side,
            })
            .children(parts);
        let can_resize = !locked && (edge != Edge::Below || first.is_some());
        let side = div()
            .relative()
            .flex_none()
            .border_color(border)
            .map(|side| match edge {
                Edge::Left => side.w(size).h_full().border_r_1(),
                Edge::Right => side.w(size).h_full().border_l_1(),
                Edge::Below => side.h(size).w_full().border_t_1(),
            })
            .child(self.places.note(Part::Side(edge)))
            .child(parts)
            .when(can_resize, |side| {
                side.child(gpui::deferred(inner_edge(edge, cx)))
            });
        Some(side)
    }

    /// The heading of a panel, which moves it when it is dragged.
    fn heading(
        &self,
        name: &'static str,
        edge: Edge,
        locked: bool,
        folds: Stateful<Div>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let workspace = cx.weak_entity();
        folds
            .when(!locked, |folds| {
                folds.on_drag(Dragged::Panel(name), |dragged, _, _, cx| {
                    let dragged = *dragged;
                    cx.new(|_| dragged)
                })
            })
            .context_menu(move |mut menu, _, _| {
                for (to, text) in [
                    (Edge::Left, "Left of the terminals"),
                    (Edge::Right, "Right of the terminals"),
                    (Edge::Below, "Below the terminals"),
                ] {
                    let workspace = workspace.clone();
                    let item =
                        PopupMenuItem::new(text)
                            .checked(to == edge)
                            .on_click(move |_, _, cx| {
                                if to != edge {
                                    // This fails when the window has closed.
                                    let _ = workspace.update(cx, |workspace, cx| {
                                        workspace.move_panel(name, to, usize::MAX, cx);
                                    });
                                }
                            });
                    menu = menu.item(item);
                }
                menu
            })
            .into_any_element()
    }

    /// Makes the part of the window around the terminals take what is dragged there.
    pub(super) fn takes_panels(&mut self, body: Div, cx: &mut Context<Self>) -> Div {
        if !cx.has_active_drag() {
            self.landing = None;
        }
        body.child(self.places.note(Part::Body))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<Dragged>, _, cx| {
                let at = event.event.position;
                match *event.drag(cx) {
                    Dragged::Panel(_) => {
                        let landing = this.landing_at(at, cx);
                        if this.landing != landing {
                            this.landing = landing;
                            cx.notify();
                        }
                    }
                    Dragged::Edge(edge) => this.resize_side(edge, at, cx),
                    Dragged::Line { before, after } => this.resize_panels(before, after, at, cx),
                }
            }))
            .on_drop(cx.listener(|this, dragged: &Dragged, _, cx| {
                if let (Dragged::Panel(name), Some(landing)) = (*dragged, this.landing.take()) {
                    this.move_panel(name, landing.edge, landing.place, cx);
                }
            }))
    }

    fn landing_at(&self, at: Point<Pixels>, cx: &App) -> Option<Landing> {
        for edge in Edge::ALL {
            let side = self.places.get(Part::Side(edge));
            let Some(side) = side.filter(|side| self.shows_side(edge, cx) && side.contains(&at))
            else {
                continue;
            };
            let axis = axis(edge);
            let names = shown_at(edge, cx);
            let here: Vec<_> = (names.iter())
                .filter_map(|name| self.places.get(Part::Panel(name)))
                .collect();
            let middle = |panel: &Bounds<Pixels>| along(panel.center(), axis);
            let place = (here.iter().filter(|panel| middle(panel) < along(at, axis))).count();
            // A line before the next panel, or after the last one.
            let (_, end) = span(side, axis);
            let line = here.get(place).map_or(end, |next| span(*next, axis).0);
            let mut mark = side;
            match axis {
                Axis::Vertical => {
                    mark.size.height = px(3.);
                    mark.origin.y = px(line - 1.).min(side.bottom() - px(3.));
                }
                Axis::Horizontal => {
                    mark.size.width = px(3.);
                    mark.origin.x = px(line - 1.).min(side.right() - px(3.));
                }
            }
            // Counted with the ones that don't show.
            let all = panels(cx).at(edge, &ALL);
            let next = names.get(place);
            let place = next.and_then(|next| all.iter().position(|name| name == next));
            let place = place.unwrap_or(usize::MAX);
            return Some(Landing { edge, place, mark });
        }

        let all = self.places.get(Part::Terminals)?;
        if !all.contains(&at) {
            return None;
        }
        let part = |from: Pixels, whole: Pixels| f32::from(from) / f32::from(whole).max(1.);
        let (width, height) = (all.size.width, all.size.height);
        let (distance, edge) = [
            (part(at.x - all.left(), width), Edge::Left),
            (part(all.right() - at.x, width), Edge::Right),
            (part(all.bottom() - at.y, height), Edge::Below),
        ]
        .into_iter()
        .min_by(|(one, _), (other, _)| one.total_cmp(other))?;
        if distance > LANDING_ZONE {
            return None;
        }
        let size = panels(cx).side(edge).size;
        let mut mark = all;
        match edge {
            Edge::Left | Edge::Right => mark.size.width = px(size).min(width / 2.),
            Edge::Below => mark.size.height = px(size).min(height / 2.),
        }
        match edge {
            Edge::Left => {}
            Edge::Right => mark.origin.x = all.right() - mark.size.width,
            Edge::Below => mark.origin.y = all.bottom() - mark.size.height,
        }
        // After the ones that are there.
        let place = usize::MAX;
        Some(Landing { edge, place, mark })
    }

    pub(super) fn landing_mark(&self, cx: &App) -> Option<Div> {
        let mark = self.landing?.mark;
        let body = self.places.get(Part::Body)?;
        let accent = cx.theme().ring;
        let is_line = mark.size.width.min(mark.size.height) < px(4.);
        let at = mark.origin - body.origin;
        let mark = div()
            .absolute()
            .left(at.x)
            .top(at.y)
            .w(mark.size.width)
            .h(mark.size.height);
        Some(match is_line {
            true => mark.bg(accent),
            false => mark
                .bg(accent.opacity(0.15))
                .border_1()
                .border_color(accent),
        })
    }

    fn resize_side(&self, edge: Edge, at: Point<Pixels>, cx: &mut App) {
        let Some(side) = self.places.get(Part::Side(edge)) else {
            return;
        };
        let (size, smallest, largest) = match edge {
            Edge::Left => (at.x - side.left(), NARROWEST, WIDEST),
            Edge::Right => (side.right() - at.x, NARROWEST, WIDEST),
            Edge::Below => (side.bottom() - at.y, LOWEST, HIGHEST),
        };
        let size = f32::from(size).clamp(smallest, largest).round();
        window_state::change(|state| state.panels.side_mut(edge).size = size, cx);
    }

    /// Moves the line between two panels. All open ones there keep the size that they have now.
    fn resize_panels(
        &self,
        before: &'static str,
        after: &'static str,
        at: Point<Pixels>,
        cx: &mut App,
    ) {
        let edge = edge_of(before, cx);
        let axis = axis(edge);
        let here = shown_at(edge, cx).into_iter();
        let here = here.filter(|name| sidebar::is_open(name, cx));
        let here: Vec<_> = here
            .filter_map(|name| Some((name, span(self.places.get(Part::Panel(name))?, axis))))
            .collect();
        let find = |name| here.iter().find(|(panel, _)| *panel == name);
        let (Some((_, first)), Some((_, second))) = (find(before), find(after)) else {
            return;
        };
        let both = first.1 - first.0 + second.1 - second.0;
        // Folded ones can be between them.
        let between = second.0 - first.1;
        let largest = (both - SMALLEST_SHARE).max(SMALLEST_SHARE);
        let size = (along(at, axis) - first.0 - between).clamp(SMALLEST_SHARE, largest);
        let size = size.round();
        window_state::change(
            |state| {
                let shares = &mut state.panels.shares;
                for (name, (start, end)) in &here {
                    shares.insert((*name).into(), (end - start).round());
                }
                shares.insert(before.into(), size);
                shares.insert(after.into(), (both - size).round().max(1.));
            },
            cx,
        );
    }
}

/// In a window that has no room for more than `most`, the smallest size wins.
fn size_within(size: f32, smallest: f32, largest: f32, most: f32) -> f32 {
    size.clamp(smallest, most.clamp(smallest, largest))
}

/// Something to grab, which is wider than the line that it is over.
fn grip(id: impl Into<SharedString>, dragged: Dragged, across: Axis, cx: &App) -> Stateful<Div> {
    let accent = cx.theme().ring;
    div()
        .id(id.into())
        .absolute()
        .map(|grip| match across {
            Axis::Horizontal => {
                (grip.top_0().h_full().w(px(6.))).cursor(CursorStyle::ResizeLeftRight)
            }
            Axis::Vertical => (grip.left_0().w_full().h(px(6.))).cursor(CursorStyle::ResizeUpDown),
        })
        .occlude()
        .hover(|style| style.bg(accent.opacity(0.4)))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_drag(dragged, |dragged, _, _, cx| {
            let dragged = *dragged;
            cx.new(|_| dragged)
        })
}

/// The line between two panels, at the start of the second one.
fn line(before: &'static str, after: &'static str, axis: Axis, cx: &App) -> impl IntoElement {
    let line = grip(
        format!("line before {after}"),
        Dragged::Line { before, after },
        axis,
        cx,
    );
    let line = line.findable(|| format!("line before {after}"));
    match axis {
        Axis::Horizontal => line.left(px(-3.)),
        Axis::Vertical => line.top(px(-3.)),
    }
}

/// Where a side meets the terminals.
fn inner_edge(edge: Edge, cx: &App) -> impl IntoElement {
    let name = format!("edge {edge:?}");
    let across = match edge {
        Edge::Left | Edge::Right => Axis::Horizontal,
        Edge::Below => Axis::Vertical,
    };
    let grip = grip(name.clone(), Dragged::Edge(edge), across, cx).findable(|| name);
    match edge {
        Edge::Left => grip.right(px(-3.)),
        Edge::Right => grip.left(px(-3.)),
        Edge::Below => grip.top(px(-3.)),
    }
}
