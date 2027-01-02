//! The exit verification: the written file is opened like any other file and
//! compared with the inputs. From the writer it takes only the digests of the
//! samples that were copied and the names of the boxes that were left out.

use super::boxes::{composition_range, contents, copied_singly, file_type, is_layout, is_outdated, is_quicktime, is_rewritten};
use super::boxes::{is_sample_table, marks, marks_box, moved_marks, movie_timescales, own_roll, refers_to_output, states_start};
use super::boxes::{stretches, Header};
use super::{entries, is_fine, length, read_samples, Digest, Names, Part, Plan, Stream, Written};
use crate::chapters::{self, Mark};
use crate::edit_list::{Edit, NORMAL_RATE};
use crate::movie::{body, find, name, text, u32_at, u64_at, Clock, Group, Movie, Run, Runs, Shown, Timeline, Track};
use crate::{json_escape, BoxFull, PErr, R};
use std::collections::{HashMap, HashSet};

/// Durations can differ by this many seconds.
const TOLERANCE: f64 = 0.05;

/// One comparison of the written file with what it was to contain.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub name: String,
    pub expected: String,
    pub actual: String,
    pub ok: bool,
}

struct Checks {
    names: Names,
    list: Vec<Check>,
}

impl Checks {
    fn same(&mut self, name: String, expected: impl ToString, actual: impl ToString) {
        let (expected, actual) = (expected.to_string(), actual.to_string());
        let ok = expected == actual;
        self.list.push(Check { name, expected, actual, ok });
    }

    fn close(&mut self, name: String, expected: f64, actual: f64) {
        let ok = (expected - actual).abs() <= TOLERANCE;
        self.list.push(Check { name, expected: format!("{expected:.6}"), actual: format!("{actual:.6}"), ok });
    }

    /// The name of a check of one track.
    fn name(&self, track: usize, what: &str) -> String {
        match self.names {
            Names::Indexed => format!("stream[{track}].{what}"),
            // What concerns the samples is named after the track.
            Names::Numbered => match what {
                "samples" => format!("track{track}.sample_count"),
                "payload_digest" | "sample_table" | "presentation" | "sample_entries" => {
                    format!("track{track}.{what}")
                }
                _ => format!("stream{track}.{what}"),
            },
        }
    }
}

fn mismatch(message: String) -> PErr {
    PErr::new("verification_failed", "mismatch", message)
}

/// The result of reading the output. The inputs were read before, so what cannot be read
/// is the output.
pub(super) fn readable<T>(result: R<T>) -> R<T> {
    result.map_err(|e| match e.category.as_str() {
        "io_error" | "verification_failed" => e,
        _ => mismatch(format!("the written file cannot be read: {}", e.message)),
    })
}

/// Compare the file `output`, of which `size` bytes were written, with the
/// inputs of `plan`. `digests` are those of the copied samples of each track,
/// `dropped` the paths of the boxes of the first input that were left out.
pub(super) fn verify(plan: &Plan, output: &Movie, size: u64, digests: &[String], dropped: &[String]) -> R<Written> {
    readable(compare(plan, output, size, digests, dropped))
}

fn compare(plan: &Plan, output: &Movie, size: u64, digests: &[String], dropped: &[String]) -> R<Written> {
    let clock = Clock::new(plan.inputs.iter().chain([output]).flat_map(|m| m.timescales()));
    let mut checks = Checks { names: plan.names, list: Vec::new() };

    checks.same("stream_count".to_string(), plan.tracks.len(), output.tracks.len());
    let mut streams = Vec::new();
    let mut end = 0;
    for (index, track) in output.tracks.iter().enumerate().take(plan.tracks.len()) {
        let mut line = output.timeline(index, clock);
        if let (Some(edits), false) = (track.edits.as_deref(), plan.is_verbatim()) {
            // Not every player shows a picture that appears when the last edit
            // ends.
            let length: i128 = edits.iter().map(|e| clock.ticks(e.segment_duration as i64, output.timescale)).sum();
            line.clip(0, length, false);
        }
        end = end.max(check_track(plan, output, index, &line, &digests[index], &mut checks)?);
        streams.push(Stream {
            codec: track.codec.clone(),
            kind: track.kind,
            samples: track.samples.count(),
            duration: clock.seconds(line.played()),
        });
    }
    checks.close("format.duration".to_string(), clock.seconds(end), clock.seconds(length(output, clock)));

    let (expected, actual) = header_times(plan, output, clock)?;
    checks.same("header_times".to_string(), expected, actual);
    let (expected, actual) = box_versions(plan, output)?;
    checks.same("box_versions".to_string(), expected, actual);
    let negative = output.tracks.iter().any(|t| t.samples.shifts().runs().iter().any(|r| r.1 < 0));
    let written = output.boxes.iter().find(|b| &b.typ == b"ftyp").map(|b| output.read_box(b)).transpose()?;
    let written = written.unwrap_or_default();
    checks.same("file_type".to_string(), brands(&file_type(plan, negative)?), brands(&written));
    if !plan.whole && moved_marks(plan).is_some() {
        let (expected, actual) = compare_marks(plan, output);
        checks.same("chapter_marks".to_string(), expected, actual);
    }
    let boxes = compare_boxes(plan, output, dropped)?;
    checks.same("carried_boxes".to_string(), boxes.expected, boxes.actual);

    let copied = plan.tracks.iter().flatten().map(|p| plan.source(p).samples.bytes(p.samples.clone()));
    checks.same("mdat_payload_size".to_string(), copied.sum::<u64>(), output.media_bytes());
    let faststart = if plan.names == Names::Indexed { "output.faststart" } else { "faststart" };
    checks.same(faststart.to_string(), plan.faststart, output.faststart());
    checks.same("output_size".to_string(), size, output.len);

    let checks = passed(checks.list)?;
    Ok(Written { size, streams, checks, not_carried_over: boxes.missing })
}

