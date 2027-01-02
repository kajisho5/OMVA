//! The part of convert that draws subtitles into pictures: which picture shows which
//! text. Specification: docs/convert-spec.md, §6.5 to §6.8.

use omva::font::Font;
use omva::h264::ColorInfo;
use omva::input::read_file;
use omva::lettering::{Lettering, Overlay, View};
use omva::mux::{Section, Value};
use omva::subtitles::{self, Changes, Cue, Shown, Subtitles};
use omva::{PErr, R};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

/// A text may appear and disappear so many seconds away from the time that the file
/// states. Where no picture begins as near as that, one is divided.
const SHIFT: f64 = 0.05;

/// The file's times of a text are at least so many seconds apart before a picture is
/// divided for them. No part of a picture is shorter than half of that.
const SHORTEST: f64 = 0.012;

/// A picture or a part of one, as it is encoded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shot {
    /// The number of the picture among those that the movie shows.
    pub picture: usize,
    /// When the movie begins and ends to show it, in seconds.
    pub start: f64,
    pub end: f64,
    /// In units of the timescale of the new track.
    pub duration: u32,
    /// Whether no text divides the picture behind it.
    pub is_last: bool,
}

/// What the request names.
pub struct Texts {
    path: String,
    file: Subtitles,
    font: Font,
}

impl Texts {
    pub fn read(path: &str, font: &str, number: usize) -> R<Texts> {
        let font = Font::read(read_file(font)?, number)?;
        Ok(Texts { path: path.to_string(), file: subtitles::parse(&read_file(path)?)?, font })
    }
}

/// The texts, and the pictures that show them.
pub struct Drawing<'a> {
    texts: &'a Texts,
    lettering: Lettering<'a>,
    /// What is shown by which shots. In their order.
    shown: Vec<(Range<usize>, Shown)>,
    /// For each subtitle of the file a shot that shows it at the time that the file
    /// states. `None` if there is none.
    witnesses: Vec<Option<usize>>,
    looked_at: BTreeSet<usize>,
    most_lines: usize,
    shortened: usize,
    divided: usize,
    largest_shift: f64,
}

fn seconds(time: u64) -> f64 {
    time as f64 / 1000.0
}

/// The time that a movie has shown pictures. While there is a pause, it stands still.
/// So each picture begins when the one before ends.
struct ShownTime {
    /// When the pictures begin, and when the last one ends.
    bounds: Vec<f64>,
    /// Those of them where the movie begins, pauses or ends.
    breaks: Vec<f64>,
}

impl ShownTime {
    fn new(shots: &[Shot]) -> ShownTime {
        let mut sum = 0.0;
        let ends = shots.iter().map(|shot| {
            sum += shot.end - shot.start;
            sum
        });
        let bounds: Vec<f64> = [0.0].into_iter().chain(ends).collect();
        let is_paused = |next: usize| shots[next].start - shots[next - 1].end > 1e-6;
        let pauses = (1..shots.len()).filter(|&next| is_paused(next)).map(|next| bounds[next]);
        let breaks = [0.0].into_iter().chain(pauses).chain(bounds.last().copied()).collect();
        ShownTime { bounds, breaks }
    }

    /// For how long pictures have been shown at a time of the movie.
    fn at(&self, shots: &[Shot], time: f64) -> f64 {
        let next = shots.partition_point(|shot| shot.end <= time);
        shots.get(next).map_or(self.bounds[next], |shot| self.bounds[next] + f64::max(time - shot.start, 0.0))
    }

    /// The picture that is shown then.
    fn picture(&self, time: f64) -> usize {
        self.bounds[1..].partition_point(|&end| end <= time)
    }

    /// The start or the end of a picture that is nearest.
    fn nearest(&self, time: f64) -> usize {
        let next = self.bounds.partition_point(|&bound| bound < time).min(self.bounds.len() - 1);
        if next > 0 && time - self.bounds[next - 1] <= self.bounds[next] - time { next - 1 } else { next }
    }
}

