//! cut: writes a range of an MP4 or MOV file into a new file without
//! re-encoding it. Specification: docs/cut-extract-join-spec.md and
//! docs/movie-model-spec.md.

use omva::movie::{Clock, Movie, Preroll, Run, Shown, Timeline};
use omva::mux::{self, Names, Options, Part, Plan, Report, Section};
use omva::{PErr, R};
use std::ops::Range;

#[path = "writer.rs"]
mod writer;

fn main() {
    writer::main(writer::Component {
        name: "cut",
        options: &[
            "--format",
            "--faststart",
            "--no-faststart",
            "--output",
            "--overwrite",
            "--start",
            "--end",
            "--duration",
            "--lead-in",
        ],
        arguments: "[--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] [--lead-in hide|show] \
                    <input> --output <path> --start <seconds> [--end <seconds> | --duration <seconds>]",
        several_inputs: false,
        request: |options| {
            let seconds = |value: &str| value.parse().ok().filter(|&s: &f64| s.is_finite() && s >= 0.0);
            let shows = |value: &str| match value {
                "hide" => Some(false),
                "show" => Some(true),
                _ => None,
            };
            let request = Request {
                start: options.value("--start", seconds)??,
                end: options.value("--end", seconds)?,
                duration: options.value("--duration", seconds)?,
                shows_lead_in: options.value("--lead-in", shows)?.unwrap_or(false),
            };
            (request.end.is_none() || request.duration.is_none()).then_some(request)
        },
        run,
    })
}

/// The requested range in seconds, with an end, a duration or neither.
struct Request {
    start: f64,
    end: Option<f64>,
    duration: Option<f64>,
    /// Whether the pictures that only the decoder needs are played.
    shows_lead_in: bool,
}

impl Request {
    /// An error about the range.
    fn refuse(&self, code: &str, message: String, length: f64) -> PErr {
        let end = match (self.end, self.duration) {
            (_, Some(duration)) => format!("\"requested_duration\":{duration}"),
            (Some(end), _) => format!("\"requested_end\":{end}"),
            _ => "\"requested_end\":null".to_string(),
        };
        let details = format!(
            "{{\"requested_start\":{},{end},\"input_duration\":{length},\"valid_start\":0,\"valid_end\":{length}}}",
            self.start
        );
        PErr::with_details("invalid_argument", code, message, details)
    }
}

fn run(options: &Options, request: &Request) -> R<Report> {
    options.check_output()?;
    let inputs = options.open(true, |_, _| true)?;
    let movie = &inputs[0];
    let clock = Clock::new(movie.timescales());
    let length = mux::length(movie, clock);
    let range = find_range(movie, clock, length, request)?;

    let part = |track: usize| {
        let samples = select(movie, track, clock, &range)?;
        let Found { start, end, closed, .. } = range;
        Ok(vec![Part { input: 0, track, samples, from: start, to: end, at: 0, hold: false, closed }])
    };
    let tracks: Vec<Vec<Part>> = (0..movie.tracks.len()).map(part).collect::<R<_>>()?;
    if tracks.iter().flatten().all(|part| part.samples.is_empty()) {
        let message = "no track plays anything in this range".to_string();
        return Err(request.refuse("range_out_of_bounds", message, clock.seconds(length)));
    }
    let unplayed: Vec<[i128; 3]> = tracks.iter().flatten().filter_map(|part| unplayed(movie, clock, part)).collect();
    let [before, between, after] = [0, 1, 2].map(|side| unplayed.iter().map(|time| time[side]).max().unwrap_or(0));
    let plan = Plan {
        inputs: &inputs,
        clock,
        tracks,
        whole: false,
        sound: false,
        faststart: options.faststart,
        names: Names::Indexed,
    };
    let written = mux::write(&plan, &options.output, options.overwrite)?;
    let seconds = |ticks: i128| clock.seconds(ticks);
    let section = Section {
        name: "cut",
        element: "cut",
        fields: vec![
            ("requested_start", request.start.into()),
            ("requested_end", request.end.into()),
            ("requested_duration", request.duration.into()),
            ("actual_start", seconds(range.start).into()),
            ("actual_end", seconds(range.end).into()),
            ("actual_duration", seconds(range.end - range.start).into()),
            ("keyframe_before", range.sync_before.map(seconds).into()),
            ("keyframe_after", range.sync_after.map(seconds).into()),
            ("hidden_before", seconds(before).into()),
            ("hidden_between", seconds(between).into()),
            ("hidden_after", seconds(after).into()),
        ],
        row_per_field: true,
    };
    Ok(Report::new("cut_report", options, &inputs, Some(section), written))
}

