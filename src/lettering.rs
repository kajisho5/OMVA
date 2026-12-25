//! Subtitles as a part of the picture: which glyphs, where, and what becomes of the
//! samples. Convert specification §6.5, §6.6 and §6.8.

use crate::font::{Contour, Font, Piece};
use crate::raster::{Cover, Group, Place, Raster, FULL};
use crate::subtitles::{Shown, Style, BOLD, ITALIC, UNDERLINED};
use crate::{unsupported, PErr, R};
use std::collections::BTreeMap;

/// The size of the font as a part of the height of the picture, or of so much of
/// its width if that is less.
const SIZE: f64 = 0.055;
const WIDTH: f64 = 0.75;

/// A line may be as wide as this part of the picture, and the text as high.
const ROOM: f64 = 0.9;

/// How far above the bottom the text ends, as a part of the height of the picture.
const MARGIN: f64 = 0.05;

// In sizes of the font.
const BASELINE: f64 = 0.22;
const LINE: f64 = 1.3;
const BORDER: f64 = 0.07;
const WIDER: f64 = 0.015;
const SLANT: f64 = 0.2;
const UNDERLINE: (f64, f64) = (0.1, 0.15);

/// How far a straight piece may be away from the curve that it replaces, in samples.
const FLATNESS: f64 = 1.0 / 32.0;

/// A small damaged font can demand any amount of work. So there are limits: for the
/// straight pieces of an outline, and for how far the sides of all shapes of a text go, as
/// a multiple of the size. A picture full of the most complicated characters that real
/// fonts have needs about 200,000 times the size. The last limit is one in samples. With
/// it, the crossings of the sides with the cuts of the raster can be counted in 31 bits.
const MOST_PIECES: usize = 1 << 16;
const TEXT_WORK: f64 = 400_000.0;
const MOST_WORK: f64 = 1.3e8;

/// How the picture is stored, and how it is shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    /// The samples of the stored picture.
    pub stored: (u32, u32),
    /// The size in which it is shown, in samples of the same height.
    pub shown: (f64, f64),
    /// Whether the columns of the stored picture are the lines of the shown one, and
    /// whether the stored columns and lines run in the other direction.
    pub is_turned: bool,
    pub is_mirrored: (bool, bool),
}

impl View {
    /// Where a place of the shown picture lies in the stored one.
    fn stored(&self, (x, y): Place) -> Place {
        let (across, down) = (x / self.shown.0, y / self.shown.1);
        let (across, down) = if self.is_turned { (down, across) } else { (across, down) };
        let turned = |part: f64, size: u32, is_mirrored: bool| size as f64 * if is_mirrored { 1.0 - part } else { part };
        (turned(across, self.stored.0, self.is_mirrored.0), turned(down, self.stored.1, self.is_mirrored.1))
    }

    /// The most samples that a unit of the shown picture has.
    fn scale(&self) -> f64 {
        let shown = if self.is_turned { (self.shown.1, self.shown.0) } else { self.shown };
        f64::max(self.stored.0 as f64 / shown.0, self.stored.1 as f64 / shown.1)
    }
}

/// A character with its glyph.
#[derive(Debug, Clone, Copy)]
struct Letter {
    character: char,
    style: u8,
    glyph: usize,
    /// How far the next one is away, in sizes of the font.
    advance: f64,
}

/// Draws texts into pictures of one kind.
pub struct Lettering<'a> {
    font: &'a Font,
    view: View,
    /// The size of the font in the shown picture.
    pub size: f64,
}

/// Whether a character needs no more than one glyph beside the one before.
fn is_simple(c: char) -> bool {
    matches!(c as u32,
        // Latin, Greek and Cyrillic letters, Armenian and Georgian ones.
        0x20..=0x7e | 0xa0..=0x2ff | 0x370..=0x482 | 0x48a..=0x58f | 0x10a0..=0x10ff | 0x1e00..=0x1fff
        // Punctuation, signs and symbols.
        | 0x2000..=0x200b | 0x2010..=0x2027 | 0x202f..=0x2060 | 0x2070..=0x20cf | 0x2100..=0x2bff | 0xfeff
        // Chinese, Japanese and Korean.
        | 0x2e80..=0x3029 | 0x3030..=0x3098 | 0x309b..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7a3
        | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff01..=0xffee | 0x20000..=0x3ffff
        // Symbols and pictures that stand alone.
        | 0x1f000..=0x1f1e5 | 0x1f200..=0x1f3fa | 0x1f400..=0x1faff
    )
}

/// Whether nothing is seen of a character. The left-to-right mark changes nothing in a
/// text in which everything runs that way.
fn is_unseen(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{200b}' | '\u{200e}' | '\u{2060}' | '\u{feff}')
}

/// Whether nothing is drawn for a character, but a place is left free.
fn is_blank(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{2800}' | '\u{3164}')
}

/// A Japanese letter with its voicing mark.
fn voiced(letter: char, mark: char) -> Option<char> {
    let code = letter as u32;
    // Hiragana and katakana have the same order.
    let place = if (0x30a1..=0x30fa).contains(&code) { code - 0x60 } else { code };
    let is_h = (0x306f..=0x307b).contains(&place) && (place - 0x306f) % 3 == 0;
    let has_voice = match place {
        0x304b..=0x3061 => place % 2 == 1,
        0x3064 | 0x3066 | 0x3068 => true,
        _ => is_h,
    };
    let voiced = match (mark, code) {
        ('\u{3099}', 0x3046) => 0x3094,
        ('\u{3099}', 0x30a6) => 0x30f4,
        ('\u{3099}', 0x30ef..=0x30f2) => code + 8,
        ('\u{3099}', 0x309d | 0x30fd) => code + 1,
        ('\u{3099}', _) if has_voice => code + 1,
        ('\u{309a}', _) if is_h => code + 2,
        _ => return None,
    };
    char::from_u32(voiced)
}

/// The characters of a text with their styles, letters and their voicing marks put
/// together.
fn characters(text: &str, styles: &[Style]) -> Vec<(char, u8)> {
    let mut of_character = vec![0; text.chars().count()];
    for (range, style) in styles {
        of_character[range.clone()].iter_mut().for_each(|of| *of |= style);
    }
    let mut characters: Vec<(char, u8)> = Vec::with_capacity(of_character.len());
    for (character, style) in text.chars().zip(of_character) {
        match characters.last_mut().and_then(|last| Some((voiced(last.0, character)?, last))) {
            Some((both, last)) => last.0 = both,
            None => characters.push((character, style)),
        }
    }
    characters
}