/// When a text is shown, in the time that the movie shows pictures.
#[derive(Clone, Copy)]
struct Span {
    start: f64,
    end: f64,
}

impl Span {
    /// The span in which a text appears that the file states for this one. It is not too
    /// short, but no reason to show a text behind a pause in which it has ended, or in
    /// front of one in which it begins.
    fn to_draw(self, time: &ShownTime) -> Span {
        let Span { start, end } = self;
        let first = time.breaks.partition_point(|&at| at <= start) - 1;
        let last = time.breaks.partition_point(|&at| at < end).min(time.breaks.len() - 1);
        let (least, most) = (time.breaks[first], time.breaks[last]);
        let start = start.min(f64::max(most - SHORTEST, least));
        Span { start, end: end.max(start + SHORTEST).min(most) }
    }

    /// Whether the nearest start of a picture could be the same for its start and end.
    fn is_short(&self) -> bool {
        self.end - self.start <= 2.0 * SHIFT
    }

    /// The pictures that show it: from the start of one that is nearest to its start up
    /// to the end that is nearest to its end, but at least one.
    fn pictures(&self, time: &ShownTime) -> Range<usize> {
        let (first, last) = (time.nearest(self.start), time.nearest(self.end));
        if first < last {
            return first..last;
        }
        let middle = time.picture((self.start + self.end) / 2.0).min(time.bounds.len() - 2);
        middle..middle + 1
    }
}

/// Divide the pictures in which a text appears or disappears long after they have
/// begun and long before they end. A short text could begin and end with the same
/// picture, so long ones are divided for it in any case. No part lasts less than half
/// of `SHORTEST`: what changes so shortly after another change does so together with
/// it. A text lasts longer than that, so it still begins before it ends.
///
/// States how many were divided. A unit of `timescale` is 1 ms or less.
fn divide(pictures: Vec<Shot>, timescale: u32, time: &ShownTime, spans: &[Span]) -> (Vec<Shot>, usize) {
    let mut times: Vec<(f64, bool)> = spans.iter().flat_map(|span| [(span.start, span.is_short()), (span.end, span.is_short())]).collect();
    times.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let (mut shots, mut divided) = (Vec::with_capacity(pictures.len()), 0);
    let mut times = times.into_iter().peekable();
    for (picture, bounds) in pictures.into_iter().zip(time.bounds.windows(2)) {
        let (start, end) = (bounds[0], bounds[1]);
        // What is left of the picture, and how much of it is used up.
        let (mut rest, mut used) = (picture, 0);
        while let Some((at, is_short)) = times.next_if(|next| next.0 < end) {
            // Rounding may not count: the middle of a text that is as short as possible is
            // exactly half of that away from its start and its end.
            let is_far = |distance: f64| f64::min(at - start, end - at) > distance - 1e-6;
            let is_needed = is_far(SHIFT) || is_short && end - start > 2.0 * SHIFT && is_far(SHORTEST / 2.0);
            let is_alone = at - start - used as f64 / timescale as f64 > SHORTEST / 2.0 - 1e-6;
            let units = ((at - start) * timescale as f64).round() as u32;
            if is_needed && is_alone && units > used && units < picture.duration {
                let end = picture.start + units as f64 / timescale as f64;
                shots.push(Shot { end, duration: units - used, is_last: false, ..rest });
                rest.start = end;
                used = units;
            }
        }
        rest.duration = picture.duration - used;
        shots.push(rest);
        divided += (used > 0) as usize;
    }
    (shots, divided)
}

