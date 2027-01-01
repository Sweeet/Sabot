//! Everything that a session's terminal holds, for saving it. Passwords are hidden as in logs.

use tokio::sync::mpsc;
use vt::HistoryPart;

use crate::SessionClosed;
use crate::mask::{Masker, hide_answer};

/// The output that a session held when this was asked for, from the oldest line to the newest.
/// Drop it to stop.
pub struct History {
    parts: mpsc::UnboundedReceiver<HistoryPart>,
    masker: Masker,
    is_complete: bool,
}

/// Some whole lines.
pub struct HistoryText {
    pub text: String,
    /// How much has been read with this, from 0 to 1.
    pub progress: f32,
}

impl History {
    pub(crate) fn new(parts: mpsc::UnboundedReceiver<HistoryPart>) -> Self {
        Self {
            parts,
            masker: Masker::default(),
            is_complete: false,
        }
    }

    /// Returns `None` after the end. Hiding passwords takes a moment, so don't call this on a
    /// thread that draws. It fails only if the session stopped unexpectedly.
    pub async fn next(&mut self) -> Result<Option<HistoryText>, SessionClosed> {
        if self.is_complete {
            return Ok(None);
        }
        let part = self.parts.recv().await.ok_or(SessionClosed)?;
        self.is_complete = part.is_last;
        let mut text = String::with_capacity(part.lines.iter().map(|line| line.len() + 1).sum());
        for mut line in part.lines {
            hide_answer(&mut line);
            text.push_str(&self.masker.mask(line));
            text.push('\n');
        }
        Ok(Some(HistoryText {
            text,
            progress: part.progress,
        }))
    }
}
