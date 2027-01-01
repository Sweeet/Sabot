//! Moving panels, the lock, and windows that come back.

use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use gpui::{Axis, Entity, Pixels, Point, TestAppContext, VisualTestContext, point, px};
use settings::{Edge, Pane, SavedWindow, Settings, State, StateFile, TabsAtStart};

use super::actions::{AppAction, Tabs};
use super::tests::*;
use super::{Workspace, reopen};
use crate::command_window::CommandWindow;
use crate::session_tree::SessionTree;
use crate::session_view::TabStatus;
use crate::{findable, preferences, saved, sidebar, window_state};

fn state(cx: &mut VisualTestContext) -> State {
    cx.update(|_, cx| window_state::get(cx).clone())
}

fn panels_at(edge: Edge, cx: &mut VisualTestContext) -> Vec<String> {
    let mut panels = state(cx).panels.side(edge).panels.clone();
    // It is closed in these tests.
    panels.retain(|name| name != CommandWindow::NAME);
    panels
}

/// A place in the terminals, as parts of their width and height.
fn in_terminals(
    workspace: &Entity<Workspace>,
    across: f32,
    down: f32,
    cx: &mut VisualTestContext,
) -> Point<Pixels> {
    let id = tab(workspace, 0, cx).entity_id();
    middle(format!("pane {id}"), cx);
    let bounds = findable::last_bounds(&format!("pane {id}")).unwrap();
    bounds.origin + point(bounds.size.width * across, bounds.size.height * down)
}

fn heading(name: &str, cx: &mut VisualTestContext) -> Point<Pixels> {
    middle(format!("heading {name}"), cx)
}

fn size_of(name: &str, cx: &mut VisualTestContext) -> (f32, f32) {
    middle(name.into(), cx);
    let size = findable::last_bounds(name).unwrap().size;
    (size.width.into(), size.height.into())
}

#[gpui::test]
fn panels_go_where_they_are_dragged(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let mut device = connect(&workspace, cx);
    wait_for(&workspace, &[TabStatus::Connected], cx);
    for name in ["Files", "Templates"] {
        cx.update(|_, cx| sidebar::set_open(name, true, cx));
    }

    // Too far from an edge, nothing moves.
    let (from, to) = (heading("Files", cx), in_terminals(&workspace, 0.5, 0.3, cx));
    let before = state(cx);
    drag(from, to, cx);
    assert!(state(cx) == before);
    let to = in_terminals(&workspace, 0.95, 0.5, cx);
    drag(from, to, cx);
    assert_eq!(panels_at(Edge::Right, cx), ["Files"]);
    assert_eq!(size_of("panel Files", cx).0, 259.);
    // Below, and then another one on its right half, which puts it after the first.
    for name in ["Port forwards", "Templates"] {
        let from = heading(name, cx);
        let to = in_terminals(&workspace, 0.5, 0.95, cx);
        drag(from, to, cx);
    }
    assert_eq!(panels_at(Edge::Below, cx), ["Port forwards", "Templates"]);
    // In front of the first one.
    let (from, mut to) = (heading("Templates", cx), heading("Port forwards", cx));
    to.x = findable::last_bounds("panel Port forwards").unwrap().left() + px(4.);
    drag(from, to, cx);
    assert_eq!(panels_at(Edge::Below, cx), ["Templates", "Port forwards"]);
    // The click on the way didn't fold them, and the keyboard is still in the terminal.
    cx.update(|_, cx| assert!(sidebar::is_open("Files", cx)));
    cx.simulate_input("a");
    expect(&mut device, "a");

    // A hidden side comes back when one of its panels is needed.
    run(AppAction::ToggleSide(Edge::Right), cx);
    workspace.read_with(cx, |workspace, cx| assert!(!workspace.shows_files(cx)));
    run(AppAction::ToggleFiles, cx);
    workspace.read_with(cx, |workspace, cx| assert!(workspace.shows_files(cx)));

    run(AppAction::ResetPanels, cx);
    let names = ["Sessions", "Templates", "Files", "Port forwards"];
    let tops: Vec<_> = names.map(|name| heading(name, cx)).into();
    assert!(tops.is_sorted_by_key(|at| at.y) && tops.iter().all(|at| at.x < px(230.)));
}

