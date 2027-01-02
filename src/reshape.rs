//! Pictures that are cut, scaled, turned and laid on a larger one. Convert
//! specification §5.7.

use crate::h264::ColorInfo;
use crate::scale::{color_place, Scaler};
use crate::R;

/// A part of a picture, in samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn whole((width, height): (u32, u32)) -> Rect {
        Rect { x: 0, y: 0, width, height }
    }

    pub fn size(self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// How a stored picture has to be turned and mirrored to be seen as it is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Orientation {
    /// Whether the stored columns are the lines that are shown.
    pub is_turned: bool,
    /// Whether the stored columns and the stored lines run in the other direction.
    pub is_mirrored: (bool, bool),
}

impl Orientation {
    pub const UPRIGHT: Orientation = Orientation { is_turned: false, is_mirrored: (false, false) };
    pub const MIRRORED: Orientation = Orientation { is_turned: false, is_mirrored: (true, false) };

    /// So many quarters of a turn, clockwise.
    pub fn quarters(count: u32) -> Orientation {
        let (is_turned, is_mirrored) = match count % 4 {
            0 => (false, (false, false)),
            1 => (true, (false, true)),
            2 => (false, (true, true)),
            _ => (true, (true, false)),
        };
        Orientation { is_turned, is_mirrored }
    }

    /// The orientation if what is shown is turned once more.
    pub fn then(self, next: Orientation) -> Orientation {
        let ((a, b), (c, d)) = (self.is_mirrored, next.is_mirrored);
        let (c, d) = if self.is_turned { (d, c) } else { (c, d) };
        Orientation { is_turned: self.is_turned != next.is_turned, is_mirrored: (a != c, b != d) }
    }

    /// A stored size as it is shown, and the other way round.
    pub fn size<T>(self, (width, height): (T, T)) -> (T, T) {
        if self.is_turned { (height, width) } else { (width, height) }
    }

    /// Where a part of the shown picture lies in the stored one of this size.
    pub fn stored(self, part: Rect, (width, height): (u32, u32)) -> Rect {
        let Rect { x, y, width: wide, height: high } = part;
        let (x, y, wide, high) = if self.is_turned { (y, x, high, wide) } else { (x, y, wide, high) };
        Rect {
            x: if self.is_mirrored.0 { width - x - wide } else { x },
            y: if self.is_mirrored.1 { height - y - high } else { y },
            width: wide,
            height: high,
        }
    }

    /// The samples as they are shown, from stored ones with so many in a row.
    pub fn apply<T: Copy>(self, plane: Vec<T>, width: usize) -> Vec<T> {
        if self == Orientation::UPRIGHT {
            return plane;
        }
        let height = plane.len() / width;
        let (wide, high) = self.size((width, height));
        let mut shown = Vec::with_capacity(plane.len());
        for v in 0..high {
            if self.is_turned {
                let x = if self.is_mirrored.0 { width - 1 - v } else { v };
                let column = plane[x..].iter().step_by(width).copied();
                if self.is_mirrored.1 { shown.extend(column.rev()) } else { shown.extend(column) }
            } else {
                let y = if self.is_mirrored.1 { height - 1 - v } else { v };
                let row = plane[y * width..][..wide].iter().copied();
                if self.is_mirrored.0 { shown.extend(row.rev()) } else { shown.extend(row) }
            }
        }
        shown
    }
}

/// What becomes of a picture, in this order. All numbers are even, but for those of the
/// stored picture and of a part that reaches to its edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// The size of the picture, and the part of it that is used.
    pub from: (u32, u32),
    pub part: Rect,
    /// The size that the part gets.
    pub to: (u32, u32),
    /// How it is turned then.
    pub turn: Orientation,
    /// The size of the new picture, and where the part lies in it. The rest is black.
    pub canvas: (u32, u32),
    pub place: (u32, u32),
}

impl Layout {
    /// A picture of this size that stays as it is.
    pub fn same(size: (u32, u32)) -> Layout {
        Layout { from: size, part: Rect::whole(size), to: size, turn: Orientation::UPRIGHT, canvas: size, place: (0, 0) }
    }
}

/// Does that with pictures in 8-bit 4:2:0.
pub struct Reshaper {
    layout: Layout,
    scaler: Option<Scaler>,
    /// The sample values of black.
    black: [u8; 3],
}

