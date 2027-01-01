//! Subtitle files: SubRip and WebVTT, and the samples of a track that shows
//! what they state. The rules are those of the convert specification, §6.

use crate::{corrupt, unsupported, PErr, R};
use std::ops::Range;

/// The styles of a character, as `tx3g` states them.
pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;
pub const UNDERLINED: u8 = 4;

/// Characters from the first one up to the second one that have a style.
pub type Style = (Range<usize>, u8);

/// A subtitle. The times are thousandths of a second.
#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub start: u64,
    pub end: u64,
    pub text: String,
    /// In the order of the characters, which are those of Unicode.
    pub styles: Vec<Style>,
    /// The line of the file that states the times, from 1.
    pub line: usize,
}

/// What a subtitle file states.
#[derive(Debug, PartialEq)]
pub struct Subtitles {
    pub syntax: &'static str,
    /// At least one, in the order in which they begin.
    pub cues: Vec<Cue>,
    /// How many others have no text or no duration.
    pub left_out: usize,
    /// How many tags, positions and settings are not in the cues.
    pub markup_removed: usize,
}

fn invalid(line: usize, message: &str) -> PErr {
    corrupt("invalid_subtitles", &format!("line {line} of the subtitle file: {message}"))
}

/// The text of a file.
pub fn decoded(bytes: &[u8]) -> R<String> {
    let units = |number: fn([u8; 2]) -> u16| {
        let units = bytes[2..].chunks_exact(2).map(|b| number([b[0], b[1]]));
        let text: Result<String, _> = char::decode_utf16(units).collect();
        text.ok().filter(|_| bytes.len() % 2 == 0)
    };
    let text = match bytes {
        [0xFF, 0xFE, ..] => units(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => units(u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8(rest.to_vec()).ok(),
        _ => String::from_utf8(bytes.to_vec()).ok(),
    };
    text.ok_or_else(|| {
        let message = "the text file is neither UTF-8 nor UTF-16 with a byte order mark; save it as UTF-8";
        unsupported("unsupported_text_encoding", message)
    })
}

/// A time of the kind `H:MM:SS,mmm`. WebVTT can leave out the hours, and allows
/// only a point in front of the thousandths.
fn time(text: &str, is_web: bool) -> Option<u64> {
    let (front, thousandths) = match text.split_once('.') {
        None if !is_web => text.split_once(',')?,
        found => found?,
    };
    let number = |digits: &str, length: Range<usize>| {
        let is_number = length.contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
        digits.parse::<u64>().ok().filter(|_| is_number)
    };
    let parts: Vec<&str> = front.split(':').collect();
    let (hours, minutes, seconds) = match parts[..] {
        [hours, minutes, seconds] => (number(hours, 1..7)?, minutes, seconds),
        [minutes, seconds] if is_web => (0, minutes, seconds),
        _ => return None,
    };
    let below_60 = |digits| number(digits, 2..3).filter(|&n| n < 60);
    Some(((hours * 60 + below_60(minutes)?) * 60 + below_60(seconds)?) * 1000 + number(thousandths, 3..4)?)
}

/// The times of a cue, and whether there is anything behind them.
fn times(line: &str, is_web: bool) -> Option<(u64, u64, bool)> {
    let (start, rest) = line.split_once("-->")?;
    let mut words = rest.split_whitespace();
    let end = time(words.next()?, is_web)?;
    Some((time(start.trim(), is_web)?, end, words.next().is_some()))
}

/// Whether a line behind the first one of a block states the times of a cue. No text
/// in WebVTT contains an arrow. In SubRip it can, but not between two times.
fn states_times(line: &str, is_web: bool) -> bool {
    let is_time = |text: &str| text.trim_start().starts_with(|c: char| c.is_ascii_digit()) && text.contains(':');
    line.split_once("-->").is_some_and(|(start, end)| is_web || is_time(start) && is_time(end))
}

fn is_number(line: &str) -> bool {
    !line.trim().is_empty() && line.trim().bytes().all(|b| b.is_ascii_digit())
}

/// Read a subtitle file.
pub fn parse(bytes: &[u8]) -> R<Subtitles> {
    let text = decoded(bytes)?.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    let is_header = |line: &str| line.strip_prefix("WEBVTT").is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']));
    let is_web = is_header(lines[0]);
    let syntax = if is_web { "webvtt" } else { "subrip" };
    let mut found = Subtitles { syntax, cues: Vec::new(), left_out: 0, markup_removed: 0 };
    let is_empty = |at: usize| lines.get(at).is_none_or(|line| line.trim().is_empty());
    // The next line that is empty or states times.
    let block_end = |from: usize| (from..).find(|&at| is_empty(at) || states_times(lines[at], is_web)).unwrap_or(from);

    let mut at = if is_web { block_end(1) } else { 0 };
    while at < lines.len() {
        if is_empty(at) {
            at += 1;
            continue;
        }
        let first = lines[at].trim_end();
        let begins = |word: &str| first.strip_prefix(word).is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']));
        if is_web && !first.contains("-->") && ["NOTE", "STYLE", "REGION"].into_iter().any(begins) {
            at = block_end(at);
            // Browsers show such a cue, and whoever wrote it wanted to hide it.
            if !is_empty(at) {
                return Err(invalid(at + 1, "a block that is not shown cannot contain times"));
            }
            continue;
        }
        at += (!first.contains("-->") && (is_web || is_number(first))) as usize;
        let expected = if is_web { "00:01.000 --> 00:02.000" } else { "00:00:01,000 --> 00:00:02,000" };
        let stated = lines.get(at).and_then(|line| times(line, is_web));
        let (start, end, has_settings) =
            stated.ok_or_else(|| invalid(at.min(lines.len() - 1) + 1, &format!("times such as \"{expected}\" are expected here")))?;
        if end < start {
            return Err(invalid(at + 1, "the subtitle ends before it begins"));
        }
        let mut behind = block_end(at + 1);
        // Without an empty line in between, the number of the next cue lies in front
        // of its times.
        behind -= (!is_empty(behind) && behind > at + 1 && is_number(lines[behind - 1])) as usize;
        let content = lines[at + 1..behind].join("\n");
        let (text, styles, removed) = if is_web { web_text(&content, at + 2)? } else { plain_text(&content) };
        found.markup_removed += removed + has_settings as usize;
        match text.trim().is_empty() || start == end {
            true => found.left_out += 1,
            false => found.cues.push(Cue { start, end, text, styles, line: at + 1 }),
        }
        at = behind;
    }
    if found.cues.is_empty() {
        return Err(corrupt("invalid_subtitles", "the subtitle file contains no subtitle that could be shown"));
    }
    found.cues.sort_by_key(|cue| cue.start);
    Ok(found)
}

/// The cue with this text, and how much of its markup is not kept. `None` if it
/// shows nothing. Empty lines in it do not count.
pub fn cue(start: u64, end: u64, text: &str, is_web: bool) -> R<(Option<Cue>, usize)> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.split('\n').filter(|line| !line.trim().is_empty()).collect();
    let content = lines.join("\n");
    let (text, styles, removed) = if is_web { web_text(&content, 1)? } else { plain_text(&content) };
    let is_shown = !text.trim().is_empty() && start < end;
    Ok((is_shown.then_some(Cue { start, end, text, styles, line: 1 }), removed))
}

// ===================== Text and its styles =====================

/// Text that is put together from characters and tags.
#[derive(Default)]
struct Styled {
    text: String,
    count: usize,
    /// How many tags of each style are open.
    open: [u32; 3],
    styles: Vec<Style>,
    removed: usize,
}

impl Styled {
    fn add(&mut self, c: char) {
        let style = (0..3).filter(|&i| self.open[i] > 0).map(|i| 1 << i).sum();
        match self.styles.last_mut() {
            Some(last) if last.1 == style && last.0.end == self.count => last.0.end += 1,
            _ if style != 0 => self.styles.push((self.count..self.count + 1, style)),
            _ => {}
        }
        self.text.push(c);
        self.count += 1;
    }

    /// A tag with this name. False if it does not state a style.
    fn tag(&mut self, name: &str) -> bool {
        let (is_end, name) = name.strip_prefix('/').map_or((false, name), |name| (true, name));
        let known = ["b", "i", "u"].iter().position(|known| known.eq_ignore_ascii_case(name));
        if let Some(style) = known {
            let open = &mut self.open[style];
            *open = if is_end { open.saturating_sub(1) } else { *open + 1 };
        }
        known.is_some()
    }

    fn finish(self) -> (String, Vec<Style>, usize) {
        (self.text, self.styles, self.removed)
    }
}

/// The text of a cue in SubRip.
fn plain_text(content: &str) -> (String, Vec<Style>, usize) {
    let mut styled = Styled::default();
    let mut rest = content;
    while let Some(c) = rest.chars().next() {
        let inside = |start: &str, end: char| rest.strip_prefix(start)?.split_once(end);
        if let Some((tag, behind)) = inside("<", '>') {
            let name = tag.split_whitespace().next().unwrap_or_default();
            let bare = name.strip_prefix('/').unwrap_or(name);
            let is_other = ["font", "s"].iter().any(|known| known.eq_ignore_ascii_case(bare));
            if name == tag && styled.tag(name) || is_other {
                styled.removed += is_other as usize;
                rest = behind;
                continue;
            }
        }
        if let Some((_, behind)) = inside("{\\", '}') {
            styled.removed += 1;
            rest = behind;
            continue;
        }
        styled.add(c);
        rest = &rest[c.len_utf8()..];
    }
    styled.finish()
}

/// The character that a reference such as `&amp;` stands for: `name` is what lies
/// between `&` and `;`. HTML has two thousand names. These are the usual ones.
fn referred(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let hexadecimal = number.strip_prefix(['x', 'X']);
        let number = u32::from_str_radix(hexadecimal.unwrap_or(number), if hexadecimal.is_some() { 16 } else { 10 }).ok()?;
        return char::from_u32(number).filter(|c| !c.is_control());
    }
    const NAMES: &str = "amp& lt< gt> quot\" apos' nbsp\u{A0} lrm\u{200E} rlm\u{200F} hellip… mdash— ndash– lsquo‘ rsquo’ ldquo“ rdquo” \
                         laquo« raquo» iexcl¡ iquest¿ copy© reg® trade™ deg° middot· bull• times× euro€ pound£ yen¥";
    NAMES.split(' ').find_map(|entry| entry.strip_prefix(name)?.chars().next().filter(|c| !c.is_ascii_alphabetic()))
}

