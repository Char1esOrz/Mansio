//! Box-drawing characters (U+2500–U+257F) and block elements (U+2580–U+259F), drawn as
//! shapes instead of font glyphs.
//!
//! Fonts draw these characters slightly differently and rarely fill the whole cell, so
//! borders and bars in terminal interfaces show gaps between neighbouring cells. Drawing
//! them from the cell's own bounds, snapped to device pixels, makes them join seamlessly.

use gpui_kit::*;

/// Line weight in one direction: none, light, heavy or double.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Weight {
    None,
    Light,
    Heavy,
    Double,
}

/// Up, right, down and left weights of U+2500–U+257F, as digits 0–3. Empty entries are
/// drawn separately (dashed lines, arcs and diagonals).
const LINES: [&str; 128] = [
    "0101", "0202", "1010", "2020", "", "", "", "", "", "", "", "", "0110", "0210", "0120", "0220",
    "0011", "0012", "0021", "0022", "1100", "1200", "2100", "2200", "1001", "1002", "2001", "2002",
    "1110", "1210", "2110", "1120", "2120", "2210", "1220", "2220", "1011", "1012", "2011", "1021",
    "2021", "2012", "1022", "2022", "0111", "0112", "0211", "0212", "0121", "0122", "0221", "0222",
    "1101", "1102", "1201", "1202", "2101", "2102", "2201", "2202", "1111", "1112", "1211", "1212",
    "2111", "1121", "2121", "2112", "2211", "1122", "1221", "2212", "1222", "2122", "2221", "2222",
    "", "", "", "", "0303", "3030", "0310", "0130", "0330", "0013", "0031", "0033", "1300", "3100",
    "3300", "1003", "3001", "3003", "1310", "3130", "3330", "1013", "3031", "3033", "0313", "0131",
    "0333", "1303", "3101", "3303", "1313", "3131", "3333", "", "", "", "", "", "", "", "0001",
    "1000", "0100", "0010", "0002", "2000", "0200", "0020", "0201", "1020", "0102", "2010",
];

/// Shapes for one frame of terminal text.
#[derive(Default)]
pub(crate) struct Glyphs {
    pub quads: Vec<PaintQuad>,
    pub paths: Vec<(Path, Hsla)>,
}

/// Whether `ch` is drawn here rather than by the font.
pub(crate) fn handles(ch: char) -> bool {
    matches!(u32::from(ch), 0x2500..=0x259F)
}

fn weights(ch: char) -> Option<[Weight; 4]> {
    let index = u32::from(ch).checked_sub(0x2500)? as usize;
    let digits = LINES.get(index)?.as_bytes();
    if digits.len() != 4 {
        return None;
    }
    let weight = |digit: u8| match digit {
        b'1' => Weight::Light,
        b'2' => Weight::Heavy,
        b'3' => Weight::Double,
        _ => Weight::None,
    };
    Some([
        weight(digits[0]),
        weight(digits[1]),
        weight(digits[2]),
        weight(digits[3]),
    ])
}

/// Geometry of one cell, in logical pixels, with helpers that snap to device pixels.
struct Cell {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    scale: f32,
    light: f32,
    heavy: f32,
    color: Hsla,
}

impl Cell {
    fn snap(&self, value: f32) -> f32 {
        (value * self.scale).round() / self.scale
    }

    fn cx(&self) -> f32 {
        self.snap((self.x0 + self.x1) / 2.)
    }

    fn cy(&self) -> f32 {
        self.snap((self.y0 + self.y1) / 2.)
    }

    fn rect(&self, glyphs: &mut Glyphs, left: f32, top: f32, right: f32, bottom: f32) {
        self.rect_with(glyphs, left, top, right, bottom, self.color);
    }