/// Whether lines can be divided beside this character.
fn is_wide(c: char) -> bool {
    matches!(c as u32, 0x2e80..=0x312f | 0x3190..=0x9fff | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff01..=0xff9f | 0xffe0..=0xffe6 | 0x20000..=0x3ffff)
}

/// Whether a line can end between two characters.
fn can_divide(before: char, after: char) -> bool {
    const NOT_FIRST: &str = "、。，．,.:;!?：；！？‼⁇⁈⁉・･)]}）］｝〕〉》」』】〙〗〟｠’”»›｡､｣ー々〻ゝゞヽヾ゛゜ﾞﾟｰ\
                             ぁぃぅぇぉっゃゅょゎゕゖァィゥェォッャュョヮヵヶｧｨｩｪｫｯｬｭｮ〜～‐゠–%％‰°℃℉";
    const NOT_LAST: &str = "([{（［｛〔〈《「『【〘〖〝｟‘“«‹｢¥￥$＄£￡€＃#№";
    if before == ' ' || before == '\t' || before == '\u{200b}' {
        return true;
    }
    let is_dash = |c| matches!(c, '…' | '‥' | '—' | '―' | '─');
    let is_small = |c| ('\u{31f0}'..='\u{31ff}').contains(&c);
    (is_wide(before) || is_wide(after))
        && !(NOT_FIRST.contains(after) || is_small(after) || NOT_LAST.contains(before) || is_dash(before) && is_dash(after))
        && !matches!(after, ' ' | '\t')
        && ![before, after].iter().any(|c| matches!(c, '\u{a0}' | '\u{2060}' | '\u{feff}'))
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{3000}')
}

/// The width of a line without the spaces at its end.
fn width(line: &[Letter]) -> f64 {
    let end = line.iter().rposition(|letter| !is_space(letter.character)).map_or(0, |last| last + 1);
    line[..end].iter().map(|letter| letter.advance).sum()
}

/// Divide a line into parts that are at most so wide, each as long as possible.
/// States as well whether a word had to be divided. `None` if there are more than
/// `limit` parts.
fn fill(line: &[Letter], most: f64, limit: usize) -> Option<(Vec<&[Letter]>, bool)> {
    let (mut parts, mut rest, mut is_forced) = (Vec::new(), line, false);
    loop {
        // The last place where it can be divided in front of the letter that no longer
        // fits.
        let (mut sum, mut best, mut full) = (0.0, 0, None);
        for (i, letter) in rest.iter().enumerate() {
            if i > 0 && can_divide(rest[i - 1].character, letter.character) {
                best = i;
            }
            sum += letter.advance;
            if sum > most && !is_space(letter.character) {
                full = Some(i);
                break;
            }
        }
        let end = match full {
            None => rest.len(),
            Some(_) if best > 0 => best,
            Some(full) => {
                is_forced = true;
                full.max(1)
            }
        };
        let (part, behind) = rest.split_at(end);
        parts.push(part);
        rest = behind;
        if parts.len() > limit {
            return None;
        }
        if rest.is_empty() {
            return Some((parts, is_forced));
        }
    }
}

/// Divide a line into as few parts as possible, and the longest of them as short as
/// possible. `None` if there are more than `limit` parts.
fn divide(line: &[Letter], most: f64, limit: usize) -> Option<Vec<&[Letter]>> {
    let (mut parts, is_forced) = fill(line, most, limit)?;
    let count = parts.len();
    if count == 1 || is_forced {
        return Some(parts);
    }
    // Each step halves the range in which the least width lies. Spaces at the ends of
    // lines count in the width of the whole, but need no room.
    let (mut low, mut high) = (0.0, most);
    for _ in 0..16 {
        let middle = (low + high) / 2.0;
        match fill(line, middle, count) {
            Some((shorter, false)) => {
                parts = shorter;
                high = middle;
            }
            _ => low = middle,
        }
    }
    Some(parts)
}

fn plus(a: Place, b: Place, times: f64) -> Place {
    (a.0 + times * b.0, a.1 + times * b.1)
}

/// The direction from one place to another, with the length 1.
fn direction(from: Place, to: Place) -> Option<Place> {
    let (x, y) = (to.0 - from.0, to.1 - from.1);
    let length = (x * x + y * y).sqrt();
    (length > 0.0).then(|| (x / length, y / length))
}

/// The arc around `center` from one direction to another, which are at most a right
/// angle apart, without its ends. `least` is the cosine of half the angle that one
/// straight piece may replace.
fn arc(center: Place, radius: f64, from: Place, to: Place, least: f64, places: &mut Vec<Place>) {
    let Some(middle) = direction((0.0, 0.0), plus(from, to, 1.0)) else { return };
    if from.0 * middle.0 + from.1 * middle.1 < least {
        arc(center, radius, from, middle, least, places);
        places.push(plus(center, middle, radius));
        arc(center, radius, middle, to, least, places);
    }
}

/// Everything that is at most `radius` away from a closed outline, as shapes that all
/// run in the same direction.
fn stroke(outline: &[Place], radius: f64, flatness: f64, mut add: impl FnMut(&[Place])) {
    let mut places = Vec::new();
    let mut add_turned = |places: &mut Vec<Place>| {
        let next = places.iter().cycle().skip(1);
        let area: f64 = places.iter().zip(next).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum();
        if area < 0.0 {
            places.reverse();
        }
        add(places);
        places.clear();
    };
    let least = 1.0 - (flatness / radius).min(0.5);
    // Sides without a length have no direction.
    let sides: Vec<(Place, Place, Place)> = (0..outline.len())
        .filter_map(|i| {
            let (from, to) = (outline[i], outline[(i + 1) % outline.len()]);
            Some((from, to, direction(from, to)?))
        })
        .collect();
    for (i, &(from, to, along)) in sides.iter().enumerate() {
        let across = (-along.1, along.0);
        places.extend([plus(from, across, radius), plus(to, across, radius), plus(to, across, -radius), plus(from, across, -radius)]);
        add_turned(&mut places);

        // The outer side of the corner between this side and the next one.
        let next = sides[(i + 1) % sides.len()].2;
        let Some(outwards) = direction(next, along) else { continue };
        let outer = |along: Place| {
            let across = (-along.1, along.0);
            if across.0 * outwards.0 + across.1 * outwards.1 < 0.0 { (along.1, -along.0) } else { across }
        };
        let (first, last) = (outer(along), outer(next));
        places.extend([to, plus(to, first, radius)]);
        arc(to, radius, first, outwards, least, &mut places);
        places.push(plus(to, outwards, radius));
        arc(to, radius, outwards, last, least, &mut places);
        places.push(plus(to, last, radius));
        add_turned(&mut places);
    }
}

