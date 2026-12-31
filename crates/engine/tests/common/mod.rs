//! Test helpers.

#![allow(dead_code)] // Each test file uses a different part.

use std::time::Duration;

use engine::{Event, Link, Output, Screen, Session, Size, Status, Transport};
use tokio::sync::oneshot;

pub const SIZE: Size = Size {
    columns: 80,
    rows: 24,
};

const LIMIT: Duration = Duration::from_secs(20);

/// A device that the test plays itself, using the other end of the link.
pub struct FakeDevice(oneshot::Sender<Link>);

impl Transport for FakeDevice {
    fn start(self: Box<Self>, link: Link) {
        let _ = self.0.send(link);
    }
}

pub fn fake_device() -> (FakeDevice, oneshot::Receiver<Link>) {
    let (sender, link) = oneshot::channel();
    (FakeDevice(sender), link)
}

pub async fn print(link: &Link, text: impl Into<Vec<u8>>) {
    link.events.send(Event::Output(text.into())).await.unwrap();
}

pub async fn within_limit<T>(what: &str, future: impl Future<Output = T>) -> T {
    match tokio::time::timeout(LIMIT, future).await {
        Ok(value) => value,
        Err(_) => panic!("timed out waiting for {what}"),
    }
}

/// Reads output until `text` appears, and returns everything read.
pub async fn wait_for_text(output: &mut Output, text: &str) -> String {
    let mut seen = Vec::new();
    let found = tokio::time::timeout(LIMIT, async {
        while let Some(bytes) = output.recv().await {
            // Only the new bytes, plus enough before them for a match split across two reads.
            let from = seen.len().saturating_sub(text.len());
            seen.extend_from_slice(&bytes);
            if seen[from..]
                .windows(text.len())
                .any(|w| w == text.as_bytes())
            {
                return true;
            }
        }
        false
    })
    .await;
    let tail = String::from_utf8_lossy(&seen[seen.len().saturating_sub(2000)..]).into_owned();
    match found {
        Ok(true) => String::from_utf8_lossy(&seen).into_owned(),
        Ok(false) => panic!("output ended before {text:?}. It ended with {tail:?}"),
        Err(_) => panic!("timed out waiting for {text:?}. Output ended with {tail:?}"),
    }
}

pub async fn wait_for_screen(session: &Session, matches: impl Fn(&Screen) -> bool) {
    let mut changes = session.changes();
    let found = tokio::time::timeout(LIMIT, async {
        while !matches(&session.screen()) {
            assert!(changes.changed().await, "the session worker stopped");
        }
    });
    if found.await.is_err() {
        panic!("timed out. The screen was {:#?}", session.screen());
    }
}

pub async fn wait_for_status(session: &Session, matches: impl Fn(&Status) -> bool) {
    let mut changes = session.changes();
    let found = tokio::time::timeout(LIMIT, async {
        while !matches(&session.status()) {
            assert!(changes.changed().await, "the session worker stopped");
        }
    });
    if found.await.is_err() {
        panic!("timed out. The status was {:?}", session.status());
    }
}
