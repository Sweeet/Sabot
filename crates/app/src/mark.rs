//! How sessions are marked with colors, so that a production system looks like one everywhere.

use gpui::{Hsla, Pixels, Rgba, Styled as _, Svg, rgb, svg};
use settings::Mark;

use crate::icons;

/// How much of the color is in a tab. The terminal's line has all of it.
pub const CURRENT_TAB: f32 = 0.34;
pub const OTHER_TAB: f32 = 0.2;
pub const HOVERED_TAB: f32 = 0.27;

/// The color to show, if there is one.
pub fn shown(mark: Option<Mark>) -> Option<Mark> {
    mark.filter(|mark| *mark != Mark::None)
}

pub fn color(mark: Mark) -> Rgba {
    rgb(match mark {
        Mark::None => 0xa3aabd,
        Mark::Red => 0xf4515f,
        Mark::Orange => 0xf58b3c,
        Mark::Yellow => 0xe6c445,
        Mark::Green => 0x56c271,
        Mark::Teal => 0x35c2c2,
        Mark::Blue => 0x5b93f5,
        Mark::Purple => 0xa678f0,
        Mark::Pink => 0xee7cc4,
    })
}

/// For a button.
pub fn label(mark: Mark) -> &'static str {
    match mark {
        Mark::None => "None",
        Mark::Red => "Red",
        Mark::Orange => "Orange",
        Mark::Yellow => "Yellow",
        Mark::Green => "Green",
        Mark::Teal => "Teal",
        Mark::Blue => "Blue",
        Mark::Purple => "Purple",
        Mark::Pink => "Pink",
    }
}

/// For the middle of a sentence.
pub fn name(mark: Mark) -> String {
    label(mark).to_lowercase()
}

/// The colors that warn have another shape, because many people can't tell red from green.
pub fn sign(mark: Mark, size: Pixels) -> Svg {
    let shape = match mark {
        Mark::Red | Mark::Orange | Mark::Yellow => icons::TRIANGLE,
        _ => icons::FLAG,
    };
    svg()
        .path(shape)
        .flex_none()
        .size(size)
        .text_color(color(mark))
}

pub fn tint(mark: Mark, background: Hsla, amount: f32) -> Hsla {
    background.blend(Hsla::from(color(mark)).opacity(amount))
}
