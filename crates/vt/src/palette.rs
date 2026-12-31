//! The terminal's colors.

use crate::Rgb;

/// What a terminal looks like where the device doesn't ask for something else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Appearance {
    pub palette: Palette,
    pub cursor: crate::CursorShape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// The 16 named colors: black, red, green, yellow, blue, magenta, cyan and white, then the
    /// bright ones.
    pub named: [Rgb; 16],
}

impl Default for Palette {
    fn default() -> Self {
        Self::DARK
    }
}

impl Palette {
    /// The one in docs/DESIGN.md.
    pub const DARK: Self = Self {
        foreground: Rgb::hex(0xb4bbdc),
        background: Rgb::hex(0x171822),
        cursor: Rgb::hex(0xc0caf5),
        named: [
            Rgb::hex(0x0f1017),
            Rgb::hex(0xf7768e),
            Rgb::hex(0x73daca),
            Rgb::hex(0xe0af68),
            Rgb::hex(0x7aa2f7),
            Rgb::hex(0xbb8fe8),
            Rgb::hex(0x6cc7ec),
            Rgb::hex(0xb4bbdc),
            Rgb::hex(0x6b7394),
            Rgb::hex(0xff9aac),
            Rgb::hex(0xa5ebdf),
            Rgb::hex(0xf2cc8f),
            Rgb::hex(0xa3c0ff),
            Rgb::hex(0xd3b2f5),
            Rgb::hex(0xa0dff8),
            Rgb::hex(0xe6eaf8),
        ],
    };

    /// The 256 colors: 16 named ones, a 6x6x6 cube and 24 grays. The last two are xterm's values,
    /// which programs rely on.
    pub(crate) fn indexed(&self, index: u8) -> Rgb {
        match index {
            0..16 => self.named[usize::from(index)],
            16..232 => {
                let index = index - 16;
                let level = |step: u8| if step == 0 { 0 } else { 55 + 40 * step };
                Rgb {
                    r: level(index / 36),
                    g: level(index / 6 % 6),
                    b: level(index % 6),
                }
            }
            232.. => {
                let gray = 8 + 10 * (index - 232);
                Rgb {
                    r: gray,
                    g: gray,
                    b: gray,
                }
            }
        }
    }
}
