//! Keeps what a window holds for the next start, and opens it again. Layouts that were saved by
//! name are opened in the same way.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{
    App, Axis, Bounds, Context, Entity, Global, Pixels, Size, WeakEntity, Window, WindowBounds,
    point, px, size,
};
use gpui_kit::base::dock::{DockLayout, DockPlacement, PaneNode, PaneRef, PanelInfo, PanelState};
use settings::{Pane, SavedLayout, SavedTab, SavedWindow, TabsAtStart};

use super::{Workspace, panel_id, tab_groups};
use crate::logins::Logins;
use crate::opening::Opening;
use crate::preferences::Preferences;
use crate::saved::{self, Saved};
use crate::session_view::SessionView;
use crate::terminal_view::grid_size;
use crate::window_state;

/// Before it is noted for the next start.
const DELAY: Duration = Duration::from_millis(500);

/// The ones whose tabs come back at the next start.
#[derive(Default)]
struct Remembered(Vec<WeakEntity<Workspace>>);

impl Global for Remembered {}

/// From now on, all windows are noted for the next start. Returns the ones of the last time, as
/// the settings want them.
pub fn windows_to_reopen(cx: &mut App) -> Vec<SavedWindow> {
    cx.set_global(Remembered::default());
    let mut windows = vec![];
    window_state::change(|state| windows = std::mem::take(&mut state.windows), cx);
    match cx.global::<Preferences>().start().tabs {
        TabsAtStart::Connect => {}
        TabsAtStart::Show => {
            let tabs =
                |window: &mut SavedWindow| each_tab(&mut window.tabs, &mut |t| t.waits = true);
            windows.iter_mut().for_each(tabs);
        }
        TabsAtStart::None => {
            // The place on the screen is still worth having.
            windows.truncate(1);
            windows
                .iter_mut()
                .for_each(|window| window.tabs = Pane::default());
        }
    }
    windows
}

fn each_tab(pane: &mut Pane, change: &mut impl FnMut(&mut SavedTab)) {
    match pane {
        Pane::Split { parts, .. } => parts.iter_mut().for_each(|part| each_tab(part, change)),
        Pane::Tabs { tabs, .. } => tabs.iter_mut().for_each(change),
    }
}

/// For when the app quits.
pub fn remember_all(cx: &mut App) {
    let Some(Remembered(all)) = cx.try_global() else {
        return;
    };
    for workspace in all.clone() {
        // This fails when its window has closed.
        let _ = workspace.update(cx, |workspace, cx| workspace.remember(cx));
    }
}

/// Where a window was, if that is still on a screen.
pub fn window_bounds(saved: &SavedWindow, cx: &App) -> Option<WindowBounds> {
    let [left, top, width, height] = saved.bounds?.map(px);
    let bounds = Bounds::new(point(left, top), size(width, height));
    // Its title bar has to be in reach.
    let grip = point(bounds.center().x, top + px(15.));
    let in_reach = (cx.displays().iter()).any(|display| display.bounds().contains(&grip));
    in_reach.then_some(match saved.maximized {
        true => WindowBounds::Maximized(bounds),
        false => WindowBounds::Windowed(bounds),
    })
}

/// How this window is kept for the next start.
#[derive(Default)]
pub(super) struct Memory {
    /// `None` if it isn't.
    id: Option<u64>,
    bounds: Option<[f32; 4]>,
    maximized: bool,
    soon: bool,
}