    fn rect_with(
        &self,
        glyphs: &mut Glyphs,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
        color: Hsla,
    ) {
        let (left, right) = (self.snap(left), self.snap(right));
        let (top, bottom) = (self.snap(top), self.snap(bottom));
        if right <= left || bottom <= top {
            return;
        }
        glyphs.quads.push(fill(
            Bounds::new(
                point(px(left), px(top)),
                size(px(right - left), px(bottom - top)),
            ),
            color,
        ));
    }

    /// A horizontal line of thickness `t` centred on `y`.
    fn hline(&self, glyphs: &mut Glyphs, from: f32, to: f32, y: f32, t: f32) {
        let top = self.snap(y - t / 2.);
        self.rect(glyphs, from, top, to, top + t);
    }

    /// A vertical line of thickness `t` centred on `x`.
    fn vline(&self, glyphs: &mut Glyphs, from: f32, to: f32, x: f32, t: f32) {
        let left = self.snap(x - t / 2.);
        self.rect(glyphs, left, from, left + t, to);
    }

    fn thickness(&self, weight: Weight) -> f32 {
        match weight {
            Weight::None => 0.,
            Weight::Light | Weight::Double => self.light,
            Weight::Heavy => self.heavy,
        }
    }

    fn stroke(&self, glyphs: &mut Glyphs, build: impl FnOnce(&mut PathBuilder)) {
        let mut builder = PathBuilder::stroke(px(self.light));
        build(&mut builder);
        if let Ok(path) = builder.build() {
            glyphs.paths.push((path, self.color));
        }
    }
}

/// Draws `ch` into the cell. Returns `false` if `ch` is not handled here.
pub(crate) fn draw(
    ch: char,
    bounds: Bounds<Pixels>,
    color: Hsla,
    scale: f32,
    glyphs: &mut Glyphs,
) -> bool {
    if !handles(ch) {
        return false;
    }
    let width = bounds.size.width.as_f32();
    let scale = scale.max(1.);
    let light = ((width / 8.) * scale).round().max(1.) / scale;
    let cell = Cell {
        x0: bounds.origin.x.as_f32(),
        y0: bounds.origin.y.as_f32(),
        x1: bounds.origin.x.as_f32() + width,
        y1: bounds.origin.y.as_f32() + bounds.size.height.as_f32(),
        scale,
        light,
        heavy: light * 2.,
        color,
    };
    if let Some(weights) = weights(ch) {
        draw_lines(&cell, weights, glyphs);
        return true;
    }
    match u32::from(ch) {
        // Dashed lines: (dashes, horizontal, heavy).
        0x2504 => dashes(&cell, 3, true, false, glyphs),
        0x2505 => dashes(&cell, 3, true, true, glyphs),
        0x2506 => dashes(&cell, 3, false, false, glyphs),
        0x2507 => dashes(&cell, 3, false, true, glyphs),
        0x2508 => dashes(&cell, 4, true, false, glyphs),
        0x2509 => dashes(&cell, 4, true, true, glyphs),
        0x250A => dashes(&cell, 4, false, false, glyphs),
        0x250B => dashes(&cell, 4, false, true, glyphs),
        0x254C => dashes(&cell, 2, true, false, glyphs),
        0x254D => dashes(&cell, 2, true, true, glyphs),
        0x254E => dashes(&cell, 2, false, false, glyphs),
        0x254F => dashes(&cell, 2, false, true, glyphs),
        0x256D..=0x2570 => arc(&cell, ch, glyphs),
        0x2571..=0x2573 => diagonals(&cell, ch, glyphs),
        0x2580..=0x259F => block(&cell, ch, glyphs),
        _ => return false,
    }
    true
}

