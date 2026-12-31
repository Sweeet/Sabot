//! The one dark theme from docs/DESIGN.md. Task 1.10 makes themes a setting.

use engine::BaseColors;
use gpui::{App, Hsla, Pixels, Rgba, px, rgb};
use gpui_kit::component::{Theme, ThemeMode};

pub const TEXT_SIZE: Pixels = px(12.);

const BARS: u32 = 0x2b2f3c;
const LINES: u32 = 0x3a3f50;
const TEXT: u32 = 0xdfe3ee;
const QUIET: u32 = 0xa3aabd;
const ACCENT: u32 = 0x7aa2f7;
const RED: u32 = 0xf7768e;
const BUTTON: u32 = 0x3b4154;
const BUTTON_HOVER: u32 = 0x474e64;
const MENU: u32 = 0x343a4b;
const MENU_BORDER: u32 = 0x4d5469;

/// The terminal's colors, for what is drawn beside it.
pub const GREEN: Rgba = hex(0x73daca);
pub const YELLOW: Rgba = hex(0xe0af68);

const fn hex(value: u32) -> Rgba {
    Rgba {
        r: ((value >> 16) & 0xff) as f32 / 255.,
        g: ((value >> 8) & 0xff) as f32 / 255.,
        b: (value & 0xff) as f32 / 255.,
        a: 1.,
    }
}

/// What the current tab and an empty window are drawn on.
pub fn terminal_background() -> Hsla {
    let background = BaseColors::default().background;
    rgb(u32::from_be_bytes([
        0,
        background.r,
        background.g,
        background.b,
    ]))
    .into()
}

pub fn init(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let color = |hex| Hsla::from(rgb(hex));
        theme.background = color(BARS);
        theme.foreground = color(TEXT);
        theme.muted_foreground = color(QUIET);
        theme.border = color(LINES);
        theme.input = color(MENU_BORDER);
        theme.ring = color(ACCENT);
        theme.caret = color(TEXT);
        theme.selection = color(ACCENT).opacity(0.3);
        theme.danger = color(RED);
        theme.button_primary = color(ACCENT);
        theme.button_primary_hover = color(ACCENT).opacity(0.9);
        theme.button_primary_active = color(ACCENT).opacity(0.8);
        theme.button_primary_foreground = color(0x171822);
        theme.button = color(BUTTON);
        theme.button_hover = color(BUTTON_HOVER);
        theme.button_active = color(BUTTON_HOVER);
        theme.popover = color(MENU);
        theme.popover_foreground = color(TEXT);
        theme.title_bar = color(BARS);
        theme.title_bar_border = color(LINES);
        theme.primary = color(ACCENT);
        theme.primary_foreground = color(0x171822);
        theme.secondary_hover = color(BUTTON_HOVER);
        theme.secondary_active = color(BUTTON_HOVER);
        theme.window_border = color(MENU_BORDER);
        theme.button_foreground = color(TEXT);
        theme.radius = px(3.);
        theme.shadow = false;
    });
}
