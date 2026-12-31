//! Lines, blocks and braille dots, drawn from their definition instead of a font.
//!
//! Font glyphs leave gaps between cells, because the font's idea of a cell never matches ours
//! exactly. Many fonts also lack some of these characters, and htop's graphs are braille.

/// A piece of a character, in device pixels from the top left of its cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Rectangle {
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
        /// How much of the text color to use, for shades.
        strength: f32,
    },
    /// A rounded corner: from the middle of one edge, around the center, to the middle of another.
    Corner {
        from: (f32, f32),
        center: (f32, f32),
        to: (f32, f32),
        thickness: f32,
    },
}

/// Calls `draw` for each piece of `char` in a cell of whole device pixels. Returns `false` when
/// `char` is one the font should draw.
pub fn shapes(char: char, width: f32, height: f32, mut draw: impl FnMut(Shape)) -> bool {
    let mut rectangle = |left: f32, top: f32, right: f32, bottom: f32, strength| {
        draw(Shape::Rectangle {
            left,
            top,
            right,
            bottom,
            strength,
        });
    };
    let eighths = |size: f32, count: u32| (size * count as f32 / 8.).round();
    let code = u32::from(char);
    match char {
        '\u{256d}'..='\u{2570}' => {
            let light = thickness(width);
            let middle = |size: f32| ((size - light) / 2.).floor() + light / 2.;
            let center = (middle(width), middle(height));
            let right = matches!(char, '╭' | '╰');
            let down = matches!(char, '╭' | '╮');
            draw(Shape::Corner {
                from: (center.0, if down { height } else { 0. }),
                center,
                to: (if right { width } else { 0. }, center.1),
                thickness: light,
            });
        }
        // Diagonals.
        '\u{2571}'..='\u{2573}' => return false,
        '\u{2500}'..='\u{257f}' => match ARMS[code as usize - 0x2500] {
            [b'.', ..] => dashes(code, width, height, rectangle),
            arms => lines(arms.map(|arm| arm - b'0'), width, height, rectangle),
        },
        '▀' => rectangle(0., 0., width, eighths(height, 4), 1.),
        // One to eight eighths, from the bottom.
        '▁'..='█' => {
            let top = height - eighths(height, code - 0x2580);
            rectangle(0., top, width, height, 1.);
        }
        // Seven eighths to one eighth, from the left.
        '▉'..='▏' => rectangle(0., 0., eighths(width, 0x2590 - code), height, 1.),
        '▐' => rectangle(eighths(width, 4), 0., width, height, 1.),
        '░'..='▓' => rectangle(0., 0., width, height, (code - 0x2590) as f32 / 4.),
        '▔' => rectangle(0., 0., width, eighths(height, 1), 1.),
        '▕' => rectangle(eighths(width, 7), 0., width, height, 1.),
        '▖'..='▟' => {
            // Top left, top right, bottom left and bottom right.
            let quarters = [
                0b0010, 0b0001, 0b1000, 0b1011, 0b1001, 0b1110, 0b1101, 0b0100, 0b0110, 0b0111,
            ][code as usize - 0x2596];
            let (x, y) = (eighths(width, 4), eighths(height, 4));
            for (bit, left, top, right, bottom) in [
                (0b1000, 0., 0., x, y),
                (0b0100, x, 0., width, y),
                (0b0010, 0., y, x, height),
                (0b0001, x, y, width, height),
            ] {
                if quarters & bit != 0 {
                    rectangle(left, top, right, bottom, 1.);
                }
            }
        }
        '\u{2800}'..='\u{28ff}' => {
            let dot = (width / 4.).round().max(1.);
            // Each dot's column and row, from the lowest bit up.
            let dots = [
                (0, 0),
                (0, 1),
                (0, 2),
                (1, 0),
                (1, 1),
                (1, 2),
                (0, 3),
                (1, 3),
            ];
            for (bit, (column, row)) in dots.into_iter().enumerate() {
                if code & (1 << bit) != 0 {
                    let left = (width * (1. + 2. * column as f32) / 4. - dot / 2.).round();
                    let top = (height * (1. + 2. * row as f32) / 8. - dot / 2.).round();
                    rectangle(left, top, left + dot, top + dot, 1.);
                }
            }
        }
        _ => return false,
    }
    true
}

