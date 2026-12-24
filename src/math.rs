//! Mathematical functions with the same result on every system. Those of the
//! standard library come from the operating system, and their last digits
//! differ. These use only operations whose result IEEE 754 fixes. The errors
//! are below 3 units in the last place.

use std::f64::consts::{LN_10, LN_2, PI};

/// The coefficients 1 / n! of the series behind [`sin_pi`], [`cos_pi`] and
/// [`exp2`].
const FACTORIALS: [f64; 18] = {
    let (mut values, mut n) = ([1.0; 18], 1);
    let mut factorial = 1u64;
    while n < 18 {
        factorial *= n as u64;
        values[n] = 1.0 / factorial as f64;
        n += 1;
    }
    values
};

/// first + x · (second + x · (third + …))
fn series(coefficients: impl DoubleEndedIterator<Item = f64>, x: f64) -> f64 {
    coefficients.rev().fold(0.0, |sum, coefficient| sum * x + coefficient)
}

/// (cos t, sin t) for |t| ≤ π / 4
fn circle(t: f64) -> (f64, f64) {
    let square = t * t;
    let signed = |first: usize| (first..18).step_by(2).map(|n| if n % 4 < 2 { FACTORIALS[n] } else { -FACTORIALS[n] });
    // The first terms are added last, since the others are small beside them.
    let cos = 1.0 - (square / 2.0 - square * square * series(signed(4), square));
    (cos, t + t * square * series(signed(3), square))
}

/// (cos(π · x), sin(π · x))
pub fn turn(x: f64) -> (f64, f64) {
    // The differences are exact.
    let x = x - 2.0 * (x / 2.0).round();
    let quarter = (2.0 * x).round();
    let (cos, sin) = circle((x - quarter / 2.0) * PI);
    match quarter as i32 {
        0 => (cos, sin),
        1 => (-sin, cos),
        -1 => (sin, -cos),
        _ => (-cos, -sin),
    }
}

pub fn sin_pi(x: f64) -> f64 {
    turn(x).1
}

pub fn cos_pi(x: f64) -> f64 {
    turn(x).0
}

/// a · b as a sum of two numbers, without an error.
fn product(a: f64, b: f64) -> (f64, f64) {
    let halves = |x: f64| {
        let shifted = x * ((1u32 << 27) + 1) as f64;
        let high = shifted - (shifted - x);
        (high, x - high)
    };
    let (product, a, b) = (a * b, halves(a), halves(b));
    (product, ((a.0 * b.0 - product) + a.0 * b.1 + a.1 * b.0) + a.1 * b.1)
}

/// 2 to the power of `x` + `more`, where `more` is small beside `x`.
fn exp2_sum(x: f64, more: f64) -> f64 {
    if !(x > -1000.0 && x < 1000.0) {
        return if x < 0.0 { 0.0 } else { x + f64::INFINITY };
    }
    let whole = x.round();
    let t = ((x - whole) + more) * LN_2;
    let power = 1.0 + (t + t * t * series(FACTORIALS[2..15].iter().copied(), t));
    power * f64::from_bits(((1023 + whole as i64) as u64) << 52)
}

/// 2 to the power of `x`: 0 up to -1000, and infinite from 1000 on.
pub fn exp2(x: f64) -> f64 {
    exp2_sum(x, 0.0)
}

/// `x`, positive and finite, as 2^exponent · m, with m from √½ to √2: the
/// exponent and ln m.
fn logarithm(x: f64) -> (f64, f64) {
    // Numbers below 2^-1022 have fewer digits.
    let (x, shift) = if x < f64::MIN_POSITIVE { (x * (1u64 << 54) as f64, 54) } else { (x, 0) };
    let bits = x.to_bits();
    let (mut exponent, mut m) = ((bits >> 52) as i64 - 1023, f64::from_bits(bits << 12 >> 12 | 1023 << 52));
    if m > std::f64::consts::SQRT_2 {
        (exponent, m) = (exponent + 1, m / 2.0);
    }
    // ln m = 2 · (s + s³/3 + s⁵/5 + …) = d - s · (d - R), with R the rest.
    let d = m - 1.0;
    let s = d / (2.0 + d);
    let square = s * s;
    let rest = 2.0 * square * series((1..12).map(|n| 1.0 / (2 * n + 1) as f64), square);
    ((exponent - shift) as f64, d - s * (d - rest))
}

