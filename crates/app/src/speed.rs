//! Speed of drawing the terminal in a real window. See the `bench` crate for how to run this.

use std::sync::mpsc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use engine::{Event, Link, Session, Transport, create_terminal};
use gpui::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};

use crate::preferences::Preferences;
use crate::terminal_view::{TerminalView, grid_size};

struct FakeDevice(mpsc::Sender<Link>);

impl Transport for FakeDevice {
    fn start(self: Box<Self>, link: Link) {
        self.0.send(link).expect("the test is waiting for the link");
    }
}

/// Measures the work on the UI thread for one frame, up to handing it to the graphics card. All of
/// the text and colors are new in every frame, as they are while output floods in.
#[test]
#[ignore = "speed check"]
fn speed_of_drawing() {
    let (sender, times) = mpsc::channel();
    gpui_platform::application().run(move |cx| {
        gpui_kit::init(cx);
        cx.set_global(Preferences::default());
        crate::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(1000.), px(650.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        cx.spawn(async move |cx| {
            let (device, link) = mpsc::channel();
            let opening = cx.open_window(options, move |window, cx| {
                let grid = grid_size(window.viewport_size(), &Default::default(), window, cx);
                let session =
                    Session::open(FakeDevice(device), grid, create_terminal).expect("a session");
                cx.new(|cx| TerminalView::new(session, Default::default(), grid, window, cx))
            });
            let window = opening.await.expect("a window");
            let link = link.recv().expect("the session's link");
            let result = window.update(cx, |view, _, _| (view.session().clone(), view.grid()));
            let (session, grid) = result.expect("the window is open");

            let (columns, rows) = (grid.columns.into(), usize::from(grid.rows));
            let text = bench::colored(columns, rows * 100);
            let lines: Vec<&str> = text.lines().collect();
            let mut fastest = Duration::MAX;
            for (frame, lines) in lines.chunks(rows).enumerate() {
                // The last line says which frame it is, to know when the whole screen has arrived.
                let end = format!("frame {frame}");
                let output = format!("\x1b[H{}\r\n\x1b[0m\x1b[K{end}", lines[1..].join("\r\n"));
                let output = Event::Output(output.into_bytes());
                link.events.send(output).await.expect("a session");
                while session.screen().lines.last() != Some(&end) {
                    sleep(Duration::from_millis(1));
                }
                let time = cx.update_window(window.into(), |_, window, cx| {
                    window.refresh();
                    let started = Instant::now();
                    window.draw(cx).clear(cx);
                    started.elapsed()
                });
                fastest = fastest.min(time.expect("the window is open"));
            }
            sender.send((grid, fastest)).expect("the test is waiting");
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    let (grid, fastest) = times.try_recv().expect("the window was drawn");
    println!("grid: {} by {}", grid.columns, grid.rows);
    bench::check("drawing a screen", fastest, bench::limit(1., 0.4));
}
