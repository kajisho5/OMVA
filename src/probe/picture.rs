//! How a picture is shown (probe specification, §5.7).

use crate::math::degrees;

/// What has to be done with the stored picture before it is shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Turn {
    /// Clockwise, in degrees, from 0 to below 360.
    pub rotation: f64,
    /// Whether the picture is mirrored left to right before it is turned.
    pub mirrored: bool,
}

/// Rows that differ from a right angle by more than this are no rotation.
const RIGHT_ANGLE: f64 = 1e-3;

/// The turn for which the matrix a, b, u, c, d, v, x, y, w stands, and by how
/// much it makes the picture wider in relation to its height. `None` if it
/// does something else with the picture.
fn turn(m: &[f64; 9]) -> Option<(Turn, f64)> {
    let [a, b, u, c, d, v, ..] = *m;
    let (across, down) = ((a * a + b * b).sqrt(), (c * c + d * d).sqrt());
    let area = a * d - b * c;
    if u != 0.0 || v != 0.0 || area == 0.0 || (a * c + b * d).abs() > RIGHT_ANGLE * across * down {
        return None;
    }
    let mirrored = area < 0.0;
    let rotation = if mirrored { degrees(-a, -b) } else { degrees(a, b) }.rem_euclid(360.0);
    // What is written has three decimals.
    let rotation = if rotation >= 359.9995 { 0.0 } else { rotation };
    Some((Turn { rotation, mirrored }, across / down))
}

/// The size in square pixels and the turn of a picture of `size` pixels.
/// `pixel` is the width and height of a pixel, `placed` the matrix and size
/// with which the movie shows it.
pub fn shown(size: (u32, u32), pixel: Option<(u32, u32)>, placed: Option<([f64; 9], f64, f64)>) -> ((u32, u32), Option<Turn>) {
    let (width, height) = (size.0 as f64, size.1 as f64);
    let shape = match (pixel, placed) {
        (Some((across, down)), _) => across as f64 / down as f64,
        (None, Some((_, w, h))) if w > 0.0 && h > 0.0 => w / h * height / width,
        _ => 1.0,
    };
    let turned = placed.and_then(|p| turn(&p.0));
    let wide = (width * shape * turned.map_or(1.0, |t| t.1)).round().max(1.0) as u32;
    let is_upright = turned.map_or(true, |t| !matches!(t.0.rotation.round() as u32, 90 | 270));
    let size = if is_upright { (wide, size.1) } else { (size.1, wide) };
    (size, turned.map(|t| t.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACED: ([f64; 9], f64, f64) = ([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], 320.0, 180.0);

    fn matrix(a: f64, b: f64, c: f64, d: f64) -> Option<([f64; 9], f64, f64)> {
        Some(([a, b, 0.0, c, d, 0.0, 0.0, 0.0, 1.0], 320.0, 180.0))
    }

    fn turned(rotation: f64, mirrored: bool) -> Option<Turn> {
        Some(Turn { rotation, mirrored })
    }

    #[test]
    fn a_picture_is_turned_clockwise() {
        for (a, b, c, d, rotation, size) in [
            (1.0, 0.0, 0.0, 1.0, 0.0, (320, 180)),
            (0.0, 1.0, -1.0, 0.0, 90.0, (180, 320)),
            (-1.0, 0.0, 0.0, -1.0, 180.0, (320, 180)),
            (0.0, -1.0, 1.0, 0.0, 270.0, (180, 320)),
        ] {
            assert_eq!(shown((320, 180), None, matrix(a, b, c, d)), (size, turned(rotation, false)));
            // Mirrored left to right first: the first row changes its sign.
            assert_eq!(shown((320, 180), None, matrix(-a, -b, c, d)), (size, turned(rotation, true)));
        }
        // 30 degrees, in the precision of the file.
        let part = |x: f64| (x * 65536.0).trunc() / 65536.0;
        let (sin, cos) = (part(0.5), part(3f64.sqrt() / 2.0));
        let (size, turn) = shown((320, 180), None, matrix(cos, sin, -sin, cos));
        assert_eq!(size, (320, 180));
        assert!((turn.unwrap().rotation - 30.0).abs() < 1e-3, "{turn:?}");
        // A rounding error in front of 0 degrees is not nearly a full turn.
        assert_eq!(shown((320, 180), None, matrix(1.0, -1e-9, 1e-9, 1.0)).1, turned(0.0, false));
    }

    #[test]
    fn a_matrix_that_distorts_the_picture_is_no_rotation() {
        let distorted = |m| shown((320, 180), None, m) == ((320, 180), None);
        assert!(distorted(matrix(0.0, 0.0, 0.0, 0.0)));
        assert!(distorted(matrix(1.0, 0.0, 0.5, 1.0)));
        let mut perspective = PLACED;
        perspective.0[2] = 0.1;
        assert!(distorted(Some(perspective)));
        assert!(distorted(None));
    }

    #[test]
    fn the_size_counts_square_pixels() {
        // Anamorphic video: stated by the entry, by the track, and by both.
        assert_eq!(shown((1440, 1080), Some((4, 3)), Some(PLACED)).0, (1920, 1080));
        let placed = |w, h| Some((PLACED.0, w, h));
        assert_eq!(shown((720, 480), None, placed(640.0, 480.0)).0, (640, 480));
        assert_eq!(shown((720, 480), Some((8, 9)), placed(720.0, 480.0)).0, (640, 480));
        // A track that is shown at half its size, and one without a size.
        assert_eq!(shown((320, 180), None, placed(160.0, 90.0)).0, (320, 180));
        assert_eq!(shown((320, 180), None, placed(0.0, 0.0)).0, (320, 180));
        // The matrix makes the picture wider, and then turns it.
        assert_eq!(shown((1440, 1080), None, Some((matrix(4.0 / 3.0, 0.0, 0.0, 1.0).unwrap().0, 1440.0, 1080.0))).0, (1920, 1080));
        assert_eq!(shown((720, 480), Some((32, 27)), Some((matrix(0.0, 1.0, -1.0, 0.0).unwrap().0, 720.0, 480.0))).0, (480, 853));
    }
}