/// The text of a cue in WebVTT, which begins in the line `line`.
fn web_text(content: &str, line: usize) -> R<(String, Vec<Style>, usize)> {
    let mut styled = Styled::default();
    let mut rest = content;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            let end = rest.find('>').unwrap_or(rest.len());
            let tag = &rest[1..end];
            let name = tag.split([' ', '\t', '\n', '.']).next().unwrap_or_default();
            let is_style = styled.tag(name);
            styled.removed += (!is_style || name != tag) as usize;
            rest = rest.get(end + 1..).unwrap_or_default();
            continue;
        }
        let reference = rest.strip_prefix('&').and_then(|rest| rest.split_once(';'));
        let is_name = |name: &str| name.strip_prefix('#').unwrap_or(name).bytes().all(|b| b.is_ascii_alphanumeric()) && name.len() > 1
            && !name.starts_with(|c: char| c.is_ascii_digit());
        if let Some((name, behind)) = reference.filter(|(name, _)| is_name(name)) {
            let line = line + content[..content.len() - rest.len()].matches('\n').count();
            let message = format!("line {line} of the subtitle file: &{name}; is not a known character; write the character itself");
            styled.add(referred(name).ok_or_else(|| unsupported("unsupported_format", &message))?);
            rest = behind;
            continue;
        }
        styled.add(c);
        rest = &rest[c.len_utf8()..];
    }
    Ok(styled.finish())
}