/// The checks if all of them have passed, and an error with the others if not.
pub fn passed(checks: Vec<Check>) -> R<Vec<Check>> {
    let failed: Vec<&Check> = checks.iter().filter(|c| !c.ok).collect();
    if !failed.is_empty() {
        let names: Vec<&str> = failed.iter().map(|c| c.name.as_str()).collect();
        let details = failed.iter().map(|c| {
            let [name, expected, actual] = [&c.name, &c.expected, &c.actual].map(|s| json_escape(s));
            format!("{{\"name\":\"{name}\",\"expected\":\"{expected}\",\"actual\":\"{actual}\"}}")
        });
        return Err(PErr {
            details: Some(format!("{{\"failed_checks\":[{}]}}", details.collect::<Vec<_>>().join(","))),
            ..mismatch(format!("verification checks failed: {}", names.join(", ")))
        });
    }
    Ok(checks)
}

// ===================== Tracks =====================

/// Whether nothing states which layer of MPEG audio this track has. Only the frames do, and it
/// has none if the sound of the source is over where a part begins.
pub fn lacks_layer(source: &str, track: &Track) -> bool {
    track.samples.count() == 0 && matches!(source, "mp1" | "mp2" | "mp3") && matches!(track.codec.as_str(), "mp4a.69" | "mp4a.6b")
}

/// Check the track `index`. Returns when it is to end.
fn check_track(
    plan: &Plan,
    output: &Movie,
    index: usize,
    line: &Timeline,
    digest: &str,
    checks: &mut Checks,
) -> R<i128> {
    let parts = &plan.tracks[index];
    let source = plan.source(&parts[0]);
    let track = &output.tracks[index];
    let optional = |value: Option<u32>| value.map(|v| v.to_string()).unwrap_or_default();
    checks.same(checks.name(index, "codec_type"), source.kind, track.kind);
    // The check of the entries below compares what the file states.
    let as_stated = if lacks_layer(&source.codec, track) { track } else { source };
    checks.same(checks.name(index, "codec_name"), &as_stated.codec, &track.codec);
    if source.kind == "video" {
        checks.same(checks.name(index, "width"), optional(source.width), optional(track.width));
        checks.same(checks.name(index, "height"), optional(source.height), optional(track.height));
    }
    if source.kind == "audio" {
        checks.same(checks.name(index, "sample_rate"), optional(as_stated.sample_rate), optional(track.sample_rate));
        checks.same(checks.name(index, "channels"), optional(as_stated.channels), optional(track.channels));
    }

    let count: usize = parts.iter().map(|p| p.samples.len()).sum();
    checks.same(checks.name(index, "samples"), count, track.samples.count());
    let mut read = Digest::new();
    let written = track.samples.count();
    read_samples(output, &mut track.samples.places(0..written), written, &mut read, None, |_| Ok(()))?;
    checks.same(checks.name(index, "payload_digest"), digest, read.finish());
    let (expected, mut actual) = compare_samples(plan, parts, track);
    if !plan.is_verbatim() && !is_range_right(output, track) {
        actual += ", with a different cslg";
    }
    checks.same(checks.name(index, "sample_table"), expected, actual);

    let played = compare_presentation(plan, parts, output, index, line);
    checks.same(checks.name(index, "presentation"), played.expected, played.actual);
    let (expected, actual) = (line.clock().seconds(played.duration), line.clock().seconds(line.played()));
    checks.close(checks.name(index, "duration"), expected, actual);

    let digest = |bytes: &[u8]| {
        let mut digest = Digest::new();
        digest.update(bytes);
        digest.finish()
    };
    let actual = match entries::fits(plan, parts, (output, index)) {
        true => digest(entries::stated(output, index)),
        false => "sample entries that do not fit an input".to_string(),
    };
    let expected = digest(&entries::merged(plan, parts, &track.samples));
    checks.same(checks.name(index, "sample_entries"), expected, actual);
    if let Some(first) = parts.iter().find(|p| !p.samples.is_empty()) {
        if source.kind == "video" && plan.names == Names::Indexed {
            let expected = plan.source(first).samples.sync_points().contains(first.samples.start);
            let actual = track.samples.syncs().from(0).next().unwrap_or(false);
            checks.same(checks.name(index, "starts_with_keyframe"), expected, actual);
        }
    }
    Ok(played.end)
}