#[gpui::test]
fn panels_are_resized_until_the_layout_is_locked(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let _devices: Vec<_> = (0..2).map(|_| connect(&workspace, cx)).collect();
    wait_for(&workspace, &[TabStatus::Connected; 2], cx);
    run(AppAction::Split(Axis::Horizontal), cx);
    cx.update(|_, cx| sidebar::set_open("Files", true, cx));
    let moved = |from: Point<Pixels>, x: f32, y: f32, cx: &mut VisualTestContext| {
        drag(from, from + point(px(x), px(y)), cx);
    };

    let edge = middle("edge Left".into(), cx);
    moved(edge, 60., 0., cx);
    let width = state(cx).panels.left.size;
    assert!((width - 250.).abs() < 3., "{width}");
    let before = (
        size_of("panel Sessions", cx).1,
        size_of("panel Files", cx).1,
    );
    let line = middle("line before Files".into(), cx);
    moved(line, 0., -50., cx);
    let after = (
        size_of("panel Sessions", cx).1,
        size_of("panel Files", cx).1,
    );
    assert!(
        (before.0 - after.0 - 50.).abs() < 3.,
        "{before:?} {after:?}"
    );
    assert!(
        (after.1 - before.1 - 50.).abs() < 3.,
        "{before:?} {after:?}"
    );
    // It can't be pushed away completely.
    let line = middle("line before Files".into(), cx);
    moved(line, 0., 2000., cx);
    assert!(size_of("panel Files", cx).1 >= 55.);

    let pane = |index: usize, cx: &mut VisualTestContext| {
        let id = tab(&workspace, index, cx).entity_id();
        size_of(&format!("pane {id}"), cx).0
    };
    let between = |cx: &mut VisualTestContext| {
        pane(1, cx);
        let id = tab(&workspace, 1, cx).entity_id();
        let bounds = findable::last_bounds(&format!("pane {id}")).unwrap();
        point(bounds.left(), bounds.center().y)
    };
    let (line, width) = (between(cx), pane(0, cx));
    moved(line, 80., 0., cx);
    assert!((pane(0, cx) - width - 80.).abs() < 3.);

    run(AppAction::LockLayout, cx);
    let (locked, width, groups_before) = (state(cx), pane(0, cx), groups(&workspace, cx));
    let edge = middle("edge Left".into(), cx);
    let files = heading("Files", cx);
    let line = between(cx);
    for from in [edge, line, files] {
        moved(from, 90., -40., cx);
    }
    // The click still counts where a drag can't start.
    cx.update(|_, cx| sidebar::set_open("Files", true, cx));
    let (from, mut to) = (tab_at(&workspace, 0, cx), tab_at(&workspace, 1, cx));
    drag(from, to, cx);
    to = in_terminals(&workspace, 0.5, 0.95, cx);
    drag(from, to, cx);
    let now = state(cx);
    assert!(now.panels.left == locked.panels.left && now.panels.shares == locked.panels.shares);
    assert_eq!(panels_at(Edge::Below, cx), locked.panels.below.panels);
    assert_eq!(groups(&workspace, cx), groups_before);
    assert_eq!(pane(0, cx), width);
    // What is done on purpose still works.
    run(AppAction::NextGroup, cx);
    run(AppAction::CloneTab, cx);
    assert_eq!(groups(&workspace, cx).concat().len(), 3);

    run(AppAction::LockLayout, cx);
    let to = tab_at(&workspace, 1, cx);
    let from = tab_at(&workspace, 0, cx);
    drag(from, to, cx);
    assert_ne!(groups(&workspace, cx), groups_before);
}

/// Another window, which the app remembers, with what was in an earlier one.
fn reopened(
    saved: SavedWindow,
    cx: &mut VisualTestContext,
) -> (Entity<Workspace>, VisualTestContext) {
    let (workspace, cx) = cx.add_window_view(|window, cx| {
        let mut workspace = Workspace::new(window, cx);
        workspace.arrange(&saved.tabs, window, cx);
        workspace
    });
    cx.run_until_parked();
    (workspace, cx.clone())
}

