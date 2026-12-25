//! Reads the outlines of the table `CFF ` of a font. Convert specification §6.5.
//!
//! Sources: Adobe's Technical Notes 5176, "The Compact Font Format Specification", and
//! 5177, "The Type 2 Charstring Format"
//! (<https://github.com/adobe-type-tools/font-tech-notes>), and Microsoft's description
//! of OpenType, chapter cff.

use crate::font::{invalid, u16_at, Contour, Piece, Point};
use crate::{unsupported, R};
use std::ops::Range;

/// So many numbers can wait for an operator (5177, appendix B).
const STACK: usize = 48;

/// So deep can subroutines be nested (5177, appendix B).
const DEPTH: usize = 10;

/// So many operators and pieces of outlines may a glyph have. A damaged file can call the
/// same subroutines again and again.
const STEPS: usize = 1 << 16;

/// So long may a dictionary be. The longest ones of real fonts have a few hundred bytes.
const DICTIONARY: usize = 1 << 14;

/// A list of objects of any size. All places count from the beginning of the table.
#[derive(Clone, Copy, Default)]
struct Index {
    count: usize,
    /// How many bytes each place in the list has.
    size: usize,
    /// Where the places are listed.
    places: usize,
    /// From where the places count.
    origin: usize,
}

impl Index {
    /// The list that begins at `at`.
    fn read(table: &[u8], at: usize) -> R<Index> {
        let count = u16_at(table, at)? as usize;
        // Without objects, the list ends after their number.
        let size = if count == 0 { 0 } else { u16_at(table, at + 1)? as usize & 0xff };
        if count > 0 && !(1..=4).contains(&size) {
            return Err(invalid("a list has places of an unknown size"));
        }
        let places = at + if count == 0 { 2 } else { 3 };
        let listed = if count == 0 { 0 } else { (count + 1) * size - 1 };
        let index = Index { count, size, places, origin: places + listed };
        index.end(table)?;
        Ok(index)
    }

    fn place(&self, table: &[u8], number: usize) -> R<usize> {
        let at = self.places + number * self.size;
        let bytes = table.get(at..at + self.size).ok_or_else(|| invalid("a list ends too early"))?;
        Ok(self.origin + bytes.iter().fold(0, |place, &byte| place << 8 | byte as usize))
    }

    /// Where the list ends.
    fn end(&self, table: &[u8]) -> R<usize> {
        if self.count == 0 { Ok(self.origin) } else { self.place(table, self.count) }
    }

    fn get<'a>(&self, table: &'a [u8], number: usize) -> R<&'a [u8]> {
        if number >= self.count {
            return Err(invalid("a list does not have what is looked for in it"));
        }
        let (start, end) = (self.place(table, number)?, self.place(table, number + 1)?);
        table.get(start..end).ok_or_else(|| invalid("an object lies outside of its table"))
    }
}

/// The numbers of a dictionary by their operators. The second operators begin at 256.
struct Dictionary(Vec<(u16, Vec<f64>)>);

impl Dictionary {
    fn read(bytes: &[u8]) -> R<Dictionary> {
        if bytes.len() > DICTIONARY {
            return Err(invalid("a dictionary is too long"));
        }
        let (mut entries, mut numbers, mut rest) = (Vec::new(), Vec::new(), bytes);
        while let Some((&first, after)) = rest.split_first() {
            rest = after;
            match first {
                0..=21 => {
                    let mut operator = first as u16;
                    if first == 12 {
                        let (&second, after) = rest.split_first().ok_or_else(too_short)?;
                        (operator, rest) = (256 + second as u16, after);
                    }
                    entries.push((operator, std::mem::take(&mut numbers)));
                }
                29 => {
                    let (bytes, after) = rest.split_first_chunk().ok_or_else(too_short)?;
                    numbers.push(i32::from_be_bytes(*bytes) as f64);
                    rest = after;
                }
                30 => numbers.push(real(&mut rest)?),
                _ => numbers.push(number(first, &mut rest)?.ok_or_else(|| invalid("a dictionary has an unknown number"))?),
            }
        }
        Ok(Dictionary(entries))
    }

    fn get(&self, operator: u16) -> Option<&[f64]> {
        self.0.iter().find(|entry| entry.0 == operator).map(|entry| &entry.1[..])
    }

    /// The last number of an operator, which states where something begins or how long it is.
    fn place(&self, operator: u16) -> R<Option<usize>> {
        let Some(numbers) = self.get(operator) else { return Ok(None) };
        match numbers.last() {
            Some(&place) if (0.0..4294967296.0).contains(&place) && place.fract() == 0.0 => Ok(Some(place as usize)),
            _ => Err(invalid("a dictionary states a place that cannot be one")),
        }
    }
}

const CHAR_STRINGS: u16 = 17;
const PRIVATE: u16 = 18;
const SUBROUTINES: u16 = 19;
const PAINT_TYPE: u16 = 256 + 5;
const CHAR_STRING_TYPE: u16 = 256 + 6;
const MATRIX: u16 = 256 + 7;
const SYNTHETIC_BASE: u16 = 256 + 20;
const ROS: u16 = 256 + 30;
const FONT_DICTIONARIES: u16 = 256 + 36;
const SELECTION: u16 = 256 + 37;

fn too_short() -> crate::PErr {
    invalid("a number or an operator ends too early")
}