/// A light line. A heavy one is twice this.
fn thickness(cell_width: f32) -> f32 {
    (cell_width / 8.).round().max(1.)
}

fn dashes(code: u32, width: f32, height: f32, mut rectangle: impl FnMut(f32, f32, f32, f32, f32)) {
    let count = match code {
        0x2504..=0x2507 => 3.,
        0x2508..=0x250b => 4.,
        _ => 2.,
    };
    let thick = thickness(width) * if code & 1 == 0 { 1. } else { 2. };
    let vertical = code & 2 != 0;
    let (along, across) = if vertical {
        (height, width)
    } else {
        (width, height)
    };
    let near = ((across - thick) / 2.).floor();
    for dash in 0..count as u32 {
        let start = (along * dash as f32 / count).round();
        let end = (along * (dash as f32 + 0.6) / count)
            .round()
            .max(start + 1.);
        if vertical {
            rectangle(near, start, near + thick, end, 1.);
        } else {
            rectangle(start, near, end, near + thick, 1.);
        }
    }
}

/// Draws the lines from the center to each edge. Weights: 0 none, 1 light, 2 heavy, 3 double.
fn lines(
    [left, right, up, down]: [u8; 4],
    width: f32,
    height: f32,
    mut rectangle: impl FnMut(f32, f32, f32, f32, f32),
) {
    let light = thickness(width);
    let thick = |weight: u8| if weight == 2 { 2. * light } else { light };
    // Where a line of this thickness starts, so that all cells agree on it.
    let near = |size: f32, thick: f32| ((size - thick) / 2.).floor();
    // The strokes of a double line, on each side of the middle.
    let strokes = |weight: u8| match weight {
        0 => &[][..],
        3 => &[-1., 1.][..],
        _ => &[0.][..],
    };

    // Horizontal lines, then the same for vertical ones with the axes swapped.
    for (vertical, along, across, arms, crossing) in [
        (false, width, height, [left, right], [up, down]),
        (true, height, width, [up, down], [left, right]),
    ] {
        for (index, weight) in arms.into_iter().enumerate() {
            let towards_end = index == 1;
            for &side in strokes(weight) {
                let thick_here = thick(weight);
                let start_across = near(across, thick_here) + side * 2. * light;
                // Which stroke of the crossing lines this one runs up to, from -1 to 1.
                let outward = if towards_end { 1. } else { -1. };
                let double = crossing.map(|weight| weight == 3);
                let meets = match (weight, double) {
                    (_, [false, false]) => 0.,
                    // A double line turns: the inner stroke stops early, the outer one goes on.
                    (3, _) => {
                        let same_side = double[usize::from(side > 0.)];
                        if same_side { outward } else { -outward }
                    }
                    // A single line stops at a double one, unless it goes through or around.
                    (_, [true, true]) if arms[1 - index] == 0 => outward,
                    (_, [true, true]) => 0.,
                    _ => -outward,
                };
                let crossing_thick = crossing.map(thick).into_iter().fold(0., f32::max);
                let edge = near(along, crossing_thick) + meets * 2. * light;
                let (from, to) = if towards_end {
                    (edge, along)
                } else {
                    (0., edge + crossing_thick)
                };
                if vertical {
                    rectangle(start_across, from, start_across + thick_here, to, 1.);
                } else {
                    rectangle(from, start_across, to, start_across + thick_here, 1.);
                }
            }
        }
    }
}

