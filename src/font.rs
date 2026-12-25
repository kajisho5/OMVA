//! Reads a font file. Convert specification §6.5.
//!
//! Sources: Microsoft's description of OpenType, chapters otff, head, maxp, hhea,
//! hmtx, cmap, loca, glyf and name
//! (<https://learn.microsoft.com/en-us/typography/opentype/spec/>).

use crate::{cff, unsupported, PErr, R};
use std::ops::Range;

/// A glyph can consist of glyphs, but not deeper than this.
const DEPTH: usize = 8;

/// So many glyphs may take part in one. A damaged file can state any number.
const PARTS: usize = 1024;

/// A point in units of the font, y upwards.
pub type Point = (f64, f64);

/// A piece of an outline, which begins where the one before ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Piece {
    Line(Point),
    /// A parabola: the control point and the end.
    Curve(Point, Point),
    /// A curve with two control points, and the end.
    Cubic(Point, Point, Point),
}

/// A closed outline. The last piece ends at the start.
#[derive(Debug, Clone, PartialEq)]
pub struct Contour {
    pub start: Point,
    pub pieces: Vec<Piece>,
}

/// A font of a file.
pub struct Font {
    data: Vec<u8>,
    /// Its full name, if the file states it as Unicode.
    pub name: Option<String>,
    /// How many fonts the file has.
    pub fonts: usize,
    units_per_em: f64,
    glyphs: usize,
    /// The table that finds the glyph of a character, and whether it is one of format 12.
    characters: (Range<usize>, bool),
    metrics: Range<usize>,
    /// How many glyphs have a width of their own.
    widths: usize,
    outlines: Outlines,
}

enum Outlines {
    TrueType(TrueType),
    Cff(cff::Outlines),
}

/// Outlines in the table `glyf`.
struct TrueType {
    glyphs: usize,
    descriptions: Range<usize>,
    /// The table `loca`, which states where the description of each glyph lies.
    places: Range<usize>,
    has_long_places: bool,
}

pub(crate) fn invalid(what: &str) -> PErr {
    PErr::new("corrupt_file", "invalid_font", format!("the font file is damaged: {what}"))
}

pub(crate) fn u16_at(data: &[u8], at: usize) -> R<u16> {
    let bytes = data.get(at..).and_then(|rest| rest.first_chunk());
    bytes.map(|&bytes| u16::from_be_bytes(bytes)).ok_or_else(|| invalid("a table ends too early"))
}

fn i16_at(data: &[u8], at: usize) -> R<i16> {
    u16_at(data, at).map(|value| value as i16)
}

fn u32_at(data: &[u8], at: usize) -> R<u32> {
    let bytes = data.get(at..).and_then(|rest| rest.first_chunk());
    bytes.map(|&bytes| u32::from_be_bytes(bytes)).ok_or_else(|| invalid("a table ends too early"))
}

/// The place of the table `tag` in the font whose directory begins at `directory`.
fn table(data: &[u8], directory: usize, tag: &[u8; 4]) -> R<Option<Range<usize>>> {
    for number in 0..u16_at(data, directory + 4)? as usize {
        let record = directory + 12 + 16 * number;
        if data.get(record..record + 4) == Some(tag) {
            let (start, length) = (u32_at(data, record + 8)? as usize, u32_at(data, record + 12)? as usize);
            return match data.len().checked_sub(start) {
                Some(rest) if length <= rest => Ok(Some(start..start + length)),
                _ => Err(invalid(&format!("the table {} lies outside of the file", String::from_utf8_lossy(tag)))),
            };
        }
    }
    Ok(None)
}