/// A number whose first byte is `first`, as dictionaries and glyphs have it. `None` if none
/// begins with this byte.
fn number(first: u8, rest: &mut &[u8]) -> R<Option<f64>> {
    let mut next = || {
        let (&byte, after) = rest.split_first().ok_or_else(too_short)?;
        *rest = after;
        Ok(byte)
    };
    Ok(Some(match first {
        28 => i16::from_be_bytes([next()?, next()?]) as f64,
        32..=246 => first as f64 - 139.0,
        247..=250 => (first as i32 - 247) as f64 * 256.0 + next()? as f64 + 108.0,
        251..=254 => (first as i32 - 251) as f64 * -256.0 - next()? as f64 - 108.0,
        _ => return Ok(None),
    }))
}

/// A number that is written as text, with two characters in each byte.
fn real(rest: &mut &[u8]) -> R<f64> {
    let mut text = String::new();
    loop {
        let (&byte, after) = rest.split_first().ok_or_else(too_short)?;
        *rest = after;
        for half in [byte >> 4, byte & 15] {
            match half {
                0..=9 => text.push((b'0' + half) as char),
                10 => text.push('.'),
                11 => text.push('E'),
                12 => text.push_str("E-"),
                14 => text.push('-'),
                15 => return text.parse().ok().filter(|value: &f64| value.is_finite()).ok_or_else(|| invalid("a dictionary has a number that is none")),
                _ => return Err(invalid("a dictionary has an unknown number")),
            }
        }
    }
}

/// The outlines of a font. All places count from the beginning of the table.
pub struct Outlines {
    table: Range<usize>,
    glyphs: Index,
    shared: Index,
    /// The subroutines of each part of the font.
    own: Vec<Index>,
    /// Where the file states to which part each glyph belongs.
    selection: Option<usize>,
}

impl Outlines {
    /// Read what is needed to find the outline of a glyph.
    pub fn read(data: &[u8], range: Range<usize>, glyphs: usize, units_per_em: f64) -> R<Outlines> {
        let refuse = |message: &str| Err(unsupported("unsupported_font", message));
        let table = &data[range.clone()];
        let (version, header) = (u16_at(table, 0)? >> 8, u16_at(table, 1)? as usize & 0xff);
        if version != 1 {
            return refuse("the font has outlines in an unknown version of CFF");
        }
        let names = Index::read(table, header)?;
        let fonts = Index::read(table, names.end(table)?)?;
        let strings = Index::read(table, fonts.end(table)?)?;
        let shared = Index::read(table, strings.end(table)?)?;
        if fonts.count != 1 {
            return Err(invalid("the table CFF has not exactly one font"));
        }
        let font = Dictionary::read(fonts.get(table, 0)?)?;
        let is_filled = font.get(PAINT_TYPE).is_none_or(|kind| kind == [0.0]);
        if !is_filled || font.get(CHAR_STRING_TYPE).is_some_and(|kind| kind != [2.0]) || font.get(SYNTHETIC_BASE).is_some() {
            return refuse("the font has outlines in CFF of a kind that OpenType does not know");
        }
        let list = Index::read(table, font.place(CHAR_STRINGS)?.ok_or_else(|| invalid("the table CFF has no glyphs"))?)?;
        if list.count != glyphs {
            return Err(invalid("the number of outlines is not the number of glyphs"));
        }

        // A font for Chinese, Japanese or Korean consists of parts.
        let (mut parts, mut selection) = (None, None);
        if font.get(ROS).is_some() {
            let place = |operator| font.place(operator)?.ok_or_else(|| invalid("the table CFF does not state its parts"));
            parts = Some(Index::read(table, place(FONT_DICTIONARIES)?)?);
            selection = Some(place(SELECTION)?);
        }
        let count = parts.map_or(1, |parts| parts.count);
        // The number of a part has one byte.
        if count > 256 {
            return Err(invalid("the table CFF has too many parts"));
        }
        let mut own = Vec::with_capacity(count);
        for number in 0..count {
            let part = parts.map(|parts| Dictionary::read(parts.get(table, number)?)).transpose()?;
            // Both the whole and the part can state how large a unit of the outlines is.
            let matrices: Vec<&[f64]> = [font.get(MATRIX), part.as_ref().and_then(|part| part.get(MATRIX))].into_iter().flatten().collect();
            let mut scale = if matrices.is_empty() { 0.001 } else { 1.0 };
            for matrix in matrices {
                match *matrix {
                    [x, 0.0, 0.0, y, 0.0, 0.0] if x == y => scale *= x,
                    _ => scale = f64::NAN,
                }
            }
            if !(0.999..=1.001).contains(&(scale * units_per_em)) {
                return refuse("the font has outlines in CFF that are to be drawn slanted or in another size");
            }
            own.push(Outlines::subroutines(table, part.as_ref().unwrap_or(&font))?);
        }
        Ok(Outlines { table: range, glyphs: list, shared, own, selection })
    }