impl<'a> Drawing<'a> {
    /// `pictures` are those of the movie. Returns the shots into which they are divided.
    /// A unit of `timescale` is 1 ms or less.
    pub fn new(texts: &'a Texts, view: View, pictures: Vec<Shot>, timescale: u32) -> R<(Drawing<'a>, Vec<Shot>)> {
        let cues = &texts.file.cues;
        let end = pictures.last().map_or(0.0, |picture| picture.end);
        let time = ShownTime::new(&pictures);
        let mut stated = Vec::with_capacity(cues.len());
        for cue in cues {
            let (from, to) = (seconds(cue.start), seconds(cue.end));
            let span = Span { start: time.at(&pictures, from), end: time.at(&pictures, to) };
            // Rounding is no time. The file states whole milliseconds.
            if span.end - span.start < 1e-6 {
                let reason = if from >= end { format!("ends at {end:.3} s") } else { "shows no picture then".to_string() };
                let message = format!(
                    "line {} of the subtitle file: the subtitle is shown from {from:.3} s to {to:.3} s, but the movie {reason}",
                    cue.line
                );
                return Err(PErr::new("invalid_argument", "range_out_of_bounds", message));
            }
            stated.push(span);
        }
        let spans: Vec<Span> = stated.iter().map(|span| span.to_draw(&time)).collect();
        let (shots, divided) = divide(pictures, timescale, &time, &spans);
        let time = ShownTime::new(&shots);
        let ranges = spans.iter().map(|span| span.pictures(&time)).collect::<Vec<_>>();
        let shift = |(span, range): (&Span, &Range<usize>)| {
            f64::max((time.bounds[range.start] - span.start).abs(), (time.bounds[range.end] - span.end).abs())
        };
        let largest_shift = stated.iter().zip(&ranges).map(shift).fold(0.0, f64::max);
        // Only a text that is as short as that can be so far away.
        if largest_shift > 2.0 * SHIFT + SHORTEST + 0.001 {
            let message = format!("a subtitle would be shown {largest_shift:.3} s away from the time in the file");
            return Err(PErr::new("verification_failed", "internal_error", message));
        }
        let place = |(cue, range): (&Cue, &Range<usize>)| Cue { start: range.start as u64, end: range.end as u64, ..cue.clone() };
        let mut placed: Vec<Cue> = cues.iter().zip(&ranges).map(place).collect();
        // A short one can be shown by the picture in front of the one with which another
        // begins that is a little earlier in the file.
        placed.sort_by_key(|cue| cue.start);
        let changes = Changes::new(&placed, shots.len() as u64).filter(|(_, shown)| !shown.text.is_empty());
        let shown: Vec<_> = changes.map(|(range, shown)| (range.start as usize..range.end as usize, shown)).collect();

        let lettering = Lettering::new(&texts.font, view);
        lettering.check(cues.iter().map(|cue| (cue.text.as_str(), cue.line)))?;
        let mut most_lines = 0;
        for (range, shown) in &shown {
            let lines = lettering.count_lines(shown)?.ok_or_else(|| {
                let is_shown = |cue: &&Cue| (cue.start..cue.end).contains(&(range.start as u64));
                let line = placed.iter().rev().find(is_shown).map_or(0, |cue| cue.line);
                let message = format!("line {line} of the subtitle file: the text, with others that are shown then, is higher than the picture allows");
                PErr::new("invalid_argument", "text_too_long", message)
            })?;
            most_lines = most_lines.max(lines);
        }

        let shortened = cues.iter().filter(|cue| seconds(cue.end) > end).count();
        let (witnesses, looked_at) = (Vec::new(), BTreeSet::new());
        let mut drawing = Drawing { texts, lettering, shown, witnesses, looked_at, most_lines, shortened, divided, largest_shift };
        drawing.witnesses = cues.iter().zip(&stated).map(|(cue, span)| drawing.witness(cue, span, &time)).collect();
        drawing.looked_at = drawing.witnesses.iter().flatten().copied().collect();
        Ok((drawing, shots))
    }

    /// The text of a shot.
    fn text(&self, shot: usize) -> Option<&(Range<usize>, Shown)> {
        let next = self.shown.partition_point(|(range, _)| range.end <= shot);
        self.shown.get(next).filter(|(range, _)| range.contains(&shot))
    }

