//! Pictures with other colours than those of 4:2:0, for an encoder that takes no others.

use crate::h264::{ColorInfo, DecodedFrame, Plane};
use crate::scale::{self, color_place};
use crate::{images, unsupported, R};
use std::sync::OnceLock;

/// Makes pictures of one size into 4:2:0. Convert specification §5.3.
pub struct Coarser {
    size: (u32, u32),
    color: ColorInfo,
    /// The filters for 4:2:2, 4:4:4 and 4:4:0. Nearly always only one of them is used.
    filters: [OnceLock<R<scale::Plane>>; 3],
}

/// The colours after the conversion. R, G and B become Y, Cb and Cr of BT.709 with the
/// range of television.
pub fn converted(color: ColorInfo) -> ColorInfo {
    match color.matrix_coefficients {
        Some(0) => ColorInfo { matrix_coefficients: Some(1), full_range: false, ..color },
        _ => color,
    }
}

/// Rows without gaps. A decoder can leave some behind each.
fn packed(plane: Plane, width: usize) -> Vec<u8> {
    match plane.stride as usize == width {
        true => plane.data,
        false => plane.data.chunks_exact(plane.stride as usize).flat_map(|row| &row[..width]).copied().collect(),
    }
}

/// BT.709 (Rec. ITU-R BT.709-6, 3.2 to 3.4) in 65536ths, for R, G and B with 8 bits. The
/// luma of white has the sum 219 / 255, and that of each colour difference is 0.
const LUMA: [i32; 3] = [11966, 40254, 4064];
const BLUE: [i32; 3] = [-6596, -22189, 28785];
const RED: [i32; 3] = [28784, -26145, -2639];

/// Planes of G, B and R become Y, Cb and Cr.
fn from_rgb(planes: [Vec<u8>; 3], is_full: bool) -> [Vec<u8>; 3] {
    let [green, blue, red] = planes;
    // The range of television becomes the whole one.
    let wide: [i32; 256] = std::array::from_fn(|value| match is_full {
        true => value as i32,
        false => (((value as i32 - 16) * 298 + 128) >> 8).clamp(0, 255),
    });
    let pixels = || red.iter().zip(&green).zip(&blue).map(|((&r, &g), &b)| [r, g, b].map(|value| wide[value as usize]));
    let plane = |weights: [i32; 3], zero: i32| -> Vec<u8> {
        let value = |[r, g, b]: [i32; 3]| ((weights[0] * r + weights[1] * g + weights[2] * b + (1 << 15)) >> 16) + zero;
        pixels().map(|pixel| value(pixel) as u8).collect()
    };
    [plane(LUMA, 16), plane(BLUE, 128), plane(RED, 128)]
}

impl Coarser {
    /// `color` is what the pictures state.
    pub fn new(size: (u32, u32), color: ColorInfo) -> Coarser {
        Coarser { size, color, filters: [const { OnceLock::new() }; 3] }
    }

