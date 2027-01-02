//! What makes somebody send a finished movie back (faults specification):
//! silent and clipped channels, opposite phase, still pictures, uneven times,
//! and sound that is not as long as the pictures.

use std::ops::Range;

use super::silence::{self, amp_to_dbfs, Detector, Silence};
use super::wav::Pcm;
use crate::input::Input;
use crate::math::from_decibels;
use crate::movie::{Movie, Shown};
use crate::picture;
use crate::presented::Pictures;
use crate::probe::{self, Kind};
use crate::sound::{quantized, Sound};
use crate::{unsupported, PErr, R};

/// So many full-scale samples in a row are clipped (§3.2).
const CLIPPED: u64 = 3;
/// A block is opposite up to this correlation (§3.3).
pub const OPPOSITE: f64 = -0.9;

#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// In dBFS.
    pub threshold: f64,
    /// In seconds.
    pub min_duration: f64,
    /// From 0 to 1.
    pub still_difference: f64,
    /// In seconds.
    pub length_difference: f64,
}

impl Default for Params {
    fn default() -> Params {
        Params { threshold: -60.0, min_duration: 2.0, still_difference: 0.001, length_difference: 0.1 }
    }
}

impl Params {
    fn least_frames(&self, rate: u32) -> u64 {
        silence::least_frames(self.min_duration, rate).max(1)
    }
}

/// The kinds in the order of the report.
pub const KINDS: [&str; 8] = [
    "silence", "silent_channel", "clipping", "opposite_phase", "identical_channels", "still_picture", "uneven_times",
    "length_difference",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub kind: &'static str,
    /// As in probe.
    pub track: usize,
    pub channel: Option<usize>,
    /// When the movie plays it, in seconds. `None` if it is about the whole track.
    pub time: Option<(f64, f64)>,
    /// What was measured. `None` for digital silence, which has no level.
    pub value: Option<f64>,
    pub measure: &'static str,
    pub limit: Option<f64>,
    pub message: String,
}

/// What could not be examined, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Skipped {
    pub kind: &'static str,
    pub track: usize,
    pub reason: String,
}

#[derive(Debug, PartialEq)]
pub struct Check {
    pub name: &'static str,
    pub track: usize,
    pub expected: u64,
    pub actual: u64,
}

#[derive(Debug, Default)]
pub struct Report {
    pub faults: Vec<Fault>,
    pub skipped: Vec<Skipped>,
    pub checks: Vec<Check>,
    pub audio_tracks: usize,
    pub video_tracks: usize,
    /// What was left out of a file that is no MP4 or MOV.
    pub left_out: Vec<String>,
    /// As in probe.
    pub unrecognized_bytes: u64,
    pub missing_frames: Option<u64>,
    /// Of all channels together.
    pub samples: u64,
    pub pictures: u64,
}

impl Report {
    pub fn count(&self, kind: &str) -> usize {
        self.faults.iter().filter(|fault| fault.kind == kind).count()
    }

    fn skip(&mut self, kind: &'static str, track: usize, reason: String) {
        self.skipped.push(Skipped { kind, track, reason });
    }