    /// The shot in the middle of the time that the file states for a subtitle, or the one
    /// before or behind it that is as near as a text may be away, if it shows the text.
    /// Behind a pause it is too late, however near, if the text has ended by then.
    fn witness(&self, cue: &Cue, span: &Span, time: &ShownTime) -> Option<usize> {
        let middle = (span.start + span.end) / 2.0;
        let at = time.picture(middle);
        [Some(at), at.checked_sub(1), Some(at + 1)].into_iter().flatten().find(|&shot| {
            let Some(&[start, end]) = time.bounds[shot.min(time.bounds.len())..].first_chunk() else { return false };
            // What lies between this shot and the one in the middle.
            let bound = time.bounds[shot.max(at)];
            let is_across = span.start < bound && bound < span.end;
            let is_near = start - SHIFT <= middle && middle <= end + SHIFT && (shot == at || is_across || !time.breaks.contains(&bound));
            is_near && self.text(shot).is_some_and(|(_, shown)| shown.text.contains(&cue.text))
        })
    }

    pub fn pen(&self, width: u32, color: ColorInfo) -> Pen<'_> {
        Pen { drawing: self, width: width as usize, color, overlay: None, contrasts: BTreeMap::new() }
    }

    /// How many subtitles the file has, and how many of them can be seen in the pictures
    /// of `seen`: those whose letters are as much brighter than what is around them as
    /// they were drawn, and not as much as without them.
    pub fn count_visible(&self, drawn: &Contrasts, seen: &BTreeMap<usize, f64>) -> (usize, usize) {
        let is_visible = |shot: &usize| {
            drawn.get(shot).zip(seen.get(shot)).is_some_and(|(&drawn, &is)| is_as_drawn(drawn, is))
        };
        (self.witnesses.len(), self.witnesses.iter().flatten().filter(|shot| is_visible(shot)).count())
    }

    /// The line of the first subtitle that this shot shows for the check.
    fn line(&self, shot: usize) -> usize {
        let number = self.witnesses.iter().position(|&witness| witness == Some(shot));
        number.map_or(0, |number| self.texts.file.cues[number].line)
    }

    /// The contrast of a decoded picture, if it is one that shows that a subtitle is seen.
    pub fn look(&self, pen: &mut Pen, shot: usize, luma: &[u8]) -> R<Option<f64>> {
        if !self.looked_at.contains(&shot) {
            return Ok(None);
        }
        let width = pen.width;
        Ok(pen.overlay(shot)?.map(|overlay| overlay.contrast(luma, width)))
    }

    pub fn section(&self) -> Section {
        let Subtitles { syntax, cues, left_out, markup_removed } = &self.texts.file;
        let count = |count: usize| Value::from(count as u64);
        Section {
            name: "drawn_subtitles",
            element: "drawn_subtitles",
            fields: vec![
                ("path", self.texts.path.as_str().into()),
                ("syntax", (*syntax).into()),
                ("cues", count(cues.len())),
                ("left_out", count(*left_out)),
                ("shortened", count(self.shortened)),
                ("markup_removed", count(*markup_removed)),
                ("font", self.texts.font.name.as_deref().map_or(Value::Nothing, Value::from)),
                ("fonts", count(self.texts.font.fonts)),
                ("font_size", Value::Plain(format!("{:.1}", self.lettering.size))),
                ("most_lines", count(self.most_lines)),
                ("pictures", count(self.shown.iter().map(|(range, _)| range.len()).sum())),
                ("divided", count(self.divided)),
                ("largest_shift_ms", Value::Plain(format!("{:.1}", 1000.0 * self.largest_shift))),
            ],
            row_per_field: false,
        }
    }
}

/// For shots, how much brighter the letters are than what is around them: before the
/// text was drawn, and after that.
pub type Contrasts = BTreeMap<usize, (f64, f64)>;

