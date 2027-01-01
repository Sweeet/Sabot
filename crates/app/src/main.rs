// A release build on Windows opens no console window beside the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod boxes;
mod button_bar;
mod button_form;
mod command_form;
mod command_list;
mod command_window;
mod connect_bar;
mod connection;
mod connection_log;
mod credentials_panel;
mod file_list;
mod file_names;
#[cfg(test)]
#[path = "../../engine/tests/common/file_server.rs"]
mod file_server;
mod files_panel;
mod find;
mod findable;
mod form_values;
mod forwards;
mod icons;
mod import_panel;
mod jump_picker;
mod keys;
mod library;
mod logins;
mod logon;
mod mark;
mod opening;
mod panel;
mod paste;
mod preferences;
mod question_form;
mod quick_connect;
mod reconnect;
mod saved;
mod saved_output;
mod scrollbar;
mod serial;
mod session_log;
mod session_tree;
mod session_view;
mod settings_panel;
mod sidebar;
mod smoke;
#[cfg(test)]
mod speed;
#[cfg(test)]
#[path = "../../engine/tests/common/ssh_server.rs"]
mod ssh_server;
mod step_rows;
mod template_list;
mod template_picker;
mod terminal_view;
mod text_file;
mod theme;
mod tree;
mod window_state;
mod workspace;

use std::process::{ExitCode, exit};

use gpui::{App, AppContext as _, Bounds, QuitMode, WindowBounds, WindowOptions, point, px, size};

use connection::{Connection, USAGE};
use saved::Saved;
use workspace::Workspace;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let smoke_test = args.first().is_some_and(|arg| arg == "--smoke-test");
    if smoke_test {
        args.remove(0);
    }
    if args.first().is_some_and(|arg| arg.starts_with('-')) {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    // Without one, the window opens with Quick Connect.
    let connection = (!args.is_empty()).then(|| Connection::from_args(args));
    let connection = match connection.transpose() {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    if smoke_test {
        smoke::start_timeout();
    }

    gpui_platform::application()
        .with_assets(icons::Icons)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::init(cx);
            terminal_view::init(cx);
            workspace::init(cx);
            // Closing the window ends the sessions, and their logs still need a moment.
            cx.on_app_quit(|_| engine::logs_finished()).detach();
            cx.spawn(async move |cx| {
                preferences::load(cx).await;
                window_state::load(cx).await;
                saved::load(cx).await;
                logins::load(cx).await;
                library::load(cx).await;
                cx.update(|cx| open_window(connection, smoke_test, cx));
            })
            .detach();
        });

    if smoke_test {
        eprintln!("smoke test failed: the app quit before drawing");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

pub fn open_window(connection: Option<Connection>, smoke_test: bool, cx: &mut App) {
    let mut bounds = Bounds::centered(None, size(px(1100.), px(700.)), cx);
    // Another window must not hide the ones there are.
    bounds.origin += point(px(30.), px(30.)) * (cx.windows().len() % 8) as f32;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(560.), px(300.))),
        ..workspace::window_options()
    };
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        if smoke_test {
            smoke::exit_after_first_frame(window);
        }
        cx.new(|cx| {
            let mut workspace = Workspace::new(window, cx);
            match connection {
                Some(connection) => {
                    if let Err(error) = workspace.open(connection, None, window, cx) {
                        eprintln!("could not start a session: {error}");
                        exit(1);
                    }
                }
                // With sessions to choose from, a form would be in the way.
                None if cx.global::<Saved>().sessions().sessions.is_empty() => {
                    workspace.toggle_quick_connect(window, cx);
                }
                None => workspace.find_session(window, cx),
            }
            workspace
        })
    });
    cx.spawn(async move |_| {
        if let Err(error) = opening.await {
            eprintln!("could not open the window: {error:#}");
            // On macOS, quitting the app always exits with 0, so exit directly.
            exit(1);
        }
    })
    .detach();
    cx.activate(true);
}