/// Compare what the tables state about each sample with the inputs. Returns
/// the number of samples, and the number of those that are alike in front of
/// the first difference, with its kind.
fn compare_samples(plan: &Plan, parts: &[Part], track: &Track) -> (String, String) {
    let written = &track.samples;
    let numbers = written.entries();
    // The writer can add a constant to all composition offsets.
    let first = parts.iter().find(|p| !p.samples.is_empty());
    let first = first.and_then(|p| plan.source(p).samples.shifts().from(p.samples.start).next());
    let delay = match (written.shifts().from(0).next(), first) {
        (Some(actual), Some(stated)) if !plan.is_verbatim() => (actual as i64 - stated as i64).max(0),
        _ => 0,
    };

    let has_own_roll = own_roll(plan, parts).is_some();
    let mut difference: Option<(usize, String)> = None;
    let mut base = 0;
    for part in parts {
        let source = &plan.source(part).samples;
        let (from, count) = (part.samples.start, part.samples.len());
        let mut note = |at: Option<usize>, what: &str| {
            if let Some(at) = at.map(|at| base + at) {
                if difference.as_ref().map_or(true, |d| at < d.0) {
                    difference = Some((at, what.to_string()));
                }
            }
        };
        note(written.sizes().difference(base, source.sizes(), from, count, |a, b| a == b), "size");
        // The first and the last subtitle of a part can be shown for a shorter
        // time than in the input. The comparison of the presentation checks for
        // how long.
        let is_trimmed = !plan.whole && plan.source(part).is_divisible();
        if let Some(last) = count.checked_sub(1) {
            let (a, b) = (written.durations(), source.durations());
            let first = (is_trimmed && last > 0) as usize;
            note(a.difference(base, b, from, first, |a, b| a <= b), "duration");
            note(a.difference(base + first, b, from + first, last - first, |a, b| a == b).map(|at| at + first), "duration");
            // The last sample of a part can last longer than in the input. If
            // everything is copied, only a last picture without a duration is a
            // reason for that.
            let is_open = !plan.is_verbatim() && plan.source(part).ends_with_moment(part.samples.clone());
            let longer = |a, b| if plan.whole && !is_open { a == b } else { is_trimmed || a >= b };
            note(a.difference(base + last, b, from + last, 1, longer).map(|_| last), "duration");
        }
        let shifted = |a: i32, b: i32| a as i64 - b as i64 == delay;
        note(written.shifts().difference(base, source.shifts(), from, count, shifted), "composition offset");
        note(written.syncs().difference(base, source.syncs(), from, count, |a, b| a == b), "sync flag");
        let (a, b) = (written.dependencies(), source.dependencies());
        note(a.difference(base, b, from, count, |a, b| a == b), "dependency");
        note(numbers.difference(base, &source.entries(), from, count, |a, b| a == b), "sample entry");
        for group in &track.groups {
            let same = plan.source(part).groups.iter().find(|g| (g.typ, g.parameter) == (group.typ, group.parameter));
            // The only description that the writer adds applies to all samples.
            let is_own = has_own_roll && &group.typ == b"roll";
            let mut all = Runs::default();
            all.push(count as u32, is_own as u32);
            let (stated, at) = same.filter(|_| !is_own).map_or((&all, 0), |g| (&g.descriptions, from));
            let at = group.descriptions.difference(base, stated, at, count, |a, b| a == b);
            note(at, &format!("sample group {}", text(&group.typ)));
        }
        base += count;
    }
    let actual = match difference {
        Some((at, what)) => format!("{at}, then a different {what}"),
        None => written.count().to_string(),
    };
    (base.to_string(), actual)
}

/// Whether `cslg`, if the track has it, states the range of the composition
/// offsets and times of its samples.
fn is_range_right(movie: &Movie, track: &Track) -> bool {
    let Some(b) = find(&track.stbl, b"cslg") else { return true };
    let d = body(&movie.moov, b);
    let values = composition_range(&track.samples);
    let wide = values.iter().any(|&v| i32::try_from(v).is_err());
    let field = |i: usize| match wide {
        true => u64_at(d, 4 + 8 * i).map(|v| v as i64),
        false => u32_at(d, 4 + 4 * i).map(|v| v as i32 as i64),
    };
    u32_at(d, 0) == Some((wide as u32) << 24) && values.iter().enumerate().all(|(i, &v)| field(i) == Some(v))
}

struct Presentation {
    expected: String,
    actual: String,
    /// For how long the track is to play something, and until when.
    duration: i128,
    end: i128,
}