/// Whether letters are as much brighter than what is around them as they were drawn,
/// and not as much as without them. Encoding may take half of what drawing has changed.
fn is_as_drawn((before, after): (f64, f64), is: f64) -> bool {
    (is - after).abs() <= f64::max((after - before).abs() / 2.0, 10.0)
}

/// Draws one text after the other.
pub struct Pen<'a> {
    drawing: &'a Drawing<'a>,
    width: usize,
    color: ColorInfo,
    /// The last text, with the first shot that shows it.
    overlay: Option<(usize, Arc<Overlay>)>,
    pub contrasts: Contrasts,
}

/// A shot in which the last check looks for the letters.
pub struct Witness {
    overlay: Arc<Overlay>,
    width: usize,
    line: usize,
    /// The contrast of the letters before and after they were drawn.
    drawn: (f64, f64),
}

impl Witness {
    /// Whether the letters are still there after encoding. `luma` is what a decoder
    /// shows. It is an error if they are not. `how` says how it was encoded, and what can be
    /// done about it.
    pub fn judge(&self, luma: &[u8], how: impl FnOnce() -> [String; 2]) -> R<()> {
        let is = self.overlay.contrast(luma, self.width);
        if is_as_drawn(self.drawn, is) {
            return Ok(());
        }
        let [how, advice] = how();
        let message = format!(
            "the subtitle in line {} cannot be read {how}: the letters were {:.0} steps brighter than what is around them, and are {is:.0} after encoding; {advice}",
            self.line, self.drawn.1
        );
        Err(PErr::new("verification_failed", "target_unreachable", message))
    }
}

impl Pen<'_> {
    fn overlay(&mut self, shot: usize) -> R<Option<Arc<Overlay>>> {
        let Some((range, shown)) = self.drawing.text(shot) else { return Ok(None) };
        if self.overlay.as_ref().is_none_or(|overlay| overlay.0 != range.start) {
            let overlay = self.drawing.lettering.draw(shown, self.color.chroma_location.unwrap_or(0))?;
            self.overlay = Some((range.start, Arc::new(overlay)));
        }
        Ok(self.overlay.as_ref().map(|overlay| overlay.1.clone()))
    }

    /// Draw the text of a shot into its picture. Returns what can judge the encoded
    /// picture, if the last check looks at this shot.
    pub fn draw(&mut self, shot: usize, planes: &mut [Vec<u8>; 3]) -> R<Option<Witness>> {
        let (width, color) = (self.width, self.color);
        let Some(overlay) = self.overlay(shot)? else { return Ok(None) };
        if !self.drawing.looked_at.contains(&shot) {
            overlay.put(planes, width, color.full_range);
            return Ok(None);
        }
        let before = overlay.contrast(&planes[0], width);
        overlay.put(planes, width, color.full_range);
        let drawn = (before, overlay.contrast(&planes[0], width));
        self.contrasts.insert(shot, drawn);
        Ok(Some(Witness { overlay, width, line: self.drawing.line(shot), drawn }))
    }
}

#[cfg(test)]
#[path = "test_files.rs"]
#[allow(dead_code)]
mod test_files;

#[cfg(test)]
mod tests {
    use super::*;

    /// Pictures of so many milliseconds each, and pauses of so many if they are negative.
    fn pictures(times: &[i32]) -> Vec<Shot> {
        let mut now = 0.0;
        let mut pictures = Vec::new();
        for &time in times {
            let start = now;
            now += time.abs() as f64 / 1000.0;
            if time > 0 {
                pictures.push(Shot { picture: pictures.len(), start, end: now, duration: time as u32, is_last: true });
            }
        }
        pictures
    }

    fn milliseconds(span: Span) -> (i64, i64) {
        ((1000.0 * span.start).round() as i64, (1000.0 * span.end).round() as i64)
    }