fn draw_lines(cell: &Cell, [up, right, down, left]: [Weight; 4], glyphs: &mut Glyphs) {
    use Weight::Double;
    let (cx, cy) = (cell.cx(), cell.cy());
    let light = cell.light;
    // Distance from the centre to each line of a double pair.
    let gap = light;

    // How far a single or heavy line runs past the centre to meet the lines across it.
    let reach = |a: Weight, b: Weight| {
        if a == Double && b == Double {
            // A double line runs straight through: stop at its nearer line.
            -(gap - light / 2.)
        } else if a == Double || b == Double {
            gap + light / 2.
        } else {
            cell.thickness(a).max(cell.thickness(b)) / 2.
        }
    };
    // Where one line of a double pair starts, measured from the centre towards the line's
    // own direction (negative: it starts before the centre).
    let double_start = |near: Weight, far: Weight, other_reach: f32| {
        if near == Double {
            gap - light / 2.
        } else if far == Double {
            -gap - light / 2.
        } else {
            -other_reach
        }
    };

    // Horizontal arms.
    let across_vertical = cell.thickness(up).max(cell.thickness(down)) / 2.;
    for (weight, to_right) in [(right, true), (left, false)] {
        match weight {
            Weight::None => {}
            Double => {
                // Upper line (near "up") and lower line (near "down").
                let upper = double_start(up, down, across_vertical);
                let lower = double_start(down, up, across_vertical);
                for (offset, start) in [(-gap, upper), (gap, lower)] {
                    let y = cy + offset;
                    if to_right {
                        cell.hline(glyphs, cx + start, cell.x1, y, light);
                    } else {
                        cell.hline(glyphs, cell.x0, cx - start, y, light);
                    }
                }
            }
            _ => {
                let t = cell.thickness(weight);
                let past = reach(up, down);
                if to_right {
                    cell.hline(glyphs, cx - past, cell.x1, cy, t);
                } else {
                    cell.hline(glyphs, cell.x0, cx + past, cy, t);
                }
            }
        }
    }

    // Vertical arms.
    let across_horizontal = cell.thickness(left).max(cell.thickness(right)) / 2.;
    for (weight, downwards) in [(down, true), (up, false)] {
        match weight {
            Weight::None => {}
            Double => {
                let left_line = double_start(left, right, across_horizontal);
                let right_line = double_start(right, left, across_horizontal);
                // For the upward arm, "near" is mirrored: the left line meets a double left
                // arm, the right line a double right arm, just as for the downward arm.
                for (offset, start) in [(-gap, left_line), (gap, right_line)] {
                    let x = cx + offset;
                    if downwards {
                        cell.vline(glyphs, cy + start, cell.y1, x, light);
                    } else {
                        cell.vline(glyphs, cell.y0, cy - start, x, light);
                    }
                }
            }
            _ => {
                let t = cell.thickness(weight);
                let past = reach(left, right);
                if downwards {
                    cell.vline(glyphs, cy - past, cell.y1, cx, t);
                } else {
                    cell.vline(glyphs, cell.y0, cy + past, cx, t);
                }
            }
        }
    }
}

fn dashes(cell: &Cell, count: usize, horizontal: bool, heavy: bool, glyphs: &mut Glyphs) {
    let t = if heavy { cell.heavy } else { cell.light };
    let (start, end) = if horizontal {
        (cell.x0, cell.x1)
    } else {
        (cell.y0, cell.y1)
    };
    let segment = (end - start) / count as f32;
    let dash = segment * 0.6;
    for index in 0..count {
        let from = start + segment * index as f32 + (segment - dash) / 2.;
        if horizontal {
            cell.hline(glyphs, from, from + dash, cell.cy(), t);
        } else {
            cell.vline(glyphs, from, from + dash, cell.cx(), t);
        }
    }
}

/// Rounded corners: ╭ ╮ ╯ ╰.
fn arc(cell: &Cell, ch: char, glyphs: &mut Glyphs) {
    let (cx, cy) = (cell.cx(), cell.cy());
    let radius = ((cell.x1 - cell.x0) / 2.).min((cell.y1 - cell.y0) / 2.);
    let (vertical_end, horizontal_end, dy, dx) = match ch {
        '╭' => (cell.y1, cell.x1, 1., 1.),
        '╮' => (cell.y1, cell.x0, 1., -1.),
        '╯' => (cell.y0, cell.x0, -1., -1.),
        _ => (cell.y0, cell.x1, -1., 1.),
    };
    cell.stroke(glyphs, |path| {
        path.move_to(point(px(cx), px(vertical_end)));
        path.line_to(point(px(cx), px(cy + dy * radius)));
        path.curve_to(point(px(cx + dx * radius), px(cy)), point(px(cx), px(cy)));
        path.line_to(point(px(horizontal_end), px(cy)));
    });
}

