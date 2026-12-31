//! The default colors. Task 1.10 makes them a setting.

use crate::Rgb;

pub const FOREGROUND: Rgb = Rgb::hex(0xd4d4d4);
pub const BACKGROUND: Rgb = Rgb::hex(0x1e1e1e);
pub const CURSOR: Rgb = Rgb::hex(0xd4d4d4);

/// The 16 named colors: normal, then bright. Chosen to be readable on the background, blue
/// included.
const NAMED: [Rgb; 16] = [
    Rgb::hex(0x000000),
    Rgb::hex(0xd6494b),
    Rgb::hex(0x3fae5a),
    Rgb::hex(0xc9a227),
    Rgb::hex(0x3f82e0),
    Rgb::hex(0xb866c4),
    Rgb::hex(0x2aa7b8),
    Rgb::hex(0xcccccc),
    Rgb::hex(0x767676),
    Rgb::hex(0xf47174),
    Rgb::hex(0x6fd28a),
    Rgb::hex(0xeccb5c),
    Rgb::hex(0x74aaf7),
    Rgb::hex(0xdb94e4),
    Rgb::hex(0x64d2e0),
    Rgb::hex(0xffffff),
];

/// The 256 colors: 16 named ones, a 6x6x6 cube and 24 grays. The last two are xterm's values,
/// which programs rely on.
pub fn indexed(index: u8) -> Rgb {
    match index {
        0..16 => NAMED[usize::from(index)],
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
