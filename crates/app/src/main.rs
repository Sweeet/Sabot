// A release build on Windows opens no console window beside the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod boxes;
mod connection;
mod connection_log;
mod keys;
mod panel;
mod question_form;
mod scrollbar;
mod serial;
mod session_view;
mod smoke;
#[cfg(test)]
mod speed;
mod terminal_view;
mod theme;

use std::process::{ExitCode, exit};

use gpui::{
    App, AppContext as _, Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};

use connection::{Connection, USAGE};
use session_view::SessionView;
use terminal_view::grid_size;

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
    let connection = match Connection::from_args(args) {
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
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::init(cx);
            terminal_view::init(cx);
            open_main_window(connection, smoke_test, cx);
        });

    if smoke_test {
        eprintln!("smoke test failed: the app quit before drawing");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn open_main_window(connection: Connection, smoke_test: bool, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1000.), px(650.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Sabot".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        if smoke_test {
            smoke::exit_after_first_frame(window);
        }
        let grid = grid_size(window);
        let session = connection.open(grid).unwrap_or_else(|error| {
            eprintln!("could not start a session: {error}");
            exit(1);
        });
        cx.new(|cx| SessionView::new(connection, session, grid, window, cx))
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