    #[test]
    fn a_text_is_not_too_short_and_stays_between_pauses() {
        // Two pauses. The time that pictures are shown goes on from 200 to 208 between them.
        let shots = pictures(&[100, 100, -500, 8, -500, 100, 100]);
        let time = ShownTime::new(&shots);
        for ((start, end), expected) in [
            ((20, 60), (20, 60)),
            ((20, 25), (20, 32)),
            // In front of the pause there are only 3 ms for it.
            ((197, 600), (188, 200)),
            // It goes on behind the pause, for 8 ms at most.
            ((197, 703), (196, 208)),
            ((150, 1300), (150, 300)),
            // The part between the pauses is shorter than a text should be.
            ((702, 900), (200, 208)),
            ((600, 1000), (200, 208)),
            // Behind the last pause, and at the end of the movie.
            ((1000, 1210), (208, 220)),
            ((1405, 2000), (396, 408)),
        ] {
            let at = |time_: i32| time.at(&shots, time_ as f64 / 1000.0);
            let drawn = Span { start: at(start), end: at(end) }.to_draw(&time);
            assert_eq!(milliseconds(drawn), expected, "{start} to {end}");
        }
    }

    #[test]
    fn pictures_are_divided_only_where_it_is_needed() {
        for (times, (start, end), expected) in [
            // Less than 50 ms to the start and to the end of a picture.
            (&[40, 40, 40][..], (55, 70), &[40, 40, 40][..]),
            (&[90, 90], (45, 135), &[90, 90]),
            (&[1000], (300, 700), &[300, 400, 300]),
            // The start is near enough to that of the picture, the end is not.
            (&[1000], (40, 700), &[700, 300]),
            // A short text could begin and end with it.
            (&[1000], (40, 60), &[40, 20, 940]),
            (&[1000], (4, 60), &[60, 940]),
            // But not if the picture itself is short.
            (&[90], (40, 60), &[90]),
        ] {
            let shots = pictures(times);
            let time = ShownTime::new(&shots);
            let span = Span { start: start as f64 / 1000.0, end: end as f64 / 1000.0 };
            let (divided, count) = divide(shots.clone(), 1000, &time, &[span]);
            assert_eq!(divided.iter().map(|shot| shot.duration).collect::<Vec<_>>(), expected, "{start} to {end}");
            assert_eq!(count, (divided.len() > shots.len()) as usize);
            assert!(divided.windows(2).all(|two| two[0].end == two[1].start));
            assert_eq!(divided.iter().filter(|shot| shot.is_last).count(), shots.len());
        }
    }