/// ╱ ╲ ╳.
fn diagonals(cell: &Cell, ch: char, glyphs: &mut Glyphs) {
    if ch != '╲' {
        cell.stroke(glyphs, |path| {
            path.move_to(point(px(cell.x1), px(cell.y0)));
            path.line_to(point(px(cell.x0), px(cell.y1)));
        });
    }
    if ch != '╱' {
        cell.stroke(glyphs, |path| {
            path.move_to(point(px(cell.x0), px(cell.y0)));
            path.line_to(point(px(cell.x1), px(cell.y1)));
        });
    }
}

/// Block elements: halves, eighths, shades and quadrants.
fn block(cell: &Cell, ch: char, glyphs: &mut Glyphs) {
    let (x0, y0, x1, y1) = (cell.x0, cell.y0, cell.x1, cell.y1);
    let (width, height) = (x1 - x0, y1 - y0);
    let (mx, my) = (cell.cx(), cell.cy());
    let code = u32::from(ch);
    match code {
        0x2580 => cell.rect(glyphs, x0, y0, x1, my),
        // ▁ … █: lower eighths.
        0x2581..=0x2588 => {
            let eighths = (code - 0x2580) as f32;
            cell.rect(glyphs, x0, y1 - height * eighths / 8., x1, y1);
        }
        // ▉ … ▏: left eighths, from seven down to one.
        0x2589..=0x258F => {
            let eighths = (0x2590 - code) as f32;
            cell.rect(glyphs, x0, y0, x0 + width * eighths / 8., y1);
        }
        0x2590 => cell.rect(glyphs, mx, y0, x1, y1),
        0x2591..=0x2593 => {
            let alpha = (code - 0x2590) as f32 * 0.25;
            let mut shade = cell.color;
            shade.a *= alpha;
            cell.rect_with(glyphs, x0, y0, x1, y1, shade);
        }
        0x2594 => cell.rect(glyphs, x0, y0, x1, y0 + height / 8.),
        0x2595 => cell.rect(glyphs, x1 - width / 8., y0, x1, y1),
        _ => {
            // Quadrants: upper left, upper right, lower left, lower right.
            let [ul, ur, ll, lr] = match ch {
                '▖' => [false, false, true, false],
                '▗' => [false, false, false, true],
                '▘' => [true, false, false, false],
                '▙' => [true, false, true, true],
                '▚' => [true, false, false, true],
                '▛' => [true, true, true, false],
                '▜' => [true, true, false, true],
                '▝' => [false, true, false, false],
                '▞' => [false, true, true, false],
                '▟' => [false, true, true, true],
                _ => [false; 4],
            };
            if ul {
                cell.rect(glyphs, x0, y0, mx, my);
            }
            if ur {
                cell.rect(glyphs, mx, y0, x1, my);
            }
            if ll {
                cell.rect(glyphs, x0, my, mx, y1);
            }
            if lr {
                cell.rect(glyphs, mx, my, x1, y1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Weight, handles, weights};

    #[test]
    fn reads_the_table() {
        use Weight::*;
        assert_eq!(weights('─'), Some([None, Light, None, Light]));
        assert_eq!(weights('┏'), Some([None, Heavy, Heavy, None]));
        assert_eq!(weights('╬'), Some([Double, Double, Double, Double]));
        assert_eq!(weights('╯'), Option::None);
        assert!(handles('█') && handles('╭') && !handles('a') && !handles('⠿'));
    }
}
