//! The one dark theme from docs/DESIGN.md. Task 1.10 makes themes a setting.

use gpui::{App, Hsla, Pixels, px, rgb};
use gpui_kit::component::{Theme, ThemeMode};

pub const TEXT_SIZE: Pixels = px(12.);

const BARS: u32 = 0x2b2f3c;
const SIDEBAR: u32 = 0x303543;
const LINES: u32 = 0x3a3f50;
const TEXT: u32 = 0xdfe3ee;
const QUIET: u32 = 0xa3aabd;
const ACCENT: u32 = 0x7aa2f7;
const RED: u32 = 0xf7768e;

pub fn init(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let color = |hex| Hsla::from(rgb(hex));
        theme.background = color(BARS);
        theme.foreground = color(TEXT);
        theme.muted_foreground = color(QUIET);
        theme.border = color(LINES);
        theme.input = color(LINES);
        theme.ring = color(ACCENT);
        theme.caret = color(TEXT);
        theme.selection = color(ACCENT).opacity(0.3);
        theme.danger = color(RED);
        theme.button_primary = color(ACCENT);
        theme.button_primary_hover = color(ACCENT).opacity(0.9);
        theme.button_primary_active = color(ACCENT).opacity(0.8);
        theme.button_primary_foreground = color(0x171822);
        theme.button = color(SIDEBAR);
        theme.button_hover = color(LINES);
        theme.button_active = color(LINES);
        theme.button_foreground = color(TEXT);
        theme.radius = px(3.);
        theme.shadow = false;
    });
}