    /// The last check of a run, with drawings that are wrong.
    #[test]
    fn a_text_that_is_missing_or_in_a_wrong_picture_is_noticed() {
        const VIEW: View = View { stored: (320, 180), shown: (320.0, 180.0), is_turned: false, is_mirrored: (false, false) };
        let file = subtitles::parse(b"1\n00:00:00,170 --> 00:00:00,600\nL\n\n2\n00:00:00,710 --> 00:00:00,890\nl\n").unwrap();
        let texts = Texts { path: String::new(), file, font: Font::read(test_files::font().file(), 1).unwrap() };
        // The first text ends in a pause, the second one begins behind it.
        let movie = pictures(&[40, 40, 40, 40, 40, -500, 40, 40, 40, 40, 40]);
        let (mut drawing, shots) = Drawing::new(&texts, VIEW, movie.clone(), 1000).unwrap();
        assert_eq!((shots, drawing.shown.iter().map(|text| text.0.clone()).collect::<Vec<_>>()), (movie.clone(), vec![4..5, 5..10]));
        assert_eq!(drawing.witnesses, [Some(4), Some(7)]);

        let mut pen = drawing.pen(320, ColorInfo::default());
        let mut seen = BTreeMap::new();
        for shot in 0..10 {
            let mut planes = [vec![90; 320 * 180], vec![128; 160 * 90], vec![128; 160 * 90]];
            pen.draw(shot, &mut planes).unwrap();
            assert_eq!(planes[0].iter().all(|&sample| sample == 90), shot < 4, "{shot}");
            seen.extend(drawing.look(&mut pen, shot, &planes[0]).unwrap().map(|contrast| (shot, contrast)));
        }
        let drawn = std::mem::take(&mut pen.contrasts);
        let (before, after) = drawn[&4];
        assert!(before == 0.0 && after > 100.0 && seen.keys().eq([&4, &7]));
        assert_eq!(drawing.count_visible(&drawn, &seen), (2, 2));
        for (contrast, count) in [(after - 9.0, 2), (0.6 * after, 2), (0.4 * after, 1), (before, 1), (-after, 1)] {
            seen.insert(4, contrast);
            assert_eq!(drawing.count_visible(&drawn, &seen), (2, count), "{contrast}");
        }
        seen.remove(&4);
        assert_eq!(drawing.count_visible(&drawn, &seen), (2, 1));

        // The picture behind the pause is only 10 ms away if the pause does not count.
        let (time, span) = (ShownTime::new(&movie), Span { start: 0.17, end: 0.2 });
        assert_eq!(drawing.witness(&texts.file.cues[0], &span, &time), Some(4));
        drawing.shown = vec![(5..6, drawing.shown[0].1.clone())];
        assert_eq!(drawing.witness(&texts.file.cues[0], &span, &time), None);
        drawing.shown[0].0 = 3..4;
        assert_eq!(drawing.witness(&texts.file.cues[0], &span, &time), Some(3));
        drawing.shown[0].0 = 1..2;
        assert_eq!(drawing.witness(&texts.file.cues[0], &span, &time), None);
    }