/// Compare when each sample is shown. Returns the number of samples that are
/// to be shown, and the number of those that are shown alike in front of the
/// first difference, with its description.
fn compare_presentation(plan: &Plan, parts: &[Part], output: &Movie, index: usize, line: &Timeline) -> Presentation {
    let clock = line.clock();
    let unit = |timescale: u32| -(-clock.rate).div_euclid(timescale as i128);
    let timescale = plan.source(&parts[0]).timescale;
    let (mut edge, mut inside, mut duration, mut base) = (0, 0, 0, 0);
    let (mut lines, mut pieces) = (Vec::new(), Vec::<(i128, i128)>::new());
    let mut origin = 0;
    for part in parts {
        let source = &plan.source(part).samples;
        let time = |t| clock.convert(t, plan.clock);
        let (to, shift) = (time(part.to), time(part.at) - time(part.from));
        let input = plan.line(part, clock);
        // The last picture stays until the next part begins.
        let last = source.extent(part.samples.clone()).map(|e| e.last);
        let time = |s: Shown| source.extent(s.sample..s.sample + 1).map(|e| e.first);
        let stays = part.hold && input.last().is_some_and(|shown| time(shown) == last);
        let stop = stays.then_some(to);
        for (number, piece) in input.pieces.iter().enumerate() {
            let end = stop.filter(|_| number + 1 == input.pieces.len()).unwrap_or(piece.end);
            let (start, end) = (piece.start + shift, end + shift);
            if ![start, end].iter().all(|&t| clock.is_whole(t, output.timescale)) {
                edge = unit(output.timescale);
            }
            // The edit list does not state a piece that goes on with the media
            // of the one in front of it. That one can end inside a unit.
            let before = std::mem::replace(&mut origin, start - piece.media);
            let goes_on = pieces.last().is_some_and(|p| p.1 == start) && is_fine(timescale);
            if !clock.is_whole(piece.media, timescale) || goes_on && !clock.is_whole(origin - before, timescale) {
                inside = unit(timescale) / 2 + 1;
            }
            pieces.push((start, end));
        }
        duration += input.played() + stop.map_or(0, |stop| stop - input.end());
        lines.push((input, stop, shift, base as i128 - part.samples.start as i128));
        base += part.samples.len();
    }
    // The timeline contains neither the speed at which the edits play the
    // media nor edits that lie behind its end.
    let edits = output.tracks[index].edits.as_deref().unwrap_or_default();
    let written = &output.tracks[index].samples;
    let media = written.extent(0..written.count()).map_or(0..=0, |e| e.first..=e.end);
    let as_planned = match plan.is_verbatim() {
        true => edits == plan.source(&parts[0]).edits.as_deref().unwrap_or_default(),
        false => {
            let is_inside = |e: &Edit| e.media_time == -1 || media.contains(&e.media_time);
            let is_missing = edits.is_empty() && states_start(plan, parts);
            !is_missing && edits.iter().all(|e| e.media_rate == NORMAL_RATE && is_inside(e))
        }
    };
    // Edits are written in units of the movie timescale, and begin at a unit
    // of the media timescale.
    let tolerance = if plan.is_verbatim() { 0 } else { edge + inside + clock.error() };

    // The edit list does not contain a piece that begins and ends at the same
    // unit, unless it has no length because it is that of a last picture.
    let unit_at = |time| clock.units(time, output.timescale);
    let rounded = !plan.is_verbatim() && output.tracks[index].edits.is_some();
    let is_stated = |&(start, end): &(i128, i128)| !rounded || start == end || unit_at(start) < unit_at(end);
    let end = pieces.into_iter().filter(is_stated).map(|p| p.1).max();
    let end = end.unwrap_or(0);

    let expected = lines.iter().flat_map(|(input, stop, shift, base)| {
        let last = input.last();
        input.runs().map(move |Run { first: shown, count }| {
            let end = stop.filter(|_| Some(shown) == last).unwrap_or(shown.end);
            let sample = (shown.sample as i128 + base) as usize;
            Run { first: Shown { sample, start: shown.start + shift, end: end + shift }, count }
        })
    });
    let (mut expected, mut actual) = (Queue::new(expected), Queue::new(line.runs()));
    let mut count = 0;
    // For how long samples were left out on each side since the last one that
    // is alike.
    let mut left_out = [0; 2];
    // At an edge that was rounded, a little of the next sample can be shown on
    // one side only. Two pieces have an edge each.
    // But a last picture without a duration is seen.
    let brief = |run: Option<Run>, left_out: i128| {
        run.map(|run| run.first).filter(|&Shown { start, end, .. }| {
            end > start && end - start <= tolerance && end - start + left_out <= 2 * tolerance
        })
    };
    let difference = loop {
        let (a, b) = (expected.peek(), actual.peek());
        match (a, b) {
            (None, None) => break None,
            (Some(Run { first: a, count: most }), Some(Run { first: b, count: available }))
                if a.sample == b.sample && (a.start - b.start).abs() <= tolerance =>
            {
                left_out = [0; 2];
                // The last edit ends a little later than a last picture
                // without a duration appears.
                let more = if a.start == a.end { 2 * unit(output.timescale) } else { 0 };
                let later = b.end - a.end;
                if later < -tolerance {
                    // The next piece goes on with the sample.
                    actual.skip(1);
                    expected.shorten(b.end);
                } else if later > tolerance + more {
                    expected.skip(1);
                    actual.shorten(a.end);
                    count += 1;
                } else {
                    // Samples of the same length stay alike.
                    let same = if later == b.start - a.start { most.min(available) } else { 1 };
                    expected.skip(same);
                    actual.skip(same);
                    count += same;
                }
            }
            _ => {
                match (brief(a, left_out[0]), brief(b, left_out[1])) {
                    (Some(a), b) if b.map_or(true, |b| a.end <= b.end) => {
                        expected.skip(1);
                        left_out[0] += a.end - a.start;
                        count += 1;
                        continue;
                    }
                    (_, Some(b)) => {
                        actual.skip(1);
                        left_out[1] += b.end - b.start;
                        continue;
                    }
                    _ => {}
                }
                let describe = |run: Option<Run>| match run {
                    Some(Run { first: Shown { sample, start, end }, .. }) => {
                        format!("sample {sample} from {:.6} to {:.6}", clock.seconds(start), clock.seconds(end))
                    }
                    None => "nothing".to_string(),
                };
                break Some(format!("{} instead of {}", describe(b), describe(a)));
            }
        }
    };
    let is_clear = plan.is_verbatim() || output.timeline(index, clock).moment() == line.moment();
    let actual = match difference {
        Some(difference) => format!("{count}, then {difference}"),
        None if !as_planned => format!("{count}, with a different edit list"),
        None if !is_clear => format!("{count}, then a last picture that not every player shows"),
        None => count.to_string(),
    };
    Presentation { expected: (count + expected.count()).to_string(), actual, duration, end }
}

