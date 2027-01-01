//! Sending pasted text in pieces, no faster than the device can take it.

use std::collections::VecDeque;
use std::pin::Pin;
use std::time::Duration;

use tokio::time::Instant;

use crate::{Expect, Expected};

/// The most that is sent at once, so that cancelling a long paste stops it soon.
pub(crate) const PIECE: usize = 1024;

const START: &[u8] = b"\x1b[200~";
const END: &[u8] = b"\x1b[201~";

/// How long to wait before sending more. Many console ports lose text that comes too fast.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PasteDelays {
    /// After each character.
    pub character: Duration,
    /// After each line, once all of it has been sent.
    pub line: Duration,
    /// Also until the device shows a prompt after each line, however long that takes.
    pub prompt: bool,
}

/// A piece of a command that is typed for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypedPart {
    /// Sent as it is, also control characters. `\r` is Enter.
    Text(String),
    /// Nothing is sent for this long.
    Pause(Duration),
}

/// How far a paste is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasteProgress {
    pub lines_sent: usize,
    pub lines: usize,
    pub started: std::time::Instant,
    /// The next line goes out at the next prompt.
    pub waits_for_prompt: bool,
}

/// What to send next, and how long to wait after it.
pub(crate) struct Piece {
    pub(crate) bytes: Vec<u8>,
    pub(crate) delay: Duration,
    /// Wait for a prompt first.
    pub(crate) prompt: bool,
}

impl Piece {
    fn new(bytes: &[u8], delay: Duration) -> Self {
        let bytes = bytes.into();
        Self {
            bytes,
            delay,
            prompt: false,
        }
    }
}

/// Text on its way to the device.
pub(crate) struct Paste {
    text: String,
    sent: usize,
    /// How long to wait at which places in the text.
    pauses: VecDeque<(usize, Duration)>,
    delays: PasteDelays,
    /// The program wants to know where pasted text starts and ends.
    bracketed: bool,
    /// The program has been told about the start, but not about the end.
    open: bool,
}

impl Paste {
    pub(crate) fn new(text: &str, delays: PasteDelays, bracketed: bool) -> Self {
        Self {
            text: clean(text),
            sent: 0,
            pauses: VecDeque::new(),
            delays,
            bracketed,
            open: false,
        }
    }

    pub(crate) fn command(parts: Vec<TypedPart>, delays: PasteDelays) -> Self {
        let mut command = Self::new("", delays, false);
        for part in parts {
            match part {
                TypedPart::Text(text) => command.text.push_str(&text),
                TypedPart::Pause(time) => command.pauses.push_back((command.text.len(), time)),
            }
        }
        command
    }

    /// The whole paste, if it is short and needs no delay.
    pub(crate) fn at_once(&self) -> Option<Vec<u8>> {
        let one_character = self.text.chars().nth(1).is_none();
        let last_line = !self.text.trim_end_matches('\r').contains('\r');
        let no_delay = (self.delays.character.is_zero() || one_character)
            && (self.delays.line.is_zero() && !self.delays.prompt || last_line);
        if !no_delay || !self.pauses.is_empty() || self.text.len() > PIECE {
            return None;
        }
        let text = self.text.as_bytes();
        Some(match self.bracketed && !text.is_empty() {
            true => [START, text, END].concat(),
            false => text.into(),
        })
    }

    fn lines(&self) -> usize {
        let breaks = self.text.matches('\r').count();
        breaks + usize::from(!self.text.is_empty() && !self.text.ends_with('\r'))
    }

    /// `None` at the end.
    fn next(&mut self) -> Option<Piece> {
        if let Some((_, time)) = self.pauses.pop_front_if(|(at, _)| *at == self.sent) {
            return Some(Piece::new(&[], time));
        }
        let end = self.pauses.front().map_or(self.text.len(), |(at, _)| *at);
        let rest = &self.text[self.sent..end];
        if rest.is_empty() {
            return self.finish().map(|end| Piece::new(end, Duration::ZERO));
        }
        if self.bracketed && !self.open {
            self.open = true;
            return Some(Piece::new(START, Duration::ZERO));
        }
        let length = if !self.delays.character.is_zero() {
            rest.chars().next().map_or(0, char::len_utf8)
        } else {
            let line = match rest.find('\r') {
                Some(end) if !self.delays.line.is_zero() || self.delays.prompt => end + 1,
                _ => rest.len(),
            };
            rest.floor_char_boundary(line.min(PIECE))
        };
        let piece = &rest[..length];
        let delay = match piece.ends_with('\r') {
            true => self.delays.line.max(self.delays.character),
            false => self.delays.character,
        };
        let prompt = self.delays.prompt && piece.ends_with('\r');
        let piece = Piece {
            prompt,
            ..Piece::new(piece.as_bytes(), delay)
        };
        self.sent += length;
        Some(piece)
    }