/// How many connections arrive within a moment.
fn arrivals(listener: &TcpListener) -> Vec<TcpStream> {
    std::thread::sleep(Duration::from_millis(300));
    listener.set_nonblocking(true).unwrap();
    std::iter::from_fn(|| listener.accept().ok())
        .map(|(device, _)| {
            device.set_nonblocking(false).unwrap();
            device
        })
        .collect()
}

#[gpui::test]
fn a_window_comes_back_after_a_restart(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| assert!(reopen::windows_to_reopen(cx).is_empty()));
    workspace.update(cx, |workspace, cx| workspace.start_remembering(cx));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    save_device("a", "lab-rtr", "127.0.0.1", cx);
    cx.update(|_, cx| {
        let with_port = move |all: &mut settings::Sessions| {
            let mut session = all.session("a").unwrap().clone();
            session.settings.port = Some(port);
            all.put_session(session);
        };
        saved::change(with_port, cx);
    });
    let mut devices: Vec<_> = (0..3)
        .map(|_| connect_to(&listener, &workspace, cx))
        .collect();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_saved("a", window, cx)
    });
    devices.push(listener.accept().unwrap().0);
    let connected = TabStatus::Connected;
    wait_for(&workspace, &[connected; 4], cx);
    // Tab 3 on the right, tab 2 below it, and the two others on the left.
    run(AppAction::Split(Axis::Horizontal), cx);
    let below = {
        let id = tab(&workspace, 3, cx).entity_id();
        middle(format!("pane {id}"), cx);
        let bounds = findable::last_bounds(&format!("pane {id}")).unwrap();
        point(bounds.center().x, bounds.bottom() - px(10.))
    };
    let from = tab_at(&workspace, 2, cx);
    drag(from, below, cx);
    select(&workspace, 1, cx);
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.tabs[0]
            .view
            .update(cx, |view, cx| view.rename("core".into(), cx));
    });
    run(AppAction::Disconnect(Tabs::This), cx);
    wait_for(
        &workspace,
        &[connected, TabStatus::Closed, connected, connected],
        cx,
    );
    assert_eq!(groups(&workspace, cx), [vec![0, 1], vec![3], vec![2]]);

    // The app quits. Everything goes through the file.
    cx.update(|_, cx| reopen::remember_all(cx));
    let folder = tempfile::tempdir().unwrap();
    let file = StateFile::at(folder.path().join("state.toml"));
    file.write(&state(cx)).unwrap();
    let text = std::fs::read_to_string(folder.path().join("state.toml")).unwrap();
    let mut read = file.read();
    assert_eq!(read.windows.len(), 1, "{text}");
    let window = read.windows.remove(0);
    assert!(window.bounds.is_some());
    assert!(arrivals(&listener).is_empty());

    let (again, mut cx) = reopened(window.clone(), cx);
    let cx = &mut cx;
    assert_eq!(groups(&again, cx), [vec![0, 1], vec![2], vec![3]]);
    let mut devices = arrivals(&listener);
    assert_eq!(devices.len(), 3, "{text}");
    let names = again.read_with(cx, |workspace, cx| {
        let tabs = workspace.tabs.iter();
        let names: Vec<_> = tabs
            .map(|tab| tab.view.read(cx).name().to_owned())
            .collect();
        names
    });
    assert_eq!(names, ["core", "127.0.0.1", "lab-rtr", "127.0.0.1"]);
    wait_for(
        &again,
        &[connected, TabStatus::Closed, connected, connected],
        cx,
    );
    // The tab that was in use has the keyboard, and connects when it is told to.
    assert_eq!(in_use(&again, cx), Some(1));
    run(AppAction::Reconnect(Tabs::This), cx);
    wait_for(&again, &[connected; 4], cx);
    devices.extend(arrivals(&listener));
    cx.simulate_input("a");
    expect(&mut devices[3], "a");

    // Without connecting, and with a session that is gone.
    cx.update(|_, cx| {
        preferences::change(
            |settings: &mut Settings| settings.start.tabs = TabsAtStart::Show,
            cx,
        );
        saved::change(|all| all.remove("a"), cx);
        window_state::change(|state| state.windows = vec![window], cx);
    });
    cx.run_until_parked();
    let mut windows = cx.update(|_, cx| reopen::windows_to_reopen(cx));
    let (quiet, mut cx) = reopened(windows.remove(0), cx);
    let cx = &mut cx;
    assert_eq!(groups(&quiet, cx), [vec![0, 1], vec![2]]);
    wait_for(&quiet, &[TabStatus::Closed; 3], cx);
    assert!(arrivals(&listener).is_empty());
    cx.update(|_, cx| {
        let problem = cx.global::<saved::Saved>().problem().unwrap().to_string();
        assert!(problem.contains("lab-rtr"), "{problem}");
    });
}

