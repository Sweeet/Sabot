//! What keys and the mouse send to the device. The byte sequences are the ones xterm uses.

use engine::{Modes, MouseEncoding, MouseEvents, Scroll};
use gpui::{KeyDownEvent, Keystroke, Modifiers, MouseButton};
use settings::Backspace;

/// What the keys send, apart from what the device asks for.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyOptions {
    /// Like the keyboard of a VT220 or VT320, which the connection said that it is.
    pub vt: bool,
    pub backspace: Backspace,
    /// Option on a Mac works like Alt elsewhere.
    pub option_is_meta: bool,
}

/// Whether a terminal name is one of a VT100 to VT525.
pub fn is_vt(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    (name.strip_prefix("vt")).is_some_and(|model| model.starts_with(|char: char| char.is_numeric()))
}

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
pub fn encode_key(event: &KeyDownEvent, modes: &Modes, options: &KeyOptions) -> Option<Vec<u8>> {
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

    let sequence = match options.vt {
        true => vt_key(key, held, modes),
        false => special_key(key, held, modes),
    };
    if let Some(sequence) = sequence {
        return Some(sequence.into_bytes());
    }
    let backspace_is_ctrl_h = (options.backspace == Backspace::CtrlH) != held.control;
    let simple: &[u8] = match key {
        "enter" if modes.newline => b"\r\n",
        "enter" => b"\r",
        "tab" if held.shift => b"\x1b[Z",
        "tab" => b"\t",
        "backspace" if backspace_is_ctrl_h => b"\x08",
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
    let mac = cfg!(target_os = "macos");
    if held.alt && (!mac || options.option_is_meta) {
        // `key_char` knows about Shift and the keyboard layout, but on macOS it is the special
        // character. `key` is always lower case.
        let text = match event.keystroke.key_char.as_ref().filter(|_| !mac) {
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
                "f13" => 25,
                "f14" => 26,
                "f15" => 28,
                "f16" => 29,
                "f17" => 31,
                "f18" => 32,
                "f19" => 33,
                "f20" => 34,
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

/// The same keys on a VT220 or VT320. It has Find and Select where a PC has Home and End, and 20
/// function keys, so Shift with F1 to F10 stands for F11 to F20. Its arrow and editing keys send
/// the same with Shift, Ctrl and Alt as without.
fn vt_key(key: &str, held: Modifiers, modes: &Modes) -> Option<String> {
    let find_or_select = match key {
        "home" => Some("\x1b[1~"),
        "end" => Some("\x1b[4~"),
        _ => None,
    };
    if let Some(sequence) = find_or_select {
        return Some(sequence.into());
    }
    let number = key.strip_prefix('f').and_then(|number| number.parse().ok());
    match number {
        Some(number @ 1_u8..=10) if held.shift => {
            special_key(&format!("f{}", number + 10), Modifiers::none(), modes)
        }
        _ => special_key(key, Modifiers::none(), modes),
    }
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
        encode_key(&press(source), modes, &KeyOptions::default())
            .map(|bytes| String::from_utf8(bytes).unwrap())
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
            ("f13", "\x1b[25~"),
            ("f20", "\x1b[34~"),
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
    fn a_vt220_has_its_own_keys() {
        let vt = KeyOptions {
            vt: true,
            ..KeyOptions::default()
        };
        let modes = Modes::default();
        for (source, expected) in [
            ("home", "\x1b[1~"),
            ("insert", "\x1b[2~"),
            ("delete", "\x1b[3~"),
            ("end", "\x1b[4~"),
            ("f1", "\x1bOP"),
            ("f6", "\x1b[17~"),
            ("shift-f1", "\x1b[23~"),
            ("shift-f3", "\x1b[25~"),
            ("shift-f10", "\x1b[34~"),
            ("up", "\x1b[A"),
            ("ctrl-up", "\x1b[A"),
            ("enter", "\r"),
            ("ctrl-z", "\x1a"),
        ] {
            let sent = encode_key(&press(source), &modes, &vt).unwrap();
            assert_eq!(String::from_utf8(sent).unwrap(), expected, "{source}");
        }
        let application = Modes {
            application_cursor: true,
            ..modes
        };
        let up = encode_key(&press("up"), &application, &vt);
        assert_eq!(up.unwrap(), b"\x1bOA");

        for name in ["vt100", "VT220", "vt320-w"] {
            assert!(is_vt(name), "{name}");
        }
        for name in ["xterm-256color", "vte", "vt", ""] {
            assert!(!is_vt(name), "{name}");
        }
    }

    #[test]
    fn backspace_can_send_ctrl_h() {
        let options = KeyOptions {
            backspace: Backspace::CtrlH,
            ..KeyOptions::default()
        };
        let sent = |source| encode_key(&press(source), &Modes::default(), &options).unwrap();
        assert_eq!(sent("backspace"), b"\x08");
        assert_eq!(sent("ctrl-backspace"), b"\x7f");
        assert_eq!(sent("alt-backspace"), b"\x1b\x08");
        assert_eq!(sent("delete"), b"\x1b[3~");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn option_can_send_escape_first() {
        let sent = |source, option_is_meta| {
            let options = KeyOptions {
                option_is_meta,
                ..KeyOptions::default()
            };
            encode_key(&press(source), &Modes::default(), &options)
        };
        assert_eq!(sent("alt-b->∫", false), None);
        assert_eq!(sent("alt-b->∫", true).unwrap(), b"\x1bb");
        assert_eq!(sent("alt-shift-b->ı", true).unwrap(), b"\x1bB");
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
        assert_eq!(encode_key(&altgr, &modes, &KeyOptions::default()), None);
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
