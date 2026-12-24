//! Decimal numbers of the command line, and times as reports state them. No
//! number passes through floating point, so that every judgment is exact.

/// A decimal number as written on the command line: (a + b / 10^k), with an
/// optional leading minus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dec {
    pub(crate) neg: bool,
    pub(crate) a: u128,
    pub(crate) b: u128,
    pub(crate) k: u32,
}

impl Dec {
    /// The number `a`, which has at most 12 digits.
    pub const fn whole(a: u32) -> Dec {
        Dec { neg: false, a: a as u128, b: 0, k: 0 }
    }

    pub fn is_negative(&self) -> bool {
        self.neg
    }

    /// 10^k. k is 18 or less.
    pub(crate) fn pow(&self) -> u128 {
        10u128.pow(self.k)
    }

    /// The value times 10^k. a has at most 12 digits, so this is below 10^31.
    pub(crate) fn num(&self) -> u128 {
        self.a * self.pow() + self.b
    }

    /// The value written without loss: no leading zeros, no trailing
    /// fractional zeros, at least one fractional digit. The sign is not written.
    pub fn canonical(&self) -> String {
        let mut frac = if self.k == 0 { String::new() } else { format!("{:0width$}", self.b, width = self.k as usize) };
        while frac.ends_with('0') {
            frac.pop();
        }
        if frac.is_empty() {
            frac.push('0');
        }
        format!("{}.{}", self.a, frac)
    }

    /// The value with six decimal places. The sign is not written.
    pub fn fixed6(&self) -> String {
        fixed6(self.num() as i128, self.pow() as i128)
    }

    /// The last tick that is at most half a microsecond later than this number
    /// of seconds, which is not negative. There are `rate` ticks per second, at
    /// most 2^62.
    pub(crate) fn last_tick(&self, rate: i128) -> i128 {
        // Half a microsecond is 5 / 10^7.
        let k = self.k.max(7);
        let fraction = self.b * 10u128.pow(k - self.k) + 5 * 10u128.pow(k - 7);
        self.a as i128 * rate + fraction as i128 * rate / 10i128.pow(k)
    }
}

/// Read a number of 1 to 12 digits, with 1 to 18 digits behind a point if there
/// is one. It is the only way to make a [`Dec`] from a text, so that the
/// integers stay within the ranges the arithmetic relies on.
pub fn parse_dec(s: &str) -> Option<Dec> {
    let (neg, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (digits, None),
    };
    let number = |s: &str, most: usize| {
        let valid = (1..=most).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_digit());
        s.parse::<u128>().ok().filter(|_| valid)
    };
    let b = fraction.map_or(Some(0), |s| number(s, 18))?;
    Some(Dec { neg, a: number(whole, 12)?, b, k: fraction.map_or(0, |s| s.len() as u32) })
}

/// num / den with exactly 6 fractional digits, rounded half away from zero.
/// den is positive and below 2^106.
pub fn fixed6(num: i128, den: i128) -> String {
    let (size, den) = (num.unsigned_abs(), den.unsigned_abs());
    // The rest is converted on its own to keep the product small.
    let micros = size / den * 1_000_000 + (size % den * 2_000_000 + den) / (2 * den);
    let sign = if num < 0 && micros != 0 { "-" } else { "" };
    format!("{sign}{}.{:06}", micros / 1_000_000, micros % 1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_digit_by_digit() {
        let dec = |neg, a, b, k| Some(Dec { neg, a, b, k });
        assert_eq!(parse_dec("0.066733"), dec(false, 0, 66_733, 6));
        assert_eq!(parse_dec("-12.50"), dec(true, 12, 50, 2));
        assert_eq!(parse_dec("007"), dec(false, 7, 0, 0));
        let longest = "999999999999.999999999999999999";
        assert_eq!(parse_dec(longest), dec(false, 10u128.pow(12) - 1, 10u128.pow(18) - 1, 18));
        for text in ["", "-", "--1", "+1", ".5", "5.", "1.2.3", "1e3", "1 ", "0x1", "\u{ff11}", "1.-2"] {
            assert_eq!(parse_dec(text), None, "{text}");
        }
        assert_eq!(parse_dec(&format!("0{longest}")), None);
        assert_eq!(parse_dec(&format!("{longest}0")), None);
    }

    #[test]
    fn the_last_tick_includes_half_a_microsecond() {
        let last = |text: &str, rate| parse_dec(text).unwrap().last_tick(rate);
        // A second in 2 million ticks: half a microsecond is one of them.
        assert_eq!([last("0", 2_000_000), last("1.5", 2_000_000), last("0.0000004", 2_000_000)], [1, 3_000_001, 1]);
        assert_eq!([last("0.0000005", 2_000_000), last("0.00000049", 2_000_000)], [2, 1]);
        // 2002 / 30000 s = 0.0667333... s, as a report states it. One digit
        // less is another time.
        assert_eq!([last("0.066733", 30_000), last("0.06673", 30_000)], [2002, 2001]);
        // The largest numbers.
        let rate = 1i128 << 62;
        let seconds = 10i128.pow(12);
        assert_eq!(last("999999999999.999999999999999999", rate), seconds * rate + rate / 2_000_000 - 4);
        assert_eq!(last("999999999999.999999999999999999", 1), seconds);
    }

    #[test]
    fn times_have_six_decimal_places() {
        let cases = [((0, 1), "0.000000"), ((1, 3), "0.333333"), ((2, 3), "0.666667"), ((1, 2_000_000), "0.000001")];
        for ((num, den), text) in cases {
            assert_eq!(fixed6(num, den), text);
        }
        assert_eq!([fixed6(-1, 2_000_000), fixed6(-1, 2_000_001), fixed6(-3, 2)], ["-0.000001", "0.000000", "-1.500000"]);
        // A value just below a whole number is rounded up to it.
        assert_eq!(fixed6(1_999_999_999, 1_000_000_000), "2.000000");
        let (seconds, rate) = (1i128 << 40, (1i128 << 62) - 1);
        assert_eq!(fixed6(seconds * rate + rate / 4, rate), "1099511627776.250000");
        assert_eq!(parse_dec("0.0000005").unwrap().fixed6(), "0.000001");
        assert_eq!(parse_dec("-2.5").unwrap().fixed6(), "2.500000");
    }
}
