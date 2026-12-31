//! What keys and the mouse send to the device. The byte sequences are the ones xterm uses.

use engine::{Modes, MouseEncoding, MouseEvents, Scroll};
use gpui::{KeyDownEvent, Keystroke, Modifiers, MouseButton};

/// Shift with Page Up, Page Down, Home or End moves through the history, as in xterm. Full-screen
/// programs have no history, so they get these keys themselves.
pub fn scroll_key(event: &KeyDownEvent, rows: u16, modes: &Modes) -> Option<Scroll> {
    if modes.alternate_screen || event.keystroke.modifiers != Modifiers::shift() {
        return None;
    }
    // One line stays in view, to keep your place.
    let page = i32::from(rows.saturating_sub(1).max(1));
    match event.keystroke.key.as_str() {
        "pageup" => Some(Scroll::Lines(page)),
        "pagedown" => Some(Scroll::Lines(-page)),
        "home" => Some(Scroll::Top),
        "end" => Some(Scroll::Bottom),
        _ => None,
    }
}

/// Ctrl+Break, as in other terminals, and Ctrl+Shift+B for keyboards without that key. On macOS,
/// Cmd+B.
pub fn is_break(keystroke: &Keystroke) -> bool {
    let held = keystroke.modifiers;
    match keystroke.key.as_str() {
        // GPUI names keys that it doesn't know after their character on Windows, and the one for
        // Ctrl+Break is Ctrl+C.
        "break" | "\u{3}" => held.control,
        "b" if cfg!(target_os = "macos") => held == Modifiers::command(),
        "b" => held == Modifiers::control_shift(),
        _ => false,
    }
}

/// Ctrl+Shift+C, because Ctrl+C is for the device. On macOS, Cmd+C.
pub fn is_copy(keystroke: &Keystroke) -> bool {
    is_clipboard_key(keystroke, "c")
}

/// Ctrl+Shift+V, or Cmd+V on macOS.
pub fn is_paste(keystroke: &Keystroke) -> bool {
    is_clipboard_key(keystroke, "v")
}

fn is_clipboard_key(keystroke: &Keystroke, key: &str) -> bool {
    let modifiers = match cfg!(target_os = "macos") {
        true => Modifiers::command(),
        false => Modifiers::control_shift(),
    };
    keystroke.key == key && keystroke.modifiers == modifiers
}

/// The bytes for a key, or `None` when the key is ordinary text, which arrives separately once
/// the system has applied the keyboard layout and any input method.
pub fn encode_key(event: &KeyDownEvent, modes: &Modes) -> Option<Vec<u8>> {
    let key = event.keystroke.key.as_str();
    let held = event.keystroke.modifiers;
    // `prefer_character_input` means the modifiers only choose a character, like AltGr.
    if held.platform || event.prefer_character_input {
        return None;
    }
    // These belong to the window: close it, and open its menu.
    if held.alt && (key == "f4" || (cfg!(windows) && key == "space")) {
        return None;
    }

    if let Some(sequence) = special_key(key, held, modes) {
        return Some(sequence.into_bytes());
    }
    let simple: &[u8] = match key {
        "enter" if modes.newline => b"\r\n",
        "enter" => b"\r",
        "tab" if held.shift => b"\x1b[Z",
        "tab" => b"\t",
        "backspace" if held.control => b"\x08",
        "backspace" => b"\x7f",
        "escape" => b"\x1b",
        "space" if held.control => b"\0",
        "space" if held.alt => b" ",
        _ => b"",
    };
    if !simple.is_empty() {
        return Some(with_alt(held.alt, simple));
    }

    if held.control {
        let mut chars = key.chars();
        let (Some(char), None) = (chars.next(), chars.next()) else {
            return None;
        };
        return control_character(char).map(|byte| with_alt(held.alt, &[byte]));
    }
    // On macOS, Option types special characters.
    if held.alt && !cfg!(target_os = "macos") {
        // `key_char` knows about Shift and the keyboard layout. `key` is always lower case.
        let text = match &event.keystroke.key_char {
            Some(text) => text.clone(),
            None if key.chars().count() != 1 => return None,
            None if held.shift => key.to_uppercase(),
            None => key.to_owned(),
        };
        return Some(with_alt(true, text.as_bytes()));
    }
    None
}

