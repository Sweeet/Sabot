# Terminal gaps

What a real VT terminal does that Sabot doesn't. Found with [vttest](https://invisible-island.net/vttest/), which is run as a separate program and isn't part of this repository. Try it yourself with `cargo run -p app -- vttest 24x80.80`.

## What is tested

`crates/engine/tests/vttest.rs` runs vttest on Linux and checks its screens for:

- Cursor movements (menu 1)
- Screen features: wrapping, tabs, a light and a dark screen, scrolling, origin mode, text styles, and saving the cursor (menu 2)
- Inserting and deleting lines and characters (menu 8)
- Reports of the cursor position and of what the terminal is (menus 6.3 and 6.4)

The keys have tests of their own in `crates/app/src/keys.rs`. The other menus aren't covered by a test.

## Known gaps

| What | What happens instead |
| --- | --- |
| **Keys** | |
| Application keypad: PF1 to PF4 and keypad keys with sequences of their own | The keypad sends plain digits, signs and Enter. GPUI doesn't tell its keys from the ordinary ones on Windows and macOS. F1 to F4 send what PF1 to PF4 did |
| Keys that a device gives a new meaning (user-defined keys) | Ignored |
| **Screen** | |
| 132 columns on request | The width stays that of the window. Make the window wider instead |
| Double-width and double-height lines | Shown at the normal size |
| Smooth scrolling | Lines jump, as in fast scrolling |
| Blinking text | Shown without blinking |
| Left and right margins | Ignored |
| **Characters** | |
| British and other national character sets | Shown as ASCII. Line drawing works |
| Fonts sent by the device (soft fonts) | Ignored |
| Right-to-left text, such as Arabic and Hebrew | Every letter shows, but from left to right, and Arabic letters aren't joined. Copied text is in the right order |
| Emoji made of several joined together | Shown as separate emoji |
| **Modes and reports** | |
| VT52 mode | Ignored |
| Soft reset (`ESC [ ! p`) | Ignored. A full reset (`ESC c`) works |
| 8-bit control characters | Ignored. The 7-bit forms, which devices normally use, work |
| Local echo asked for by the device (send/receive mode) | Ignored. Telnet echo is worked out separately |
| Tertiary device attributes, which is a serial number | No answer |
| Printing to a printer on the terminal | Ignored |

None of these is planned. Move one to the build plan if a device needs it.