// ===================== Writing =====================

/// A file with these subtitles in the syntax `webvtt` or `subrip`. WebVTT can
/// state every text that `parse` returns. SubRip cannot, so whoever writes it has to read the file again and
/// compare the cues.
pub fn write(cues: &[Cue], syntax: &str) -> String {
    let is_web = syntax == "webvtt";
    let mut out = String::from(if is_web { "WEBVTT\n\n" } else { "" });
    let time = |at: u64| {
        let point = if is_web { '.' } else { ',' };
        format!("{:02}:{:02}:{:02}{point}{:03}", at / 3_600_000, at / 60_000 % 60, at / 1000 % 60, at % 1000)
    };
    for (number, cue) in cues.iter().enumerate() {
        if !is_web {
            out += &format!("{}\n", number + 1);
        }
        out += &format!("{} --> {}\n", time(cue.start), time(cue.end));
        out += &styled(&cue.text, &cue.styles, is_web);
        out += "\n\n";
    }
    out
}

/// A text with tags for its styles, as both syntaxes have them.
pub fn styled(text: &str, styles: &[Style], is_web: bool) -> String {
    let mut out = String::new();
    let mut style = 0;
    let mut styles = styles.iter().peekable();
    let mut looks_empty = true;
    for (at, c) in text.chars().enumerate() {
        while styles.peek().is_some_and(|next| next.0.end <= at) {
            styles.next();
        }
        let now = styles.peek().filter(|next| next.0.start <= at).map_or(0, |next| next.1);
        if now != style {
            tags(&mut out, style, now);
            style = now;
        }
        match c {
            '&' if is_web => out += "&amp;",
            '<' if is_web => out += "&lt;",
            '>' if is_web => out += "&gt;",
            '\u{A0}' if is_web => out += "&nbsp;",
            // A line that looks empty would end the cue. No cue has such a line that
            // consists of control characters only, and they cannot be stated by number.
            c if is_web && looks_empty && c.is_whitespace() && !c.is_control() => out += &format!("&#{};", c as u32),
            c => out.push(c),
        }
        looks_empty = c == '\n' || looks_empty && c.is_whitespace();
    }
    tags(&mut out, style, 0);
    out
}