/// Alt is sent as Escape in front of the key.
fn with_alt(alt: bool, bytes: &[u8]) -> Vec<u8> {
    let mut sequence = Vec::with_capacity(bytes.len() + 1);
    if alt {
        sequence.push(0x1b);
    }
    sequence.extend_from_slice(bytes);
    sequence
}

fn control_character(char: char) -> Option<u8> {
    Some(match char.to_ascii_lowercase() {
        letter @ 'a'..='z' => letter as u8 & 0x1f,
        '@' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '/' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

/// Arrow, editing and function keys.
fn special_key(key: &str, held: Modifiers, modes: &Modes) -> Option<String> {
    let modifiers = 1 + u8::from(held.shift) + 2 * u8::from(held.alt) + 4 * u8::from(held.control);
    let plain = modifiers == 1;

    let letter = match key {
        "up" => 'A',
        "down" => 'B',
        "right" => 'C',
        "left" => 'D',
        "end" => 'F',
        "home" => 'H',
        "f1" => 'P',
        "f2" => 'Q',
        "f3" => 'R',
        "f4" => 'S',
        _ => {
            let number = match key {
                "insert" => 2,
                "delete" => 3,
                "pageup" => 5,
                "pagedown" => 6,
                "f5" => 15,
                "f6" => 17,
                "f7" => 18,
                "f8" => 19,
                "f9" => 20,
                "f10" => 21,
                "f11" => 23,
                "f12" => 24,
                _ => return None,
            };
            return Some(if plain {
                format!("\x1b[{number}~")
            } else {
                format!("\x1b[{number};{modifiers}~")
            });
        }
    };
    let function_key = key.starts_with('f');
    Some(if !plain {
        format!("\x1b[1;{modifiers}{letter}")
    } else if function_key || modes.application_cursor {
        format!("\x1bO{letter}")
    } else {
        format!("\x1b[{letter}")
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Press(MouseButton),
    Release(MouseButton),
    /// With the button that is held down, if any.
    Move(Option<MouseButton>),
    WheelUp,
    WheelDown,
}

/// The bytes for a mouse event at a cell, or `None` if the device didn't ask for it.
pub fn encode_mouse(
    action: MouseAction,
    (column, row): (u16, u16),
    held: Modifiers,
    modes: &Modes,
) -> Option<Vec<u8>> {
    let needed = match action {
        MouseAction::Move(None) => MouseEvents::Moves,
        MouseAction::Move(Some(_)) => MouseEvents::Drags,
        _ => MouseEvents::Buttons,
    };
    if modes.mouse < needed {
        return None;
    }

    let number = |button| match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Navigate(_) => None,
    };
    let sgr = modes.mouse_encoding == MouseEncoding::Sgr;
    let code = match action {
        MouseAction::Press(button) => number(button)?,
        // The older encodings can't say which button was released.
        MouseAction::Release(button) => number(button).map(|n| if sgr { n } else { 3 })?,
        MouseAction::Move(None) => 32 + 3,
        MouseAction::Move(Some(button)) => 32 + number(button)?,
        MouseAction::WheelUp => 64,
        MouseAction::WheelDown => 65,
    };
    let code =
        code + 4 * u8::from(held.shift) + 8 * u8::from(held.alt) + 16 * u8::from(held.control);

    if sgr {
        let end = if matches!(action, MouseAction::Release(_)) {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{code};{};{}{end}", column + 1, row + 1).into_bytes());
    }
    let mut sequence = b"\x1b[M".to_vec();
    sequence.push(32 + code);
    for position in [column, row] {
        // Positions past the end of the encoding can't be reported.
        let value = position + 33;
        match modes.mouse_encoding {
            MouseEncoding::Utf8 if value < 0x800 => {
                let char = char::from_u32(value.into())?;
                sequence.extend_from_slice(char.encode_utf8(&mut [0; 4]).as_bytes());
            }
            MouseEncoding::Utf8 => return None,
            _ => sequence.push(u8::try_from(value).ok()?),
        }
    }
    Some(sequence)
}

/// On the alternate screen there is no history to scroll, so the wheel sends arrow keys.
pub fn encode_wheel_as_arrows(lines: i32, modes: &Modes) -> Vec<u8> {
    let arrow: &[u8] = match (lines > 0, modes.application_cursor) {
        (true, true) => b"\x1bOA",
        (true, false) => b"\x1b[A",
        (false, true) => b"\x1bOB",
        (false, false) => b"\x1b[B",
    };
    arrow.repeat(lines.unsigned_abs() as usize)
}

#[cfg(test)]
mod tests {
    use gpui::Keystroke;

    use super::*;

    fn press(source: &'static str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke::parse(source).unwrap(),
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn key(source: &'static str, modes: &Modes) -> Option<String> {
        encode_key(&press(source), modes).map(|bytes| String::from_utf8(bytes).unwrap())
    }

    #[test]
    fn shift_and_the_paging_keys_scroll() {
        let shell = Modes::default();
        for (source, expected) in [
            ("shift-pageup", Some(Scroll::Lines(23))),
            ("shift-pagedown", Some(Scroll::Lines(-23))),
            ("shift-home", Some(Scroll::Top)),
            ("shift-end", Some(Scroll::Bottom)),
            ("pageup", None),
            ("ctrl-shift-pageup", None),
            ("shift-up", None),
        ] {
            assert_eq!(scroll_key(&press(source), 24, &shell), expected, "{source}");
        }
        let full_screen = Modes {
            alternate_screen: true,
            ..shell
        };
        assert_eq!(scroll_key(&press("shift-pageup"), 24, &full_screen), None);
    }

    #[test]
    fn break_has_its_own_keys() {
        let is_break = |source| is_break(&Keystroke::parse(source).unwrap());
        let letter = if cfg!(target_os = "macos") {
            "cmd-b"
        } else {
            "ctrl-shift-b"
        };
        assert!(is_break(letter));
        assert!(is_break("ctrl-break"));
        for source in ["b", "ctrl-b", "shift-b", "break"] {
            assert!(!is_break(source), "{source}");
        }
    }

    #[test]
    fn copy_and_paste_leave_ctrl_c_and_ctrl_v_alone() {
        let key = |source| Keystroke::parse(source).unwrap();
        let (copy, paste) = match cfg!(target_os = "macos") {
            true => ("cmd-c", "cmd-v"),
            false => ("ctrl-shift-c", "ctrl-shift-v"),
        };
        assert!(is_copy(&key(copy)) && !is_paste(&key(copy)));
        assert!(is_paste(&key(paste)) && !is_copy(&key(paste)));
        for source in ["c", "v", "ctrl-c", "ctrl-v", "shift-v"] {
            assert!(
                !is_copy(&key(source)) && !is_paste(&key(source)),
                "{source}"
            );
        }
    }

    #[test]
    fn keys_send_what_xterm_sends() {
        for (source, expected) in [
            ("enter", "\r"),
            ("tab", "\t"),
            ("shift-tab", "\x1b[Z"),
            ("escape", "\x1b"),
            ("backspace", "\x7f"),
            ("ctrl-backspace", "\x08"),
            ("up", "\x1b[A"),
            ("home", "\x1b[H"),
            ("ctrl-right", "\x1b[1;5C"),
            ("shift-end", "\x1b[1;2F"),
            ("delete", "\x1b[3~"),
            ("ctrl-pageup", "\x1b[5;5~"),
            ("f1", "\x1bOP"),
            ("f5", "\x1b[15~"),
            ("f10", "\x1b[21~"),
            ("shift-f3", "\x1b[1;2R"),
            ("ctrl-a", "\x01"),
            ("ctrl-c", "\x03"),
            ("ctrl-v", "\x16"),
            ("ctrl-z", "\x1a"),
            ("ctrl-space", "\0"),
            ("ctrl-[", "\x1b"),
            ("ctrl-]", "\x1d"),
            ("ctrl-_", "\x1f"),
            ("alt-enter", "\x1b\r"),
            ("ctrl-alt-a", "\x1b\x01"),
        ] {
            assert_eq!(
                key(source, &Modes::default()).as_deref(),
                Some(expected),
                "{source}"
            );
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn alt_sends_escape_first() {
        let modes = Modes::default();
        assert_eq!(key("alt-b", &modes).as_deref(), Some("\x1bb"));
        assert_eq!(key("alt-shift-b", &modes).as_deref(), Some("\x1bB"));
        assert_eq!(key("alt-shift-b->B", &modes).as_deref(), Some("\x1bB"));
        assert_eq!(key("alt-.", &modes).as_deref(), Some("\x1b."));
    }

    #[test]
    fn text_is_left_to_the_keyboard_layout() {
        let modes = Modes::default();
        for source in ["a->a", "shift-a->A", "space-> ", "$->$", "cmd-c", "alt-f4"] {
            assert_eq!(key(source, &modes), None, "{source}");
        }
        // AltGr+Q on a German keyboard.
        let altgr = KeyDownEvent {
            keystroke: Keystroke::parse("ctrl-alt-q->@").unwrap(),
            is_held: false,
            prefer_character_input: true,
        };
        assert_eq!(encode_key(&altgr, &modes), None);
    }

    #[test]
    fn device_modes_change_the_keys() {
        let modes = Modes {
            application_cursor: true,
            newline: true,
            ..Modes::default()
        };
        assert_eq!(key("up", &modes).as_deref(), Some("\x1bOA"));
        assert_eq!(key("ctrl-up", &modes).as_deref(), Some("\x1b[1;5A"));
        assert_eq!(key("enter", &modes).as_deref(), Some("\r\n"));
    }

    #[test]
    fn mouse_events_are_sent_only_when_wanted() {
        let mouse = |action, cell, mouse, mouse_encoding| {
            let modes = Modes {
                mouse,
                mouse_encoding,
                ..Modes::default()
            };
            encode_mouse(action, cell, Modifiers::none(), &modes)
        };
        let left = MouseButton::Left;
        let press = MouseAction::Press(left);
        let release = MouseAction::Release(left);
        let drag = MouseAction::Move(Some(left));
        use MouseEncoding::{Legacy, Sgr, Utf8};
        use MouseEvents::{Buttons, Drags, Moves, None as Off};

        assert_eq!(mouse(press, (0, 0), Off, Sgr), None);
        assert_eq!(
            mouse(press, (4, 9), Buttons, Sgr).unwrap(),
            b"\x1b[<0;5;10M"
        );
        assert_eq!(
            mouse(release, (4, 9), Buttons, Sgr).unwrap(),
            b"\x1b[<0;5;10m"
        );
        assert_eq!(mouse(drag, (0, 0), Buttons, Sgr), None);
        assert_eq!(mouse(drag, (0, 0), Drags, Sgr).unwrap(), b"\x1b[<32;1;1M");
        assert_eq!(mouse(MouseAction::Move(None), (0, 0), Drags, Sgr), None);
        assert_eq!(
            mouse(MouseAction::Move(None), (0, 0), Moves, Sgr).unwrap(),
            b"\x1b[<35;1;1M"
        );
        assert_eq!(
            mouse(press, (0, 1), Buttons, Legacy).unwrap(),
            b"\x1b[M !\""
        );
        assert_eq!(
            mouse(release, (0, 0), Buttons, Legacy).unwrap(),
            b"\x1b[M#!!"
        );
        assert_eq!(mouse(press, (300, 0), Buttons, Legacy), None);
        assert_eq!(
            mouse(press, (300, 0), Buttons, Utf8).unwrap(),
            "\x1b[M \u{14d}!".as_bytes()
        );
    }
}
