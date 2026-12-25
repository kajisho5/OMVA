//! `iTunSMPB`, the item in the metadata of a movie that states which part of
//! its sound is the recording. An encoder puts further samples in front of
//! the recording and behind it. The rules are those of the movie model
//! specification, §4.1.

use crate::movie::{body, find};
use crate::{parse_boxes_full, BoxFull};
use std::ops::Range;

/// The numbers of the item, in units of the timescale of the sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Stated {
    /// The units in front of the recording, behind it, and those of the
    /// recording itself.
    pub priming: u64,
    pub padding: u64,
    pub length: u64,
}

impl Stated {
    /// Read the text of an item: hexadecimal numbers with spaces between them.
    /// The first number, and those behind the fourth, have no known meaning.
    pub fn read(text: &[u8]) -> Option<Stated> {
        let mut numbers = text.split(|&byte| byte == b' ').filter(|number| !number.is_empty()).map(|number| {
            let digits = std::str::from_utf8(number).ok()?;
            digits.bytes().all(|digit| digit.is_ascii_hexdigit()).then(|| u64::from_str_radix(digits, 16).ok())?
        });
        numbers.next()??;
        Some(Stated { priming: numbers.next()??, padding: numbers.next()??, length: numbers.next()?? })
    }

    /// The units of a media that are the recording, if the media consists of
    /// exactly the units that the item states.
    ///
    /// What others can rely on: a range `r` that is returned is not empty,
    /// `priming` units of the media lie in front of it, `length` in it, and
    /// `padding` behind it. Nothing is returned only if no such range exists.
    pub fn within(&self, media: &Range<i64>) -> Option<Range<i64>> {
        let start = media.start.checked_add_unsigned(self.priming)?;
        let end = start.checked_add_unsigned(self.length)?;
        (start < end && end.checked_add_unsigned(self.padding) == Some(media.end)).then_some(start..end)
    }
}

/// The boxes in the `meta` box `b`, and where the first one starts. In MP4,
/// version and flags lie in front of them, in QuickTime they do not.
pub(crate) fn metadata(d: &[u8], b: &BoxFull) -> Option<(usize, Vec<BoxFull>)> {
    [4, 0].into_iter().find_map(|skip| {
        let start = (b.body_start + skip).min(b.end);
        Some((start, parse_boxes_full(d, start, b.end).ok()?))
    })
}

/// The name of an item of iTunes that has a name of its own.
pub(crate) fn item_name<'a>(d: &'a [u8], b: &BoxFull) -> Option<&'a [u8]> {
    let field = |typ: &[u8; 4]| {
        let fields = parse_boxes_full(d, b.body_start, b.end).ok()?;
        // Behind version and flags.
        body(d, find(&fields, typ)?).get(4..)
    };
    let is_named = &b.typ == b"----" && field(b"mean") == Some(b"com.apple.iTunes");
    field(b"name").filter(|_| is_named)
}

/// Whether the box `b` is an item `iTunSMPB`.
pub(crate) fn is_item(d: &[u8], b: &BoxFull) -> bool {
    item_name(d, b) == Some(b"iTunSMPB")
}

/// What the file states, if it has exactly one item. `boxes` are those in
/// `moov`.
pub(crate) fn find_stated(d: &[u8], boxes: &[BoxFull]) -> Option<Stated> {
    let inside = |b: &BoxFull| parse_boxes_full(d, b.body_start, b.end).unwrap_or_default();
    let of_type = |boxes: Vec<BoxFull>, typ: &'static [u8; 4]| boxes.into_iter().filter(move |b| &b.typ == typ);
    let mut items = of_type(boxes.to_vec(), b"udta")
        .flat_map(|b| of_type(inside(&b), b"meta"))
        .flat_map(|b| of_type(metadata(d, &b).unwrap_or_default().1, b"ilst"))
        .flat_map(|b| inside(&b))
        .filter(|b| is_item(d, b));
    let item = items.next().filter(|_| items.next().is_none())?;
    // Behind the type of the data and its language.
    Stated::read(body(d, find(&inside(&item), b"data")?).get(8..)?)
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// All values of all fields.
    #[kani::proof]
    fn the_recording_lies_where_the_item_states() {
        let stated = Stated { priming: kani::any(), padding: kani::any(), length: kani::any() };
        let media: Range<i64> = kani::any()..kani::any();
        let wide = |units: u64| units as i128;
        let (start, end) = (media.start as i128, media.end as i128);
        match stated.within(&media) {
            Some(r) => {
                assert!(r.start as i128 == start + wide(stated.priming));
                assert!(r.end as i128 == r.start as i128 + wide(stated.length) && r.start < r.end);
                assert!(end == r.end as i128 + wide(stated.padding));
            }
            None => {
                let units = wide(stated.priming) + wide(stated.length) + wide(stated.padding);
                assert!(stated.length == 0 || start + units != end);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_is_read_like_apple_and_fdkaac_write_it() {
        let read = |text: &str| Stated::read(text.as_bytes()).map(|s| (s.priming, s.padding, s.length));
        let rest = " 00000000".repeat(8);
        assert_eq!(read(&format!(" 00000000 00000840 00000108 000000000000CEB8{rest}")), Some((2112, 264, 52920)));
        assert_eq!(read("0 840 108 ceb8"), Some((2112, 264, 52920)));
        assert_eq!(read("0  1 FFFFFFFFFFFFFFFF 10 x"), Some((1, u64::MAX, 16)));
        for text in ["", " ", "0 840 108", "x 840 108 CEB8", "0 840 +108 CEB8", "0 840 108 10000000000000000"] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