/// What is shown one after another.
struct Queue<I> {
    /// What comes next, the first one at the end.
    next: Vec<Run>,
    runs: I,
}

impl<I: Iterator<Item = Run>> Queue<I> {
    fn new(runs: I) -> Queue<I> {
        Queue { next: Vec::new(), runs }
    }

    fn peek(&mut self) -> Option<Run> {
        if self.next.is_empty() {
            self.next.extend(self.runs.next());
        }
        self.next.last().copied()
    }

    /// Go on behind the next `count` samples, which belong to the same run.
    fn skip(&mut self, count: usize) {
        if let Some(run) = self.next.pop() {
            self.next.extend(run.behind(count));
        }
    }

    /// Go on with the rest of the next sample, which begins at `start`.
    fn shorten(&mut self, start: i128) {
        if let Some(run) = self.next.pop() {
            self.next.extend(run.behind(1));
            self.next.push(Run { first: Shown { start, ..run.first }, count: 1 });
        }
    }

    /// The number of samples that are left.
    fn count(self) -> usize {
        self.next.into_iter().chain(self.runs).map(|run| run.count).sum()
    }
}

// ===================== Boxes =====================

/// The durations that the headers of a file have to state according to its
/// samples and edit lists, and those that they state. The timescale of the
/// movie is one of those that the output can have.
fn header_times(plan: &Plan, movie: &Movie, clock: Clock) -> R<(String, String)> {
    let stated = |boxes: &[BoxFull], typ| {
        find(boxes, typ).map_or(Ok(0), |b| Header::read(&movie.moov, b).map(|h| h.duration))
    };
    let (mut expected, mut actual) = (Vec::new(), Vec::new());
    let mut longest = 0;
    for (index, track) in movie.tracks.iter().enumerate() {
        let media = track.samples.length();
        let edits = track.edits.as_deref().unwrap_or_default();
        let sum: u64 = edits.iter().map(|e| e.segment_duration).sum();
        let played = clock.units_up(movie.timeline(index, clock).end(), movie.timescale) as u64;
        let length = match edits {
            [] => clock.units(clock.ticks(media, track.timescale), movie.timescale) as u64,
            _ if edits.iter().any(|e| e.segment_duration == 0) => sum.max(played),
            _ => sum,
        };
        longest = longest.max(length);
        expected.push(format!("tkhd {length} mdhd {media}"));
        actual.push(format!("tkhd {} mdhd {}", stated(&track.trak, b"tkhd")?, stated(&track.mdia, b"mdhd")?));
    }
    let possible = movie_timescales(plan);
    let timescale = possible.iter().find(|&&t| t == movie.timescale).unwrap_or(&possible[0]);
    expected.insert(0, format!("mvhd {longest}/{timescale}"));
    actual.insert(0, format!("mvhd {}/{}", stated(&movie.children, b"mvhd")?, movie.timescale));
    Ok((expected.join(", "), actual.join(", ")))
}

