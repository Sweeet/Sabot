//! What the speed checks share: made-up terminal output, and a way to compare times between
//! machines.
//!
//! The checks are ordinary tests called `speed_...`, next to the code they check. They are ignored
//! by default, because only a release build on a machine with nothing else to do gives useful times.

use std::fmt::Write as _;
use std::hint::black_box;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Repeats `work` and returns the shortest time, because other programs can only make it longer.
pub fn fastest(times: usize, mut work: impl FnMut()) -> Duration {
    let time = |_| {
        let started = Instant::now();
        work();
        started.elapsed()
    };
    (0..times).map(time).min().expect("at least one run")
}

/// Fails if `time` is more than `limit` times as long as this machine takes for a fixed piece of
/// work. Build machines differ in speed, so a limit in milliseconds would have to be very loose.
///
/// Limits are about 1.5 times what a check needed when its limit was set, so smaller slowdowns pass.
/// When a change is worth being slower, raise the limit in that change and say why.
pub fn check(what: &str, time: Duration, limit: f64) {
    static REFERENCE: OnceLock<Duration> = OnceLock::new();
    let reference = *REFERENCE.get_or_init(|| fastest(20, reference_work));
    let used = time.as_secs_f64() / reference.as_secs_f64();
    println!("{what}: {used:.2} of {limit:.2} allowed ({time:.2?}, reference {reference:.2?})");
    assert!(
        used <= limit,
        "{what} is too slow: {used:.2}, and the limit is {limit:.2}"
    );
}

/// Windows needs its own limits: the same code took 1.5 to 2.7 times as long there, compared with the
/// reference. They come from GitHub's Windows machine, and the others from the Linux cloud machine.
pub fn limit(windows: f64, other: f64) -> f64 {
    if cfg!(windows) { windows } else { other }
}

/// Does what a terminal mostly does: looks at each byte and writes a cell. It must never change,
/// because every limit is relative to it.
fn reference_work() {
    let text = plain(200, 500);
    let mut cells = vec![[0u32; 6]; 200 * 1000];
    for _ in 0..10 {
        let mut at = 0;
        for &byte in black_box(text.as_bytes()) {
            match byte {
                b'\r' => at -= at % 200,
                b'\n' => at = (at + 200) % cells.len(),
                byte => {
                    cells[at] = [byte.into(), 1, 2, 3, 4, 5];
                    at = (at + 1) % cells.len();
                }
            }
        }
        black_box(&mut cells);
    }
}

const WORDS: [&str; 16] = [
    "GigabitEthernet",
    "is",
    "up,",
    "line",
    "protocol",
    "down",
    "MTU",
    "bytes,",
    "Encapsulation",
    "ARPA,",
    "input",
    "errors,",
    "COMPLD",
    "neighbor",
    "description",
    "UPLINK",
];

/// Lines of made-up device output, one column short of `columns` so that none wraps. Before each
/// word it calls `style`. The same arguments always give the same text.
fn lines(columns: usize, count: usize, style: impl Fn(u32, &mut String)) -> String {
    let mut random = 0x9E37_79B9_u32;
    let mut out = String::new();
    for _ in 0..count {
        let mut left = columns - 1;
        while left > 0 {
            // xorshift32
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            let mut word = match random % 3 {
                0 => format!("{} ", random >> 12),
                _ => format!("{} ", WORDS[(random >> 8) as usize % WORDS.len()]),
            };
            word.truncate(left);
            left -= word.len();
            style(random >> 16, &mut out);
            out.push_str(&word);
        }
        out.push_str("\r\n");
    }
    out
}

pub fn plain(columns: usize, count: usize) -> String {
    lines(columns, count, |_, _| {})
}

/// A new color for every word, and some of them bold.
pub fn colored(columns: usize, count: usize) -> String {
    lines(columns, count, |random, out| {
        let (bold, color) = (random % 2, random / 2 % 256);
        write!(out, "\x1b[{bold};38;5;{color}m").expect("a string takes any text");
    })
}

/// 50 regexes for highlighting. Some match in every line of made-up output, and most never do.
pub fn patterns() -> Vec<String> {
    let common = WORDS.iter().map(|word| word.replace(',', ""));
    let rare = (0..50 - WORDS.len()).map(|i| match i % 3 {
        0 => format!(r"%[A-Z]+-{i}-[A-Z]+"),
        1 => format!(r"\bstate{i} (?:down|failed)\b"),
        _ => format!("keyword-{i}"),
    });
    common.chain(rare).collect()
}
