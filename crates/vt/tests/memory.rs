//! Memory of a full history. It counts what the program asks for, so it gives the same answer on
//! every system. This file holds one test, because the count covers the whole process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use vt::{HISTORY_LINES, Scroll, Size, create_terminal};

/// The PRD's target.
const LIMIT: usize = 650_000_000;

struct Counting;

static USED: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn add(bytes: usize) {
    PEAK.fetch_max(USED.fetch_add(bytes, Relaxed) + bytes, Relaxed);
}

// SAFETY: every call goes to the system's allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        add(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        USED.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn a_full_history_stays_within_the_limit() {
    let size = Size {
        columns: 200,
        rows: 50,
    };
    let mut terminal = create_terminal(size);
    let mut replies = Vec::new();
    // Every line is stored at full width, so short ones use as much memory as long ones.
    let lines = HISTORY_LINES + usize::from(size.rows);
    for first in (0..lines + 1000).step_by(1000) {
        let text: String = (first..first + 1000).map(|i| format!("{i}\r\n")).collect();
        terminal.feed(text.as_bytes(), &mut replies);
    }

    terminal.scroll(Scroll::Top);
    let screen = terminal.screen();
    assert_eq!(screen.history_lines, 128_000);
    assert_eq!(screen.scroll_offset, 128_000);
    let used = USED.load(Relaxed);
    let peak = PEAK.load(Relaxed);
    println!("{used} bytes in use, {peak} at the peak");
    assert!(peak < LIMIT, "{peak} bytes");
}