impl Reshaper {
    pub fn new(layout: Layout, color: &ColorInfo) -> R<Reshaper> {
        let Layout { part, to, turn, .. } = layout;
        // The samples of colour lie elsewhere once the picture is turned, but the stream
        // goes on to state the same place. So they are calculated for a place that the turn
        // leads there.
        let place = color_place(color);
        let (across, down) = turn.size(place);
        let mirrored = |place: f64, is_mirrored: bool| if is_mirrored { 1.0 - place } else { place };
        let meant = (mirrored(across, turn.is_mirrored.0), mirrored(down, turn.is_mirrored.1));
        let is_same = part.size() == to && meant == place;
        let scaler = (!is_same).then(|| Scaler::new(part.size(), to, place, meant)).transpose()?;
        Ok(Reshaper { layout, scaler, black: [if color.full_range { 0 } else { 16 }, 128, 128] })
    }

    pub fn apply(&self, planes: [Vec<u8>; 3]) -> [Vec<u8>; 3] {
        let Layout { from, part, to, turn, canvas, place } = self.layout;
        let mut planes = planes;
        if part != Rect::whole(from) {
            for (c, plane) in planes.iter_mut().enumerate() {
                let [x, y, width, height, stride] = [part.x, part.y, part.width, part.height, from.0].map(|size| (size as usize).div_ceil(1 + (c > 0) as usize));
                let rows = plane.chunks_exact(stride).skip(y).take(height);
                *plane = rows.flat_map(|row| &row[x..x + width]).copied().collect();
            }
        }
        if let Some(scaler) = &self.scaler {
            planes = scaler.scale(planes.each_ref().map(Vec::as_slice));
        }
        for (c, plane) in planes.iter_mut().enumerate() {
            *plane = turn.apply(std::mem::take(plane), to.0 as usize >> (c > 0) as u32);
        }
        let shown = turn.size(to);
        if shown != canvas {
            for (c, plane) in planes.iter_mut().enumerate() {
                let [x, y, width, stride, height] = [place.0, place.1, shown.0, canvas.0, canvas.1].map(|size| size as usize >> (c > 0) as u32);
                let mut whole = vec![self.black[c]; stride * height];
                for (row, line) in plane.chunks_exact(width).zip(whole.chunks_exact_mut(stride).skip(y)) {
                    line[x..x + width].copy_from_slice(row);
                }
                *plane = whole;
            }
        }
        planes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::Random;

    /// All eight.
    fn orientations() -> impl Iterator<Item = Orientation> {
        let flags = [false, true];
        flags.into_iter().flat_map(move |is_turned| {
            flags.into_iter().flat_map(move |a| flags.map(|b| Orientation { is_turned, is_mirrored: (a, b) }))
        })
    }

    #[test]
    fn a_picture_is_turned_clockwise() {
        // 1 2 3
        // 4 5 6
        let turned = |orientation: Orientation| orientation.apply(vec![1, 2, 3, 4, 5, 6], 3);
        assert_eq!(turned(Orientation::quarters(0)), [1, 2, 3, 4, 5, 6]);
        assert_eq!(turned(Orientation::quarters(1)), [4, 1, 5, 2, 6, 3]);
        assert_eq!(turned(Orientation::quarters(2)), [6, 5, 4, 3, 2, 1]);
        assert_eq!(turned(Orientation::quarters(3)), [3, 6, 2, 5, 1, 4]);
        assert_eq!(turned(Orientation::MIRRORED), [3, 2, 1, 6, 5, 4]);
    }

    #[test]
    fn two_turns_are_the_same_as_both_one_after_the_other() {
        let plane: Vec<u8> = (0..15).collect();
        for (first, next) in orientations().flat_map(|first| orientations().map(move |next| (first, next))) {
            let (between, _) = first.size((5, 3));
            let both = next.apply(first.apply(plane.clone(), 5), between);
            assert_eq!(first.then(next).apply(plane.clone(), 5), both, "{first:?}, {next:?}");
        }
    }

    #[test]
    fn a_part_is_found_in_the_stored_picture() {
        let size = (16, 12);
        let plane: Vec<u8> = (0..192).collect();
        let cut = |plane: &[u8], stride: u32, part: Rect| -> Vec<u8> {
            let rows = plane.chunks_exact(stride as usize).skip(part.y as usize).take(part.height as usize);
            rows.flat_map(|row| &row[part.x as usize..][..part.width as usize]).copied().collect()
        };
        for orientation in orientations() {
            let part = Rect { x: 2, y: 4, width: 8, height: 6 };
            let shown = cut(&orientation.apply(plane.clone(), 16), orientation.size(size).0, part);
            let stored = orientation.stored(part, size);
            assert_eq!(orientation.apply(cut(&plane, 16, stored), stored.width as usize), shown, "{orientation:?}");
        }
    }

    /// A picture whose samples say where they lie, for each place of colour samples.
    fn slope((width, height): (u32, u32), place: (f64, f64), at: impl Fn(f64, f64) -> f64) -> [Vec<u8>; 3] {
        let plane = |width: u32, height: u32, step: f64, place: (f64, f64)| {
            let value = |x: u32, y: u32| at(step * x as f64 + place.0, step * y as f64 + place.1).round() as u8;
            (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).map(|(x, y)| value(x, y)).collect::<Vec<u8>>()
        };
        let color = plane(width.div_ceil(2), height.div_ceil(2), 2.0, place);
        [plane(width, height, 1.0, (0.0, 0.0)), color.clone(), color]
    }

    #[test]
    fn colours_stay_where_they_belong_however_a_picture_is_turned() {
        let part = Rect { x: 8, y: 4, width: 40, height: 32 };
        for (from, location) in [(64, 48), (65, 49)].into_iter().flat_map(|from| [None, Some(0), Some(1), Some(2), Some(3), Some(4), Some(5)].map(|location| (from, location))) {
            let color = ColorInfo { chroma_location: location, ..ColorInfo::default() };
            let place = color_place(&color);
            let at = |x: f64, y: f64| 20.0 + 2.0 * x + 1.5 * y;
            for turn in orientations() {
                let (canvas, offset) = ((60, 56), (10, 6));
                let layout = Layout { from, part, to: part.size(), turn, canvas, place: offset };
                let made = Reshaper::new(layout, &color).unwrap().apply(slope(from, place, at));
                let (wide, high) = turn.size(part.size());
                let expected = slope(canvas, place, |u, v| {
                    let (u, v) = (u - offset.0 as f64, v - offset.1 as f64);
                    let (x, y) = turn.size((u, v));
                    let x = if turn.is_mirrored.0 { part.width as f64 - 1.0 - x } else { x };
                    let y = if turn.is_mirrored.1 { part.height as f64 - 1.0 - y } else { y };
                    at((part.x as f64 + x).clamp(0.0, 70.0), (part.y as f64 + y).clamp(0.0, 60.0))
                });
                for c in 0..3 {
                    let half = (c > 0) as u32;
                    let [stride, left, top, wide, high] = [canvas.0, offset.0, offset.1, wide, high].map(|size| size >> half);
                    for (number, (&is, &expected)) in made[c].iter().zip(&expected[c]).enumerate() {
                        let (x, y) = (number as u32 % stride, number as u32 / stride);
                        let is_inside = (left..left + wide).contains(&x) && (top..top + high).contains(&y);
                        // The filter has no samples beyond the edge of the part.
                        let is_edge = c > 0 && !((left + 3..left + wide - 3).contains(&x) && (top + 3..top + high - 3).contains(&y));
                        match is_inside {
                            true => assert!(is_edge || is.abs_diff(expected) <= 1, "{location:?}, {turn:?}, {c}: {is} at {x}, {y} instead of {expected}"),
                            false => assert_eq!(is, [16, 128, 128][c]),
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn any_layout_gives_a_picture_of_the_stated_size() {
        let mut random = Random(7);
        for _ in 0..300 {
            let mut even = |below: u32| 2 * (random.below(below as u64 / 2) as u32 + 1);
            let from = (even(60), even(60));
            let (width, height) = (even(from.0), even(from.1));
            let (x, y) = ((even(from.0 - width + 2) - 2), (even(from.1 - height + 2) - 2));
            let (to, more) = ((even(60), even(60)), (even(20), even(20)));
            let turn = Orientation { is_turned: more.0 % 4 == 0, is_mirrored: (more.1 % 4 == 0, more.0 % 8 < 4) };
            let shown = turn.size(to);
            let layout = Layout { from, part: Rect { x, y, width, height }, to, turn, canvas: (shown.0 + more.0, shown.1 + more.1), place: (more.0 / 4 * 2, 0) };
            let luma = (from.0 * from.1) as usize;
            let made = Reshaper::new(layout, &ColorInfo::default()).unwrap().apply([vec![200; luma], vec![90; luma / 4], vec![60; luma / 4]]);
            let all = (layout.canvas.0 * layout.canvas.1) as usize;
            assert_eq!(made.each_ref().map(Vec::len), [all, all / 4, all / 4]);
            let inside = made[0].iter().filter(|&&sample| sample == 200).count();
            assert_eq!(inside, (to.0 * to.1) as usize);
        }
    }
}
