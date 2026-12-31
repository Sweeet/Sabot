// A release build on Windows opens no console window beside the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod boxes;
mod connection;
mod connection_log;
mod keys;
mod panel;
mod question_form;
mod quick_connect;
mod scrollbar;
mod serial;
mod session_view;
mod smoke;
#[cfg(test)]
mod speed;
mod terminal_view;
mod theme;
mod workspace;

use std::process::{ExitCode, exit};

use gpui::{App, AppContext as _, Bounds, QuitMode, WindowBounds, WindowOptions, px, size};

use connection::{Connection, USAGE};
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
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::init(cx);
            match std::env::var("TRY_TEXT").as_deref() {
                Ok("gray") => cx.set_text_rendering_mode(gpui::TextRenderingMode::Grayscale),
                Ok("sub") => cx.set_text_rendering_mode(gpui::TextRenderingMode::Subpixel),
                _ => {}
            }
            if let Ok(dir) = std::env::var("TRY_FONTS") {
                let fonts = std::fs::read_dir(dir).unwrap();
                let fonts = fonts.map(|f| std::fs::read(f.unwrap().path()).unwrap().into());
                cx.text_system().add_fonts(fonts.collect()).unwrap();
            }
            terminal_view::init(cx);
            workspace::init(cx);
            open_main_window(connection, smoke_test, cx);
        });

    if smoke_test {
        eprintln!("smoke test failed: the app quit before drawing");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn open_main_window(connection: Option<Connection>, smoke_test: bool, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1100.), px(700.)), cx);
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
                None => workspace.toggle_quick_connect(window, cx),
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
