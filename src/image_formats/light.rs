//! Amounts of light, and the values of sRGB for them (IEC 61966-2-1).

use crate::math::{exp2, log10};
use std::sync::OnceLock;

/// The amount of light for a value of sRGB, both from 0 to 1.
pub fn light_of(value: f64) -> f64 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        exp2(2.4 * log10((value + 0.055) / 1.055) / log10(2.0))
    }
}

/// The value of sRGB in 65535ths whose light is the nearest one. Light outside of 0 to 1
/// counts as what lies next to it.
pub fn value_of(light: f32) -> u16 {
    static BETWEEN: OnceLock<Vec<f32>> = OnceLock::new();
    // Where the light passes from one value to the next one.
    let between = BETWEEN.get_or_init(|| (0..65535).map(|value| light_of((f64::from(value) + 0.5) / 65535.0) as f32).collect());
    between.partition_point(|&border| border <= light) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_and_back() {
        // Table of IEC 61966-2-1, and the middle grey of photographs.
        assert_eq!((light_of(0.0), light_of(1.0)), (0.0, 1.0));
        assert!((light_of(0.5) - 0.214_041).abs() < 1e-6, "{}", light_of(0.5));
        assert!((f64::from(value_of(0.18)) / 65535.0 - 0.461_356).abs() < 1e-5);
        assert_eq!((value_of(-1.0), value_of(0.0), value_of(1.0), value_of(7.5)), (0, 0, 65535, 65535));
        for value in (0..=65535).step_by(257) {
            assert_eq!(value_of(light_of(f64::from(value) / 65535.0) as f32), value as u16);
        }
    }
}
