//! `--smoke-test`: open the real window, draw a frame, then exit with 0.
//! Automated builds use it to check that each system can show the app.

use std::{process::exit, thread, time::Duration};

use gpui::Window;

const TIMEOUT: Duration = Duration::from_secs(30);

/// Fails the test if no frame arrives. It runs on its own thread because a
/// stuck UI thread is one of the failures to catch.
pub fn start_timeout() {
    thread::spawn(|| {
        thread::sleep(TIMEOUT);
        eprintln!("smoke test failed: nothing drawn after {TIMEOUT:?}");
        exit(1);
    });
}

/// GPUI runs these callbacks just before it presents a frame, so reaching the
/// second one means the first frame was presented.
pub fn exit_after_first_frame(window: &Window) {
    window.on_next_frame(|window, _| {
        window.on_next_frame(|_, cx| {
            let compositor = cx.compositor_name();
            println!("smoke test passed: drew a frame ({compositor})");
            exit(0);
        });
    });
}