/// End the styles in `from`, and begin those in `to`.
fn tags(out: &mut String, from: u8, to: u8) {
    const NAMES: [(u8, char); 3] = [(BOLD, 'b'), (ITALIC, 'i'), (UNDERLINED, 'u')];
    let with = |style: u8| NAMES.into_iter().filter(move |(bit, _)| style & bit != 0).map(|(_, name)| name);
    with(from).collect::<Vec<_>>().iter().rev().for_each(|name| *out += &format!("</{name}>"));
    with(to).for_each(|name| *out += &format!("<{name}>"));
}

// ===================== The samples of a track =====================

/// What a movie shows for a while. Nothing if there is no text.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shown {
    pub text: String,
    pub styles: Vec<Style>,
}

/// What is shown from the start of the movie to its end: from when until when, and
/// what. Some players show the last sample of a track up to the end, so it must not
/// be a cue that ends earlier.
pub struct Changes<'a> {
    /// Those that have not begun yet.
    cues: std::slice::Iter<'a, Cue>,
    /// Those that are shown, the one that began first in front.
    active: Vec<&'a Cue>,
    /// When something changes, the latest time in front.
    times: Vec<u64>,
}

impl<'a> Changes<'a> {
    /// `cues` are in the order in which they begin, and all begin before `end`,
    /// when the movie ends.
    pub fn new(cues: &'a [Cue], end: u64) -> Changes<'a> {
        debug_assert!(cues.is_sorted_by_key(|cue| cue.start));
        let mut times: Vec<u64> = cues.iter().flat_map(|cue| [cue.start, cue.end.min(end)]).chain([0, end]).collect();
        times.sort_unstable();
        times.dedup();
        times.reverse();
        Changes { cues: cues.iter(), active: Vec::new(), times }
    }
}

impl Iterator for Changes<'_> {
    type Item = (Range<u64>, Shown);