/// Compare the versions that the boxes with samples and times need for their
/// content with those that they state, and with the flags of the tables. This
/// reader takes what it knows from any version, others do not. Returns the
/// number of boxes, and the number of those that are right in front of the
/// first other one.
fn box_versions(plan: &Plan, output: &Movie) -> R<(String, String)> {
    let d = &output.moov;
    let (mut expected, mut actual) = (Vec::new(), Vec::new());
    let mut header = |boxes: &[BoxFull], typ| {
        let Some(b) = find(boxes, typ) else { return Ok(()) };
        let header = Header::read(d, b)?;
        let wide = [header.created, header.modified, header.duration].iter().any(|&t| t > u32::MAX as u64);
        expected.push(format!("{} {}", text(typ), wide as u8));
        actual.push(format!("{} {}", text(typ), body(d, b)[0]));
        R::Ok(())
    };
    header(&output.children, b"mvhd")?;
    for track in &output.tracks {
        header(&track.trak, b"tkhd")?;
        header(&track.mdia, b"mdhd")?;
    }
    let quicktime = is_quicktime(output)?;
    for (parts, track) in plan.tracks.iter().zip(&output.tracks) {
        let version = |d: &[u8], b: &BoxFull| u32_at(body(d, b), 0).map_or(u32::MAX, |v| v.rotate_left(8));
        let elst = |movie: &Movie, track: &Track| {
            let edts = find(&track.trak, b"edts").and_then(|b| contents(&movie.moov, b)).unwrap_or_default();
            find(&edts, b"elst").map(|b| version(&movie.moov, b))
        };
        if let Some(stated) = elst(output, track) {
            let long = |e: &Edit| e.segment_duration > u32::MAX as u64 || e.media_time > i32::MAX as i64;
            let needed = match plan.is_verbatim() {
                true => elst(&plan.inputs[parts[0].input], plan.source(&parts[0])).unwrap_or(u32::MAX),
                false => track.edits.iter().flatten().any(long) as u32,
            };
            expected.push(format!("elst {needed}"));
            actual.push(format!("elst {stated}"));
        }
        let samples = &track.samples;
        let shifts = samples.shifts().runs();
        let negative = shifts.iter().any(|r| r.1 < 0) && !quicktime;
        let tables = [
            Some(("stts", 0)),
            Some(("ctts", negative as u32)).filter(|_| shifts.iter().any(|r| r.1 != 0)),
            Some(("stss", 0)).filter(|_| samples.syncs().runs().iter().any(|r| !r.1)),
            Some(("sdtp", 0)).filter(|_| samples.dependencies().runs().iter().any(|r| r.1 != 0)),
            Some(("stsz", 0)),
            Some(("stsc", 0)),
            Some((if output.len > u32::MAX as u64 { "co64" } else { "stco" }, 0)),
        ];
        expected.extend(tables.into_iter().flatten().map(|(typ, version)| format!("{typ} {version}")));
        let stated = track.stbl.iter().filter(|b| is_sample_table(&b.typ) && &b.typ != b"stsd");
        actual.extend(stated.map(|b| format!("{} {}", text(&b.typ), version(d, b))));
        if !plan.is_verbatim() {
            for (group, b) in track.groups.iter().zip(track.stbl.iter().filter(|b| &b.typ == b"sbgp")) {
                expected.push(format!("sbgp {}", group.parameter.is_some() as u32));
                actual.push(format!("sbgp {}", version(d, b)));
            }
        }
    }
    let right = expected.iter().zip(&actual).take_while(|(a, b)| a == b).count();
    let describe = |list: &[String]| list.get(right).cloned().unwrap_or("nothing".to_string());
    let stated = match right == expected.len().max(actual.len()) {
        true => right.to_string(),
        false => format!("{right}, then {} instead of {}", describe(&actual), describe(&expected)),
    };
    Ok((expected.len().to_string(), stated))
}

/// The major brand, version and compatible brands of an `ftyp` box.
fn brands(ftyp: &[u8]) -> String {
    let field = |(i, field): (usize, &[u8])| match (i, <[u8; 4]>::try_from(field)) {
        (1, Ok(version)) => u32::from_be_bytes(version).to_string(),
        (_, Ok(brand)) => text(&brand),
        _ => String::new(),
    };
    ftyp.get(8..).unwrap_or_default().chunks(4).enumerate().map(field).collect::<Vec<_>>().join(" ")
}

/// Compare the chapters of the output with those of the inputs. Returns their
/// numbers, and the first one that is wrong. The box must not say anything
/// else.
fn compare_marks(plan: &Plan, output: &Movie) -> (String, String) {
    let mut expected = Vec::new();
    for (movie, from, played) in stretches(plan) {
        let marks = marks(movie).unwrap_or_default();
        let moved = |time: u64| (time.max(from) - from).saturating_add(played.start).min(played.end);
        let ends = marks.iter().skip(1).map(|next| next.start).chain([u64::MAX]);
        for (mark, end) in marks.iter().zip(ends) {
            if moved(mark.start) < moved(end) {
                expected.push(Mark { start: moved(mark.start), ..*mark });
            }
        }
    }
    let actual = marks(output).unwrap_or_default();
    let right = expected.iter().zip(&actual).take_while(|(a, b)| a == b).count();
    let is_plain = marks_box(output).map(|b| body(&output.moov, &b).to_vec()) == chapters::written(&actual);
    let stated = match right == expected.len().max(actual.len()) {
        true if is_plain => right.to_string(),
        true => format!("{right}, and more bytes than these"),
        false => format!("{}, and the one behind the first {right} is wrong", actual.len()),
    };
    (expected.len().to_string(), stated)
}