impl Workspace {
    /// Notes this window for the next start from now on, if the app does that.
    pub(super) fn start_remembering(&mut self, cx: &mut Context<Self>) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if !cx.has_global::<Remembered>() {
            return;
        }
        self.memory.id = Some(NEXT.fetch_add(1, Ordering::Relaxed));
        let this = cx.weak_entity();
        cx.global_mut::<Remembered>().0.push(this);
        cx.on_release(|this, cx| {
            this.remember(cx);
            let Some(id) = this.memory.id else { return };
            let all = &mut cx.global_mut::<Remembered>().0;
            all.retain(|window| window.upgrade().is_some());
            // The last one is what comes back.
            if !all.is_empty() {
                window_state::change(|state| state.windows.retain(|old| old.id != id), cx);
            }
        })
        .detach();
    }

    /// Called for every frame. Nothing is written if nothing has changed.
    pub(super) fn remember_soon(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (bounds, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(bounds) | WindowBounds::Fullscreen(bounds) => (bounds, false),
            WindowBounds::Maximized(bounds) => (bounds, true),
        };
        let (at, size) = (bounds.origin, bounds.size);
        self.memory.bounds = Some([at.x, at.y, size.width, size.height].map(|n| n.round().into()));
        self.memory.maximized = maximized;
        if self.memory.id.is_none() || std::mem::replace(&mut self.memory.soon, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DELAY).await;
            // This fails when the window has closed.
            let _ = this.update(cx, |this, cx| {
                this.memory.soon = false;
                this.remember(cx);
            });
        })
        .detach();
    }

    fn remember(&self, cx: &mut App) {
        let Some(id) = self.memory.id else {
            return;
        };
        let now = SavedWindow {
            id,
            bounds: self.memory.bounds,
            maximized: self.memory.maximized,
            tabs: self.tabs_now(cx),
        };
        let windows = &window_state::get(cx).windows;
        let place = windows.iter().position(|window| window.id == id);
        // A change draws every window again.
        if place.is_some_and(|place| windows[place] == now) {
            return;
        }
        window_state::change(
            |state| match place {
                Some(place) => state.windows[place] = now,
                None => state.windows.push(now),
            },
            cx,
        );
    }

    /// The tab groups and what is in them.
    fn tabs_now(&self, cx: &App) -> Pane {
        let dock = self.dock.read(cx);
        let Some(layout) = dock.layout(DockPlacement::Center) else {
            return Pane::default();
        };
        // It has the same shape, and the sizes as they are on screen.
        let sizes = dock.dump(cx).center;
        self.pane(layout.root(), &sizes, cx)
    }

    fn pane(&self, node: &PaneNode, sizes: &PanelState, cx: &App) -> Pane {
        match node.kind() {
            PaneRef::Split { axis, children, .. } => {
                let parts = children.iter().zip(&sizes.children);
                let mut parts: Vec<_> = parts.map(|(node, now)| self.pane(node, now, cx)).collect();
                if parts.len() == 1 {
                    return parts.remove(0);
                }
                let sizes = match &sizes.info {
                    PanelInfo::Stack { sizes, .. } => sizes.iter().map(|s| s.round().into()),
                    _ => return Pane::default(),
                };
                Pane::Split {
                    stacked: axis == Axis::Vertical,
                    sizes: sizes.collect(),
                    parts,
                }
            }
            PaneRef::Tabs { panels, active_ix } => {
                let tabs = panels.iter().filter_map(|panel| {
                    let tab = self.tabs.iter().find(|tab| panel_id(&tab.view) == *panel)?;
                    Some(SavedTab {
                        in_use: self.current.as_ref() == Some(&tab.view),
                        ..tab.view.read(cx).to_saved(cx)
                    })
                });
                Pane::Tabs {
                    shown: active_ix,
                    tabs: tabs.collect(),
                }
            }
        }
    }

    /// This window as a layout with a name. All of its tabs connect when it is opened.
    pub fn as_layout(&self, name: String, cx: &App) -> SavedLayout {
        let mut tabs = self.tabs_now(cx);
        each_tab(&mut tabs, &mut |tab| tab.waits = false);
        SavedLayout {
            name,
            panels: window_state::get(cx).panels.clone(),
            tabs,
        }
    }

    /// The tabs here that a layout has no place for.
    pub(super) fn left_over(&self, tabs: &Pane, cx: &App) -> Vec<Entity<SessionView>> {
        let mut here = self.reusable(cx);
        for tab in tabs.all_tabs() {
            take(&mut here, tab);
        }
        here.into_iter().map(|(_, view)| view).collect()
    }

    fn reusable(&self, cx: &App) -> Vec<(SavedTab, Entity<SessionView>)> {
        let tabs = self.tabs.iter().map(|tab| tab.view.clone());
        tabs.map(|view| (view.read(cx).to_saved(cx), view))
            .collect()
    }

    /// Replaces the tabs of this window. One that leads to the same device stays as it is, and the
    /// others end.
    pub fn arrange(&mut self, tabs: &Pane, window: &mut Window, cx: &mut Context<Self>) {
        // A new one takes the keyboard as soon as it is made.
        self.leave_current(window, cx);
        self.current = None;
        let mut build = Build {
            here: self.reusable(cx),
            in_use: None,
            first: None,
            problems: vec![],
        };
        let room = self.room_for_tabs(window, cx);
        let layout = self.build(tabs, room, &mut build, window, cx);
        let Build {
            here,
            in_use,
            first,
            problems,
        } = build;
        self.tabs
            .retain(|tab| !here.iter().any(|(_, gone)| *gone == tab.view));
        let layout = layout.unwrap_or_else(DockLayout::h_split);
        self.dock
            .update(cx, |dock, cx| dock.set_center(layout, window, cx));
        if let Some(view) = in_use.or(first) {
            self.select(&view, window, cx);
        }
        if let Some((name, error)) = problems.first() {
            let more = match problems.len() {
                1 => String::new(),
                all => format!(" {} more tabs are missing too.", all - 1),
            };
            let problem = format!("Could not open \"{name}\" again. {error}{more}");
            saved::show_problem(problem, cx);
        }
        cx.notify();
    }

    /// `None` if nothing in it could be opened.
    fn build(
        &mut self,
        pane: &Pane,
        room: Size<Pixels>,
        build: &mut Build,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<DockLayout> {
        match pane {
            Pane::Split {
                stacked,
                sizes,
                parts,
            } => {
                let whole = f32::from(if *stacked { room.height } else { room.width });
                // The window may have another size now.
                let known: f32 = sizes.iter().filter(|size| **size > 0.).sum();
                let even = whole / parts.len().max(1) as f32;
                let mut layout = match stacked {
                    true => DockLayout::v_split(),
                    false => DockLayout::h_split(),
                };
                let mut any = false;
                for (place, part) in parts.iter().enumerate() {
                    let size = sizes.get(place).copied().filter(|size| *size > 0.);
                    let length = px(size.map_or(even, |size| size / known * whole).round());
                    let room = match stacked {
                        true => gpui::size(room.width, length),
                        false => gpui::size(length, room.height),
                    };
                    if let Some(part) = self.build(part, room, build, window, cx) {
                        layout = layout.child(part, Some(length));
                        any = true;
                    }
                }
                any.then_some(layout)
            }
            Pane::Tabs { shown, tabs } => {
                let mut layout = DockLayout::tabs();
                let (mut count, mut active) = (0, 0);
                for (place, tab) in tabs.iter().enumerate() {
                    let view = match take(&mut build.here, tab) {
                        Some(view) => view,
                        None => match self.reopen(tab, room, window, cx) {
                            Ok(view) => view,
                            Err(error) => {
                                build.problems.push((tab.name.clone(), error));
                                continue;
                            }
                        },
                    };
                    if place == *shown {
                        active = count;
                        build.first.get_or_insert_with(|| view.clone());
                    }
                    if tab.in_use {
                        build.in_use = Some(view.clone());
                    }
                    layout = layout.panel(view);
                    count += 1;
                }
                (count > 0).then(|| layout.active_index(active))
            }
        }
    }

    fn reopen(
        &mut self,
        tab: &SavedTab,
        mut room: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Entity<SessionView>, String> {
        let sessions = cx.global::<Saved>().sessions().clone();
        let credentials = cx.global::<Logins>().credentials().clone();
        let opening = Opening::again(tab, &sessions, &credentials)?;
        let settings = (cx.global::<Preferences>()).for_session(&opening.settings);
        room.height -= tab_groups::BAR_HEIGHT;
        let grid = grid_size(room, &settings, window, cx);
        let view = self
            .add_tab(opening, grid, window, cx)
            .map_err(|error| error.to_string())?;
        view.update(cx, |view, cx| {
            if tab.renamed {
                view.rename(tab.name.clone(), cx);
            }
            view.leave(window, cx);
        });
        Ok(view)
    }
}

struct Build {
    /// The tabs that are open and haven't got a place yet.
    here: Vec<(SavedTab, Entity<SessionView>)>,
    in_use: Option<Entity<SessionView>>,
    /// That a group shows.
    first: Option<Entity<SessionView>>,
    problems: Vec<(String, String)>,
}

/// The first one that leads to the same device.
fn take(
    here: &mut Vec<(SavedTab, Entity<SessionView>)>,
    wanted: &SavedTab,
) -> Option<Entity<SessionView>> {
    let place = here.iter().position(|(tab, _)| tab.same_device(wanted))?;
    Some(here.remove(place).1)
}