/// The timescale in which requested times are compared with those of pictures.
const NANOSECONDS: u32 = 1_000_000_000;

/// The range that is cut, in ticks.
struct Found {
    /// The output contains the input from here on, and plays it from `start`
    /// on. Decoding can begin only at a sync picture.
    lead: i128,
    start: i128,
    end: i128,
    /// Whether a picture that appears at its end is part of it.
    closed: bool,
    /// When the sync pictures around the requested start appear.
    sync_before: Option<i128>,
    sync_after: Option<i128>,
}

/// The range that is cut for `request` from a movie that is `length` ticks
/// long. The first video track decides.
fn find_range(movie: &Movie, clock: Clock, length: i128, request: &Request) -> R<Found> {
    let refuse = |code: &str, message: &str| Err(request.refuse(code, message.to_string(), clock.seconds(length)));
    // The clock of the file can be much coarser than the half microsecond that
    // decides which picture is meant. If a clock that counts nanoseconds as
    // well would be too fast, that of the file has shorter ticks than those.
    let fine = Some(Clock::new(movie.timescales().chain([NANOSECONDS]))).filter(|c| c.error() == 0).unwrap_or(clock);
    let whole = fine.convert(length, clock);
    let mut start = fine.from_seconds(request.start);
    let mut end = match (request.end, request.duration) {
        (Some(end), _) if end <= request.start => return refuse("invalid_range", "end must be greater than start"),
        (_, Some(duration)) if duration <= 0.0 => return refuse("invalid_range", "duration must be positive"),
        (Some(end), _) => fine.from_seconds(end),
        (_, Some(duration)) => start + fine.from_seconds(duration),
        _ => whole,
    };
    let mut found = Found { lead: start, start, end, closed: false, sync_before: None, sync_after: None };
    if let Some(track) = movie.tracks.iter().position(|t| t.kind == "video") {
        let line = movie.timeline(track, fine);
        line.check_repeats()?;
        start = nearby(&line, start);
        end = nearby(&line, end);
        let syncs = movie.tracks[track].samples.sync_points();
        let is_sync = |shown: &Shown| syncs.contains(shown.sample);
        found.sync_before = line.shown().filter(is_sync).map(|s| s.start).filter(|&t| t <= start).max();
        found.sync_after = line.shown().filter(is_sync).map(|s| s.start).filter(|&t| t > start).min();
        (found.lead, found.start) = (start, start);
        found.closed = end >= whole;
        if let Some(piece) = line.piece_at(start) {
            found.lead = found.sync_before.map_or(piece.start, |t| t.max(piece.start));
            // The picture that is on the screen then is part of the output from
            // its start on. Not every player shows the rest of a picture.
            let shown = line.shown_by(start).map_or(start, |shown| shown.start);
            found.start = if request.shows_lead_in { found.lead } else { shown };
        }
        // A picture that has appeared stays as long as in the input.
        let last = line.shown().filter(|s| s.start < end).map(|s| s.end).max();
        found.end = last.map_or(end, |t| t.max(end));
    }
    // The times of pictures are ticks of the clock of the file. Others are
    // rounded to one.
    let ticks = |time: i128| clock.convert(time, fine);
    let (sync_before, sync_after) = (found.sync_before.map(ticks), found.sync_after.map(ticks));
    let (lead, start_tick, end_tick) = (ticks(found.lead), ticks(found.start), ticks(found.end).min(length));
    // What appears at the end is part of the range if only rounding has put the
    // end there.
    let closed = found.closed || fine.convert(end_tick, clock) < found.end;
    let found = Found { lead, start: start_tick, end: end_tick, closed, sync_before, sync_after };
    if start >= whole || found.start >= length {
        let message = format!("start {} is at or beyond input duration {}", request.start, clock.seconds(length));
        return refuse("range_out_of_bounds", &message);
    }
    if end <= start || found.end <= found.start {
        return refuse("invalid_range", "end must be greater than start");
    }
    Ok(found)
}