/// The lines of U+2500 to U+257F, from their Unicode names: left, right, up and down. The
/// characters that aren't made of whole lines have dots.
#[rustfmt::skip]
const ARMS: [[u8; 4]; 128] = [
    *b"1100", *b"2200", *b"0011", *b"0022", *b"....", *b"....", *b"....", *b"....",
    *b"....", *b"....", *b"....", *b"....", *b"0101", *b"0201", *b"0102", *b"0202",
    *b"1001", *b"2001", *b"1002", *b"2002", *b"0110", *b"0210", *b"0120", *b"0220",
    *b"1010", *b"2010", *b"1020", *b"2020", *b"0111", *b"0211", *b"0121", *b"0112",
    *b"0122", *b"0221", *b"0212", *b"0222", *b"1011", *b"2011", *b"1021", *b"1012",
    *b"1022", *b"2021", *b"2012", *b"2022", *b"1101", *b"2101", *b"1201", *b"2201",
    *b"1102", *b"2102", *b"1202", *b"2202", *b"1110", *b"2110", *b"1210", *b"2210",
    *b"1120", *b"2120", *b"1220", *b"2220", *b"1111", *b"2111", *b"1211", *b"2211",
    *b"1121", *b"1112", *b"1122", *b"2121", *b"1221", *b"2112", *b"1212", *b"2221",
    *b"2212", *b"2122", *b"1222", *b"2222", *b"....", *b"....", *b"....", *b"....",
    *b"3300", *b"0033", *b"0301", *b"0103", *b"0303", *b"3001", *b"1003", *b"3003",
    *b"0310", *b"0130", *b"0330", *b"3010", *b"1030", *b"3030", *b"0311", *b"0133",
    *b"0333", *b"3011", *b"1033", *b"3033", *b"3301", *b"1103", *b"3303", *b"3310",
    *b"1130", *b"3330", *b"3311", *b"1133", *b"3333", *b"....", *b"....", *b"....",
    *b"....", *b"....", *b"....", *b"....", *b"1000", *b"0010", *b"0100", *b"0001",
    *b"2000", *b"0020", *b"0200", *b"0002", *b"1200", *b"0012", *b"2100", *b"0021",
];

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 9;
    const HEIGHT: usize = 18;

    /// Which pixels a character covers.
    fn pixels(char: char) -> Vec<Vec<bool>> {
        let mut pixels = vec![vec![false; WIDTH]; HEIGHT];
        assert!(shapes(char, WIDTH as f32, HEIGHT as f32, |shape| {
            let Shape::Rectangle {
                left,
                top,
                right,
                bottom,
                ..
            } = shape
            else {
                return;
            };
            assert!(left >= 0. && top >= 0. && left < right && top < bottom);
            assert!(right <= WIDTH as f32 && bottom <= HEIGHT as f32, "{char}");
            for row in &mut pixels[top as usize..bottom as usize] {
                row[left as usize..right as usize].fill(true);
            }
        }));
        pixels
    }

    #[test]
    fn lines_meet_their_neighbors() {
        let column = |char, x: usize| -> Vec<bool> { pixels(char).iter().map(|r| r[x]).collect() };
        let row = |char, y: usize| pixels(char)[y].clone();
        for (first, second) in ["─┐", "┌─", "├┤", "━┓", "═╗", "╠╣", "╞═", "╟─", "██"].map(|pair| {
            let mut chars = pair.chars();
            (chars.next().unwrap(), chars.next().unwrap())
        }) {
            assert_eq!(
                column(first, WIDTH - 1),
                column(second, 0),
                "{first}{second}"
            );
        }
        for (above, below) in [('│', '└'), ('┬', '│'), ('┃', '┗'), ('║', '╚'), ('╦', '║')]
        {
            assert_eq!(
                row(above, HEIGHT - 1),
                row(below, 0),
                "{above} over {below}"
            );
        }
    }

    #[test]
    fn every_line_is_in_one_piece() {
        for char in '\u{2500}'..='\u{257f}' {
            let arms = ARMS[char as usize - 0x2500];
            if arms[0] == b'.' || arms.contains(&b'3') {
                continue;
            }
            // Follow neighboring pixels from the first one.
            let mut left = pixels(char);
            let start = (0..HEIGHT * WIDTH)
                .find(|i| left[i / WIDTH][i % WIDTH])
                .unwrap();
            let mut next = vec![(start / WIDTH, start % WIDTH)];
            while let Some((y, x)) = next.pop() {
                if y < HEIGHT && x < WIDTH && std::mem::take(&mut left[y][x]) {
                    next.extend([(y + 1, x), (y, x + 1), (y.wrapping_sub(1), x)]);
                    next.push((y, x.wrapping_sub(1)));
                }
            }
            assert!(left.iter().flatten().all(|on| !on), "{char}");
        }
    }

    #[test]
    fn double_lines_leave_the_middle_open() {
        let middle = |char| pixels(char)[HEIGHT / 2 - 1][WIDTH / 2];
        for char in "═║╔╗╚╝╠╣╦╩╬".chars() {
            assert!(!middle(char), "{char}");
        }
    }

    #[test]
    fn text_is_left_to_the_font() {
        for char in ['a', 'é', '漢', '→', '╱'] {
            assert!(!shapes(char, 9., 18., |_| panic!("drew part of {char}")));
        }
    }
}