    /// What still has to be sent if the paste ends here. Otherwise the program would take
    /// everything typed later for pasted text.
    fn finish(&mut self) -> Option<&'static [u8]> {
        std::mem::take(&mut self.open).then_some(END)
    }
}

/// Only text, tabs and Enter. Other control characters could be hidden in what was copied, and act
/// on their own: they could press Ctrl+C, or say that the paste is over.
fn clean(text: &str) -> String {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    text.replace(
        |char: char| char.is_control() && !matches!(char, '\r' | '\t'),
        "",
    )
}

/// The pastes of a session, one after the other.
#[derive(Default)]
pub(crate) struct Pastes {
    waiting: VecDeque<Paste>,
    count: usize,
    lines: usize,
    lines_sent: usize,
    started: Option<std::time::Instant>,
    waits_for_prompt: bool,
}

impl Pastes {
    pub(crate) fn add(&mut self, paste: Paste) {
        self.started.get_or_insert_with(std::time::Instant::now);
        self.count += 1;
        self.lines += paste.lines();
        self.waiting.push_back(paste);
    }

    /// `None` once everything has been sent.
    pub(crate) fn next(&mut self) -> Option<Piece> {
        while let Some(paste) = self.waiting.front_mut() {
            if let Some(mut piece) = paste.next() {
                self.lines_sent += piece.bytes.iter().filter(|byte| **byte == b'\r').count();
                // After the last line there is nothing to hold back.
                piece.prompt &= (self.waiting.iter()).any(|paste| paste.sent < paste.text.len());
                self.waits_for_prompt = piece.prompt;
                return Some(piece);
            }
            self.waiting.pop_front();
        }
        None
    }

    /// Drops the rest, and returns what has to be sent instead.
    pub(crate) fn cancel(&mut self) -> Option<&'static [u8]> {
        let end = self.waiting.front_mut().and_then(Paste::finish);
        self.waiting.clear();
        end
    }

    /// How many there have been since nothing was being pasted.
    pub(crate) fn count(&self) -> usize {
        self.count
    }

    pub(crate) fn progress(&self) -> Option<PasteProgress> {
        Some(PasteProgress {
            lines_sent: self.lines_sent,
            lines: self.lines,
            started: self.started?,
            waits_for_prompt: self.waits_for_prompt,
        })
    }
}

/// What the paste under way is waiting for.
#[derive(Default)]
pub(crate) enum Pace {
    #[default]
    NotPasting,
    /// The last piece to leave.
    Sending {
        sent: transport::Sent,
        delay: Duration,
        prompts: Option<Expect>,
    },
    /// The device's next prompt. The wait gives back what it used.
    Prompt(Pin<Box<dyn Future<Output = Expect> + Send>>, Duration),
    /// The delay to end.
    Until(Instant),
}

impl Pace {
    /// Returns when the delay starts, which can only be once. Losing the race in `select!` loses
    /// nothing.
    pub(crate) async fn ready(&mut self) -> (Duration, Option<Expect>) {
        if let Self::Sending {
            sent,
            delay,
            prompts,
        } = self
        {
            sent.reported().await;
            let Some(prompts) = prompts.take() else {
                return (*delay, None);
            };
            *self = Self::Prompt(Box::pin(next_prompt(prompts)), *delay);
        }
        match self {
            Self::Prompt(prompt, delay) => (*delay, Some(prompt.await)),
            _ => std::future::pending().await,
        }
    }

    pub(crate) fn next_at(&self) -> Option<Instant> {
        match self {
            Self::Until(at) => Some(*at),
            _ => None,
        }
    }
}