struct Boxes {
    expected: String,
    actual: String,
    /// The paths of the boxes of all inputs that the output does not have.
    missing: Vec<String>,
}

/// Compare all boxes that state neither samples nor when they are played.
/// Returns the number of those that the output takes over, and the number of
/// those that it has unchanged, with the path of one that is not as declared.
fn compare_boxes(plan: &Plan, output: &Movie, dropped: &[String]) -> R<Boxes> {
    let count = |boxes: Vec<Listed>| {
        let mut counts = HashMap::new();
        boxes.into_iter().for_each(|b| *counts.entry(b).or_insert(0) += 1);
        counts
    };
    let several = plan.inputs.len() > 1;
    let mut all = Vec::new();
    // What the output has and the first input does not have.
    let mut new = HashMap::new();
    let (mut total, mut own) = (0, Vec::new());
    for (number, input) in plan.inputs.iter().enumerate() {
        let is_first = number == 0;
        let mut found = count(list(plan, output, true, is_first)?);
        let mut missing = Vec::new();
        for b in list(plan, input, false, is_first)? {
            total += is_first as usize;
            new.remove(&b);
            match found.get_mut(&b).filter(|left| **left > 0) {
                Some(left) => *left -= 1,
                None => missing.push(b.0),
            }
        }
        if is_first {
            own = missing.clone();
            new = found;
            new.retain(|_, left| *left > 0);
        }
        let used = |track: Option<usize>| track.map_or(true, |t| plan.tracks.iter().any(|p| p[0].track == t));
        // Sample groups are copied as they are, `sdtp` is always written anew.
        let lost = |path: &str| !plan.is_verbatim() || path.ends_with("/sdtp");
        missing.extend(input.ignored.iter().filter(|i| used(i.0) && lost(&i.1)).map(|i| i.1.clone()));
        missing.extend(input.foreign.iter().flat_map(|foreign| foreign.lost()));
        let prefix = if several { format!("input[{number}]/") } else { String::new() };
        all.extend(missing.into_iter().map(|path| prefix.clone() + &path));
    }
    let mut known = HashSet::new();
    all.retain(|path| known.insert(path.clone()));

    // Exactly the declared boxes must be missing.
    let taken_over = total - own.len();
    let mut declared = dropped.to_vec();
    own.sort();
    declared.sort();
    let odd = own.iter().filter(|path| declared.binary_search(path).is_err());
    let odd = odd.chain(declared.iter().filter(|path| own.binary_search(path).is_err()));
    let actual = match odd.chain(new.keys().map(|b| &b.0)).min() {
        Some(path) => format!("{taken_over}, and {path} is not as in the input"),
        None => taken_over.to_string(),
    };
    Ok(Boxes { expected: total.saturating_sub(declared.len()).to_string(), actual, missing: all })
}

/// The path of a box and its content. The content is `None` if the output must
/// not have the box: then no box of an input is like it.
type Listed = (String, Option<Vec<u8>>);

/// All boxes of `movie` that state neither samples nor when they are played.
/// `written` is true for the output, whose tracks have the numbers of those of
/// the first input in the paths. `all` is false for a file from which the
/// output takes samples only: then what tells recordings apart is left out.
fn list(plan: &Plan, movie: &Movie, written: bool, all: bool) -> R<Vec<Listed>> {
    let mut list = List { plan, movie, d: &movie.moov, written, all, found: Vec::new() };
    for b in movie.boxes.iter().filter(|b| !is_layout(&b.typ)) {
        // Other types are never carried over.
        if !matches!(&b.typ, b"uuid" | b"meta") {
            list.found.push((text(&b.typ), Some(Vec::new()).filter(|_| !written)));
            continue;
        }
        let bytes = movie.read_box(b)?;
        let at = BoxFull { typ: b.typ, hdr_start: 0, body_start: (b.body - b.start) as usize, end: bytes.len() };
        let is_wrong = written && is_outdated(plan, &bytes, &at);
        list.found.push((name(&bytes, &at), Some(body(&bytes, &at).to_vec()).filter(|_| !is_wrong)));
    }
    for b in movie.children.iter().filter(|b| &b.typ != b"trak") {
        list.visit(b, "moov")?;
    }
    for (number, parts) in plan.tracks.iter().enumerate() {
        let source = parts[0].track;
        let Some(track) = movie.tracks.get(if written { number } else { source }) else { continue };
        let path = format!("moov/trak[{source}]");
        for b in &track.trak {
            list.visit(b, &path)?;
        }
        if plan.is_verbatim() {
            continue;
        }
        let assignment = |g: &Group| {
            let parameter = g.parameter.map(|p| p.to_be_bytes().to_vec());
            (format!("{path}/mdia/minf/stbl/sbgp({})", text(&g.typ)), Some(parameter.unwrap_or_default()))
        };
        list.found.extend(track.groups.iter().map(assignment));
        if let Some(content) = own_roll(plan, parts).filter(|_| !written) {
            // The output has this instead of what the input states.
            let [description, assignment] = ["sgpd", "sbgp"].map(|typ| format!("{path}/mdia/minf/stbl/{typ}(roll)"));
            list.found.retain(|b| b.0 != description && b.0 != assignment);
            list.found.extend([(description, Some(content)), (assignment, Some(Vec::new()))]);
        }
    }
    Ok(list.found)
}

