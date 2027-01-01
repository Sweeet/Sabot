//! The fonts and the one dark theme from docs/DESIGN.md.

use std::borrow::Cow;

use engine::{Appearance, CursorShape, Palette, Rgb};
use gpui::{App, Hsla, Pixels, Rgba, px, rgb};
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use settings::{Color, CursorStyle, Terminal};

pub const TEXT_SIZE: Pixels = px(12.);

/// For keys, commands and logs outside the terminal.
pub const FONT: &str = Terminal::DEFAULT_FONT;
const INTERFACE_FONT: &str = "Inter";

/// They ship with the app, so it looks the same everywhere.
const FONT_FILES: [&[u8]; 6] = [
    include_bytes!("../../../assets/fonts/Inter-Regular.otf"),
    include_bytes!("../../../assets/fonts/Inter-SemiBold.otf"),
    include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../../../assets/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../../../assets/fonts/JetBrainsMono-Italic.ttf"),
    include_bytes!("../../../assets/fonts/JetBrainsMono-BoldItalic.ttf"),
];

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

/// What the sidebar is drawn on.
pub const SIDEBAR: Rgba = hex(0x303543);

const fn hex(value: u32) -> Rgba {
    Rgba {
        r: ((value >> 16) & 0xff) as f32 / 255.,
        g: ((value >> 8) & 0xff) as f32 / 255.,
        b: (value & 0xff) as f32 / 255.,
        a: 1.,
    }
}

/// What the current tab and its terminal are drawn on.
pub fn terminal_background(terminal: &Terminal) -> Hsla {
    let Rgb { r, g, b } = appearance(terminal).palette.background;
    rgb(u32::from_be_bytes([0, r, g, b])).into()
}

/// For text on [`terminal_background`]. The app's own color, unless it might not be readable there.
pub fn text_on_terminal(terminal: &Terminal, cx: &App) -> Hsla {
    if terminal.colors.background.is_none() {
        return cx.theme().foreground;
    }
    let Rgb { r, g, b } = appearance(terminal).palette.foreground;
    rgb(u32::from_be_bytes([0, r, g, b])).into()
}

/// The theme's terminal colors, with the user's own on top.
pub fn appearance(terminal: &Terminal) -> Appearance {
    let theme = Palette::DARK;
    let chosen = &terminal.colors;
    let or =
        |color: Option<Color>, theme: Rgb| color.map_or(theme, |Color { r, g, b }| Rgb { r, g, b });
    let mut named = theme.named;
    for (color, chosen) in named.iter_mut().zip(chosen.named()) {
        *color = or(chosen, *color);
    }
    Appearance {
        palette: Palette {
            foreground: or(chosen.text, theme.foreground),
            background: or(chosen.background, theme.background),
            cursor: or(chosen.cursor, theme.cursor),
            named,
        },
        cursor: match terminal.cursor {
            CursorStyle::Block => CursorShape::Block,
            CursorStyle::Underline => CursorShape::Underline,
            CursorStyle::Bar => CursorShape::Bar,
        },
    }
}

pub fn init(cx: &mut App) {
    // Without them, the system's fonts are used.
    let fonts = FONT_FILES.map(Cow::Borrowed).into();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        eprintln!("could not load the fonts: {error:#}");
    }
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let color = |hex| Hsla::from(rgb(hex));
        theme.font_family = INTERFACE_FONT.into();
        theme.mono_font_family = FONT.into();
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
        theme.accent = color(BUTTON_HOVER);
        theme.tokens.accent = color(BUTTON_HOVER).into();
        theme.accent_foreground = color(TEXT);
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

#[cfg(test)]
mod tests {
    use settings::{Mark, Settings, SettingsFile, TEMPLATE};

    use super::*;
    use crate::mark;

    /// As WCAG defines it: 1 is no difference and 21 is black on white.
    fn contrast(a: Rgb, b: Rgb) -> f32 {
        let brightness = |Rgb { r, g, b }: Rgb| {
            let [r, g, b] = [r, g, b].map(|part| {
                let part = f32::from(part) / 255.;
                if part <= 0.04045 {
                    part / 12.92
                } else {
                    ((part + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (a, b) = (brightness(a) + 0.05, brightness(b) + 0.05);
        (a / b).max(b / a)
    }

    #[test]
    fn the_terminal_stands_out_and_its_colors_are_readable() {
        let palette = Palette::DARK;
        for bar in [BARS, MENU, BUTTON] {
            let contrast = contrast(palette.background, Rgb::hex(bar));
            assert!(contrast > 1.25, "{bar:06x}: {contrast}");
        }
        assert!(contrast(palette.background, palette.foreground) > 7.);
        for (index, color) in palette.named.into_iter().enumerate().skip(1) {
            // Bright black is for what should be easy to overlook.
            let enough = if index == 8 { 3. } else { 4.5 };
            let contrast = contrast(palette.background, color);
            assert!(contrast > enough, "{index}: {contrast}");
        }
    }

    #[test]
    fn marked_tabs_are_readable_and_stand_out() {
        let rgb = |color: Hsla| {
            let color = Rgba::from(color);
            let [r, g, b] = [color.r, color.g, color.b].map(|part| (part * 255.).round() as u8);
            Rgb { r, g, b }
        };
        let hsla = |color: u32| Hsla::from(hex(color));
        let light = Hsla::from(hex(0xf5f5f5));
        let dark = terminal_background(&Terminal::default());
        for mark in Mark::COLORS {
            let current = |background| rgb(mark::tint(mark, background, mark::CURRENT_TAB));
            let other = |amount| rgb(mark::tint(mark, hsla(BARS), amount));
            for (what, text, background, enough) in [
                ("current", TEXT, current(dark), 4.5),
                ("current in a light terminal", 0x1a1b26, current(light), 4.5),
                ("other", QUIET, other(mark::OTHER_TAB), 3.),
                ("other with new output", TEXT, other(mark::OTHER_TAB), 4.5),
                ("hovered", QUIET, other(mark::HOVERED_TAB), 3.),
            ] {
                let contrast = contrast(Rgb::hex(text), background);
                assert!(contrast > enough, "{mark:?} {what}: {contrast}");
            }
            let color = rgb(mark::color(mark).into());
            for background in [dark, SIDEBAR.into(), hsla(MENU)] {
                let contrast = contrast(color, rgb(background));
                assert!(contrast > 3., "{mark:?} on {background}: {contrast}");
            }
        }
    }

    /// Turning a line on in a new settings file changes nothing until its value is changed.
    #[test]
    fn the_settings_file_shows_the_colors_of_the_theme() {
        let folder = tempfile::tempdir().unwrap();
        let file = SettingsFile::at(folder.path().join("settings.toml"));
        let (_, colors) = TEMPLATE.split_once("[terminal.colors]").unwrap();
        let (colors, _) = colors.split_once("[keys]").unwrap();
        let on = format!("[terminal.colors]{}", colors.replace("# ", ""));
        std::fs::write(file.path(), on).unwrap();
        let settings = file.read().unwrap();
        assert_ne!(settings, Settings::default());
        assert_eq!(appearance(&settings.terminal), Appearance::default());
    }
}