    /// The subroutines that a dictionary leads to.
    fn subroutines(table: &[u8], part: &Dictionary) -> R<Index> {
        let Some(start) = part.place(PRIVATE)? else { return Ok(Index::default()) };
        let size = match part.get(PRIVATE) {
            Some(&[size, _]) if (0.0..=table.len() as f64).contains(&size) => size as usize,
            _ => return Err(invalid("a dictionary states a size that cannot be one")),
        };
        let private = table.get(start..start + size).ok_or_else(|| invalid("a dictionary lies outside of its table"))?;
        match Dictionary::read(private)?.place(SUBROUTINES)? {
            // They count from the beginning of this dictionary.
            Some(place) => Index::read(table, start + place),
            None => Ok(Index::default()),
        }
    }

    /// To which part of the font a glyph belongs.
    fn part(&self, table: &[u8], glyph: usize) -> R<usize> {
        let Some(at) = self.selection else { return Ok(0) };
        let byte = |at: usize| table.get(at).map(|&byte| byte as usize).ok_or_else(|| invalid("a table ends too early"));
        match byte(at)? {
            0 => byte(at + 1 + glyph),
            3 => {
                // The part begins with the first glyph of a range and ends with that of the
                // next one. The ranges are sorted, so half of them drop out each time.
                let (mut low, mut high) = (0, u16_at(table, at + 1)? as usize);
                while high - low > 1 {
                    let middle = low + (high - low) / 2;
                    if u16_at(table, at + 3 + 3 * middle)? as usize <= glyph { low = middle } else { high = middle }
                }
                byte(at + 5 + 3 * low)
            }
            _ => Err(invalid("the table CFF states its parts in an unknown way")),
        }
    }

    /// The outlines of a glyph in units of the font. Points inside have a winding number
    /// that is not 0.
    pub fn outline(&self, data: &[u8], glyph: usize) -> R<Vec<Contour>> {
        let table = &data[self.table.clone()];
        let own = self.own.get(self.part(table, glyph)?).ok_or_else(|| invalid("a glyph belongs to a part that does not exist"))?;
        let mut drawing = Drawing { table, shared: self.shared, own: *own, ..Drawing::default() };
        if drawing.run(self.glyphs.get(table, glyph)?, 0)? {
            Ok(drawing.contours)
        } else {
            Err(invalid("an outline ends too early"))
        }
    }
}

/// A glyph while it is drawn.
#[derive(Default)]
struct Drawing<'a> {
    table: &'a [u8],
    shared: Index,
    own: Index,
    /// The numbers that wait for an operator.
    stack: Vec<f64>,
    /// How many stems have been stated. A mask has a bit for each.
    stems: usize,
    /// Whether the operator has come before which the width can be stated.
    has_begun: bool,
    at: Point,
    /// The outline that has begun last and not ended yet.
    open: Option<Contour>,
    contours: Vec<Contour>,
    steps: usize,
}