struct List<'a> {
    plan: &'a Plan<'a>,
    movie: &'a Movie,
    /// The `moov` box of the file.
    d: &'a [u8],
    written: bool,
    all: bool,
    found: Vec<Listed>,
}

impl List<'_> {
    /// Whether an output must not have the box `b`. `around` is the path of
    /// the box around it, without the number of the track.
    fn is_wrong(&self, b: &BoxFull, around: &str) -> bool {
        let is_unknown = |typ: &[u8; 4]| match typ {
            b"saiz" | b"saio" => true,
            b"sgpd" | b"sbgp" | b"cslg" => false,
            _ => !self.plan.is_verbatim(),
        };
        is_outdated(self.plan, self.d, b)
            || (around == "moov/trak/mdia/minf/stbl" && is_unknown(&b.typ))
            || (around.ends_with("/tref") && !refers_to_output(self.plan, self.d, b))
    }

    /// Add the box `b`, or those in it, to the list. `path` is that of the box
    /// around it.
    fn visit(&mut self, b: &BoxFull, path: &str) -> R<()> {
        let (plan, d) = (self.plan, self.d);
        let (front, rest) = path.split_once('[').unwrap_or((path, ""));
        let around = front.to_string() + rest.split_once(']').map_or("", |r| r.1);
        let is_table = is_sample_table(&b.typ) && around == "moov/trak/mdia/minf/stbl";
        if is_layout(&b.typ) || is_table || (&b.typ == b"elst" && around == "moov/trak/edts") {
            return Ok(());
        }
        // The marks are compared by themselves.
        if is_rewritten(plan, self.movie, b) {
            return Ok(());
        }
        let singly = copied_singly(d, b, path);
        let path = format!("{path}/{}", name(d, b));
        if self.is_wrong(b, &around) {
            self.found.push((path, (!self.written).then(|| body(d, b).to_vec())));
            return Ok(());
        }
        if let Some((first, children)) = singly {
            // What lies in front of the boxes and behind them.
            let end = children.last().map_or(first, |b| b.end);
            let rest = [&d[b.body_start..first], &d[end..b.end]].concat();
            self.found.extend((!rest.is_empty()).then(|| (path.clone(), Some(rest))));
            return children.iter().try_for_each(|child| self.visit(child, &path));
        }
        // Elsewhere, boxes of these types have no meaning.
        let content = match (&b.typ, around.as_str()) {
            (b"mdia" | b"edts", "moov/trak") | (b"minf", "moov/trak/mdia") | (b"stbl", "moov/trak/mdia/minf") => {
                if let Some(children) = contents(d, b) {
                    return children.iter().try_for_each(|child| self.visit(child, &path));
                }
                body(d, b).to_vec()
            }
            (b"mvhd", "moov") | (b"tkhd", "moov/trak") | (b"mdhd", "moov/trak/mdia") => {
                // Without the duration, and without the timescale of the movie.
                let header = Header::read(d, b)?;
                let is_movie = &b.typ == b"mvhd";
                let flags = header.flags | if plan.sound && &b.typ == b"tkhd" { 3 } else { 0 };
                let times = [header.created, header.modified].map(|t| if self.all { t } else { 0 });
                let middle = if is_movie || (&b.typ == b"tkhd" && !self.all) { &[] } else { header.middle };
                // The last field of `mvhd` is the number for a next track.
                let rest = header.rest.len() - if is_movie && !self.all { 4.min(header.rest.len()) } else { 0 };
                let times = times.map(u64::to_be_bytes).concat();
                [&flags.to_be_bytes()[..], &times, middle, &header.rest[..rest]].concat()
            }
            // Listed with the samples that they describe.
            (b"sbgp", "moov/trak/mdia/minf/stbl") if !plan.is_verbatim() => return Ok(()),
            // Computed anew.
            (b"cslg", "moov/trak/mdia/minf/stbl") if !plan.is_verbatim() => Vec::new(),
            _ => body(d, b).to_vec(),
        };
        self.found.push((path, Some(content)));
        Ok(())
    }
}
