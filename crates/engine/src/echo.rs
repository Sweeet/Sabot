//! Local echo: showing what is typed when the device doesn't.

use crate::log::Log;
use crate::mask::TypedCommand;
use crate::{PlainText, Terminal};

/// Who shows what is typed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalEcho {
    /// We do, but only if the device says that it doesn't. A device that says nothing, such as a
    /// plain TL1 port, needs [`LocalEcho::On`].
    #[default]
    Auto,
    On,
    Off,
}

/// What local echo does to the screen, and to the log.
#[derive(Clone, Copy)]
pub(crate) enum Echo {
    Char {
        char: char,
        /// Part of a password. The screen shows it, but the log doesn't.
        secret: bool,
    },
    Enter,
    Backspace,
}

impl Echo {
    fn show(self, terminal: &mut dyn Terminal) {
        match self {
            Self::Char { char, .. } => terminal.echo_char(char),
            Self::Enter => terminal.echo_enter(),
            Self::Backspace => terminal.echo_backspace(),
        }
    }

    pub(crate) fn log(self, text: &mut PlainText) {
        match self {
            Self::Char { char, secret } => text.echo_char(char, secret),
            Self::Enter => text.echo_enter(),
            Self::Backspace => text.echo_backspace(),
        }
    }
}

/// The line being typed, as far as we have shown it.
#[derive(Default)]
pub(crate) struct Typed {
    /// Characters that Backspace can take back.
    shown: usize,
    /// The line answers a password prompt.
    secret: bool,
    /// Can have started in an earlier line.
    command: TypedCommand,
}

impl Typed {
    /// The device has printed something, so what was typed is no longer next to the cursor.
    pub(crate) fn interrupted(&mut self) {
        self.shown = 0;
    }

    pub(crate) fn echo(&mut self, bytes: &[u8], terminal: &mut dyn Terminal, log: Option<&Log>) {
        // Arrows, function keys and mouse reports. The device decides what they do.
        if bytes.first() == Some(&0x1b) {
            return;
        }
        let show = |echo: Echo, terminal: &mut dyn Terminal| {
            echo.show(terminal);
            if let Some(log) = log {
                log.echo(echo);
            }
        };
        let text = String::from_utf8_lossy(bytes);
        let mut chars = text.chars().peekable();
        while let Some(char) = chars.next() {
            // Once a line is secret, it stays so until it ends, whatever the device prints.
            if self.shown == 0 && !self.secret {
                self.secret = asks_for_password(&terminal.text_before_cursor());
            }
            match char {
                '\r' | '\n' => {
                    if char == '\r' {
                        chars.next_if_eq(&'\n');
                    }
                    if !std::mem::take(&mut self.secret) {
                        self.command.add('\r');
                    }
                    self.shown = 0;
                    show(Echo::Enter, terminal);
                }
                // Ctrl+C and Ctrl+D also leave a prompt.
                '\x03' | '\x04' => *self = Self::default(),
                '\x08' | '\x7f' => {
                    if !self.secret {
                        self.command.backspace();
                    }
                    if self.shown > 0 {
                        self.shown -= 1;
                        show(Echo::Backspace, terminal);
                    }
                }
                char if !self.secret && !char.is_control() => {
                    self.shown += 1;
                    let secret = self.command.add(char);
                    show(Echo::Char { char, secret }, terminal);
                }
                _ => {}
            }
        }
    }
}

fn asks_for_password(line: &str) -> bool {
    line.trim_end().to_lowercase().ends_with("password:")
}