impl Drawing<'_> {
    /// Follow a description. Returns whether the glyph ends in it.
    fn run(&mut self, description: &[u8], depth: usize) -> R<bool> {
        let mut rest = description;
        while let Some((&first, after)) = rest.split_first() {
            rest = after;
            if let Some(number) = number(first, &mut rest)? {
                self.push(number)?;
                continue;
            }
            self.step()?;
            match first {
                255 => {
                    let (bytes, after) = rest.split_first_chunk().ok_or_else(too_short)?;
                    self.push(i32::from_be_bytes(*bytes) as f64 / 65536.0)?;
                    rest = after;
                }
                // Stems say how to fit a glyph to few samples. Only their number matters here.
                1 | 3 | 18 | 23 => self.stems()?,
                19 | 20 => {
                    // What still waits are stems as well.
                    self.stems()?;
                    rest = rest.get(self.stems.div_ceil(8)..).ok_or_else(too_short)?;
                }
                10 | 29 => {
                    let list = if first == 10 { self.own } else { self.shared };
                    let bias = match list.count {
                        0..1240 => 107.0,
                        1240..33900 => 1131.0,
                        _ => 32768.0,
                    };
                    let number = self.stack.pop().ok_or_else(too_short)? + bias;
                    if !(0.0..list.count as f64).contains(&number) || number.fract() != 0.0 || depth == DEPTH {
                        return Err(invalid("an outline needs a part that does not exist"));
                    }
                    if self.run(list.get(self.table, number as usize)?, depth + 1)? {
                        return Ok(true);
                    }
                }
                11 => return Ok(false),
                14 => {
                    // Four more numbers once stood for two glyphs on top of each other.
                    if self.stack.len() >= 4 {
                        return Err(unsupported("unsupported_font", "a glyph of the font consists of others in the way of old fonts"));
                    }
                    self.begin(0)?;
                    self.close();
                    return Ok(true);
                }
                12 => {
                    let (&second, after) = rest.split_first().ok_or_else(too_short)?;
                    rest = after;
                    self.draw(256 + second as u16)?;
                }
                _ => self.draw(first as u16)?,
            }
        }
        // A subroutine has to end with an operator that says so.
        Err(invalid("an outline ends too early"))
    }

    fn push(&mut self, number: f64) -> R<()> {
        if self.stack.len() == STACK {
            return Err(invalid("an outline has too many numbers in front of an operator"));
        }
        self.stack.push(number);
        Ok(())
    }

    fn step(&mut self) -> R<()> {
        self.steps += 1;
        if self.steps > STEPS { Err(invalid("an outline has too many pieces")) } else { Ok(()) }
    }

    /// The operator needs `count` numbers. In front of the first one of a glyph there can be
    /// one more, the width. The font states the width in another place as well.
    fn begin(&mut self, count: usize) -> R<()> {
        if !self.has_begun && self.stack.len() == count + 1 {
            self.stack.remove(0);
        }
        self.has_begun = true;
        if self.stack.len() == count { Ok(()) } else { Err(wrong_count()) }
    }

    fn stems(&mut self) -> R<()> {
        let pairs = self.stack.len() / 2;
        self.begin(2 * pairs)?;
        self.stems += pairs;
        self.stack.clear();
        Ok(())
    }

    /// Begin an outline.
    fn go(&mut self, x: f64, y: f64) {
        self.close();
        self.at = (self.at.0 + x, self.at.1 + y);
        self.open = Some(Contour { start: self.at, pieces: Vec::new() });
    }

    /// End an outline where it began.
    fn close(&mut self) {
        let Some(mut contour) = self.open.take() else { return };
        if self.at != contour.start {
            contour.pieces.push(Piece::Line(contour.start));
        }
        // A point or a line has no inside.
        if contour.pieces.len() > 2 || contour.pieces.iter().any(|piece| matches!(piece, Piece::Cubic(..))) {
            self.contours.push(contour);
        }
    }

    /// Where the next point lies.
    fn next(&mut self, x: f64, y: f64) -> Point {
        self.at = (self.at.0 + x, self.at.1 + y);
        self.at
    }

    fn add(&mut self, piece: Piece) -> R<()> {
        self.step()?;
        let contour = self.open.as_mut().ok_or_else(|| invalid("an outline does not state where it begins"))?;
        contour.pieces.push(piece);
        Ok(())
    }

    fn line(&mut self, x: f64, y: f64) -> R<()> {
        let end = self.next(x, y);
        self.add(Piece::Line(end))
    }

    fn curve(&mut self, [ax, ay, bx, by, cx, cy]: [f64; 6]) -> R<()> {
        let (a, b, end) = (self.next(ax, ay), self.next(bx, by), self.next(cx, cy));
        self.add(Piece::Cubic(a, b, end))
    }

    /// The operators that move and draw.
    fn draw(&mut self, operator: u16) -> R<()> {
        match operator {
            4 | 22 => self.begin(1)?,
            21 => self.begin(2)?,
            _ => {}
        }
        let numbers = std::mem::take(&mut self.stack);
        match (operator, &numbers[..]) {
            (4, &[y]) => self.go(0.0, y),
            (22, &[x]) => self.go(x, 0.0),
            (21, &[x, y]) => self.go(x, y),
            // Any lines, and lines that are horizontal and vertical in turn.
            (5, all) => self.lines(all)?,
            (6 | 7, all @ [_, ..]) => {
                for (number, &length) in all.iter().enumerate() {
                    if (operator == 6) == (number % 2 == 0) { self.line(length, 0.0)? } else { self.line(0.0, length)? }
                }
            }
            (8, all) => self.curves(all)?,
            (24, [curves @ .., x, y]) => {
                self.curves(curves)?;
                self.line(*x, *y)?;
            }
            (25, [lines @ .., a, b, c, d, e, f]) => {
                self.lines(lines)?;
                self.curve([*a, *b, *c, *d, *e, *f])?;
            }
            // Curves that begin and end vertically, or horizontally. In front there can be
            // how far the first one goes in the other direction at its beginning.
            (26 | 27, all) => {
                let (extra, all) = all.split_at(all.len() % 4);
                let mut extra = match *extra {
                    [] => 0.0,
                    [extra] => extra,
                    _ => return Err(wrong_count()),
                };
                for &[a, bx, by, c] in fours(all)? {
                    let first = std::mem::take(&mut extra);
                    self.curve(if operator == 26 { [first, a, bx, by, 0.0, c] } else { [a, first, bx, by, c, 0.0] })?;
                }
            }
            // Curves that begin vertically and end horizontally, and the other way round, in
            // turn. At the end there can be how far the last one goes in the other direction.
            (30 | 31, all) => {
                let (all, extra) = all.split_at(all.len() - all.len() % 4);
                let extra = match *extra {
                    [] => 0.0,
                    [extra] => extra,
                    _ => return Err(wrong_count()),
                };
                let all = fours(all)?;
                for (number, &[a, bx, by, c]) in all.iter().enumerate() {
                    let last = if number + 1 == all.len() { extra } else { 0.0 };
                    self.curve(if (operator == 30) == (number % 2 == 0) { [0.0, a, bx, by, c, last] } else { [a, 0.0, bx, by, last, c] })?;
                }
            }
            // Two flat curves, which could be a line if there were few samples.
            (290, &[a, b, by, c, d, e, f]) => {
                self.curves(&[a, 0.0, b, by, c, 0.0, d, 0.0, e, -by, f, 0.0])?;
            }
            (291, [curves @ .., _]) if curves.len() == 12 => self.curves(curves)?,
            (292, &[a, ay, b, by, c, d, e, ey, f]) => {
                self.curves(&[a, ay, b, by, c, 0.0, d, 0.0, e, ey, f, -(ay + by + ey)])?;
            }
            (293, &[a, ay, b, by, c, cy, d, dy, e, ey, last]) => {
                let (x, y) = (a + b + c + d + e, ay + by + cy + dy + ey);
                let (f, fy) = if x.abs() > y.abs() { (last, -y) } else { (-x, last) };
                self.curves(&[a, ay, b, by, c, cy, d, dy, e, ey, f, fy])?;
            }
            // An old way to say that stems end.
            (256, []) => {}
            (4 | 6 | 7 | 21 | 22 | 24 | 25 | 256 | 290..=293, _) => return Err(wrong_count()),
            (259..=286, _) => return Err(unsupported("unsupported_font", "a glyph of the font calculates its outline")),
            _ => return Err(invalid("an outline has an unknown operator")),
        }
        Ok(())
    }

    fn lines(&mut self, numbers: &[f64]) -> R<()> {
        let (all, []) = numbers.as_chunks() else { return Err(wrong_count()) };
        all.iter().try_for_each(|&[x, y]| self.line(x, y))
    }

    fn curves(&mut self, numbers: &[f64]) -> R<()> {
        let (all, []) = numbers.as_chunks() else { return Err(wrong_count()) };
        all.iter().try_for_each(|&curve| self.curve(curve))
    }
}