#[gpui::test]
fn only_the_last_window_comes_back(cx: &mut TestAppContext) {
    let (_first, cx) = open_window(cx);
    cx.update(|_, cx| reopen::windows_to_reopen(cx));
    let (one, mut one_cx) = reopened(SavedWindow::default(), cx);
    let (two, mut two_cx) = reopened(SavedWindow::default(), cx);
    let _devices = [connect(&one, &mut one_cx), connect(&two, &mut two_cx)];
    cx.update(|_, cx| reopen::remember_all(cx));
    let tabs = |cx: &mut VisualTestContext| {
        let windows = state(cx).windows;
        let count = |window: &SavedWindow| window.tabs.all_tabs().len();
        windows.iter().map(count).collect::<Vec<_>>()
    };
    assert_eq!(tabs(cx), [1, 1]);
    drop(one);
    one_cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert_eq!(tabs(cx), [1]);
    drop(two);
    two_cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert_eq!(tabs(cx), [1]);
}

#[gpui::test]
fn a_layout_keeps_the_tabs_that_are_in_it(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let listeners: Vec<_> = (0..3)
        .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
        .collect();
    let mut devices: Vec<_> = (listeners[..2].iter())
        .map(|listener| connect_to(listener, &workspace, cx))
        .collect();
    let connected = TabStatus::Connected;
    wait_for(&workspace, &[connected; 2], cx);
    run(AppAction::Split(Axis::Horizontal), cx);
    let from = heading(SessionTree::NAME, cx);
    let to = in_terminals(&workspace, 0.5, 0.95, cx);
    drag(from, to, cx);
    let layout = workspace.read_with(cx, |workspace, cx| workspace.as_layout("Lab".into(), cx));
    assert!(matches!(&layout.tabs, Pane::Split { parts, .. } if parts.len() == 2));

    // Then somebody closes one, opens another device and tidies up.
    run(AppAction::Close(Tabs::This), cx);
    devices.pop();
    let _other = connect_to(&listeners[2], &workspace, cx);
    wait_for(&workspace, &[connected; 2], cx);
    run(AppAction::ResetPanels, cx);
    let open = |cx: &mut VisualTestContext| {
        let layout = Box::new(layout.clone());
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.open_layout(layout, window, cx);
        });
        cx.run_until_parked();
    };
    // A session that would end is asked about.
    open(cx);
    cx.simulate_keystrokes("escape");
    assert_eq!(groups(&workspace, cx), [[0, 1]]);
    open(cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(groups(&workspace, cx), [[0], [1]]);
    assert_eq!(panels_at(Edge::Below, cx), [SessionTree::NAME]);
    let mut again = listeners[1].accept().unwrap().0;
    wait_for(&workspace, &[connected; 2], cx);
    cx.simulate_input("a");
    expect(&mut again, "a");
    // The first one never lost its connection.
    select(&workspace, 0, cx);
    cx.simulate_input("b");
    expect(&mut devices[0], "b");
    assert!(arrivals(&listeners[0]).is_empty());
    // Now everything is in it, so nothing is asked.
    open(cx);
    assert_eq!(statuses(&workspace, cx), [connected; 2]);
    workspace.read_with(cx, |workspace, _| assert!(workspace.question.is_none()));
}