    /// The result of an examination. What OMVA cannot read is named in the report.
    /// Everything else is an error, above all a damaged file.
    fn examined<T>(&mut self, kind: &'static str, track: usize, result: R<T>) -> R<Option<T>> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(e) if e.category == "unsupported_format" => {
                self.skip(kind, track, format!("{}: {}", e.code, e.message));
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

// ---------- sound (§3) ----------

/// Runs of full-scale samples of a channel.
#[derive(Default)]
struct Clipping {
    /// The run that goes on: its sign, its start and its length.
    run: (i32, u64, u64),
    /// The findings: from, to, samples, and the longest run.
    found: Vec<(u64, u64, u64, u64)>,
}

impl Clipping {
    fn push(&mut self, sample: i32, full: i32, at: u64, near: u64) {
        let sign = (sample >= full) as i32 - (sample <= -full) as i32;
        if sign != self.run.0 {
            self.end(near);
            self.run = (sign, at, 0);
        }
        self.run.2 += 1;
    }

    fn end(&mut self, near: u64) {
        let (sign, start, length) = self.run;
        if sign == 0 || length < CLIPPED {
            return;
        }
        match self.found.last_mut().filter(|last| start - last.1 < near) {
            Some(last) => *last = (last.0, start + length, last.2 + length, last.3.max(length)),
            None => self.found.push((start, start + length, length, length)),
        }
    }
}

/// The sums of products of two channels.
#[derive(Clone, Copy, Default)]
struct Products {
    left: i128,
    right: i128,
    both: i128,
    frames: u64,
}

impl Products {
    fn add(&mut self, other: &Products) {
        self.left += other.left;
        self.right += other.right;
        self.both += other.both;
        self.frames += other.frames;
    }

    fn correlation(&self) -> f64 {
        self.both as f64 / ((self.left as f64).sqrt() * (self.right as f64).sqrt())
    }

    /// Whether both channels are louder than `amplitude`, in steps of the integers, and
    /// one is the other turned over.
    fn is_opposite(&self, amplitude: f64) -> bool {
        let limit = amplitude * amplitude * self.frames as f64;
        self.left as f64 > limit && self.right as f64 > limit && self.correlation() <= OPPOSITE
    }
}

/// The phase of two channels, block by block.
struct Phase {
    amplitude: f64,
    size: u64,
    least: u64,
    block: Products,
    /// The opposite blocks that go on, and where they begin.
    open: Option<(u64, Products)>,
    found: Vec<(Range<u64>, f64)>,
    at: u64,
    is_identical: bool,
}

impl Phase {
    fn push(&mut self, left: i32, right: i32) {
        let (left, right) = (left as i64, right as i64);
        self.block.left += (left * left) as i128;
        self.block.right += (right * right) as i128;
        self.block.both += (left * right) as i128;
        self.block.frames += 1;
        self.is_identical &= left == right;
        if self.block.frames == self.size {
            self.end_block();
        }
    }

    fn end_block(&mut self) {
        let block = std::mem::take(&mut self.block);
        if block.frames == 0 {
            return;
        }
        if block.is_opposite(self.amplitude) {
            self.open.get_or_insert((self.at, Products::default())).1.add(&block);
        } else {
            self.close();
        }
        self.at += block.frames;
    }

    fn close(&mut self) {
        if let Some((start, sums)) = self.open.take().filter(|open| open.1.frames >= self.least) {
            self.found.push((start..start + sums.frames, sums.correlation()));
        }
    }
}

/// Takes the samples of a track, as integers.
struct Listener {
    channels: usize,
    rate: u32,
    full: i32,
    frames: u64,
    all: Detector,
    each: Vec<Detector>,
    clipping: Vec<Clipping>,
    phase: Option<Phase>,
    one: Vec<i32>,
}

impl Listener {
    /// Of the `bits` of a sample, `valid` count, from the highest one on.
    fn new(channels: usize, rate: u32, [bits, valid]: [u16; 2], params: &Params) -> Listener {
        let (amplitude, least) = (from_decibels(params.threshold), params.least_frames(rate));
        let detector = |channels| Detector::new(channels, bits, amplitude, least);
        Listener {
            channels,
            rate,
            full: ((1u32 << (bits - 1)) - (1u32 << (bits - valid))) as i32,
            frames: 0,
            all: detector(channels),
            each: (0..if channels > 1 { channels } else { 0 }).map(|_| detector(1)).collect(),
            clipping: (0..channels).map(|_| Clipping::default()).collect(),
            phase: (channels == 2).then(|| Phase {
                amplitude: amplitude * (1u64 << (bits - 1)) as f64,
                size: (rate as u64 / 10).max(1),
                least,
                block: Products::default(),
                open: None,
                found: Vec::new(),
                at: 0,
                is_identical: true,
            }),
            one: Vec::new(),
        }
    }

    /// A tenth of a second. Clipped samples that are closer are one finding.
    fn near(&self) -> u64 {
        self.rate as u64 / 10
    }

    /// The next frames, interleaved.
    fn push(&mut self, samples: &[i32]) {
        let near = self.near();
        self.all.push(samples);
        for (channel, clipping) in self.clipping.iter_mut().enumerate() {
            self.one.clear();
            self.one.extend(samples.iter().skip(channel).step_by(self.channels));
            if let Some(detector) = self.each.get_mut(channel) {
                detector.push(&self.one);
            }
            for (index, &sample) in self.one.iter().enumerate() {
                clipping.push(sample, self.full, self.frames + index as u64, near);
            }
        }
        if let Some(phase) = &mut self.phase {
            samples.chunks_exact(2).for_each(|frame| phase.push(frame[0], frame[1]));
        }
        self.frames += (samples.len() / self.channels) as u64;
    }

    /// Put what was found into `report`, for the track `track`, whose sound begins at
    /// `start` and should have `expected` frames.
    fn finish(mut self, report: &mut Report, track: usize, start: f64, expected: u64, params: &Params) {
        let near = self.near();
        let rate = self.rate as f64;
        let time = |range: Range<u64>| Some((start + range.start as f64 / rate, start + range.end as f64 / rate));
        report.checks.push(Check { name: "samples", track, expected, actual: self.frames });
        report.samples += self.frames * self.channels as u64;
        let mut rescan = |silence: &Silence| {
            let (expected, actual) = (silence.segments.len() as u64, silence.rescan.len() as u64);
            // Scans that disagree about the places must not pass with the same number.
            let actual = if silence.is_confirmed() || expected != actual { actual } else { u64::MAX };
            report.checks.push(Check { name: "silence_rescan", track, expected, actual });
        };

        let all = self.all.finish();
        rescan(&all);
        let each: Vec<Silence> = self.each.into_iter().map(Detector::finish).collect();
        each.iter().for_each(&mut rescan);
        let fault = |kind, channel, time, value, measure, limit, message| Fault { kind, track, channel, time, value, measure, limit, message };
        let limit = Some(params.threshold);
        for part in &all.segments {
            let message = "all channels are silent".to_string();
            report.faults.push(fault("silence", None, time(part.start..part.end), amp_to_dbfs(part.peak), "peak_dbfs", limit, message));
        }
        for (channel, silence) in each.iter().enumerate() {
            // A part that is silent in all channels is in the list already.
            let is_known = |start, end| {
                let place = all.segments.binary_search_by_key(&start, |part| part.start);
                place.is_ok_and(|place| all.segments[place].end == end)
            };
            for part in silence.segments.iter().filter(|part| !is_known(part.start, part.end)) {
                let message = format!("channel {channel} is silent while another one is not");
                let peak = amp_to_dbfs(part.peak);
                report.faults.push(fault("silent_channel", Some(channel), time(part.start..part.end), peak, "peak_dbfs", limit, message));
            }
        }
        for (channel, clipping) in self.clipping.iter_mut().enumerate() {
            clipping.end(near);
            for &(from, to, samples, longest) in &clipping.found {
                let message = format!("channel {channel} has {samples} clipped samples, up to {longest} in a row");
                let limit = Some(CLIPPED as f64);
                report.faults.push(fault("clipping", Some(channel), time(from..to), Some(samples as f64), "samples", limit, message));
            }
        }
        if let Some(phase) = &mut self.phase {
            phase.end_block();
            phase.close();
            for (range, correlation) in &phase.found {
                let message = "the channels have opposite phase, and cancel each other in mono".to_string();
                let found = fault("opposite_phase", None, time(range.clone()), Some(*correlation), "correlation", Some(OPPOSITE), message);
                report.faults.push(found);
            }
            if phase.is_identical && all.peak > from_decibels(params.threshold) {
                let message = "both channels have the same samples".to_string();
                report.faults.push(fault("identical_channels", None, None, Some(1.0), "correlation", None, message));
            }
        } else if self.channels > 1 {
            let reason = match self.channels {
                2 => "the two channels are not left and right".to_string(),
                channels => format!("the sound has {channels} channels; only two are compared with each other"),
            };
            report.skip("opposite_phase", track, reason.clone());
            report.skip("identical_channels", track, reason);
        }
    }
}

fn listen(sound: &Sound, params: &Params) -> R<Listener> {
    sound.check_times()?;
    // Sound that was coded with losses is examined as decode writes it.
    let bits = sound.bits.map_or(16, |bits| bits as u16);
    let mut listener = Listener::new(sound.channels, sound.sample_rate, [bits; 2], params);
    if !sound.has_usual_speakers() {
        listener.phase = None;
    }
    let mut frames = Vec::new();
    if sound.bits.is_some() {
        sound.decode_exact(|block| {
            frames.clear();
            frames.extend((0..block[0].len()).flat_map(|i| block.iter().map(move |channel| channel[i])));
            listener.push(&frames);
            Ok(())
        })?;
    } else {
        sound.decode(|block| {
            frames.clear();
            frames.extend((0..block[0].len()).flat_map(|i| block.iter().map(move |channel| quantized(channel[i]) as i32)));
            listener.push(&frames);
            Ok(())
        })?;
    }
    Ok(listener)
}

// ---------- pictures (§4) ----------

/// The pictures that stand still.
struct Still {
    limit: f64,
    least: f64,
    /// The luma of the first picture of the part that goes on, its start, its end, the
    /// number of its pictures and its greatest difference.
    open: Option<(Vec<u8>, f64, f64, u64, f64)>,
    found: Vec<(f64, f64, u64, f64)>,
    count: u64,
}

/// The mean difference of two pictures, from 0 to 1.
fn difference(a: &[u8], b: &[u8]) -> f64 {
    // 257 differences fit into 16 bits, of which a vector holds twice as many as of 32.
    let part = |(a, b): (&[u8], &[u8])| a.iter().zip(b).fold(0u16, |sum, (a, b)| sum.wrapping_add(a.abs_diff(*b) as u16)) as u64;
    let sum: u64 = a.chunks(256).zip(b.chunks(256)).map(part).sum();
    sum as f64 / (a.len() as f64 * 255.0)
}

impl Still {
    fn push(&mut self, luma: Vec<u8>, (start, end): (f64, f64)) {
        self.count += 1;
        if let Some((first, _, until, count, greatest)) = &mut self.open {
            // A pause ends a part: the movie shows nothing there.
            let this = difference(first, &luma);
            if start - *until < 1e-6 && this <= self.limit {
                (*until, *count, *greatest) = (end, *count + 1, greatest.max(this));
                return;
            }
        }
        self.close();
        self.open = Some((luma, start, end, 1, 0.0));
    }

    fn close(&mut self) {
        if let Some((_, start, end, count, greatest)) = self.open.take() {
            // Half a microsecond: the times are rounded.
            if end - start + 5e-7 >= self.least {
                self.found.push((start, end, count, greatest));
            }
        }
    }
}

fn look(pictures: &Pictures, params: &Params) -> R<Still> {
    let mut still =
        Still { limit: params.still_difference, least: params.min_duration, open: None, found: Vec::new(), count: 0 };
    let mut times = pictures.times();
    pictures.each(
        |picture| {
            let (width, plane) = (picture.width as usize, &picture.planes[0]);
            let rows = plane.data.chunks(plane.stride as usize).take(picture.height as usize);
            let mut luma = Vec::with_capacity(width * picture.height as usize);
            rows.for_each(|row| luma.extend_from_slice(&row[..width]));
            Ok(luma)
        },
        |luma| {
            let time = times.next().ok_or_else(|| mismatch("more pictures were decoded than the movie shows"))?;
            still.push(luma, time);
            Ok(())
        },
    )?;
    still.close();
    Ok(still)
}

fn mismatch(message: &str) -> PErr {
    PErr::new("verification_failed", "mismatch", message)
}

/// Pictures that the movie shows one after the other, without a jump: when each of them
/// begins and the last one ends, in ticks.
type Sequence = Vec<i128>;

/// Whether the pictures last equally long, apart from `slack`: by how much durations
/// can differ because their times were rounded (§4.2).
fn is_even(begins: &[i128], slack: i128) -> bool {
    let durations = || begins.windows(2).map(|pair| pair[1] - pair[0]);
    let (Some(shortest), Some(longest)) = (durations().min(), durations().max()) else { return true };
    // Where a picture is missing, the one in front of it lasts as long as two, which is
    // too long if the shortest one lasts longer than three times `slack`.
    shortest == longest || shortest > 3 * slack && longest - shortest <= slack && off_grid(begins, slack).next().is_none()
}

/// The pictures of a sequence that begin elsewhere than at a constant rate.
fn off_grid(begins: &[i128], slack: i128) -> impl Iterator<Item = usize> + '_ {
    let (intervals, length) = (begins.len() as i128 - 1, begins[begins.len() - 1] - begins[0]);
    // Everything is multiplied by the number of intervals, so that nothing is rounded.
    let distance = move |index: usize| ((begins[index] - begins[0]) * intervals - index as i128 * length).abs();
    (0..begins.len()).filter(move |&index| distance(index) > 2 * slack * intervals)
}

/// Whether the mean durations of all pairs of sequences agree within 2 · `slack` over the
/// shorter one.
fn is_one_rate(sequences: &[&Sequence], slack: i128) -> bool {
    // A length, and the number of its pictures.
    let mut means: Vec<(i128, i128)> = sequences.iter().map(|s| (s[s.len() - 1] - s[0], s.len() as i128 - 1)).collect();
    means.sort_unstable_by_key(|&(_, count)| std::cmp::Reverse(count));
    let Some(&first) = means.first() else { return true };
    // Each one is the shorter one for all in front of it, so that the least and the
    // greatest mean among those decide.
    let (mut least, mut greatest) = (first, first);
    means.iter().all(|&(length, count)| {
        let apart = |(other, of): (i128, i128)| length * of - other * count;
        let is_same = apart(greatest) >= -2 * slack * greatest.1 && apart(least) <= 2 * slack * least.1;
        if apart(least) < 0 {
            least = (length, count);
        }
        if apart(greatest) > 0 {
            greatest = (length, count);
        }
        is_same
    })
}

struct Times {
    sequences: Vec<Sequence>,
    /// From the first picture to the end of the last one, in seconds.
    span: (f64, f64),
    slack: i128,
    second: i128,
}

fn times(movie: &Movie, index: usize) -> R<Times> {
    let (line, track) = (picture::timeline(movie, index)?, &movie.tracks[index]);
    line.check_repeats()?;
    let clock = line.clock();
    let begins: Vec<i64> = track.samples.iter().map(|sample| sample.composition()).collect();
    let (mut sequences, mut ahead, mut until) = (Vec::<Sequence>::new(), None, None);
    let (mut span, mut last) = (None, 0);
    for Shown { sample, start, end } in line.shown() {
        let this = line.piece_at(start).map(|piece| piece.media - piece.start);
        let is_next = until == Some(start) && this == ahead;
        // The edit list can begin within a picture, whose duration says nothing then.
        let is_whole = this.is_some_and(|this| clock.ticks(begins[sample], track.timescale) == start + this);
        if !is_next {
            sequences.push(Sequence::new());
        }
        if let Some(sequence) = sequences.last_mut().filter(|_| is_whole) {
            sequence.push(start);
        }
        (ahead, until) = (this, Some(end));
        span.get_or_insert(start);
        last = last.max(end);
    }
    let start = span.ok_or_else(picture::nothing_shown)?;
    // Matroska states milliseconds, and so do files that were made from it.
    let (tick, millisecond) = (clock.ticks(1, track.timescale), clock.rate / 1000);
    let slack = if tick >= millisecond { tick } else { millisecond + tick };
    Ok(Times {
        sequences,
        span: (clock.seconds(start), clock.seconds(last)),
        slack,
        second: clock.rate,
    })
}

impl Times {
    /// The finding for uneven times, if there is one.
    fn fault(&self, track: usize) -> Option<Fault> {
        let long: Vec<&Sequence> = self.sequences.iter().filter(|sequence| sequence.len() > 1).collect();
        long.first()?;
        // Each of them can be even and have a rate of its own.
        if long.iter().all(|s| is_even(s, self.slack)) && is_one_rate(&long, self.slack) {
            return None;
        }

        let each = || long.iter().flat_map(|s| s.windows(2).map(|pair| (pair[0], pair[1] - pair[0])));
        let mut durations: Vec<i128> = each().map(|(_, duration)| duration).collect();
        durations.sort_unstable();
        let most = durations.chunk_by(|a, b| a == b).max_by_key(|equal| equal.len())?[0];
        // Those that rounding does not explain. Without any, those that are not in their
        // place, and at last those that differ at all.
        let longer = |slack: i128| each().filter(move |(_, duration)| (duration - most).abs() > slack).map(|(begin, _)| begin);
        let mut odd: Vec<i128> = longer(self.slack).collect();
        if odd.is_empty() {
            odd = long.iter().flat_map(|s| off_grid(s, self.slack).map(|index| s[index])).collect();
        }
        if odd.is_empty() {
            odd = longer(0).collect();
        }
        let at = *odd.first()?;
        let seconds = |ticks: i128| ticks as f64 / self.second as f64;
        let (shortest, longest) = (seconds(durations[0]), seconds(durations[durations.len() - 1]));
        Some(Fault {
            kind: "uneven_times",
            track,
            channel: None,
            time: Some((seconds(at), self.span.1)),
            value: Some(odd.len() as f64),
            measure: "pictures",
            limit: None,
            message: format!(
                "the pictures have no constant rate: most are shown for {:.6} s, others for {shortest:.6} to {longest:.6} s",
                seconds(most)
            ),
        })
    }
}

/// The faults of a track of sound that begins or ends apart from the pictures.
fn apart(track: usize, sound: (f64, f64), pictures: (f64, f64), limit: f64) -> Vec<Fault> {
    let edges = [("begins", sound.0, pictures.0), ("ends", sound.1, pictures.1)];
    let fault = |(edge, sound, pictures): (&str, f64, f64)| {
        let distance = sound - pictures;
        (distance.abs() > limit).then(|| Fault {
            kind: "length_difference",
            track,
            channel: None,
            time: Some((sound.min(pictures), sound.max(pictures))),
            value: Some(distance),
            measure: "seconds",
            limit: Some(limit),
            message: format!("the sound {edge} {:.3} s {} the pictures", distance.abs(), if distance < 0.0 { "before" } else { "after" }),
        })
    };
    edges.into_iter().filter_map(fault).collect()
}

// ---------- the file ----------

fn examine_wav(input: Input, params: &Params) -> R<Report> {
    let pcm = Pcm::of_any_channels(input)?;
    let mut listener = Listener::new(pcm.wav.channels as usize, pcm.wav.sample_rate, [pcm.wav.bits_per_sample, pcm.wav.valid_bits], params);
    for part in pcm.parts() {
        listener.push(&part?);
    }
    let mut report = Report { audio_tracks: 1, ..Report::default() };
    listener.finish(&mut report, 0, 0.0, pcm.frames(), params);
    Ok(report)
}

/// Examine the tracks of sound, and return the track and the time of each of them.
fn examine_sound(input: &Input, movie: Option<&Movie>, params: &Params, report: &mut Report) -> R<Vec<(usize, (f64, f64))>> {
    let indices: Vec<usize> = match movie {
        Some(movie) => (0..movie.tracks.len()).filter(|&index| movie.tracks[index].kind == "audio").collect(),
        None => vec![0],
    };
    report.audio_tracks = indices.len();
    let mut times = Vec::new();
    for (number, &index) in indices.iter().enumerate() {
        let sound = Sound::of_input(input.clone(), number + 1);
        let Some(sound) = report.examined("sound", index, sound)? else { continue };
        let end = sound.start_time + sound.samples as f64 / sound.sample_rate as f64;
        times.push((index, (sound.start_time, end)));
        let listener = listen(&sound, params);
        if let Some(listener) = report.examined("sound", index, listener)? {
            listener.finish(report, index, sound.start_time, sound.samples, params);
        }
    }
    Ok(times)
}

fn examine_pictures(movie: &Movie, params: &Params, report: &mut Report) -> R<Option<(f64, f64)>> {
    let tracks: Vec<usize> = (0..movie.tracks.len()).filter(|&index| movie.tracks[index].kind == "video").collect();
    report.video_tracks = tracks.len();
    let Some((&first, others)) = tracks.split_first() else { return Ok(None) };
    for &other in others {
        report.skip("pictures", other, "only the first track of pictures is examined".to_string());
    }

    let pictures = Pictures::new(movie, first);
    if let Some(pictures) = report.examined("still_picture", first, pictures)? {
        let still = look(&pictures, params);
        if let Some(still) = report.examined("still_picture", first, still)? {
            report.pictures = still.count;
            let expected = pictures.times().count() as u64;
            report.checks.push(Check { name: "pictures", track: first, expected, actual: still.count });
            report.faults.extend(still.found.iter().map(|&(start, end, count, greatest)| Fault {
                kind: "still_picture",
                track: first,
                channel: None,
                time: Some((start, end)),
                value: Some(greatest),
                measure: "difference",
                limit: Some(params.still_difference),
                message: format!("the picture stands still for {:.3} s ({count} pictures)", end - start),
            }));
        }
    }
    let times = times(movie, first);
    let times = report.examined("uneven_times", first, times)?;
    report.faults.extend(times.as_ref().and_then(|times| times.fault(first)));
    if times.is_none() {
        report.skip("length_difference", first, "the times of the pictures are not known".to_string());
    }
    Ok(times.map(|times| times.span))
}

/// Examine a file.
pub fn examine(input: Input, params: &Params) -> R<Report> {
    let format = probe::read(input.clone())?.format;
    let mut report = match probe::kind(&input)? {
        Kind::Wav => examine_wav(input, params)?,
        Kind::MpegAudio(_) => {
            let mut report = Report::default();
            examine_sound(&input, None, params, &mut report)?;
            report
        }
        Kind::Movie => {
            let movie = Movie::read_input(input.clone())?;
            let mut report = Report::default();
            let sounds = examine_sound(&input, Some(&movie), params, &mut report)?;
            if let Some(span) = examine_pictures(&movie, params, &mut report)? {
                for (track, time) in sounds {
                    report.faults.extend(apart(track, time, span, params.length_difference));
                }
            }
            report.left_out = movie.foreign.as_ref().map_or_else(Vec::new, |foreign| foreign.lost());
            report
        }
    };
    (report.unrecognized_bytes, report.missing_frames) = (format.unrecognized_bytes, format.missing_frames);
    if report.audio_tracks + report.video_tracks == 0 {
        return Err(unsupported("no_audio_track", "the file has neither sound nor pictures"));
    }
    if let Some(check) = report.checks.iter().find(|check| check.expected != check.actual) {
        return Err(mismatch(&format!("{} check failed: expected {}, found {}", check.name, check.expected, check.actual)));
    }
    let place = |kind: &str| KINDS.iter().position(|other| *other == kind);
    let start = |fault: &Fault| fault.time.map_or(0.0, |time| time.0);
    report.faults.sort_by(|a, b| {
        let key = |fault: &Fault| (fault.track, place(fault.kind));
        key(a).cmp(&key(b)).then(start(a).total_cmp(&start(b))).then(a.channel.cmp(&b.channel))
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::Random;

    const RATE: u32 = 1000;

    fn params() -> Params {
        Params { threshold: -20.0, min_duration: 0.3, ..Params::default() }
    }

    fn heard(samples: &[i32], channels: usize, bits: u16) -> Report {
        let mut report = Report::default();
        let mut listener = Listener::new(channels, RATE, [bits; 2], &params());
        // The borders of the parts must not matter.
        samples.chunks(7 * channels).for_each(|part| listener.push(part));
        listener.finish(&mut report, 0, 0.0, (samples.len() / channels) as u64, &params());
        report
    }

    fn frames(fault: &Fault) -> Range<usize> {
        let (start, end) = fault.time.unwrap();
        (start * RATE as f64).round() as usize..(end * RATE as f64).round() as usize
    }

    /// The runs of `true`, each of at least `least`.
    fn runs(is: &[bool], least: usize) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        let mut start = 0;
        for part in is.chunk_by(|a, b| a == b) {
            if part[0] && part.len() >= least {
                found.push(start..start + part.len());
            }
            start += part.len();
        }
        found
    }

    /// Sound of silent, loud, clipped and turned parts, against §3 as it is written.
    #[test]
    fn sound_is_examined_as_the_specification_states() {
        let mut random = Random(11);
        let mut seen = [0; 5];
        for round in 0..800 {
            let bits = random.one_of(&[16, 24, 32]);
            let full = ((1i64 << (bits - 1)) - 1) as i32;
            let channels = 1 + random.below(3) as usize;
            let mut samples = Vec::new();
            let is_same = random.below(4) == 0;
            for _ in 0..1 + random.below(6) {
                let kinds: Vec<u64> = (0..channels).map(|_| random.below(4)).collect();
                for index in 0..random.below(900) {
                    let base = ((random.below(1 << 20) as f64 / 524288.0 - 1.0) * 0.8 * full as f64) as i32;
                    let of = |kind: u64| match kind {
                        0 => base / 1000,
                        1 => base,
                        2 if index % 50 < 5 => full,
                        2 => base,
                        _ => -base,
                    };
                    samples.extend(kinds.iter().map(|&kind| of(if is_same { kinds[0] } else { kind })));
                }
            }
            let report = heard(&samples, channels, bits);
            let channel = |c: usize| samples.iter().skip(c).step_by(channels).copied().collect::<Vec<i32>>();
            let all: Vec<Vec<i32>> = (0..channels).map(channel).collect();
            let found = |kind: &str, c: Option<usize>| -> Vec<Range<usize>> {
                report.faults.iter().filter(|f| f.kind == kind && f.channel == c).map(frames).collect()
            };
            let count = all[0].len();
            let silent = |c: usize, i: usize| all[c][i].unsigned_abs() as f64 <= 0.1 * (full as f64 + 1.0);

            let together: Vec<bool> = (0..count).map(|i| (0..channels).all(|c| silent(c, i))).collect();
            let together = runs(&together, 300);
            assert_eq!(found("silence", None), together, "round {round}");
            seen[0] += together.len();
            for (c, samples) in all.iter().enumerate() {
                let own: Vec<bool> = (0..count).map(|i| silent(c, i)).collect();
                let own: Vec<Range<usize>> = runs(&own, 300).into_iter().filter(|run| !together.contains(run)).collect();
                assert_eq!(found("silent_channel", Some(c)), own, "round {round}");
                seen[1] += own.len();

                let high: Vec<bool> = samples.iter().map(|&s| s >= full).collect();
                let low: Vec<bool> = samples.iter().map(|&s| s <= -full).collect();
                let mut clipped = [runs(&high, 3), runs(&low, 3)].concat();
                clipped.sort_by_key(|run| run.start);
                let mut joined: Vec<(Range<usize>, usize)> = Vec::new();
                for run in clipped {
                    match joined.last_mut().filter(|last| run.start - last.0.end < 100) {
                        Some(last) => *last = (last.0.start..run.end, last.1 + run.len()),
                        None => joined.push((run.clone(), run.len())),
                    }
                }
                let of = |f: &Fault| (frames(f), f.value.unwrap() as usize);
                let found: Vec<_> = report.faults.iter().filter(|f| f.kind == "clipping" && f.channel == Some(c)).map(of).collect();
                assert_eq!(found, joined, "round {round}");
                seen[2] += found.len();
            }

            let mut opposite = vec![false; count];
            if channels == 2 {
                for start in (0..count).step_by(100) {
                    let block = start..(start + 100).min(count);
                    let sum = |a: usize, b: usize| block.clone().map(|i| all[a][i] as f64 * all[b][i] as f64).sum::<f64>();
                    let limit = (0.1 * (full as f64 + 1.0)).powi(2) * block.len() as f64;
                    let (left, right) = (sum(0, 0), sum(1, 1));
                    let is = left > limit && right > limit && sum(0, 1) / (left * right).sqrt() <= OPPOSITE;
                    opposite[block].fill(is);
                }
            }
            let opposite = runs(&opposite, 300);
            assert_eq!(found("opposite_phase", None), opposite, "round {round}");
            seen[3] += opposite.len();
            let is_equal = channels == 2 && all[0] == all[1] && (0..count).any(|i| !silent(0, i));
            assert_eq!(report.count("identical_channels"), is_equal as usize, "round {round}");
            seen[4] += is_equal as usize;
            assert_eq!(report.skipped.len(), if channels > 2 { 2 } else { 0 });
            assert!(report.checks.iter().all(|check| check.expected == check.actual));
        }
        assert!(seen.iter().all(|&count| count > 20), "{seen:?}");
    }

    #[test]
    fn a_duration_of_whole_samples_is_not_rounded_up() {
        for rate in [44100u32, 48000, 96000] {
            for tenths in 1..200u32 {
                let params = Params { min_duration: format!("{}.{}", tenths / 10, tenths % 10).parse().unwrap(), ..Params::default() };
                assert_eq!(params.least_frames(rate), (rate / 10 * tenths) as u64, "{tenths} at {rate}");
            }
        }
        assert_eq!(Params { min_duration: 0.100001, ..Params::default() }.least_frames(48000), 4801);
        assert_eq!(Params { min_duration: 0.0, ..Params::default() }.least_frames(48000), 1);
    }

    /// This takes a third of a second. With each run compared with each other one, it was
    /// almost a minute.
    #[test]
    fn many_short_runs_are_examined_quickly() {
        let params = Params { min_duration: 0.0, ..params() };
        let samples: Vec<i32> = (0..1 << 20).map(|at| if at / 2 % 2 == 0 { 0 } else { 20000 }).collect();
        let begin = std::time::Instant::now();
        let (mut report, mut listener) = (Report::default(), Listener::new(2, RATE, [16; 2], &params));
        listener.push(&samples);
        listener.finish(&mut report, 0, 0.0, 1 << 19, &params);
        assert!(begin.elapsed().as_secs() < 15);
        // Silence in both channels is no fault of one of them.
        assert_eq!(report.faults.iter().filter(|fault| fault.kind == "silence").count(), 1 << 18);
        assert!(report.faults.iter().all(|fault| fault.kind != "silent_channel"));
    }

    #[test]
    fn bits_that_do_not_count_are_no_part_of_full_scale() {
        let mut listener = Listener::new(1, RATE, [24, 20], &params());
        listener.push(&[0x7FFFF0, 0x7FFFF0, 0x7FFFF0, 0, -0x7FFFF0, -0x800000, -0x800000, 0, 0x7FFFE0, 0x7FFFE0, 0x7FFFE0]);
        listener.clipping[0].end(100);
        // Two runs of three, close to each other. The largest value but one is not clipped.
        assert_eq!(listener.clipping[0].found, [(0, 7, 6, 3)]);
    }

    #[test]
    fn a_sine_at_full_scale_is_not_clipped() {
        let at = |i: usize| (32767.0 * crate::math::sin_pi(i as f64 / 24.0)).round() as i32;
        assert_eq!(heard(&(0..4800).map(at).collect::<Vec<_>>(), 1, 16).count("clipping"), 0);
        let high = |i: usize| (40000.0 * crate::math::sin_pi(i as f64 / 24.0)).round().clamp(-32768.0, 32767.0) as i32;
        let report = heard(&(0..4800).map(high).collect::<Vec<_>>(), 1, 16);
        assert_eq!(report.count("clipping"), 1);
        assert_eq!(report.faults.iter().find(|f| f.kind == "clipping").map(frames), Some(8..4793));
    }

    /// The first picture of a part is the reference, so that a slow movement does not
    /// stand still.
    #[test]
    fn the_greatest_difference_fits() {
        assert_eq!(difference(&[0; 1000], &[255; 1000]), 1.0);
        assert_eq!(difference(&[7, 9, 200, 0], &[9, 7, 200, 251]), 1.0 / 4.0);
    }

    #[test]
    fn pictures_stand_still_as_long_as_they_look_like_the_first_one() {
        let run = |levels: &[u8], pause: usize| {
            let mut still = Still { limit: 0.01, least: 0.5, open: None, found: Vec::new(), count: 0 };
            for (index, &level) in levels.iter().enumerate() {
                let start = (index + if index >= pause { 5 } else { 0 }) as f64 / 10.0;
                still.push(vec![level; 5000], (start, start + 0.1));
            }
            still.close();
            let round = |x: f64| (x * 10.0).round() as u32;
            still.found.iter().map(|&(a, b, count, _)| (round(a), round(b), count)).collect::<Vec<_>>()
        };
        assert_eq!(run(&[9, 50, 50, 51, 52, 50, 50, 90], 99), [(1, 7, 6)]);
        assert_eq!(run(&[50, 51, 52, 53, 54, 55, 56, 57], 99), []);
        assert_eq!(run(&[50; 8], 99), [(0, 8, 8)]);
        assert_eq!(run(&[50; 4], 99), []);
        assert_eq!(run(&[50; 12], 6), [(0, 6, 6), (11, 17, 6)]);
    }

    /// Where the finding begins, and how many pictures it counts.
    fn uneven(sequences: Vec<Sequence>, slack: i128) -> Option<(i128, usize)> {
        let times = Times { sequences, span: (0.0, 9.0), slack, second: 1000 };
        times.fault(0).map(|fault| ((fault.time.unwrap().0 * 1000.0).round() as i128, fault.value.unwrap() as usize))
    }

    #[test]
    fn a_constant_rate_survives_rounding_and_nothing_else_does() {
        for (ticks, of) in [(1001.0, 30.0), (1001.0, 60.0), (1000.0, 24.0), (1000.0, 120.0), (1000.0, 25.0)] {
            for round in [f64::round as fn(f64) -> f64, f64::floor] {
                for count in [2, 3, 4, 5, 6, 10, 500] {
                    let begins: Vec<i128> = (0..count).map(|i| round(i as f64 * ticks / of) as i128).collect();
                    assert_eq!(uneven(vec![begins.clone()], 1), None, "{ticks}/{of}, {count}");
                    // A picture that is missing anywhere but at the ends is noticed.
                    for gone in (1..count - 1).filter(|_| count > 3) {
                        let mut less = begins.clone();
                        less.remove(gone);
                        let (at, pictures) = uneven(vec![less], 1).unwrap_or_else(|| panic!("{ticks}/{of}, {gone} of {count}"));
                        if count > 6 {
                            // The one in front of the gap, and no other.
                            assert_eq!((at, pictures), (begins[gone - 1], 1), "{ticks}/{of}, {gone} of {count}");
                        }
                    }
                }
            }
        }
        // A rate that changes slowly has durations that differ by no more than rounding.
        let slow: Vec<i128> = (0..200i128).map(|i| i * 40 + (i - 100).max(0)).collect();
        assert_eq!(uneven(vec![slow], 1), Some((200, 191)));
        // A tick as long as a picture is no error of rounding.
        assert_eq!(uneven(vec![vec![0, 1, 2, 4, 5, 6]], 1), Some((2, 1)));
        assert_eq!(uneven(vec![vec![0, 3000, 6000, 9000, 12100]], 1), Some((9000, 1)));
    }

    #[test]
    fn parts_with_rates_of_their_own_are_uneven_together() {
        let part = |start: i128, each: i128| (0..20).map(|i| start + i * each).collect::<Sequence>();
        assert_eq!(uneven(vec![part(0, 40), part(5000, 40)], 1), None);
        assert_eq!(uneven(vec![part(0, 40), part(5000, 33)], 1), Some((5000, 19)));
        // A short part agrees with rates that do not agree with each other, wherever it stands.
        let row = |from: i128, each: i128| -> Sequence { (0..100).map(|i| from + each * i).collect() };
        let (short, slow, fast) = (vec![0, 3600], |from| row(from, 3750), |from| row(from, 3600));
        for parts in [vec![short.clone(), fast(10_000), slow(900_000)], vec![slow(10_000), short.clone(), fast(900_000)], vec![fast(10_000), slow(900_000), short.clone()]] {
            assert!(uneven(parts, 91).is_some());
        }
        // Both agree with the longest part, one from above and one from below.
        let [above, below] = [3618, 3582].map(|each| row(900_000, each)[..11].to_vec());
        for parts in [vec![fast(10_000), above.clone(), below.clone()], vec![below.clone(), fast(10_000), above.clone()]] {
            assert!(uneven(parts, 91).is_some());
        }
        for other in [above, below] {
            assert_eq!(uneven(vec![fast(10_000), other], 91), None);
        }
        assert_eq!(uneven(vec![short.clone(), fast(10_000)], 91), None);
        assert_eq!(uneven(vec![short, slow(10_000)], 91), None);
        assert_eq!(uneven(vec![vec![0], vec![700]], 1), None);
    }

    #[test]
    fn the_ends_of_sound_and_pictures_are_compared() {
        let of = |sound| apart(1, sound, (0.0, 10.0), 0.1).iter().map(|f| (f.value.unwrap() * 10.0).round()).collect::<Vec<_>>();
        assert_eq!(of((0.05, 10.05)), []);
        assert_eq!(of((0.5, 9.0)), [5.0, -10.0]);
        assert_eq!(of((-0.2, 10.0)), [-2.0]);
    }
}