fn wrong_count() -> crate::PErr {
    invalid("an operator of an outline has the wrong number of numbers")
}

fn fours(numbers: &[f64]) -> R<&[[f64; 4]]> {
    match numbers.as_chunks() {
        ([], _) => Err(wrong_count()),
        (all, _) => Ok(all),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::{cff_program, halves, TestCff};

    fn font() -> TestCff {
        TestCff { glyphs: vec![cff_program("endchar")], parts: vec![Vec::new()], ..TestCff::default() }
    }

    fn read(font: &TestCff) -> R<(Vec<u8>, Outlines)> {
        let table = font.table();
        let outlines = Outlines::read(&table, 0..table.len(), font.glyphs.len(), 1000.0)?;
        Ok((table, outlines))
    }

    fn draw_with(program: &str, font: &TestCff) -> R<Vec<Contour>> {
        let (table, outlines) = read(&TestCff { glyphs: vec![cff_program(program)], ..font.clone() })?;
        outlines.outline(&table, 0)
    }

    fn draw(program: &str) -> R<Vec<Contour>> {
        draw_with(program, &font())
    }

    fn code<T>(result: R<T>) -> String {
        result.err().map_or(String::new(), |e| e.code)
    }

    #[test]
    fn numbers_are_those_of_the_note() {
        // The examples of 5176, tables 4 and 5.
        let examples: [(&[u8], f64); 11] = [
            (&[0x8b], 0.0),
            (&[0xef], 100.0),
            (&[0x27], -100.0),
            (&[0xfa, 0x7c], 1000.0),
            (&[0xfe, 0x7c], -1000.0),
            (&[0x1c, 0x27, 0x10], 10000.0),
            (&[0x1c, 0xd8, 0xf0], -10000.0),
            (&[0x1d, 0x00, 0x01, 0x86, 0xa0], 100000.0),
            (&[0x1d, 0xff, 0xfe, 0x79, 0x60], -100000.0),
            (&[0x1e, 0xe2, 0xa2, 0x5f], -2.25),
            (&[0x1e, 0x0a, 0x14, 0x05, 0x41, 0xc3, 0xff], 0.000140541),
        ];
        for (bytes, value) in examples {
            let dictionary = Dictionary::read(&[bytes, bytes, &[12, 7]].concat()).unwrap();
            assert_eq!(dictionary.get(MATRIX), Some(&[value, value][..]));
            assert_eq!(code(Dictionary::read(&bytes[..bytes.len() - 1])), if bytes.len() > 1 { "invalid_font" } else { "" });
        }
        for number in [-1131, -500, -364, -363, -108, -107, 107, 108, 363, 364, 1131, 1132, -1132, 32767, -32768] {
            let program = cff_program(&number.to_string());
            assert_eq!(super::number(program[0], &mut &program[1..]).unwrap(), Some(number as f64));
        }
    }

    /// The operators that say something shorter, beside what they stand for by 5177, §4.1.
    #[test]
    fn short_operators_draw_what_they_stand_for() {
        let plain = draw("10 20 rmoveto 1 2 3 4 rlineto 5 6 7 8 9 10 11 12 13 14 15 16 rrcurveto endchar").unwrap();
        let pieces = vec![
            Piece::Line((11.0, 22.0)),
            Piece::Line((14.0, 26.0)),
            Piece::Cubic((19.0, 32.0), (26.0, 40.0), (35.0, 50.0)),
            Piece::Cubic((46.0, 62.0), (59.0, 76.0), (74.0, 92.0)),
            Piece::Line((10.0, 20.0)),
        ];
        assert_eq!(plain, [Contour { start: (10.0, 20.0), pieces }]);

        for (short, long) in [
            ("1 hlineto", "1 0 rlineto"),
            ("1 2 hlineto", "1 0 0 2 rlineto"),
            ("1 2 3 hlineto", "1 0 0 2 3 0 rlineto"),
            ("1 vlineto", "0 1 rlineto"),
            ("1 2 3 4 vlineto", "0 1 2 0 0 3 4 0 rlineto"),
            ("1 2 3 4 5 6 7 8 rcurveline", "1 2 3 4 5 6 rrcurveto 7 8 rlineto"),
            ("1 2 3 4 5 6 7 8 9 10 11 12 13 14 rcurveline", "1 2 3 4 5 6 7 8 9 10 11 12 rrcurveto 13 14 rlineto"),
            ("1 2 3 4 5 6 7 8 9 10 rlinecurve", "1 2 3 4 rlineto 5 6 7 8 9 10 rrcurveto"),
            ("1 2 3 4 hhcurveto", "1 0 2 3 4 0 rrcurveto"),
            ("9 1 2 3 4 5 6 7 8 hhcurveto", "1 9 2 3 4 0 5 0 6 7 8 0 rrcurveto"),
            ("1 2 3 4 vvcurveto", "0 1 2 3 0 4 rrcurveto"),
            ("9 1 2 3 4 5 6 7 8 vvcurveto", "9 1 2 3 0 4 0 5 6 7 0 8 rrcurveto"),
            ("1 2 3 4 hvcurveto", "1 0 2 3 0 4 rrcurveto"),
            ("1 2 3 4 9 hvcurveto", "1 0 2 3 9 4 rrcurveto"),
            ("1 2 3 4 5 6 7 8 hvcurveto", "1 0 2 3 0 4 0 5 6 7 8 0 rrcurveto"),
            ("1 2 3 4 5 6 7 8 9 hvcurveto", "1 0 2 3 0 4 0 5 6 7 8 9 rrcurveto"),
            ("1 2 3 4 vhcurveto", "0 1 2 3 4 0 rrcurveto"),
            ("1 2 3 4 9 vhcurveto", "0 1 2 3 4 9 rrcurveto"),
            ("1 2 3 4 5 6 7 8 9 10 11 12 13 vhcurveto", "0 1 2 3 4 0 5 0 6 7 0 8 0 9 10 11 12 13 rrcurveto"),
            ("1 2 3 4 5 6 7 8 9 10 11 12 50 flex", "1 2 3 4 5 6 7 8 9 10 11 12 rrcurveto"),
            ("1 2 3 4 5 6 7 hflex", "1 0 2 3 4 0 5 0 6 -3 7 0 rrcurveto"),
            ("1 2 3 4 5 6 7 8 9 hflex1", "1 2 3 4 5 0 6 0 7 8 9 -14 rrcurveto"),
            ("1 2 3 4 5 6 7 8 9 9 11 flex1", "1 2 3 4 5 6 7 8 9 9 -25 11 rrcurveto"),
            ("1 2 3 -4 5 6 -70 8 9 9 11 flex1", "1 2 3 -4 5 6 -70 8 9 9 11 -21 rrcurveto"),
            ("1.5 -0.25 rlineto", "1 0 0.5 -0.25 rlineto 0 0 rlineto"),
        ] {
            // A piece in front, so that a curve does not begin where the glyph does.
            let glyph = |pieces: &str| draw(&format!("10 20 rmoveto 5 7 rlineto {pieces} 40 50 rlineto endchar")).unwrap_or_else(|e| panic!("{short}: {}", e.message));
            if short.starts_with("1.5") {
                assert_eq!(glyph(short)[0].pieces[1], Piece::Line((16.5, 26.75)));
            } else {
                assert_eq!(glyph(short), glyph(long), "{short}");
            }
            // One number too many or too few, unless that means something else.
            if !short.ends_with("lineto") && !short.ends_with("vcurveto") && !short.ends_with("hcurveto") && !short.ends_with("hhcurveto") {
                let (_, fewer) = short.split_once(' ').unwrap();
                assert_eq!(code(draw(&format!("0 hmoveto {fewer} endchar"))), "invalid_font", "{fewer}");
                assert_eq!(code(draw(&format!("0 hmoveto 1 {short} endchar"))), "invalid_font", "1 {short}");
            }
        }
        for wrong in ["1 rlineto", "hlineto", "vlineto", "1 2 3 4 5 rrcurveto", "1 2 hhcurveto", "1 2 3 vvcurveto", "1 2 3 4 5 6 hvcurveto", "1 vhcurveto", "vhcurveto"] {
            assert_eq!(code(draw(&format!("0 hmoveto {wrong} endchar"))), "invalid_font", "{wrong}");
        }
    }

    #[test]
    fn a_glyph_can_have_several_outlines() {
        let glyph = draw("1 2 rmoveto 10 hlineto 10 vlineto 5 hmoveto 10 20 rlineto -20 vlineto -10 hlineto 3 vmoveto 4 5 rlineto 1 2 rmoveto endchar").unwrap();
        // The second one ends where it began, so it needs no line back. What is only a line
        // or a point is left out, but the next one begins where it ended.
        let line = |x, y| Piece::Line((x, y));
        assert_eq!(glyph.len(), 2);
        assert_eq!(glyph[0], Contour { start: (1.0, 2.0), pieces: vec![line(11.0, 2.0), line(11.0, 12.0), line(1.0, 2.0)] });
        assert_eq!(glyph[1], Contour { start: (16.0, 12.0), pieces: vec![line(26.0, 32.0), line(26.0, 12.0), line(16.0, 12.0)] });
        // A single curve can have an inside.
        assert_eq!(draw("0 hmoveto 10 20 30 40 -40 -60 rrcurveto endchar").unwrap()[0].pieces.len(), 1);
        assert_eq!(draw("endchar").unwrap(), []);
    }

    /// What does not change the outline: the width, and how to fit it to few samples.
    #[test]
    fn widths_and_stems_are_passed_over() {
        let rest = "10 20 30 40 rlineto endchar";
        let plain = draw(&format!("1 2 rmoveto {rest}")).unwrap();
        for start in [
            "500 1 2 rmoveto",
            "3 4 hstem 1 2 rmoveto",
            "500 3 4 hstem 5 6 7 8 vstem 1 2 rmoveto",
            "500 3 4 hstemhm 5 6 hintmask 0xc0 1 2 rmoveto",
            // Nine stems need two bytes. Both are operators, if they are taken for them.
            "1 2 3 4 5 6 7 8 hstemhm 1 2 3 4 5 6 7 8 9 10 cntrmask 0x0e 0x0e hintmask 0x0b 0x0b 1 2 rmoveto hintmask 0x0e 0x0e",
            "500 3 4 vstemhm hintmask 0x0e dotsection 1 2 rmoveto",
            "500 hintmask 1 2 rmoveto",
        ] {
            assert_eq!(draw(&format!("{start} {rest}")).unwrap(), plain, "{start}");
        }
        assert_eq!(draw(&format!("500 1 hmoveto {rest}")).unwrap(), draw(&format!("1 hmoveto {rest}")).unwrap());
        assert_eq!(draw(&format!("500 2 vmoveto {rest}")).unwrap(), draw(&format!("2 vmoveto {rest}")).unwrap());
        assert_eq!(draw("500 endchar").unwrap(), []);
        for wrong in ["500 501 1 2 rmoveto", "500 501 1 hmoveto", "1 2 rmoveto 500 1 2 rmoveto", "3 4 hstem 500 1 2 rmoveto", "1 2 hstem 1 2 3 vstem 0 hmoveto", "500 501"] {
            assert_eq!(code(draw(&format!("{wrong} endchar"))), "invalid_font", "{wrong}");
        }
    }

    #[test]
    fn subroutines_are_found_by_numbers_around_0() {
        let whole = draw("1 2 rmoveto 10 20 30 40 rlineto endchar").unwrap();
        let routines = |texts: &[&str]| texts.iter().map(|text| cff_program(text)).collect::<Vec<_>>();
        let mut test = font();
        test.shared = routines(&["1 2 rmoveto return", "10 20 30"]);
        test.parts = vec![routines(&["endchar", "-107 callgsubr return", "40 rlineto -107 callsubr"])];
        assert_eq!(draw_with("-106 callsubr 10 20 30 -105 callsubr", &test).unwrap(), whole);
        assert_eq!(draw_with("-107 callgsubr 10 20 30 40 rlineto endchar", &test).unwrap(), whole);
        // The second one does not say that it ends.
        for wrong in ["1 2 rmoveto -106 callgsubr 40 rlineto endchar", "-104 callsubr", "-108 callsubr", "-105.5 callsubr", "callsubr", "return", "0 hmoveto"] {
            assert_eq!(code(draw_with(wrong, &test)), "invalid_font", "{wrong}");
        }
        // How many there are says from where they are counted.
        for (count, bias) in [(1239, 107), (1240, 1131), (33899, 1131), (33900, 32768), (65535, 32768)] {
            test.shared = vec![cff_program("endchar"); count];
            for number in [0, 200, count - 1] {
                test.shared[number] = cff_program("1 2 rmoveto 10 20 30 40 rlineto return");
                assert_eq!(draw_with(&format!("{} callgsubr endchar", number as i32 - bias), &test).unwrap(), whole, "{number} of {count}");
                test.shared[number] = cff_program("endchar");
            }
        }
    }

    #[test]
    fn a_glyph_has_an_end() {
        // Ten subroutines in each other, and one more.
        let mut test = font();
        let next = |number: i32| cff_program(&format!("{} callsubr return", number - 106));
        test.parts = vec![(0..9).map(next).chain([cff_program("return")]).collect()];
        assert_eq!(draw_with("-107 callsubr endchar", &test).unwrap(), []);
        test.parts = vec![(0..10).map(next).chain([cff_program("return")]).collect()];
        assert_eq!(code(draw_with("-107 callsubr endchar", &test)), "invalid_font");
        // Each one calls the next one many times.
        let many = |number: i32| cff_program(&format!("{} return", format!("{} callsubr ", number - 106).repeat(50)));
        test.parts = vec![(0..9).map(many).chain([cff_program("1 1 rlineto return")]).collect()];
        assert_eq!(code(draw_with("0 hmoveto -107 callsubr endchar", &test)), "invalid_font");
        assert_eq!(code(draw(&format!("0 hmoveto {} rlineto endchar", "1 ".repeat(49)))), "invalid_font");
        assert_eq!(draw(&format!("0 hmoveto {} rlineto endchar", "1 ".repeat(48))).unwrap()[0].pieces.len(), 25);
        // Operators that are not known, or not drawn with.
        for (program, expected) in [
            ("0 hmoveto 0x00", "invalid_font"),
            ("0 hmoveto 0x0c 0x26 endchar", "invalid_font"),
            ("0 hmoveto 0x0c", "invalid_font"),
            ("0 hmoveto 0x1c 0x00", "invalid_font"),
            ("0 hmoveto 0xff 0x00 0x00", "invalid_font"),
            ("1 2 hintmask", "invalid_font"),
            ("1 2 rlineto endchar", "invalid_font"),
            ("0 hmoveto 1 2 0x0c 0x0a endchar", "unsupported_font"),
            ("1 2 65 66 endchar", "unsupported_font"),
        ] {
            assert_eq!(code(draw(program)), expected, "{program}");
        }
    }

    #[test]
    fn each_part_has_its_own_subroutines() {
        let part = |x: i32| vec![cff_program(&format!("{x} hmoveto 10 20 30 40 rlineto endchar"))];
        let glyphs = vec![cff_program("-107 callsubr"); 6];
        // Two ways to say that the parts are 1, 1, 0, 2, 2, 2.
        for selection in [vec![0, 1, 1, 0, 2, 2, 2], [vec![3], halves(&[3, 0]), vec![1], halves(&[2]), vec![0], halves(&[3]), vec![2], halves(&[6])].concat()] {
            let test = TestCff { glyphs: glyphs.clone(), parts: vec![part(100), part(101), part(102)], selection, ..font() };
            let (table, outlines) = read(&test).unwrap();
            let starts: Vec<f64> = (0..6).map(|glyph| outlines.outline(&table, glyph).unwrap()[0].start.0).collect();
            assert_eq!(starts, [101.0, 101.0, 100.0, 102.0, 102.0, 102.0]);
            assert_eq!(code(outlines.outline(&table, 6)), "invalid_font");
        }
        let many = |count| TestCff { parts: vec![Vec::new(); count], selection: vec![0, 0], ..font() };
        assert_eq!([256, 257].map(|count| code(read(&many(count)))), ["", "invalid_font"]);
        for selection in [vec![0, 3, 1, 0, 2, 2, 2], vec![4, 0, 0, 0, 0, 0, 0]] {
            let (table, outlines) = read(&TestCff { glyphs: glyphs.clone(), parts: vec![part(100), part(101)], selection, ..font() }).unwrap();
            assert_eq!(code(outlines.outline(&table, 0)), "invalid_font");
        }
    }

    #[test]
    fn only_outlines_in_the_size_of_the_font_are_drawn() {
        // 0.001 0 0 0.001 0 0, 1 0 0 1 0 0, and others.
        let matrix = |first: &[u8], second: &[u8], last: &[u8]| [first, second, &[139], first, &[139], last, &[12, 7]].concat();
        let thousandth = [30, 0xa0, 0x01, 0xff];
        let (usual, one) = (matrix(&thousandth, &[139], &[139]), matrix(&[140], &[139], &[139]));
        let (slanted, moved) = (matrix(&thousandth, &thousandth, &[139]), matrix(&thousandth, &[139], &[140]));
        let read_with = |entries: &[u8], part_entries: Option<&[u8]>| {
            let selection = if part_entries.is_some() { vec![0, 0] } else { Vec::new() };
            code(read(&TestCff { entries: entries.to_vec(), part_entries: part_entries.unwrap_or_default().to_vec(), selection, ..font() }))
        };
        assert_eq!([read_with(&[], None), read_with(&usual, None)], ["", ""]);
        for (whole, part) in [(&[][..], &[][..]), (&usual, &[]), (&[], &usual), (&usual, &one), (&one, &usual)] {
            assert_eq!(read_with(whole, Some(part)), "");
        }
        for (whole, part) in [(&one[..], None), (&slanted, None), (&moved, None), (&[139, 12, 7], None), (&usual, Some(&usual[..])), (&[], Some(&slanted)), (&one, Some(&[]))] {
            assert_eq!(read_with(whole, part), "unsupported_font", "{whole:?} {part:?}");
        }
        // Wider than high.
        let wide = [&[140, 139, 139][..], &thousandth, &[139, 139, 12, 7]].concat();
        assert_eq!(read_with(&wide, None), "unsupported_font");
        let wide = [&thousandth[..], &[139, 139, 140, 139, 139, 12, 7]].concat();
        assert_eq!(read_with(&wide, None), "unsupported_font");
        // Another grid. The file can round the size of its units.
        let table = TestCff { entries: matrix(&[30, 0xa0, 0x00, 0x48, 0x82, 0x81, 0xff], &[139], &[139]), ..font() }.table();
        assert_eq!(code(Outlines::read(&table, 0..table.len(), 1, 2048.0)), "");
        assert_eq!(code(Outlines::read(&table, 0..table.len(), 1, 1000.0)), "unsupported_font");
        // Bytes that mean 0 again and again.
        assert_eq!([DICTIONARY - 100, DICTIONARY].map(|length| read_with(&vec![139; length], None)), ["", "invalid_font"]);
        // Strokes, descriptions as in old fonts, and a font that changes another one.
        for (entries, expected) in [(&[141, 12, 5][..], "unsupported_font"), (&[140, 12, 6], "unsupported_font"), (&[139, 12, 20], "unsupported_font"), (&[139, 12, 5, 141, 12, 6], "")] {
            assert_eq!(read_with(entries, None), expected, "{entries:?}");
        }
        for glyphs in [0, 2] {
            assert_eq!(code(Outlines::read(&font().table(), 0..font().table().len(), glyphs, 1000.0)), "invalid_font");
        }
        let next = [&[2][..], &font().table()[1..]].concat();
        assert_eq!(code(Outlines::read(&next, 0..next.len(), 1, 1000.0)), "unsupported_font");
    }
}