    pub fn apply(&self, frame: DecodedFrame) -> R<[Vec<u8>; 3]> {
        let (width, height) = (frame.width, frame.height);
        if (width, height) != self.size {
            return Err(unsupported("unsupported_format", "a picture has another size than the track states"));
        }
        if frame.alpha.is_some() {
            return Err(images::transparent());
        }
        let places = frame.places;
        let [luma, blue, red] = frame.planes;
        let across = width.div_ceil(places.0) as usize;
        let mut planes = [packed(luma, width as usize), packed(blue, across), packed(red, across)];
        if self.color.matrix_coefficients == Some(0) {
            if places != (1, 1) {
                return Err(unsupported("unsupported_color_matrix", "the pictures are R, G and B, but have not all of them for each pixel"));
            }
            planes = from_rgb(planes, self.color.full_range);
        }
        let filter = match places {
            (2, 2) => return Ok(planes),
            (2, 1) => &self.filters[0],
            (1, 1) => &self.filters[1],
            _ => &self.filters[2],
        };
        let filter = filter.get_or_init(|| scale::Plane::of_color(self.size, places, color_place(&self.color)));
        let filter = filter.as_ref().map_err(Clone::clone)?;
        let [luma, blue, red] = planes;
        Ok([luma, filter.scale(&blue), filter.scale(&red)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(size: (u32, u32), places: (u32, u32), sample: impl Fn(usize, f64, f64) -> f64) -> DecodedFrame {
        // The place in luma samples of a sample of colour that lies left, and between two lines.
        let plane = |number: usize, across: u32, down: u32| {
            let (width, height) = (size.0 / across, size.1 / down);
            let value = |i: u32| {
                let (x, y) = ((i % width * across) as f64, (i / width * down) as f64 + if down == 2 { 0.5 } else { 0.0 });
                sample(number, x, y).round() as u8
            };
            Plane { data: (0..width * height).map(value).collect(), stride: width }
        };
        DecodedFrame {
            source_index: 0,
            pts: 0,
            random_access: true,
            width: size.0,
            height: size.1,
            planes: [plane(0, 1, 1), plane(1, places.0, places.1), plane(2, places.0, places.1)],
            alpha: None,
            places,
            color: ColorInfo::default(),
            sample_aspect: None,
            is_interlaced: false,
        }
    }

    #[test]
    fn colours_stay_in_their_place() {
        // A slope, so that a shift by half a sample is a difference of more than one.
        let slope = |number: usize, x: f64, y: f64| [x + y, 40.0 + 2.0 * x + y, 200.0 - x - 3.0 * y][number];
        let wanted = frame((64, 32), (2, 2), slope);
        for places in [(2, 2), (2, 1), (1, 1), (1, 2)] {
            let found = Coarser::new((64, 32), ColorInfo::default()).apply(frame((64, 32), places, slope)).unwrap();
            for (c, (found, wanted)) in found.iter().zip(&wanted.planes).enumerate() {
                assert_eq!(found.len(), wanted.data.len());
                let width = wanted.stride as usize;
                for (i, (&a, &b)) in found.iter().zip(&wanted.data).enumerate() {
                    // The edge has no samples behind it, so the slope ends there.
                    let (x, y) = (i % width, i / width);
                    let is_inside = (3..width - 3).contains(&x) && (3..found.len() / width - 3).contains(&y);
                    assert!(a.abs_diff(b) <= 1 || !is_inside, "{places:?} {c} {x} {y}: {a} {b}");
                }
            }
        }
    }

    #[test]
    fn r_g_and_b_become_bt_709() {
        // R, G, B, and the values of television for them (rounded from the definition).
        let known = [
            ([0, 0, 0], [16, 128, 128]), ([255, 255, 255], [235, 128, 128]), ([255, 0, 0], [63, 102, 240]),
            ([0, 255, 0], [173, 42, 26]), ([0, 0, 255], [32, 240, 118]), ([128, 128, 128], [126, 128, 128]),
        ];
        for ([r, g, b], wanted) in known {
            assert_eq!(from_rgb([vec![g], vec![b], vec![r]], true).map(|plane| plane[0]), wanted);
        }
        assert_eq!(from_rgb([vec![235], vec![235], vec![235]], false).map(|plane| plane[0]), [235, 128, 128]);
        // No value leaves its range, so that the conversion to 8 bits cuts nothing off.
        for weights in [LUMA, BLUE, RED] {
            let ends = [true, false].map(|is_least| weights.iter().filter(|&&weight| (weight < 0) == is_least).sum::<i32>() * 255 >> 16);
            assert!(ends[0] >= -113 && ends[1] <= 219, "{ends:?}");
        }
        let color = ColorInfo { matrix_coefficients: Some(0), full_range: true, ..ColorInfo::default() };
        assert_eq!((converted(color).matrix_coefficients, converted(color).full_range), (Some(1), false));
        let coarse = frame((4, 4), (2, 2), |_, _, _| 0.0);
        assert_eq!(Coarser::new((4, 4), color).apply(coarse).unwrap_err().code, "unsupported_color_matrix");
    }
}