/// The logarithm of `x` to the base 10: minus infinity for 0, and no number
/// below it.
pub fn log10(x: f64) -> f64 {
    if !(x > 0.0 && x < f64::INFINITY) {
        return if x == 0.0 { f64::NEG_INFINITY } else if x > 0.0 { x } else { f64::NAN };
    }
    // log10(2) as a sum. The product with the first part is exact.
    const HIGH: f64 = 5171655946u64 as f64 / (1u64 << 34) as f64;
    const LOW: f64 = -1.9043128467164274e-12;
    let (exponent, ln) = logarithm(x);
    exponent * HIGH + (exponent * LOW + ln / LN_10)
}

/// The factor for the amplitude that a number of decibels stands for.
pub fn from_decibels(x: f64) -> f64 {
    // log2(10) / 20 as a sum.
    let (whole, rest) = product(x, 0.16609640474436813);
    exp2_sum(whole, rest + x * -8.345257784509387e-18)
}

/// `x` to the power of 4/3.
pub fn power_4_3(x: u32) -> f64 {
    if x == 0 {
        return 0.0;
    }
    let x = x as f64;
    let (exponent, ln) = logarithm(x);
    let root = exp2((exponent + ln / LN_2) / 3.0);
    // A step towards the zero of root³ - x removes the error.
    x * (root - (root * root * root - x) / (3.0 * root * root))
}

