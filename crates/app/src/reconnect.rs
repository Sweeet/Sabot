//! When a tab connects again by itself.

use std::time::{Duration, Instant};

use engine::CloseReason;
use gpui::Task;

/// Seconds before each try. The last one repeats.
const WAITS: [u32; 5] = [5, 10, 20, 40, 60];

/// A connection that ends sooner hasn't shown that the device is back, so the waits go on growing.
const STEADY: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Reconnect {
    /// "Keep trying" was chosen for this tab, whatever its session says.
    pub keep_trying: bool,
    /// How many tries there were since the connection was last steady.
    tries: usize,
    /// The current connection was started here and isn't open yet.
    trying: bool,
    /// It asked for something, such as a password. Somebody has to be there for the next one.
    asked: bool,
    opened_at: Option<Instant>,
    pub countdown: Option<Countdown>,
}

pub struct Countdown {
    pub seconds: u32,
    /// Ends the countdown when dropped.
    pub _task: Task<()>,
}

/// Whether the same connection may work if it is tried again.
pub fn may_come_back(reason: &CloseReason) -> bool {
    match reason {
        // Telnet and many SSH devices end a logout and a restart in the same way.
        CloseReason::Ended | CloseReason::Lost(_) => true,
        CloseReason::Exited { .. }
        | CloseReason::Failed(_)
        | CloseReason::HostKeyChanged(_)
        | CloseReason::Requested
        | CloseReason::NotStarted => false,
    }
}

impl Reconnect {
    /// A connection is being started. By the user, unless it is the next one of these tries.
    pub fn started(&mut self, by_itself: bool) {
        if !by_itself {
            self.tries = 0;
        }
        self.trying = by_itself;
        self.asked = false;
        self.opened_at = None;
        self.countdown = None;
    }

    /// The user may be doing something else while this connects.
    pub fn is_trying(&self) -> bool {
        self.trying
    }

    pub fn asked(&mut self) {
        self.asked = true;
    }

    pub fn opened(&mut self, now: Instant) {
        self.opened_at.get_or_insert(now);
        self.trying = false;
    }

    /// The seconds to wait before connecting again, or `None` to leave it closed. `wanted` is what
    /// the session's settings say.
    pub fn closed(&mut self, reason: &CloseReason, wanted: bool, now: Instant) -> Option<u32> {
        let opened_at = self.opened_at.take();
        // Closing it also takes back "Keep trying".
        self.keep_trying &= *reason != CloseReason::Requested;
        let was_lost = opened_at.is_some() && (wanted || self.keep_trying);
        let goes_on = std::mem::take(&mut self.trying) && !self.asked;
        if !may_come_back(reason) || !(was_lost || goes_on) {
            self.tries = 0;
            return None;
        }
        if opened_at.is_some_and(|at| now.duration_since(at) >= STEADY) {
            self.tries = 0;
        }
        Some(self.next_wait())
    }

    pub fn next_wait(&mut self) -> u32 {
        let wait = WAITS[self.tries.min(WAITS.len() - 1)];
        self.tries += 1;
        wait
    }

    pub fn stop(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lost() -> CloseReason {
        CloseReason::Lost("The connection was lost".into())
    }

    #[test]
    fn the_waits_grow_until_the_connection_is_steady() {
        let now = Instant::now();
        let mut reconnect = Reconnect::default();
        // It was never open, so there is nothing to bring back.
        assert_eq!(reconnect.closed(&lost(), true, now), None);

        reconnect.opened(now);
        let mut waits = vec![];
        for _ in 0..7 {
            waits.extend(reconnect.closed(&lost(), true, now));
            reconnect.started(true);
        }
        assert_eq!(waits, [5, 10, 20, 40, 60, 60, 60]);
        // A port that lets us in and hangs up at once isn't a device that is back.
        reconnect.opened(now);
        let soon = now + Duration::from_secs(2);
        assert_eq!(reconnect.closed(&CloseReason::Ended, true, soon), Some(60));
        reconnect.started(true);
        reconnect.opened(now);
        assert_eq!(reconnect.closed(&lost(), true, now + STEADY), Some(5));
    }

    #[test]
    fn only_a_lost_connection_comes_back() {
        let now = Instant::now();
        let after = |reason: CloseReason, wanted: bool, keep_trying: bool| {
            let mut reconnect = Reconnect {
                keep_trying,
                ..Reconnect::default()
            };
            reconnect.opened(now);
            reconnect.closed(&reason, wanted, now)
        };
        assert_eq!(after(lost(), false, false), None);
        assert_eq!(after(lost(), false, true), Some(5));
        assert_eq!(after(CloseReason::Ended, true, false), Some(5));
        for reason in [
            CloseReason::Requested,
            CloseReason::Exited { code: 0 },
            CloseReason::Failed("The device did not accept the login".into()),
        ] {
            assert_eq!(after(reason.clone(), true, true), None, "{reason:?}");
        }

        // A try that is refused, or that waited for an answer, is the last one.
        let refused = CloseReason::Failed("The device did not accept the login".into());
        for (reason, asked) in [(refused, false), (lost(), true)] {
            let mut reconnect = Reconnect::default();
            reconnect.started(true);
            if asked {
                reconnect.asked();
            }
            assert_eq!(reconnect.closed(&reason, true, now), None);
        }
    }
}