/// The full name of the font, in English if there is one.
fn full_name(name: &[u8]) -> Option<String> {
    let (count, strings) = (u16_at(name, 2).ok()? as usize, u16_at(name, 4).ok()? as usize);
    let mut found: Option<(bool, String)> = None;
    for record in (0..count).map(|number| 6 + 12 * number) {
        let field = |number: usize| u16_at(name, record + 2 * number).ok();
        let (platform, language) = (field(0)?, field(2)?);
        let is_unicode = platform == 0 || platform == 3 && matches!(field(1)?, 1 | 10);
        let is_english = platform == 3 && language == 0x409;
        if field(3)? != 4 || !is_unicode || found.as_ref().is_some_and(|found| found.0 || !is_english) {
            continue;
        }
        let start = strings + field(5)? as usize;
        let Some(bytes) = name.get(start..start + field(4)? as usize) else { continue };
        let units = bytes.as_chunks::<2>().0.iter().map(|&unit| u16::from_be_bytes(unit));
        found = Some((is_english, char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')).collect()));
    }
    found.map(|found| found.1)
}

impl Font {
    /// The font with this number, from 1.
    pub fn read(data: Vec<u8>, number: usize) -> R<Font> {
        let refuse = |message: &str| unsupported("unsupported_font", message);
        let is_collection = data.starts_with(b"ttcf");
        let fonts = if is_collection { u32_at(&data, 8)? as usize } else { 1 };
        if number == 0 || number > fonts {
            let message = format!("--font-number: the file has {fonts} {}", if fonts == 1 { "font" } else { "fonts" });
            return Err(PErr::new("invalid_argument", "invalid_range", message));
        }
        let directory = if is_collection { u32_at(&data, 12 + 4 * (number - 1))? as usize } else { 0 };
        let version = data.get(directory..).and_then(|rest| rest.first_chunk::<4>());
        match version {
            Some([0, 1, 0, 0] | b"true" | b"OTTO") => {}
            _ => return Err(refuse("this is not a TrueType or OpenType font")),
        }
        let table = |tag: &[u8; 4]| table(&data, directory, tag);
        let (descriptions, compact) = (table(b"glyf")?, table(b"CFF ")?);
        if descriptions.is_none() && compact.is_none() {
            return Err(refuse("the font has outlines neither in glyf nor in CFF"));
        }
        let need = |tag: &[u8; 4]| {
            table(tag)?.ok_or_else(|| invalid(&format!("the table {} is missing", String::from_utf8_lossy(tag))))
        };
        if table(b"fvar")?.is_some() {
            return Err(refuse("the font is variable, and its default weight can be the thinnest one; a file with a fixed weight is needed"));
        }

        let head = need(b"head")?;
        let units_per_em = u16_at(&data[head.clone()], 18)? as f64;
        if !(16.0..=16384.0).contains(&units_per_em) {
            return Err(invalid("the size of its grid is not one from 16 to 16384"));
        }
        let glyphs = u16_at(&data[need(b"maxp")?], 4)? as usize;
        let widths = u16_at(&data[need(b"hhea")?], 34)? as usize;
        if widths == 0 || widths > glyphs {
            return Err(invalid("the number of widths does not fit the number of glyphs"));
        }
        let too_short = || Err(invalid("a table is too short for the number of glyphs"));
        let metrics = need(b"hmtx")?;
        if metrics.len() < 4 * widths + 2 * (glyphs - widths) {
            return too_short();
        }
        let outlines = if let Some(descriptions) = descriptions {
            let has_long_places = match i16_at(&data[head], 50)? {
                0 => false,
                1 => true,
                _ => return Err(invalid("the table loca has an unknown format")),
            };
            let places = need(b"loca")?;
            if places.len() < (glyphs + 1) * if has_long_places { 4 } else { 2 } {
                return too_short();
            }
            Outlines::TrueType(TrueType { glyphs, descriptions, places, has_long_places })
        } else {
            Outlines::Cff(cff::Outlines::read(&data, compact.unwrap_or_default(), glyphs, units_per_em)?)
        };
        let characters = Font::find_characters(&data, need(b"cmap")?)?;
        let name = table(b"name")?.and_then(|name| full_name(&data[name]));
        Ok(Font { name, fonts, units_per_em, glyphs, characters, metrics, widths, outlines, data })
    }

    fn find_characters(data: &[u8], cmap: Range<usize>) -> R<(Range<usize>, bool)> {
        let table = &data[cmap.clone()];
        let mut found = None;
        for record in (0..u16_at(table, 2)? as usize).map(|number| 4 + 8 * number) {
            let (platform, encoding) = (u16_at(table, record)?, u16_at(table, record + 2)?);
            // One for all characters comes before one for the first 65,536.
            let is_long = matches!((platform, encoding), (3, 10) | (0, 4));
            if !is_long && !matches!((platform, encoding), (3, 1) | (0, 0..=3)) || found.as_ref().is_some_and(|found: &(_, bool)| found.1 || !is_long) {
                continue;
            }
            let start = u32_at(table, record + 4)? as usize;
            let format = u16_at(table, start)?;
            if format == if is_long { 12 } else { 4 } {
                let length = if is_long { u32_at(table, start + 4)? as usize } else { u16_at(table, start + 2)? as usize };
                // (behavior) The length has 16 bits in format 4. Fonts whose table is longer
                // state what remains of it, so only the end of cmap is certain.
                let end = if is_long { start.saturating_add(length).min(table.len()) } else { table.len() };
                found = Some((cmap.start + start..cmap.start + end, is_long));
            }
        }
        found.ok_or_else(|| unsupported("unsupported_font", "the font has no Unicode table in format 4 or 12"))
    }

    /// The glyph of a character. `None` if the font has none.
    pub fn glyph(&self, character: char) -> R<Option<usize>> {
        let (range, is_long) = &self.characters;
        let (table, code) = (&self.data[range.clone()], character as u32);
        let glyph = if *is_long { long_lookup(table, code)? } else { short_lookup(table, code)? };
        match glyph {
            0 => Ok(None),
            glyph if (glyph as usize) < self.glyphs => Ok(Some(glyph as usize)),
            _ => Err(invalid("a character has a glyph that does not exist")),
        }
    }

    /// How far the next glyph is away, and where the outline of this one begins, in
    /// units of the font.
    fn metric(&self, glyph: usize) -> R<(f64, f64)> {
        let table = &self.data[self.metrics.clone()];
        let last = self.widths - 1;
        let bearing = if glyph <= last { 4 * glyph + 2 } else { 4 * self.widths + 2 * (glyph - self.widths) };
        Ok((u16_at(table, 4 * glyph.min(last))? as f64, i16_at(table, bearing)? as f64))
    }

    /// The units of the font in its size.
    pub fn units_per_em(&self) -> f64 {
        self.units_per_em
    }

    /// The outlines of a glyph, and how far the next one is away, in units of the font.
    /// Points inside have a winding number that is not 0.
    pub fn outline(&self, glyph: usize) -> R<(Vec<Contour>, f64)> {
        match &self.outlines {
            Outlines::TrueType(outlines) => {
                let (points, metrics) = outlines.points(&self.data, glyph, 0, &mut 0)?;
                let (advance, bearing) = self.metric(metrics)?;
                // The outline begins as far from the origin as `hmtx` states.
                let description = outlines.description(&self.data, metrics)?;
                let shift = if description.is_empty() { 0.0 } else { bearing - i16_at(description, 2)? as f64 };
                Ok((points.contours(shift), advance))
            }
            // Here the outline states itself where it begins.
            Outlines::Cff(outlines) => Ok((outlines.outline(&self.data, glyph)?, self.metric(glyph)?.0)),
        }
    }
}

impl TrueType {
    fn description<'a>(&self, data: &'a [u8], glyph: usize) -> R<&'a [u8]> {
        if glyph >= self.glyphs {
            return Err(invalid("a glyph consists of one that does not exist"));
        }
        let table = &data[self.places.clone()];
        let place = |number: usize| match self.has_long_places {
            true => u32_at(table, 4 * number).map(|place| place as usize),
            false => u16_at(table, 2 * number).map(|place| 2 * place as usize),
        };
        let (start, end) = (place(glyph)?, place(glyph + 1)?);
        data[self.descriptions.clone()].get(start..end).ok_or_else(|| invalid("an outline lies outside of its table"))
    }

    /// The points of a glyph, and the glyph whose metrics it has.
    fn points(&self, data: &[u8], glyph: usize, depth: usize, parts: &mut usize) -> R<(Points, usize)> {
        *parts += 1;
        if depth > DEPTH || *parts > PARTS {
            return Err(invalid("a glyph consists of too many others"));
        }
        let d = self.description(data, glyph)?;
        if d.is_empty() {
            return Ok((Points::default(), glyph));
        }
        match usize::try_from(i16_at(d, 0)?) {
            Ok(contours) => Ok((simple(d, contours)?, glyph)),
            Err(_) => self.composite(data, d, glyph, depth, parts),
        }
    }

    fn composite(&self, data: &[u8], d: &[u8], glyph: usize, depth: usize, parts: &mut usize) -> R<(Points, usize)> {
        let (mut all, mut metrics, mut at) = (Points::default(), glyph, 10);
        loop {
            let (flags, component) = (u16_at(d, at)?, u16_at(d, at + 2)? as usize);
            at += 4;
            let has = |flag: u16| flags & flag != 0;
            // Offsets have signs, numbers of points do not.
            let (are_words, are_offsets) = (has(0x0001), has(0x0002));
            let argument = |number: usize| -> R<i32> {
                Ok(match (are_words, are_offsets) {
                    (true, true) => i16_at(d, at + 2 * number)? as i32,
                    (true, false) => u16_at(d, at + 2 * number)? as i32,
                    (false, _) => {
                        let byte = u16_at(d, at)?.to_be_bytes()[number];
                        if are_offsets { byte as i8 as i32 } else { byte as i32 }
                    }
                })
            };
            let arguments = (argument(0)?, argument(1)?);
            at += if are_words { 4 } else { 2 };
            let mut scale = || {
                at += 2;
                i16_at(d, at - 2).map(|value| value as f64 / 16384.0)
            };
            // x becomes a x + c y, and y becomes b x + d y.
            let [a, b, c, e] = if has(0x0008) {
                let scale = scale()?;
                [scale, 0.0, 0.0, scale]
            } else if has(0x0040) {
                [scale()?, 0.0, 0.0, scale()?]
            } else if has(0x0080) {
                [scale()?, scale()?, scale()?, scale()?]
            } else {
                [1.0, 0.0, 0.0, 1.0]
            };
            let apply = |(x, y): Point| (a * x + c * y, b * x + e * y);

            let (mut points, own) = self.points(data, component, depth + 1, parts)?;
            points.points.iter_mut().for_each(|point| point.0 = apply(point.0));
            let offset = if are_offsets {
                let offset = (arguments.0 as f64, arguments.1 as f64);
                // Only if the file says so and does not contradict itself.
                if has(0x0800) && !has(0x1000) { apply(offset) } else { offset }
            } else {
                let point = |points: &Points, number: i32| points.points.get(number as usize).map(|point| point.0);
                let there = point(&all, arguments.0).zip(point(&points, arguments.1));
                let ((x, y), (own_x, own_y)) = there.ok_or_else(|| invalid("a part of a glyph is placed at a point that does not exist"))?;
                (x - own_x, y - own_y)
            };
            points.points.iter_mut().for_each(|point| point.0 = (point.0 .0 + offset.0, point.0 .1 + offset.1));
            if has(0x0200) {
                metrics = own;
            }
            let before = all.points.len();
            all.ends.extend(points.ends.iter().map(|end| end + before));
            all.points.append(&mut points.points);
            if !has(0x0020) {
                return Ok((all, metrics));
            }
        }
    }
}