/// The angle of the point (`x`, `y`) in degrees, from the x axis towards the y
/// axis: above -180, up to 180. That of (0, 0) is 0.
pub fn degrees(x: f64, y: f64) -> f64 {
    let (across, up) = (x.abs(), y.abs());
    let (small, large) = (across.min(up), across.max(up));
    if large == 0.0 {
        return 0.0;
    }
    // The tangent of the angle within the first 45 degrees, or of how far it
    // is below 45 degrees.
    let (start, t) = match small > 0.4 * large {
        true => (45.0, (small - large) / (small + large)),
        false => (0.0, small / large),
    };
    let square = t * t;
    let arc = t + t * square * series((1..24).map(|n| if n % 2 == 1 { -1.0 } else { 1.0 } / (2 * n + 1) as f64), square);
    let angle = start + arc * (180.0 / PI);
    let angle = if across >= up { angle } else { 90.0 - angle };
    let angle = if x < 0.0 { 180.0 - angle } else { angle };
    if y < 0.0 { -angle } else { angle }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How far `value` is from the number with the given digits, in units in
    /// the last place of a number of that size.
    fn error(value: f64, digits: &str) -> f64 {
        let nearest: f64 = digits.parse().unwrap();
        let unit = f64::from_bits(nearest.abs().to_bits() + 1) - nearest.abs();
        (value - nearest).abs() / unit
    }

    #[test]
    fn results_are_exact_to_the_last_digits() {
        let known = [
            (sin_pi(1.0 / 12.0), "0.2588190451025207483113061"),
            (sin_pi(1.0 / 4096.0), "0.0007669903187427045269385684"),
            (sin_pi(3.0 / 7.0), "0.9749279121818235903869083"),
            (sin_pi(5.0 / 8.0), "0.9238795325112867561281832"),
            (sin_pi(-7.0 / 9.0), "-0.6427876096865392966352847"),
            (sin_pi(13.0 / 5.0), "0.9510565162951534858915881"),
            (exp2(0.25), "1.189207115002721066717500"),
            (exp2(-0.75), "0.5946035575013605333587500"),
            (exp2(13.5), "11585.23750296039463978343"),
            (exp2(-40.25), "7.647908344131015319645717e-13"),
            (exp2(0.1), "1.071773462536293168336912"),
            (log10(2.0), "0.3010299956639811952137389"),
            (log10(0.001), "-3"),
            (log10(0.3), "-0.5228787452803375787770965"),
            (log10(1.1), "0.04139268515822507581665330"),
            (log10(5e-324), "-323.3062153431158036595556"),
            (log10(123456.0), "5.091512201627771681069400"),
            (from_decibels(-0.1), "0.9885530946569388396534679"),
            (from_decibels(6.0), "1.995262314968879601352455"),
            (from_decibels(-23.0), "0.07079457843841379108022149"),
            (from_decibels(3.999843853973347), "1.584864701130855608741480"),
            (power_4_3(2), "2.519842099789746329534421"),
            (power_4_3(3), "4.326748710922225146964915"),
            (power_4_3(8191), "165113.4940829452930449863"),
            (power_4_3(8206), "165516.7754121642932805705"),
            (degrees(3.0, 1.0), "18.43494882292201064842780"),
            (degrees(-2.0, 3.0), "123.6900675259797869135254"),
            (degrees(-5.0, -4.0), "-141.3401917459099151887094"),
            (degrees(1.0, -1e-9), "-5.729577951308232087679817e-8"),
        ];
        for (i, (value, digits)) in known.into_iter().enumerate() {
            assert!(error(value, digits) < 3.0, "{i}: {value} instead of {digits}");
        }
    }

    #[test]
    fn whole_results_are_whole() {
        assert_eq!([0.0, 0.5, 1.0, 1.5, 2.0, -0.5].map(turn), [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0), (1.0, 0.0), (0.0, -1.0)]);
        assert_eq!([0.0, 10.0, -1.0, 1000.0, -1000.0, f64::NEG_INFINITY].map(exp2), [1.0, 1024.0, 0.5, f64::INFINITY, 0.0, 0.0]);
        assert_eq!([1.0, 10.0, 0.1, 1e-3, 1e15].map(log10), [0.0, 1.0, -1.0, -3.0, 15.0]);
        assert_eq!([0.0, f64::INFINITY].map(log10), [f64::NEG_INFINITY, f64::INFINITY]);
        assert!([-1.0, f64::NAN].iter().all(|x| log10(*x).is_nan()));
        assert_eq!([0.0, 20.0, -20.0, -60.0, -120.0].map(from_decibels), [1.0, 10.0, 0.1, 1e-3, 1e-6]);
        assert_eq!([0, 1, 8, 27, 1000, 8000].map(power_4_3), [0.0, 1.0, 16.0, 81.0, 10000.0, 160000.0]);
        let corners = [(0.0, 0.0), (2.0, 0.0), (1.0, 1.0), (0.0, 1.0), (-1.0, 1.0), (-3.0, 0.0), (-1.0, -1.0), (0.0, -1.0)];
        assert_eq!(corners.map(|(x, y)| degrees(x, y)), [0.0, 0.0, 45.0, 90.0, 135.0, 180.0, -135.0, -90.0]);
    }

    /// The bits of many results. They have to be the same on every system.
    #[test]
    fn results_do_not_depend_on_the_system() {
        let results = (0..20000).flat_map(|i| {
            let x = i as f64 / 777.0;
            let (cos, sin) = turn(x);
            [cos, sin, exp2(x - 12.0), log10(x + 0.01), from_decibels(x * 7.0 - 120.0), power_4_3(i), degrees(cos, x)]
        });
        let digest = results.fold(0u64, |digest, result| (digest.rotate_left(5) ^ result.to_bits()).wrapping_mul(0x517C_C1B7_2722_0A95));
        assert_eq!(digest, 2347772645306905807);
    }
}
