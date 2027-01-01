//! The one async runtime that every network and serial connection runs on.

use std::io;
use std::sync::OnceLock;

use tokio::runtime::{Builder, Handle, Runtime};

/// Starts it on first use.
pub(crate) fn handle() -> io::Result<Handle> {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime.handle().clone());
    }
    let runtime = Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("network")
        .enable_all()
        .build()?;
    if let Err(extra) = RUNTIME.set(runtime) {
        // Two connections got here at once. Dropping it would panic in async code.
        extra.shutdown_background();
    }
    handle()
}