/// The shapes of a text.
#[derive(Default)]
struct Shapes {
    all: Vec<(Vec<Place>, Group)>,
    /// How far their sides go across and down, and how many there are.
    work: f64,
}

impl Shapes {
    fn add(&mut self, shape: Vec<Place>, group: Group) {
        let next = shape.iter().cycle().skip(1);
        self.work += shape.iter().zip(next).map(|(a, b)| 1.0 + (b.0 - a.0).abs() + (b.1 - a.1).abs()).sum::<f64>();
        self.all.push((shape, group));
    }
}

fn too_much() -> PErr {
    PErr::new("corrupt_file", "invalid_font", "the font file is damaged: its outlines have more and longer pieces than letters need")
}

/// A closed outline as straight pieces. `place` states where a point of the font lies.
/// `None` if they are more than [`MOST_PIECES`].
fn flatten(contour: &Contour, place: impl Fn(Place) -> Place, flatness: f64) -> Option<Vec<Place>> {
    let mut from = place(contour.start);
    let mut places = vec![from];
    let has_room = |places: &Vec<Place>, count: u32| (places.len() + count as usize <= MOST_PIECES).then_some(());
    for piece in &contour.pieces {
        match *piece {
            Piece::Line(to) => {
                from = place(to);
                places.push(from);
            }
            Piece::Curve(control, to) => {
                let (control, to) = (place(control), place(to));
                // The farthest that n straight pieces are away from the parabola is
                // |from - 2 control + to| / (4 n^2).
                let bend = plus(plus(from, control, -2.0), to, 1.0);
                let count = ((bend.0 * bend.0 + bend.1 * bend.1).sqrt() / (4.0 * flatness)).sqrt().ceil().max(1.0) as u32;
                has_room(&places, count)?;
                for i in 1..=count {
                    let t = i as f64 / count as f64;
                    let (a, b) = (plus((0.0, 0.0), from, (1.0 - t) * (1.0 - t)), plus((0.0, 0.0), to, t * t));
                    places.push(plus(plus(a, control, 2.0 * t * (1.0 - t)), b, 1.0));
                }
                from = to;
            }
            Piece::Cubic(first, second, to) => {
                let (first, second, to) = (place(first), place(second), place(to));
                // The curve bends at most as much as at one of its ends, and n straight
                // pieces are at most 3/4 of that away from it, divided by n^2.
                let bends = [(from, first, second), (first, second, to)].map(|(a, b, c)| plus(plus(a, b, -2.0), c, 1.0));
                let bend = bends.iter().fold(0.0, |most: f64, bend| most.max(bend.0 * bend.0 + bend.1 * bend.1)).sqrt();
                let count = (0.75 * bend / flatness).sqrt().ceil().max(1.0) as u32;
                has_room(&places, count)?;
                for i in 1..=count {
                    let t = i as f64 / count as f64;
                    let s = 1.0 - t;
                    let near = plus(plus((0.0, 0.0), from, s * s * s), first, 3.0 * s * s * t);
                    places.push(plus(plus(near, second, 3.0 * s * t * t), to, t * t * t));
                }
                from = to;
            }
        }
    }
    // The end is the start.
    places.pop();
    Some(places)
}