    /// Any pictures, any pauses and any texts: each is shown once, by neighbours, as near
    /// to its time as promised, and on its side of a pause.
    #[test]
    fn every_text_is_shown_at_its_time() {
        const VIEW: View = View { stored: (320, 180), shown: (320.0, 180.0), is_turned: false, is_mirrored: (false, false) };
        let font = || Font::read(test_files::font().file(), 1).unwrap();
        let mut random = test_files::Random(3);
        let (mut divided, mut shorts, mut refused) = (0, 0, 0);
        for number in 0..4000 {
            let long: &[i32] = random.one_of(&[&[33, 42][..], &[83], &[5, 16, 33, 100, 125], &[700, 33], &[10_000, 3000, 104]]);
            let times: Vec<i32> = (0..1 + random.below(20)).map(|_| random.one_of(long) * random.one_of(&[1, 1, 1, 1, -1])).collect();
            let movie = pictures(&times);
            let Some(end) = movie.last().map(|shot| (1000.0 * shot.end).round() as u64) else { continue };
            let mut cues: Vec<Cue> = Vec::new();
            for _ in 0..1 + random.below(7) {
                let start = match cues.last() {
                    // Right behind another one, at the same time, or anywhere.
                    Some(last) if random.below(3) > 0 => random.one_of(&[last.end, last.end + 1, last.start, last.start + 1, last.start + 40]),
                    _ => random.below(end),
                };
                let length = 1 + random.one_of(&[1, 10, 100, 1000, 10_000]).min(random.below(10_000));
                let name = (0..4).map(|bit| if cues.len() >> bit & 1 == 1 { 'L' } else { 'l' }).collect();
                cues.push(Cue { start, end: start + length, text: name, styles: Vec::new(), line: 7 });
            }
            cues.sort_by_key(|cue| cue.start);
            let file = Subtitles { syntax: "subrip", cues: cues.clone(), left_out: 0, markup_removed: 0 };
            let texts = Texts { path: String::new(), file, font: font() };
            let (drawing, shots) = match Drawing::new(&texts, VIEW, movie.clone(), 1000) {
                Ok(made) => made,
                Err(error) => {
                    assert_eq!(error.code, "range_out_of_bounds", "{}", error.message);
                    refused += 1;
                    continue;
                }
            };
            divided += drawing.divided;
            assert!(drawing.witnesses.iter().all(Option::is_some), "{number}: {:?} for {cues:?} in {:?} of {shots:?}", drawing.witnesses, drawing.shown);
            assert_eq!(shots.iter().map(|shot| shot.duration).sum::<u32>(), movie.iter().map(|shot| shot.duration).sum());
            for (i, shot) in shots.iter().enumerate() {
                let is_part = !shot.is_last || i > 0 && !shots[i - 1].is_last;
                assert!(shot.duration >= if is_part { 5 } else { 1 }, "{number}: {shots:?}");
            }

            let time = ShownTime::new(&shots);
            for cue in &cues {
                let shown = |shot: &usize| drawing.text(*shot).is_some_and(|text| text.1.text.lines().any(|line| line == cue.text));
                let with: Vec<usize> = (0..shots.len()).filter(shown).collect();
                let what = format!("{number}: {cue:?} of {cues:?} in {with:?} of {shots:?}");
                assert!(!with.is_empty() && with[with.len() - 1] - with[0] == with.len() - 1, "{what}");
                let (from, to) = (time.at(&shots, seconds(cue.start)), time.at(&shots, seconds(cue.end)));
                let (start, end) = (time.bounds[with[0]], time.bounds[with[with.len() - 1] + 1]);
                let is_short = to - from <= 0.1;
                shorts += is_short as usize;
                // A short one can be shown by the picture in which it lies instead.
                let most = if is_short { 0.0505 + SHORTEST } else { 0.0505 };
                let is_near = (start - from).abs() <= most && (end - to).abs() <= most;
                let is_one = is_short && with.len() == 1 && end - start <= 0.1005 && start <= to + SHORTEST && end >= from - SHORTEST;
                assert!(is_near || is_one, "{what}: {start} to {end}, not {from} to {to}");
                assert!(!time.breaks.iter().any(|&at| start < at && at < end && (to <= at || from >= at)), "{what}");
                let is_whole = with.iter().all(|&i| shots[i].is_last && (i == 0 || shots[i - 1].is_last));
                assert!(end - start >= 0.0049 || is_whole, "{what}: {start} to {end}");
            }
        }
        assert!(divided > 1000 && shorts > 1000 && refused > 100, "{divided}, {shorts}, {refused}");
    }

    /// Letters that coarse encoding has washed out are an error, not a success.
    #[test]
    fn letters_must_be_there_after_encoding() {
        const VIEW: View = View { stored: (320, 180), shown: (320.0, 180.0), is_turned: false, is_mirrored: (false, false) };
        let file = subtitles::parse(b"1\n00:00:00,000 --> 00:00:01,000\nL\n").unwrap();
        let texts = Texts { path: String::new(), file, font: Font::read(test_files::font().file(), 1).unwrap() };
        let (drawing, _) = Drawing::new(&texts, VIEW, pictures(&[1000]), 1000).unwrap();
        let mut pen = drawing.pen(320, ColorInfo::default());
        let mut planes = [vec![90; 320 * 180], vec![128; 160 * 90], vec![128; 160 * 90]];
        let witness = pen.draw(0, &mut planes).unwrap().unwrap();
        let washed = |part: i32| -> Vec<u8> { planes[0].iter().map(|&sample| (90 + (sample as i32 - 90) * part / 100) as u8).collect() };
        let how = || ["with --qp 51".to_string(), "a smaller --qp keeps more".to_string()];
        assert!(witness.judge(&washed(100), how).is_ok() && witness.judge(&washed(55), how).is_ok());
        let error = witness.judge(&washed(40), how).unwrap_err();
        assert!(error.code == "target_unreachable" && error.message.starts_with("the subtitle in line 2 cannot be read with --qp 51: ") && error.message.ends_with("keeps more"), "{}", error.message);
    }
}