async fn next_prompt(mut prompts: Expect) -> Expect {
    // This fails only when the connection is closed, which ends the paste too.
    let _ = prompts.wait(&[Expected::Prompt], Duration::MAX).await;
    prompts
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: PasteDelays = PasteDelays {
        character: Duration::ZERO,
        line: Duration::ZERO,
        prompt: false,
    };
    const LINE: Duration = Duration::from_millis(50);

    fn pieces(mut paste: Paste) -> Vec<(String, Duration)> {
        let mut pieces = vec![];
        while let Some(Piece { bytes, delay, .. }) = paste.next() {
            pieces.push((String::from_utf8(bytes).unwrap(), delay));
        }
        pieces
    }

    #[test]
    fn only_text_tabs_and_enter_are_pasted() {
        assert_eq!(clean("a\r\nb\nc\rd\te"), "a\rb\rc\rd\te");
        assert_eq!(clean("a\x03b\x1b[201~c\u{9b}d\x7f漢"), "ab[201~cd漢");
        // Taking out one marker must not make another.
        assert_eq!(clean("\x1b[20\x1b[201~1~"), "[20[201~1~");
    }

    #[test]
    fn a_line_delay_comes_after_each_line() {
        let delays = PasteDelays { line: LINE, ..NONE };
        let long = "x".repeat(PIECE + 1);
        let paste = Paste::new(&format!("a\n\n{long}\nb"), delays, false);
        assert_eq!(paste.lines(), 4);
        let expected = [
            ("a\r".into(), LINE),
            ("\r".into(), LINE),
            ("x".repeat(PIECE), Duration::ZERO),
            ("x\r".into(), LINE),
            ("b".into(), Duration::ZERO),
        ];
        assert_eq!(pieces(paste), expected);
    }

    #[test]
    fn a_character_delay_comes_after_each_character() {
        let character = Duration::from_millis(5);
        for (line, after_line) in [(Duration::ZERO, character), (LINE, LINE)] {
            let delays = PasteDelays {
                character,
                line,
                prompt: false,
            };
            let expected = [
                ("é".into(), character),
                ("\r".into(), after_line),
                ("b".into(), character),
            ];
            assert_eq!(pieces(Paste::new("é\nb", delays, false)), expected);
        }
    }

    #[test]
    fn long_text_never_splits_a_character() {
        let text = "漢".repeat(1000);
        let sent = pieces(Paste::new(&text, NONE, false));
        assert!(sent.len() > 2);
        assert_eq!(
            sent.iter().map(|(text, _)| &**text).collect::<String>(),
            text
        );
    }

    #[test]
    fn programs_are_told_where_a_paste_starts_and_ends() {
        let delays = PasteDelays { line: LINE, ..NONE };
        let sent = pieces(Paste::new("a\nb", delays, true));
        let sent: String = sent.into_iter().map(|(text, _)| text).collect();
        assert_eq!(sent, "\x1b[200~a\rb\x1b[201~");

        let mut pastes = Pastes::default();
        pastes.add(Paste::new("a\nb", delays, true));
        assert_eq!(pastes.cancel(), None);
        let mut pastes = Pastes::default();
        pastes.add(Paste::new("a\nb", delays, true));
        pastes.next();
        pastes.next();
        assert_eq!(pastes.progress().unwrap().lines_sent, 1);
        assert_eq!(pastes.cancel(), Some(END));
        assert!(pastes.next().is_none());
    }

    #[test]
    fn a_command_waits_at_its_pauses() {
        let text = |text: &str| TypedPart::Text(text.into());
        let pause = |seconds| TypedPart::Pause(Duration::from_secs(seconds));
        let parts = vec![pause(1), text("a\r"), pause(2), pause(3), text("b\x03")];
        let expected = [
            (String::new(), Duration::from_secs(1)),
            ("a\r".into(), Duration::ZERO),
            (String::new(), Duration::from_secs(2)),
            (String::new(), Duration::from_secs(3)),
            ("b\x03".into(), Duration::ZERO),
        ];
        let command = Paste::command(parts, NONE);
        assert!(command.at_once().is_none());
        assert_eq!(pieces(command), expected);
        let command = Paste::command(vec![text("a\x1b"), text("\r")], NONE);
        assert_eq!(command.at_once().unwrap(), b"a\x1b\r");
    }

    #[test]
    fn short_text_without_delays_goes_at_once() {
        let slow = PasteDelays { line: LINE, ..NONE };
        let at_once = |text, delays, bracketed| Paste::new(text, delays, bracketed).at_once();
        assert_eq!(at_once("a\nb", NONE, false).unwrap(), b"a\rb");
        assert_eq!(at_once("a\n", slow, false).unwrap(), b"a\r");
        assert_eq!(at_once("a", NONE, true).unwrap(), b"\x1b[200~a\x1b[201~");
        assert_eq!(at_once("", NONE, true).unwrap(), b"");
        assert_eq!(at_once("a\nb", slow, false), None);
        assert_eq!(at_once(&"x".repeat(PIECE + 1), NONE, false), None);
    }
}