impl<'a> Lettering<'a> {
    pub fn new(font: &'a Font, view: View) -> Lettering<'a> {
        let (width, height) = view.shown;
        Lettering { font, view, size: SIZE * height.min(WIDTH * width) }
    }

    fn letters(&self, text: &[(char, u8)]) -> R<Vec<Letter>> {
        let mut letters = Vec::with_capacity(text.len());
        for &(character, style) in text {
            let mut glyph = self.font.glyph(character)?;
            if glyph.is_none() && is_blank(character) && character != '\u{3000}' {
                glyph = self.font.glyph(' ')?;
            }
            let advance = match glyph {
                _ if is_unseen(character) => 0.0,
                Some(glyph) => self.font.outline(glyph)?.1 / self.font.units_per_em(),
                None if character == '\u{3000}' => 1.0,
                None => 0.25,
            };
            letters.push(Letter { character, style, glyph: glyph.unwrap_or(0), advance });
        }
        Ok(letters)
    }

    /// Refuse texts that cannot be drawn. They come with the lines of the file in which
    /// they are stated.
    pub fn check<'b>(&self, texts: impl Iterator<Item = (&'b str, usize)>) -> R<()> {
        let mut missing: BTreeMap<char, usize> = BTreeMap::new();
        for (text, line) in texts {
            for (character, _) in characters(text, &[]) {
                if is_blank(character) || is_unseen(character) {
                    continue;
                }
                if !is_simple(character) {
                    let code = character as u32;
                    let message = format!(
                        "the subtitle in line {line} has the character U+{code:04X}, whose script needs rules for its \
                         letters that are not known; --subtitles adds the text as a track"
                    );
                    return Err(unsupported("unsupported_script", &message));
                }
                // A font can state a glyph without anything in it.
                let is_seen = match self.font.glyph(character)? {
                    Some(glyph) => !self.font.outline(glyph)?.0.is_empty(),
                    None => false,
                };
                if !is_seen {
                    missing.entry(character).or_insert(line);
                }
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let all: Vec<String> = missing.iter().map(|(&c, line)| format!("{c} (U+{:04X}, line {line})", c as u32)).collect();
        let message = format!("the font has no glyph for {} of the characters: {}", all.len(), all.join(", "));
        Err(PErr::new("invalid_argument", "missing_characters", message))
    }

    /// Divide a text into lines. `None` if it is higher than the picture allows.
    fn lines(&self, shown: &Shown) -> R<Option<Vec<Vec<Letter>>>> {
        let text = characters(&shown.text, &shown.styles);
        let most = ROOM * self.view.shown.0 / self.size;
        let limit = (ROOM * self.view.shown.1 / (LINE * self.size)) as usize;
        let mut lines = Vec::new();
        for line in text.split(|(character, _)| *character == '\n') {
            let letters = self.letters(line)?;
            let Some(parts) = divide(&letters, most, limit - lines.len()) else { return Ok(None) };
            lines.extend(parts.into_iter().map(<[Letter]>::to_vec));
        }
        Ok(Some(lines))
    }

    /// How many lines a text has. `None` if it is higher than the picture allows.
    pub fn count_lines(&self, shown: &Shown) -> R<Option<usize>> {
        Ok(self.lines(shown)?.map(|lines| lines.len()))
    }

    /// Draw a text. `location` is where the samples of colour lie (`chroma_sample_loc_type`).
    pub fn draw(&self, shown: &Shown, location: u8) -> R<Overlay> {
        let lines = self.lines(shown)?.unwrap_or_default();
        let flatness = FLATNESS / self.view.scale();
        let bottom = self.view.shown.1 * (1.0 - MARGIN) - BASELINE * self.size;
        let mut shapes = Shapes::default();
        for (number, line) in lines.iter().enumerate() {
            let baseline = bottom - (lines.len() - 1 - number) as f64 * LINE * self.size;
            let mut x = (self.view.shown.0 - width(line) * self.size) / 2.0;
            for letter in line {
                self.shapes(letter, (x, baseline), flatness, &mut shapes)?;
                x += letter.advance * self.size;
            }
        }
        let mut shapes = shapes.all;
        shapes.iter_mut().flat_map(|shape| &mut shape.0).for_each(|place| *place = self.view.stored(*place));
        Ok(Overlay::new(&shapes, self.view.stored, location))
    }

    /// The shapes of a letter in the shown picture.
    fn shapes(&self, letter: &Letter, (x, baseline): Place, flatness: f64, shapes: &mut Shapes) -> R<()> {
        let is = |style: u8| letter.style & style != 0;
        let border = BORDER * self.size;
        if is(UNDERLINED) {
            let (end, above, below) = (x + letter.advance * self.size, UNDERLINE.0 * self.size, UNDERLINE.1 * self.size);
            let around = |more: f64| {
                let (left, right) = (x - more, end + more);
                let (top, bottom) = (baseline + above - more, baseline + below + more);
                vec![(left, top), (right, top), (right, bottom), (left, bottom)]
            };
            shapes.add(around(0.0), Group::Strokes);
            shapes.add(around(border), Group::Border);
        }
        if is_blank(letter.character) || is_unseen(letter.character) {
            return Ok(());
        }
        let scale = self.size / self.font.units_per_em();
        let slant = if is(ITALIC) { SLANT } else { 0.0 };
        let place = |(right, up): Place| (x + (right + slant * up) * scale, baseline - up * scale);
        let wider = if is(BOLD) { WIDER * self.size } else { 0.0 };
        for contour in &self.font.outline(letter.glyph)?.0 {
            let outline = flatten(contour, place, flatness).ok_or_else(too_much)?;
            if wider > 0.0 {
                stroke(&outline, wider, flatness, |shape| shapes.add(shape.to_vec(), Group::Strokes));
            }
            stroke(&outline, border + wider, flatness, |shape| shapes.add(shape.to_vec(), Group::Border));
            shapes.add(outline, Group::Glyphs);
            if shapes.work * self.view.scale() > (TEXT_WORK * self.size).min(MOST_WORK) {
                return Err(too_much());
            }
        }
        Ok(())
    }
}

/// The brightness of letters and of what lies around them.
fn colors(full_range: bool) -> (u16, u16) {
    if full_range { (255, 0) } else { (235, 16) }
}

/// A text as it covers a part of the stored picture.
pub struct Overlay {
    /// The samples of luma that it covers. All four numbers are even, unless the
    /// picture ends.
    left: usize,
    top: usize,
    width: usize,
    height: usize,
    cover: Cover,
    /// How much of each sample of colour is covered.
    colors: Vec<u16>,
}

impl Overlay {
    fn new(shapes: &[(Vec<Place>, Group)], (width, height): (u32, u32), location: u8) -> Overlay {
        let places = || shapes.iter().flat_map(|shape| &shape.0);
        // Two samples more on each side, which colour samples can need.
        let range = |of: fn(&Place) -> f64, size: u32| {
            let least = places().map(of).fold(f64::INFINITY, f64::min);
            let most = places().map(of).fold(f64::NEG_INFINITY, f64::max);
            let start = ((least / 2.0).floor() * 2.0 - 2.0).clamp(0.0, size as f64);
            start as usize..(((most / 2.0).ceil() * 2.0 + 2.0).clamp(start, size as f64) as usize)
        };
        let (across, down) = (range(|place| place.0, width), range(|place| place.1, height));
        let mut raster = Raster::new(across.len(), down.len());
        let mut moved = Vec::new();
        for (shape, group) in shapes {
            moved.clear();
            moved.extend(shape.iter().map(|&(x, y)| (x - across.start as f64, y - down.start as f64)));
            raster.add(&moved, *group);
        }
        Overlay::of((across.start, down.start), (across.len(), down.len()), raster.cover(), location)
    }

    fn of((left, top): (usize, usize), (width, height): (usize, usize), cover: Cover, location: u8) -> Overlay {
        let colors = colors_of(&cover.all, width, height, location);
        Overlay { left, top, width, height, cover, colors }
    }

    /// Draw it into a picture whose lines of luma have `width` samples.
    pub fn put(&self, planes: &mut [Vec<u8>; 3], width: usize, full_range: bool) {
        for line in 0..self.height {
            let (at, covers) = ((self.top + line) * width + self.left, line * self.width..(line + 1) * self.width);
            blend(&mut planes[0][at..at + self.width], &self.cover.letters[covers.clone()], &self.cover.all[covers], colors(full_range));
        }
        let (width, across) = (width.div_ceil(2), self.width.div_ceil(2));
        for plane in &mut planes[1..] {
            for (line, cover) in self.colors.chunks_exact(across.max(1)).enumerate() {
                let at = (self.top / 2 + line) * width + self.left / 2;
                blend(&mut plane[at..at + across], cover, cover, (128, 128)); // no colour
            }
        }
    }

    /// How much brighter the picture is where the letters are than around them.
    pub fn contrast(&self, luma: &[u8], width: usize) -> f64 {
        let (mut letters, mut border) = ((0u64, 0u64), (0u64, 0u64));
        for line in 0..self.height {
            let start = (self.top + line) * width + self.left;
            for (x, &sample) in luma[start..start + self.width].iter().enumerate() {
                let at = line * self.width + x;
                let (letter, all) = (self.cover.letters[at] as u64, self.cover.all[at] as u64);
                letters = (letters.0 + letter * sample as u64, letters.1 + letter);
                border = (border.0 + (all - letter) * sample as u64, border.1 + all - letter);
            }
        }
        let mean = |(sum, count): (u64, u64)| if count > 0 { sum as f64 / count as f64 } else { 0.0 };
        mean(letters) - mean(border)
    }
}

/// How much of each sample of colour is covered, from the cover of the luma.
fn colors_of(all: &[u16], width: usize, height: usize, location: u8) -> Vec<u16> {
    let mut colors = Vec::with_capacity(width.div_ceil(2) * height.div_ceil(2));
    // The samples of luma around one of colour, with their weights.
    let between = [(0, 1), (1, 1)];
    let at_first = [(-1, 1), (0, 2), (1, 1)];
    let at_second = [(0, 1), (1, 2), (2, 1)];
    let across: &[(isize, u32)] = if location % 2 == 0 { &at_first } else { &between };
    let down: &[(isize, u32)] = match location {
        0 | 1 => &between,
        2 | 3 => &at_first,
        _ => &at_second,
    };
    let sum: u32 = across.iter().map(|a| a.1).sum::<u32>() * down.iter().map(|d| d.1).sum::<u32>();
    for line in 0..height.div_ceil(2) {
        for x in 0..width.div_ceil(2) {
            let mut cover = 0;
            for &(dy, weight) in down {
                // Beyond its ends the overlay is like there.
                let y = (2 * line as isize + dy).clamp(0, height as isize - 1) as usize;
                for &(dx, times) in across {
                    let x = (2 * x as isize + dx).clamp(0, width as isize - 1) as usize;
                    cover += weight * times * all[y * width + x] as u32;
                }
            }
            colors.push(((cover + sum / 2) / sum) as u16);
        }
    }
    colors
}

/// What a sample becomes of which `letters` have the first colour, and the rest of `all`
/// the second one.
///
/// With `letters <= all <= FULL` no step exceeds 16 bits, and the result is that of a
/// calculation with numbers of any size.
#[inline]
fn mix(sample: u8, letters: u16, all: u16, (first, second): (u16, u16)) -> u8 {
    let kept = (sample as u16).wrapping_mul(FULL.wrapping_sub(all));
    let drawn = first.wrapping_mul(letters).wrapping_add(second.wrapping_mul(all.wrapping_sub(letters)));
    (kept.wrapping_add(drawn).wrapping_add(FULL / 2) / FULL) as u8
}

/// Mix the samples of a line, each with its cover.
fn blend(line: &mut [u8], letters: &[u16], all: &[u16], colors: (u16, u16)) {
    for ((sample, &letters), &all) in line.iter_mut().zip(letters).zip(all) {
        *sample = mix(*sample, letters, all, colors);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::{cff_font, cff_program, font, font_file, Random, TestCff};

    const VIEW: View = View { stored: (640, 360), shown: (640.0, 360.0), is_turned: false, is_mirrored: (false, false) };

    fn test_font() -> Font {
        Font::read(font().file(), 1).unwrap()
    }

    /// The parts of a line in which every character is one size wide.
    fn parts(text: &str, most: f64) -> Vec<String> {
        let letter = |character| Letter { character, style: 0, glyph: 1, advance: 1.0 };
        let letters: Vec<Letter> = text.chars().map(letter).collect();
        let parts = divide(&letters, most, 100).unwrap();
        parts.iter().map(|part| part.iter().map(|letter| letter.character).collect()).collect()
    }

    #[test]
    fn lines_are_divided_where_it_is_allowed() {
        for (text, most, expected) in [
            ("short", 5.0, &["short"][..]),
            // As few lines as possible, of a similar length.
            ("one two three four", 13.0, &["one two ", "three four"]),
            ("aaaa bb cc", 7.0, &["aaaa ", "bb cc"]),
            // A space at the end of a line needs no room.
            ("aaaa bbbb", 4.0, &["aaaa ", "bbbb"]),
            ("あいうえおかきく", 5.0, &["あいうえ", "おかきく"]),
            // Neither at the start of a line, nor at its end.
            ("あいう。えおか", 4.0, &["あいう。", "えおか"]),
            ("あいう「えおか", 4.0, &["あいう", "「えおか"]),
            ("あいうえっおか", 4.0, &["あいう", "えっおか"]),
            ("あいう……えお", 4.0, &["あいう", "……えお"]),
            ("ああー、「うう", 6.0, &["ああー、", "「うう"]),
            // Between Japanese and other letters, but not within a word.
            ("これはOMVAです", 6.0, &["これは", "OMVAです"]),
            ("값이 비싸다", 4.0, &["값이 ", "비싸다"]),
            // Unless it is longer than a line.
            ("abcdefgh ij", 5.0, &["abcde", "fgh ", "ij"]),
            ("ab\u{a0}cd ef", 6.0, &["ab\u{a0}cd ", "ef"]),
            ("ab\u{200b}cd", 4.0, &["ab\u{200b}", "cd"]),
            ("", 4.0, &[""]),
        ] {
            assert_eq!(parts(text, most), expected, "{text}");
        }
        // One letter at least, however small the room is.
        assert_eq!(parts("abc", 0.5), ["a", "b", "c"]);
    }

    /// Whatever the line is, nothing gets lost, and no line is too long.
    #[test]
    fn no_line_is_longer_than_the_room() {
        let mut random = Random(9);
        for _ in 0..3000 {
            let text: String = (0..random.below(40)).map(|_| random.one_of(&['a', 'b', ' ', 'あ', '。', '「', '…', '—', '\u{3000}'])).collect();
            let most = 1.0 + random.below(12) as f64;
            let parts = parts(&text, most);
            assert_eq!(parts.concat(), text);
            assert!(parts.iter().all(|part| part.trim_end().chars().count() as f64 <= most), "{text:?}, {most}: {parts:?}");
        }
    }

    #[test]
    fn a_text_that_is_too_high_has_no_lines() {
        let font = test_font();
        let lettering = Lettering::new(&font, VIEW);
        // 90 % of the height, divided by lines of 1.3 times 5.5 % of it.
        let shown = |count: usize| Shown { text: vec!["L"; count].join("\n"), styles: vec![] };
        assert_eq!((lettering.size, lettering.count_lines(&shown(12)).unwrap()), (19.8, Some(12)));
        assert_eq!(lettering.count_lines(&shown(13)).unwrap(), None);
        // 41 squares have room in a high picture, but not in one line.
        let long = Shown { text: "字".repeat(41), styles: vec![] };
        assert_eq!(lettering.count_lines(&long).unwrap(), Some(2));
        let high = Lettering::new(&font, View { shown: (360.0, 640.0), stored: (360, 640), ..VIEW });
        assert_eq!((high.size, high.count_lines(&long).unwrap()), (14.85, Some(2)));
    }

    #[test]
    fn voicing_marks_join_their_letters() {
        let of = |text: &str, styles: &[Style]| characters(text, styles);
        let both = of("か\u{3099}ハ\u{309a}ウ\u{3099}あ\u{3099}", &[(0..2, 1), (3..4, 2)]);
        // There is no letter for the last one.
        assert_eq!(both, [('が', 1), ('パ', 0), ('ヴ', 0), ('あ', 0), ('\u{3099}', 0)]);
        // Every letter that has a voiced one, by their order in Unicode.
        let pairs = "かがきぎくぐけげこごさざしじすずせぜそぞただちぢつづてでとどはばひびふぶへべほぼゝゞカガキギクグケゲコゴサザシジスズセゼソゾタダチヂツヅテデトドハバヒビフブヘベホボワヷヰヸヱヹヲヺヽヾうゔウヴ";
        let pairs: Vec<char> = pairs.chars().collect();
        let expected: BTreeMap<char, char> = pairs.as_chunks::<2>().0.iter().map(|&[plain, voiced]| (plain, voiced)).collect();
        let half: BTreeMap<char, char> = "はひふへほハヒフヘホ".chars().zip("ぱぴぷぺぽパピプペポ".chars()).collect();
        for letter in ('\u{3041}'..='\u{30ff}').chain('a'..'z') {
            assert_eq!(voiced(letter, '\u{3099}'), expected.get(&letter).copied(), "{letter}");
            assert_eq!(voiced(letter, '\u{309a}'), half.get(&letter).copied(), "{letter}");
        }
    }

    #[test]
    fn characters_that_cannot_be_drawn_are_named() {
        let font = test_font();
        let lettering = Lettering::new(&font, VIEW);
        let check = |texts: &[(&str, usize)]| lettering.check(texts.iter().copied()).map_err(|e| (e.code, e.message));
        assert_eq!(check(&[("\u{200e}L o\u{a0}l\t\u{3000}\u{200b}\u{feff}\nか\u{3099}", 2)]), Ok(()));
        let missing = check(&[("Lx", 2), ("字x幕z", 6)]).unwrap_err();
        assert_eq!(missing.0, "missing_characters");
        assert!(missing.1.ends_with("no glyph for 2 of the characters: x (U+0078, line 2), z (U+007A, line 6)"), "{}", missing.1);
        // Its glyph has nothing in it.
        assert!(check(&[("A", 1)]).unwrap_err().1.contains("A (U+0041, line 1)"));
        // Letters that join or change places, marks above others, flags, families.
        for text in ["ع", "א", "हि", "ไทย", "e\u{301}", "字\u{fe00}", "🇯🇵", "👩\u{200d}💻", "👍🏽", "\u{202e}L", "\u{200f}L"] {
            let (code, message) = check(&[("L", 1), (text, 7)]).unwrap_err();
            assert!(code == "unsupported_script" && message.contains("line 7"), "{text}: {code} {message}");
        }
    }

    /// The straight pieces stay as near to a curve as they should, and are not more than
    /// that takes.
    #[test]
    fn a_curve_becomes_enough_straight_pieces() {
        let mut random = Random(6);
        for size in [1.0, 20.0, 400.0] {
            for _ in 0..50 {
                let mut place = || (size * random.value(), size * random.value());
                let (from, control, to) = (place(), place(), place());
                let contour = Contour { start: from, pieces: vec![Piece::Curve(control, to), Piece::Line(from)] };
                let places = flatten(&contour, |place| place, FLATNESS).unwrap();
                assert_eq!((places[0], places[places.len() - 1]), (from, to));
                let count = places.len() - 1;
                let on_curve = |t: f64| {
                    let part = |a: f64, b: f64, c: f64| (1.0 - t) * (1.0 - t) * a + 2.0 * t * (1.0 - t) * b + t * t * c;
                    (part(from.0, control.0, to.0), part(from.1, control.1, to.1))
                };
                // Half way along each piece, the curve is as far away as it gets.
                let farthest = |count: usize| {
                    let away = |i: usize| {
                        let [a, b, middle] = [i as f64, i as f64 + 1.0, i as f64 + 0.5].map(|i| on_curve(i / count as f64));
                        (middle.0 - (a.0 + b.0) / 2.0).hypot(middle.1 - (a.1 + b.1) / 2.0)
                    };
                    (0..count).map(away).fold(0.0, f64::max)
                };
                for (i, place) in places.iter().enumerate() {
                    let expected = on_curve(i as f64 / count as f64);
                    assert!((place.0 - expected.0).abs() + (place.1 - expected.1).abs() < 1e-9 * size);
                }
                assert!(farthest(count) <= FLATNESS * 1.000001, "{count} pieces");
                assert!(count == 1 || farthest(count - 1) > FLATNESS, "{count} pieces");
            }
        }
    }

    #[test]
    fn a_curve_with_two_control_points_does_too() {
        let mut random = Random(7);
        for size in [1.0, 20.0, 400.0] {
            for _ in 0..50 {
                let mut place = || (size * random.value(), size * random.value());
                let (from, control, other, to) = (place(), place(), place(), place());
                let flat = |piece: Piece| flatten(&Contour { start: from, pieces: vec![piece, Piece::Line(from)] }, |place| place, FLATNESS).unwrap();
                let places = flat(Piece::Cubic(control, other, to));
                assert_eq!((places[0], places[places.len() - 1]), (from, to));
                let count = places.len() - 1;
                for i in 0..count {
                    for part in [0.25, 0.5, 0.75] {
                        // De Casteljau's way to a place on the curve.
                        let t = (i as f64 + part) / count as f64;
                        let between = |a: Place, b: Place| plus(a, plus(b, a, -1.0), t);
                        let middle = between(control, other);
                        let on_curve = between(between(between(from, control), middle), between(middle, between(other, to)));
                        let on_piece = plus(places[i], plus(places[i + 1], places[i], -1.0), part);
                        assert!((on_curve.0 - on_piece.0).hypot(on_curve.1 - on_piece.1) <= FLATNESS * 1.000001, "{count} pieces");
                    }
                }
                // The next piece begins where the one before ends.
                for next in [Piece::Cubic(other, control, from), Piece::Curve(control, from)] {
                    let both = flatten(&Contour { start: from, pieces: vec![Piece::Cubic(control, other, to), next] }, |place| place, FLATNESS).unwrap();
                    let alone = flatten(&Contour { start: to, pieces: vec![next, Piece::Line(to)] }, |place| place, FLATNESS).unwrap();
                    assert_eq!(both, [&places[..count], &alone[..alone.len() - 1]].concat());
                }
                // A parabola, written with two control points, gets the same pieces.
                let toward = |end: Place| plus(end, plus(control, end, -1.0), 2.0 / 3.0);
                let (one, two) = (flat(Piece::Curve(control, to)), flat(Piece::Cubic(toward(from), toward(to), to)));
                assert_eq!(one.len(), two.len());
                for (a, b) in one.iter().zip(&two) {
                    assert!((a.0 - b.0).abs() + (a.1 - b.1).abs() < 1e-9 * size);
                }
            }
        }
    }

    /// A few bytes can stand for any number of long curves.
    #[test]
    fn a_letter_can_only_take_so_much_work() {
        let curves = "20000 0 -20000 20000 20000 0 rrcurveto -20000 0 20000 -20000 -20000 0 rrcurveto ".repeat(80);
        let draw = |calls: usize| {
            let mut glyphs = vec![cff_program("endchar"); 6];
            glyphs[2] = cff_program(&format!("0 hmoveto {} endchar", "-107 callsubr ".repeat(calls)));
            let parts = vec![vec![cff_program(&format!("{curves} return"))]];
            let mut tables = cff_font();
            tables.iter_mut().find(|table| &table.0 == b"CFF ").unwrap().1 = TestCff { glyphs, parts, ..TestCff::default() }.table();
            let font = Font::read(font_file(&tables, 0), 1).unwrap();
            Lettering::new(&font, VIEW).draw(&Shown { text: "L".into(), styles: vec![] }, 0).err().map_or(String::new(), |e| e.code)
        };
        assert_eq!([0, 200, 390].map(draw), ["", "invalid_font", "invalid_font"]);

        // All letters count together, and the picture limits them as well.
        let font = test_font();
        let huge = View { stored: (65536, 65536), shown: (65536.0, 65536.0), ..VIEW };
        for (view, most) in [(VIEW, TEXT_WORK * 19.8), (huge, MOST_WORK)] {
            let letter = Letter { character: 'L', style: 0, glyph: 2, advance: 1.0 };
            let add = |before: f64| Lettering::new(&font, view).shapes(&letter, (0.0, 0.0), 1.0, &mut Shapes { all: Vec::new(), work: before });
            assert_eq!(add(most).unwrap_err().code, "invalid_font");
            assert!(add(0.9 * most).is_ok());
        }
    }

    /// Each style changes the shapes of a letter in its own way.
    #[test]
    fn styles_change_the_shapes() {
        let font = test_font();
        let lettering = Lettering::new(&font, VIEW);
        let size = lettering.size;
        let glyph = font.glyph('字').unwrap().unwrap();
        // Left, top, right and bottom of the shapes of a group.
        let bounds = |style: u8, group: Group| {
            let mut shapes = Shapes::default();
            let letter = Letter { character: '字', style, glyph, advance: 1.0 };
            lettering.shapes(&letter, (100.0, 200.0), FLATNESS, &mut shapes).unwrap();
            let places = shapes.all.iter().filter(|shape| shape.1 == group).flat_map(|shape| &shape.0);
            let start = [f64::INFINITY, f64::INFINITY, -f64::INFINITY, -f64::INFINITY];
            places.fold(start, |[l, t, r, b], &(x, y)| [l.min(x), t.min(y), r.max(x), b.max(y)])
        };
        let assert_near = |is: [f64; 4], [l, t, r, b]: [f64; 4], what: &str| {
            assert!(is.iter().zip([l, t, r, b]).all(|(is, expected)| (is - expected).abs() < 0.05), "{what}: {is:?} instead of {:?}", [l, t, r, b]);
        };
        let [l, t, r, b] = bounds(0, Group::Glyphs);
        let around = |more: f64| [l - more, t - more, r + more, b + more];
        assert!(b - t > size / 2.0 && bounds(0, Group::Strokes)[0] == f64::INFINITY);
        assert_near(bounds(0, Group::Border), around(0.07 * size), "border");
        assert_near(bounds(BOLD, Group::Glyphs), [l, t, r, b], "letter of a bold one");
        assert_near(bounds(BOLD, Group::Strokes), around(0.015 * size), "bold");
        assert_near(bounds(BOLD, Group::Border), around(0.085 * size), "border of a bold one");
        // The higher a place is above the baseline, the farther it goes to the right.
        assert_near(bounds(ITALIC, Group::Glyphs), [l + (200.0 - b) / 5.0, t, r + (200.0 - t) / 5.0, b], "italic");
        let [left, top, right, bottom] = bounds(UNDERLINED, Group::Strokes);
        assert!((left, right) == (100.0, 100.0 + size) && 200.0 < top && top < bottom && bottom < 200.0 + 0.22 * size);
    }

    /// The border is what lies within its width of the outline.
    #[test]
    fn a_stroke_covers_what_is_near_the_outline() {
        let mut random = Random(4);
        let distance = |(x, y): Place, (a, b): (Place, Place)| {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let length = dx * dx + dy * dy;
            let along = if length > 0.0 { (((x - a.0) * dx + (y - a.1) * dy) / length).clamp(0.0, 1.0) } else { 0.0 };
            ((x - a.0 - along * dx).powi(2) + (y - a.1 - along * dy).powi(2)).sqrt()
        };
        for number in 0..40 {
            let mut outline: Vec<Place> = (0..2 + random.below(5)).map(|_| (10.0 + 6.0 * random.value(), 10.0 + 6.0 * random.value())).collect();
            // The same place twice, and a side that comes back on itself.
            outline.extend([outline[0], outline[1], outline[0]]);
            let radius = 0.4 + 0.1 * (number % 30) as f64;
            let mut raster = Raster::new(20, 20);
            stroke(&outline, radius, FLATNESS, |shape| raster.add(shape, Group::Border));
            let cover = raster.cover().all;
            let sides: Vec<_> = outline.iter().copied().zip(outline.iter().copied().cycle().skip(1)).collect();
            for (at, &is) in cover.iter().enumerate() {
                let place = ((at % 20) as f64 + 0.5, (at / 20) as f64 + 0.5);
                let near = sides.iter().map(|&side| distance(place, side)).fold(f64::INFINITY, f64::min);
                // No place of a sample is farther from its middle than 0.71.
                let least = if near < radius - 0.75 { FULL - 2 } else { 0 };
                let most = if near > radius + 0.75 { 0 } else { FULL };
                assert!(least <= is && is <= most, "{outline:?}, {radius}: {is} at {place:?}, {near} away");
            }
            // The area of all of it, by many places.
            let is_near = |i: usize| {
                let place = ((i % 160) as f64 / 8.0 + 0.0625, (i / 160) as f64 / 8.0 + 0.0625);
                sides.iter().any(|&side| distance(place, side) <= radius)
            };
            let area = (0..160 * 160).filter(|&i| is_near(i)).count() as f64 / 64.0;
            let drawn = cover.iter().map(|&is| is as f64 / FULL as f64).sum::<f64>();
            assert!((drawn - area).abs() < 0.02 * area + 0.2, "{outline:?}, {radius}: {drawn} instead of {area}");
        }
    }

    fn overlay(left: usize, (width, height): (usize, usize), location: u8, cover: impl Fn(usize, usize) -> (u16, u16)) -> Overlay {
        let of = |part: fn((u16, u16)) -> u16| (0..width * height).map(|i| part(cover(i % width, i / width))).collect();
        Overlay::of((left, 0), (width, height), Cover { letters: of(|c| c.0), all: of(|c| c.1) }, location)
    }

    #[test]
    fn letters_become_white_and_what_is_around_them_black() {
        let covers = [(0, 0), (0, 256), (256, 256), (128, 256), (0, 128), (64, 128)];
        let drawn = overlay(2, (6, 1), 1, |x, _| covers[x]);
        for (full_range, white, black) in [(false, 235, 16), (true, 255, 0)] {
            let mut planes = [vec![100; 10], vec![90; 5], vec![200; 5]];
            drawn.put(&mut planes, 10, full_range);
            let mix = |parts: [(u32, u32); 3]| ((parts.iter().map(|p| p.0 * p.1).sum::<u32>() + 128) / 256) as u8;
            let half = mix([(white, 128), (black, 128), (0, 0)]);
            let (rim, last) = (mix([(100, 128), (black, 128), (0, 0)]), mix([(100, 128), (white, 64), (black, 64)]));
            assert_eq!(planes[0], [100, 100, 100, black as u8, white as u8, half, rim, last, 100, 100]);
            // Half of the way to no colour, all of it, half of it.
            assert_eq!(planes[1..], [vec![90, 109, 128, 109, 90], vec![200, 164, 128, 164, 200]]);
        }
        let planes = [16u8, 235, 235, 16, 16, 16, 16, 16, 16, 16];
        assert_eq!(overlay(0, (4, 1), 1, |x, _| if x == 1 { (256, 256) } else { (0, 256) }).contrast(&planes, 10), 235.0 - (16.0 + 235.0 + 16.0) / 3.0);
    }

    /// The mixture is that of a calculation with larger numbers, for all colours in use.
    #[test]
    fn mixing_does_not_exceed_its_numbers() {
        for colors in [(235, 16), (255, 0), (128, 128)] {
            for (all, letters) in (0..=FULL).step_by(5).chain([FULL]).flat_map(|all| (0..=all).step_by(3).chain([all]).map(move |letters| (all, letters))) {
                for sample in [0, 1, 16, 99, 128, 200, 235, 254, 255] {
                    let sum = sample as u32 * (256 - all as u32) + letters as u32 * colors.0 as u32 + (all - letters) as u32 * colors.1 as u32;
                    assert_eq!(mix(sample, letters, all, colors) as u32, (sum + 128) / 256, "{sample}, {letters}, {all}, {colors:?}");
                }
            }
        }
    }

    /// Where the cover rises evenly, a sample of colour has the cover of its own place.
    #[test]
    fn colour_has_the_cover_of_its_place() {
        let ramp = |x: f64, y: f64| 20.0 + 6.0 * x + 4.0 * y;
        // In samples of luma, from the first one of its square.
        let places = [(0.0, 0.5), (0.5, 0.5), (0.0, 0.0), (0.5, 0.0), (0.0, 1.0), (0.5, 1.0)];
        for (location, (dx, dy)) in places.into_iter().enumerate() {
            let mut planes = [vec![0; 96], vec![0; 24], vec![255; 24]];
            overlay(0, (12, 8), location as u8, |x, y| (0, ramp(x as f64, y as f64) as u16)).put(&mut planes, 12, false);
            for (x, y) in (0..24).map(|i| (i % 6, i / 6)).filter(|&(x, y)| x > 0 && y > 0 && y < 3) {
                let cover = ramp(2.0 * x as f64 + dx, 2.0 * y as f64 + dy);
                let is = [1, 2].map(|plane| planes[plane][y * 6 + x] as f64);
                let expected = [cover / 256.0 * 128.0, 255.0 - cover / 256.0 * 127.0];
                assert!((is[0] - expected[0]).abs() <= 1.0 && (is[1] - expected[1]).abs() <= 1.0, "{location}, {x}, {y}: {is:?} instead of {expected:?}");
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// No step of the mixture loses a bit, whatever the sample and the colours are.
    #[kani::proof]
    #[kani::solver(kissat)]
    fn a_mixture_is_exact() {
        let (sample, letters, all): (u8, u16, u16) = (kani::any(), kani::any(), kani::any());
        let (first, second): (u8, u8) = (kani::any(), kani::any());
        kani::assume(letters <= all && all <= FULL);
        let sum = sample as u32 * (256 - all as u32) + first as u32 * letters as u32 + second as u32 * (all - letters) as u32;
        assert!(sum <= 255 * 256);
        assert_eq!(mix(sample, letters, all, (first as u16, second as u16)) as u32, (sum + 128) / 256);
    }
}