/// The glyph of a character in a table of format 12, or 0.
fn long_lookup(table: &[u8], code: u32) -> R<u32> {
    // The groups are sorted, so half of them drop out with each comparison.
    let (mut low, mut high) = (0, u32_at(table, 12)? as usize);
    while low < high {
        let middle = low + (high - low) / 2;
        let group = 16 + 12 * middle;
        let (first, last) = (u32_at(table, group)?, u32_at(table, group + 4)?);
        if code < first {
            high = middle;
        } else if code > last {
            low = middle + 1;
        } else {
            return Ok(u32_at(table, group + 8)?.saturating_add(code - first));
        }
    }
    Ok(0)
}

/// The glyph of a character in a table of format 4, or 0.
fn short_lookup(table: &[u8], code: u32) -> R<u32> {
    let Ok(code) = u16::try_from(code) else { return Ok(0) };
    let segments = u16_at(table, 6)? as usize / 2;
    let field = |number: usize, segment: usize| 14 + 2 * (number * segments + segment) + if number > 0 { 2 } else { 0 };
    let (mut low, mut high) = (0, segments);
    while low < high {
        let middle = low + (high - low) / 2;
        if u16_at(table, field(0, middle))? < code {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    if low == segments {
        return Ok(0);
    }
    let first = u16_at(table, field(1, low))?;
    if first > code {
        return Ok(0);
    }
    let (delta, offset) = (u16_at(table, field(2, low))?, u16_at(table, field(3, low))? as usize);
    let glyph = match offset {
        0 => code.wrapping_add(delta),
        // The offset counts from where it is stated.
        _ => match u16_at(table, field(3, low) + offset + 2 * (code - first) as usize)? {
            0 => 0,
            glyph => glyph.wrapping_add(delta),
        },
    };
    Ok(glyph as u32)
}

/// Points of outlines, each with whether it lies on the outline.
#[derive(Default)]
struct Points {
    points: Vec<(Point, bool)>,
    /// Where each outline ends in `points`.
    ends: Vec<usize>,
}

/// The points of a glyph that does not consist of others.
fn simple(d: &[u8], contours: usize) -> R<Points> {
    let mut points = Points::default();
    for number in 0..contours {
        let end = u16_at(d, 10 + 2 * number)? as usize + 1;
        if points.ends.last().is_some_and(|&last| end < last) {
            return Err(invalid("the outlines of a glyph are out of order"));
        }
        points.ends.push(end);
    }
    let Some(&count) = points.ends.last() else { return Ok(points) };
    let mut at = 10 + 2 * contours;
    at += 2 + u16_at(d, at)? as usize;
    let mut bytes = d.get(at..).unwrap_or_default().iter().copied();
    let mut next = || bytes.next().ok_or_else(|| invalid("an outline ends too early"));

    let mut flags = Vec::with_capacity(count);
    while flags.len() < count {
        let flag = next()?;
        let times = if flag & 0x08 != 0 { 1 + next()? as usize } else { 1 };
        flags.extend(std::iter::repeat_n(flag, times));
    }
    if flags.len() > count {
        return Err(invalid("an outline has more flags than points"));
    }
    let mut coordinates = |short: u8, same: u8| -> R<Vec<f64>> {
        let mut value = 0i32;
        let step = |&flag: &u8| {
            value += match (flag & short != 0, flag & same != 0) {
                (true, is_positive) => if is_positive { next()? as i32 } else { -(next()? as i32) },
                (false, true) => 0,
                (false, false) => i16::from_be_bytes([next()?, next()?]) as i32,
            };
            Ok(value as f64)
        };
        flags.iter().map(step).collect()
    };
    let (x, y) = (coordinates(0x02, 0x10)?, coordinates(0x04, 0x20)?);
    points.points = x.into_iter().zip(y).zip(&flags).map(|(point, flag)| (point, flag & 0x01 != 0)).collect();
    Ok(points)
}

impl Points {
    /// The outlines, moved to the right by `shift`.
    fn contours(&self, shift: f64) -> Vec<Contour> {
        let (mut contours, mut start) = (Vec::with_capacity(self.ends.len()), 0);
        for &end in &self.ends {
            let points: Vec<(Point, bool)> = self.points[start..end].iter().map(|&((x, y), on)| ((x + shift, y), on)).collect();
            start = end;
            // A single point or a line has no inside.
            if points.len() > 2 {
                contours.push(contour(&points));
            }
        }
        contours
    }
}

fn middle(a: Point, b: Point) -> Point {
    ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
}

/// Between two points beside the outline lies one on it, in their middle.
fn contour(points: &[(Point, bool)]) -> Contour {
    // Begin on the outline, wherever its first point is.
    let first = points.iter().position(|point| point.1);
    let start = first.map_or_else(|| middle(points[points.len() - 1].0, points[0].0), |first| points[first].0);
    let skipped = first.map_or(0, |first| first + 1);
    let (mut pieces, mut control) = (Vec::with_capacity(points.len()), None);
    let rest = points[skipped..].iter().chain(&points[..skipped.saturating_sub(1)]).copied();
    for (point, is_on) in rest.chain([(start, true)]) {
        match (control, is_on) {
            (None, true) => pieces.push(Piece::Line(point)),
            (None, false) => control = Some(point),
            (Some(beside), true) => {
                pieces.push(Piece::Curve(beside, point));
                control = None;
            }
            (Some(beside), false) => {
                pieces.push(Piece::Curve(beside, middle(beside, point)));
                control = Some(point);
            }
        }
    }
    Contour { start, pieces }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::{cff_font, font, font_file, halves, outlines, words, TestFont};

    fn read(font: &TestFont) -> Font {
        Font::read(font.file(), 1).unwrap()
    }

    fn outline(font: &Font, character: char) -> (Vec<Contour>, f64) {
        font.outline(font.glyph(character).unwrap().unwrap()).unwrap()
    }

    fn lines(places: &[Point]) -> Vec<Contour> {
        let ends = places[1..].iter().chain(&places[..1]);
        vec![Contour { start: places[0], pieces: ends.map(|&end| Piece::Line(end)).collect() }]
    }

    const L: [Point; 6] = [(100.0, 0.0), (100.0, 700.0), (250.0, 700.0), (250.0, 150.0), (600.0, 150.0), (600.0, 0.0)];

    #[test]
    fn glyphs_are_found_by_their_characters() {
        for (has_long_places, has_long_characters) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut test = TestFont { has_long_places, has_long_characters, ..font() };
            if has_long_characters {
                test.characters.push(('\u{20b9f}', 5));
            }
            let font = read(&test);
            assert_eq!((font.name.as_deref(), font.fonts, font.units_per_em()), (Some("Test"), 1, 1000.0));
            for code in (0..0x30000).filter_map(char::from_u32) {
                let expected = test.characters.iter().find(|c| c.0 == code).map(|c| c.1 as usize);
                assert_eq!(font.glyph(code).unwrap(), expected, "{code:?}");
            }
            assert_eq!(outline(&font, 'L'), (lines(&L), 700.0));
            assert_eq!(outline(&font, ' '), (vec![], 400.0));
        }
    }

    /// A segment with several characters states where their glyphs are listed.
    #[test]
    fn a_segment_can_list_its_glyphs() {
        let mut test = font();
        test.characters.clear();
        let mut tables = test.tables();
        let codes = [('a' as i32, 'c' as i32), (0xffff, 0xffff)];
        let map = [
            halves(&[4, 0, 0, 4, 0, 0, 0]),
            halves(&[codes[0].1, codes[1].1, 0, codes[0].0, codes[1].0, 1, 1]),
            // From here it is four bytes to the list.
            halves(&[4, 0, 2, 0, 4]),
        ];
        tables[0].1 = [halves(&[0, 1, 0, 3]), words(&[12]), map.concat()].concat();
        let font = Font::read(font_file(&tables, 0), 1).unwrap();
        assert_eq!(['`', 'a', 'b', 'c', 'd'].map(|c| font.glyph(c).unwrap()), [None, Some(3), None, Some(5), None]);
    }

    #[test]
    fn points_beside_the_outline_bend_it() {
        let (round, _) = outline(&read(&font()), 'o');
        assert_eq!(round.len(), 2);
        assert_eq!(round[0].start, (100.0, 250.0));
        assert_eq!(round[0].pieces[..2], [Piece::Curve((100.0, 500.0), (350.0, 500.0)), Piece::Curve((600.0, 500.0), (600.0, 250.0))]);

        // Between two of them lies a point on the outline, wherever the list begins.
        let corners = [(100, 0), (100, 400), (500, 400), (500, 0)];
        let all: Vec<_> = corners.iter().map(|&(x, y)| (x, y, false)).collect();
        let some = [(100, 0, false), (100, 400, false), (500, 400, true), (500, 0, false)];
        let mut test = font();
        test.glyphs[2].0 = outlines(&[&all]);
        test.glyphs[3].0 = outlines(&[&some]);
        let font = read(&test);
        let [below, left, above, right] = [(300.0, 0.0), (100.0, 200.0), (300.0, 400.0), (500.0, 200.0)];
        let curve = |corner: usize, end| Piece::Curve((corners[corner].0 as f64, corners[corner].1 as f64), end);
        let circle = Contour { start: below, pieces: vec![curve(0, left), curve(1, above), curve(2, right), curve(3, below)] };
        assert_eq!(outline(&font, 'L').0, [circle]);
        let end = (500.0, 400.0);
        let pointed = Contour { start: end, pieces: vec![curve(3, below), curve(0, left), curve(1, end)] };
        assert_eq!(outline(&font, 'o').0, [pointed]);
    }

    /// Bytes instead of words, coordinates that stay, and flags that are repeated.
    #[test]
    fn short_descriptions_say_the_same() {
        let mut test = font();
        // On the outline; x: a positive byte, a word, the same; y: a byte, negative or not.
        let flags = [0x01 | 0x02 | 0x10 | 0x20, 0x01 | 0x10 | 0x04 | 0x20, 0x01 | 0x20 | 0x08, 1, 0x01 | 0x02 | 0x04];
        let x = [&[100][..], &halves(&[300, 150]), &[50]].concat();
        let glyph = [halves(&[1, 100, 0, 0, 0, 4, 0]), flags.to_vec(), x, vec![200, 80]].concat();
        test.glyphs[2] = (glyph, 700, 100);
        let expected = [(100.0, 0.0), (100.0, 200.0), (400.0, 200.0), (550.0, 200.0), (500.0, 120.0)];
        assert_eq!(outline(&read(&test), 'L').0, lines(&expected));
    }

    #[test]
    fn a_glyph_can_consist_of_others() {
        let of_l = |change: fn(Point) -> Point| lines(&L.map(change));
        assert_eq!(outline(&read(&font()), 'l'), (of_l(|(x, y)| (x / 2.0, y / 2.0)), 350.0));
        // The glyph 4 takes glyph 2 with these flags and numbers. Its outline begins at 50.
        let part = |numbers: &[i32]| {
            let mut test = font();
            test.glyphs[4] = ([halves(&[-1, 50, 0, 0, 0]), halves(numbers)].concat(), 350, 50);
            outline(&read(&test), 'l')
        };
        let one = 0x4000;
        assert_eq!(part(&[0x0003, 2, 20, -30]), (of_l(|(x, y)| (x + 20.0, y - 30.0)), 350.0));
        assert_eq!(part(&[0x0002, 2, 0x14e2]), (of_l(|(x, y)| (x + 20.0, y - 30.0)), 350.0));
        assert_eq!(part(&[0x0043, 2, 20, -30, one / 2, -one]), (of_l(|(x, y)| (x / 2.0 + 20.0, -y - 30.0)), 350.0));
        assert_eq!(part(&[0x0083, 2, 20, -30, 0, one, -one, one / 4]), (of_l(|(x, y)| (20.0 - y, x + y / 4.0 - 30.0)), 350.0));
        // The offset is scaled only if that is stated, and nothing else.
        assert_eq!(part(&[0x000b, 2, 20, -30, one / 2]), (of_l(|(x, y)| (x / 2.0 + 20.0, y / 2.0 - 30.0)), 350.0));
        assert_eq!(part(&[0x080b, 2, 20, -30, one / 2]), (of_l(|(x, y)| (x / 2.0 + 10.0, y / 2.0 - 15.0)), 350.0));
        assert_eq!(part(&[0x180b, 2, 20, -30, one / 2]), (of_l(|(x, y)| (x / 2.0 + 20.0, y / 2.0 - 30.0)), 350.0));
        // The widths of the part instead of its own.
        assert_eq!(part(&[0x0203, 2, 0, 0]), (of_l(|place| place), 700.0));

        // A second part, whose point 0 lies on point 2 of the first one.
        let (both, _) = part(&[0x0023, 2, 0, 0, 0x0001, 2, 2, 0]);
        assert_eq!(both, [of_l(|place| place), of_l(|(x, y)| (x + 150.0, y + 700.0))].concat());
        let (both, _) = part(&[0x0023, 2, 0, 0, 0x0000, 2, 0x0200]);
        assert_eq!(both[1], of_l(|(x, y)| (x + 150.0, y + 700.0))[0]);
    }

    #[test]
    fn the_outline_begins_where_the_widths_say() {
        let mut test = font();
        test.glyphs[2].2 = 130;
        assert_eq!(outline(&read(&test), 'L').0, lines(&L.map(|(x, y)| (x + 30.0, y))));
        // The last width applies to all glyphs behind it, which state only where they begin.
        let mut tables = font().tables();
        let (hhea, hmtx) = (tables[3].1.len() - 2, tables[4].1.clone());
        tables[3].1[hhea..].copy_from_slice(&halves(&[2]));
        tables[4].1 = [&hmtx[..8], &halves(&[110, 100, 50, 100])].concat();
        let read = Font::read(font_file(&tables, 0), 1).unwrap();
        assert_eq!(outline(&read, 'L'), (lines(&L.map(|(x, y)| (x + 10.0, y))), 400.0));
    }

    /// The same letters, once in `glyf` and once in `CFF `.
    #[test]
    fn both_kinds_of_outlines_are_read() {
        let (one, other) = (read(&font()), Font::read(font_file(&cff_font(), 0), 1).unwrap());
        assert_eq!((&one.name, one.units_per_em()), (&other.name, other.units_per_em()));
        for character in ['L', 'l', '字', ' '] {
            assert_eq!(outline(&one, character), outline(&other, character), "{character}");
        }
        // Where the outline begins in `hmtx` is not where this one does.
        assert_eq!(outline(&other, 'o').0[0].start, (100.0, 250.0));
        assert_eq!(outline(&other, 'o').0.len(), 2);
        let mut tables = cff_font();
        tables.iter_mut().find(|table| &table.0 == b"maxp").unwrap().1[5] += 1;
        assert_eq!(Font::read(font_file(&tables, 0), 1).err().unwrap().code, "invalid_font");
    }

    #[test]
    fn a_file_can_have_several_fonts() {
        let mut other = font();
        other.characters = vec![('L', 5)];
        let first = font_file(&font().tables(), 20);
        let second = font_file(&other.tables(), 20 + first.len());
        let places = words(&[1, 2, 20, 20 + first.len() as u32]);
        let file = [&b"ttcf"[..], &places, &first, &second].concat();
        let read = |number| Font::read(file.clone(), number);
        assert_eq!([1, 2].map(|number| read(number).unwrap().glyph('L').unwrap()), [Some(2), Some(5)]);
        assert_eq!(read(1).unwrap().fonts, 2);
        for number in [0, 3] {
            assert_eq!(read(number).err().unwrap().code, "invalid_range");
        }
    }

    #[test]
    fn what_cannot_be_drawn_is_refused() {
        let code = |file: Vec<u8>| Font::read(file, 1).err().map_or(String::new(), |e| e.code);
        let without = |tag: &[u8; 4]| font().tables().into_iter().filter(|table| &table.0 != tag).collect::<Vec<_>>();
        assert_eq!(code(b"a text, but no font".to_vec()), "unsupported_font");
        assert_eq!(code(Vec::new()), "unsupported_font");
        // What the file says that it is does not matter, only what it has.
        assert_eq!(code([b"OTTO", &font().file()[4..]].concat()), "");
        assert_eq!(code([b"typ1", &font().file()[4..]].concat()), "unsupported_font");
        assert_eq!(code(font_file(&without(b"glyf"), 0)), "unsupported_font");
        assert_eq!(code(font_file(&[font().tables(), vec![(*b"fvar", vec![0; 20])]].concat(), 0)), "unsupported_font");
        // Fonts of bitmaps can lack other tables as well.
        assert_eq!(code(font_file(&font().tables()[..1], 0)), "unsupported_font");
        for tag in [b"cmap", b"head", b"hhea", b"hmtx", b"loca", b"maxp"] {
            assert_eq!(code(font_file(&without(tag), 0)), "invalid_font", "{tag:?}");
        }
        // The name is not needed.
        assert_eq!(code(font_file(&without(b"name"), 0)), "");

        // A glyph that contains itself.
        let mut test = font();
        test.glyphs[4].0 = [halves(&[-1, 0, 0, 0, 0]), halves(&[0x0003, 4, 0, 0])].concat();
        assert_eq!(read(&test).outline(4).unwrap_err().code, "invalid_font");
        // One that contains two of the kind that contain two, and so on.
        for number in 2..5 {
            let part = |flags, number: usize| halves(&[flags, number as i32, 0, 0]);
            let parts = [part(0x0023, number + 1), part(0x0023, number + 1), part(0x0003, number + 1)];
            test.glyphs[number].0 = [halves(&[-1, 0, 0, 0, 0]), parts.concat()].concat();
        }
        assert_eq!(read(&test).outline(2).unwrap().0.len(), 27);
        test.glyphs[5].0 = test.glyphs[4].0.clone();
        assert_eq!(read(&test).outline(2).unwrap_err().code, "invalid_font");
    }

    /// Whatever the bytes are, there is an answer.
    #[test]
    fn damaged_fonts_end_with_an_error_or_outlines() {
        let mut random = crate::test_files::Random(8);
        let files = [font().file(), TestFont { has_long_places: true, has_long_characters: true, ..font() }.file(), font_file(&cff_font(), 0)];
        let mut read = 0;
        for number in 0..30_000 {
            let mut file = files[number % 3].clone();
            for _ in 0..1 + random.below(4) {
                let at = random.below(file.len() as u64) as usize;
                file[at] = random.one_of(&[0, 1, 0x7f, 0x80, 0xff, file[at] ^ 1]);
            }
            file.truncate(file.len() - random.one_of(&[0, 0, 0, 1, 40]));
            let Ok(font) = Font::read(file, 1) else { continue };
            read += 1;
            for character in ['L', 'l', 'o', '字'] {
                let _ = font.glyph(character).map(|glyph| font.outline(glyph.unwrap_or(0)));
            }
        }
        assert!(read > 8_000, "{read}");
    }
}