    fn next(&mut self) -> Option<(Range<u64>, Shown)> {
        let from = self.times.pop()?;
        let to = *self.times.last()?;
        self.active.retain(|cue| cue.end > from);
        while self.cues.as_slice().first().is_some_and(|cue| cue.start <= from) {
            self.active.extend(self.cues.next());
        }
        let (mut shown, mut count) = (Shown::default(), 0);
        for (number, cue) in self.active.iter().enumerate() {
            if number > 0 {
                shown.text.push('\n');
                count += 1;
            }
            shown.text.push_str(&cue.text);
            shown.styles.extend(cue.styles.iter().map(|(at, style)| (at.start + count..at.end + count, *style)));
            count += cue.text.chars().count();
        }
        Some((from..to, shown))
    }
}

/// What the samples of a track have in common.
#[derive(Clone, Copy)]
pub struct Look {
    /// The size of the track.
    pub width: u16,
    pub height: u16,
    pub font_size: u8,
}

const WHITE: [u8; 4] = [0xFF; 4];
/// The number of the only font.
const FONT: u16 = 1;

fn boxed(typ: &[u8; 4], content: &[u8]) -> Vec<u8> {
    [&(content.len() as u32 + 8).to_be_bytes(), &typ[..], content].concat()
}

impl Look {
    /// The style of the characters in `range`.
    fn style(&self, range: Range<u16>, face: u8) -> Vec<u8> {
        let numbers = [range.start, range.end, FONT].map(u16::to_be_bytes).concat();
        [&numbers[..], &[face, self.font_size], &WHITE].concat()
    }

    /// The sample entry `tx3g`.
    pub fn entry(&self) -> Vec<u8> {
        let mut content = vec![0, 0, 0, 0, 0, 0, 0, 1]; // the first data reference
        content.extend([0; 4]); // flags: always at the bottom of the picture
        content.extend([1, 0xFF]); // horizontally in the middle, vertically at the bottom
        content.extend([0; 4]); // no background
        content.extend([0, 0, self.height, self.width].map(u16::to_be_bytes).concat());
        content.extend(self.style(0..0, 0));
        let name = b"Sans-Serif";
        let fonts = [&1u16.to_be_bytes()[..], &FONT.to_be_bytes(), &[name.len() as u8], name].concat();
        content.extend(boxed(b"ftab", &fonts));
        boxed(b"tx3g", &content)
    }

    /// A sample. Its text and its styles have to fit into their fields.
    pub fn sample(&self, shown: &Shown) -> R<Vec<u8>> {
        let too_long = |_| unsupported("unsupported_format", "a subtitle is too long for a track");
        let number = |value: usize| u16::try_from(value).map_err(too_long);
        let mut sample = number(shown.text.len())?.to_be_bytes().to_vec();
        sample.extend(shown.text.as_bytes());
        if !shown.styles.is_empty() {
            let mut records = number(shown.styles.len())?.to_be_bytes().to_vec();
            for (at, face) in &shown.styles {
                records.extend(self.style(number(at.start)?..number(at.end)?, *face));
            }
            sample.extend(boxed(b"styl", &records));
        }
        Ok(sample)
    }
}

/// Read a sample back that a [`Look`] has written. `None` if it is not one.
pub fn read_sample(d: &[u8]) -> Option<Shown> {
    let (length, rest) = d.split_first_chunk::<2>()?;
    let (text, rest) = rest.split_at_checked(u16::from_be_bytes(*length) as usize)?;
    let text = String::from_utf8(text.to_vec()).ok()?;
    let mut styles = Vec::new();
    if !rest.is_empty() {
        let records = rest.strip_prefix(&(rest.len() as u32).to_be_bytes())?.strip_prefix(b"styl")?;
        let (count, records) = records.split_first_chunk::<2>()?;
        if records.len() != u16::from_be_bytes(*count) as usize * 12 {
            return None;
        }
        let number = |r: &[u8], at: usize| u16::from_be_bytes([r[at], r[at + 1]]) as usize;
        styles.extend(records.chunks_exact(12).map(|r| (number(r, 0)..number(r, 2), r[6])));
    }
    Some(Shown { text, styles })
}

#[cfg(test)]
#[path = "subtitles_tests.rs"]
mod tests;