/// The time at which a picture appears or disappears, if `time` differs from
/// it by no more than reports round, else `time`.
fn nearby(line: &Timeline, time: i128) -> i128 {
    let edges = line.shown().flat_map(|s| [s.start, s.end]);
    let distance = |edge: &i128| (edge - time).abs();
    match edges.min_by_key(distance) {
        Some(edge) if distance(&edge) * 2_000_000 <= line.clock().rate => edge,
        _ => time,
    }
}

/// The samples of a track that are needed to play it in `range`, and those of
/// the lead-in. None if it plays nothing in `range`.
fn select(movie: &Movie, track: usize, clock: Clock, range: &Found) -> R<Range<usize>> {
    let mut line = movie.timeline(track, clock);
    line.clip(range.lead, range.end, range.closed);
    line.check_repeated_runs()?;
    let copied = line.span();
    line.clip(range.start, range.end, range.closed);
    let track = &movie.tracks[track];
    let (Some(shown), Some(span)) = (line.span(), copied) else { return Ok(0..0) };
    if track.is_divisible() {
        // No sample of it needs another one, so it has no lead-in.
        return Ok(shown);
    }
    let samples = &track.samples;
    let first = match track.preroll(&movie.moov) {
        Preroll::Samples(count) => span.start.saturating_sub(count),
        Preroll::Bytes { bytes, others, more } => {
            let (mut first, mut found) = (span.start.saturating_sub(more), 0);
            while first > 0 && found < bytes as u64 {
                first -= 1;
                found += samples.bytes(first..first + 1).saturating_sub(others as u64);
            }
            first
        }
    };
    let syncs = samples.sync_points();
    let mut begin = syncs.before(first).unwrap_or(0);
    // A picture that is decoded behind a sync picture but appears in front of it
    // can need the pictures in front of both.
    let starts = |samples: Range<usize>| track.samples.extent(samples).map(|extent| extent.first);
    let sync = starts(begin..begin + 1);
    if begin > 0 && line.runs().any(|run| starts(run.first.sample..run.first.sample + run.count) < sync) {
        begin = syncs.before(begin - 1).unwrap_or(0);
    }
    Ok(begin..span.end)
}

/// For how long the media of a part would play that is copied but not played:
/// in front of the media that is played, between two pieces of it, and behind
/// it. `None` if the part has no samples.
///
/// A picture or a sound that is played in part hides the rest. A subtitle or a
/// timecode that is shown for a part of its time hides nothing.
fn unplayed(movie: &Movie, clock: Clock, part: &Part) -> Option<[i128; 3]> {
    let track = &movie.tracks[part.track];
    let copied = track.samples.extent(part.samples.clone())?;
    let mut line = movie.timeline(part.track, clock);
    line.clip(part.from, part.to, part.closed);
    let ticks = |time: i64| clock.ticks(time, track.timescale);
    let mut pieces: Vec<_> = match track.kind {
        "video" | "audio" => line.pieces.iter().map(|p| (p.media, p.media + p.end - p.start)).collect(),
        _ => {
            let whole = |run: Run| track.samples.extent(run.first.sample..run.first.sample + run.count);
            line.runs().filter_map(whole).map(|extent| (ticks(extent.first), ticks(extent.end))).collect()
        }
    };
    pieces.sort_unstable();
    let &(first, mut last) = pieces.first()?;
    let mut between = 0;
    for (start, end) in pieces {
        between += (start - last).max(0);
        last = last.max(end);
    }
    let [begin, end] = [copied.first, copied.end].map(ticks);
    Some([first - begin, between, end - last].map(|time| time.max(0)))
}
