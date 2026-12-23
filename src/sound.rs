//! The sound that a file presents: which samples of which frames, in which
//! place, and how far that is from the times that the file states. The rules
//! are those of the decode specification, §3 to §6.

use crate::input::Input;
use crate::movie::{Clock, Movie, Samples};
use crate::mpeg_audio::{self, Damage};
use crate::probe::{self, Kind};
use crate::sample_entry::read_esds;
use crate::{aac, corrupt, mp3, unsupported, PErr, R};
use std::collections::BTreeSet;
use std::ops::Range;

/// The samples per channel of a frame of AAC.
const FRAME: i64 = aac::FRAME as i64;
/// A pause between two frames has at least this many samples.
const PAUSE: i64 = FRAME * 3 / 4;
/// So many frames on each side of a pause have to agree on it.
const NEIGHBOURS: usize = 128;
/// How much longer than the sound of the media the output can be, in seconds.
const MORE: i128 = 24 * 60 * 60;
/// The output is handed on in blocks of about this many samples per channel.
const BLOCK: usize = 1 << 16;
/// So many bytes are read at once, if the frames lie one behind the other.
const RUN: u64 = 1 << 20;

/// The sound of a file, before it is decoded.
pub struct Sound {
    coded: Coded,
    pub codec: &'static str,
    pub profile: &'static str,
    pub audio_tracks: usize,
    /// The number of the track among those with sound, from 1.
    pub track: usize,
    pub stream_index: usize,
    pub sample_rate: u32,
    pub channels: usize,
    /// The frames of the track, and how many have to be decoded.
    pub frames: u64,
    pub needed: u64,
    /// The samples per channel of the output, and those of the track in front
    /// of it and behind it.
    pub samples: u64,
    pub priming: u64,
    pub trailing: u64,
    /// How many samples of the output are pauses.
    pub silence: u64,
    /// When the file plays the first sample, in seconds.
    pub start_time: f64,
    /// How far a frame of the output is from the time at which the file plays
    /// it, at most.
    pub drift: f64,
    /// How long the file plays the sound, and how exactly it states that.
    pub duration: f64,
    pub tolerance: f64,
}

enum Coded {
    Aac { movie: Movie, config: aac::Config, layout: Layout, parts: Vec<Part> },
    Mp3 { input: Input },
}

/// What was decoded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Decoded {
    pub frames: u64,
    /// The frames whose data begins in front of the file.
    pub silent_frames: u64,
}

impl Sound {
    /// Find the sound of the track `track`, counted from 1 among those with
    /// sound, of the file at `path`.
    pub fn open(path: &str, track: usize) -> R<Sound> {
        let input = Input::open(path)?;
        match probe::kind(&input)? {
            Kind::Wav => Err(unsupported("unsupported_format", "a WAV file has nothing to decode")),
            Kind::Movie => Sound::of_movie(Movie::read_input(input)?, track),
            Kind::MpegAudio(stream) => Sound::of_mpeg_audio(input, &stream, track),
        }
    }

    /// Refuse sound that the file plays at other times than its frames give.
    pub fn check_times(&self) -> R<()> {
        if self.drift <= self.tolerance {
            return Ok(());
        }
        let message = format!("the times of the file differ from its sound by up to {:.3} s", self.drift);
        Err(PErr::new("verification_failed", "mismatch", message))
    }

    /// Decode the sound. `sink` gets the samples of the output in blocks, with
    /// a vector for each channel.
    pub fn decode(&self, mut sink: impl FnMut(&[Vec<f32>]) -> R<()>) -> R<Decoded> {
        let mut blocks = Blocks { samples: vec![Vec::new(); self.channels], sink: &mut sink };
        let decoded = match &self.coded {
            Coded::Aac { movie, config, layout, parts } => {
                let samples = &movie.tracks[self.stream_index].samples;
                let mut frames = 0;
                for part in parts {
                    blocks.pause(part.pause)?;
                    frames += decode_part(movie, samples, *config, layout, part, &mut blocks)?;
                }
                Decoded { frames, silent_frames: 0 }
            }
            Coded::Mp3 { input } => self.decode_mpeg_audio(input, &mut blocks)?,
        };
        blocks.hand_on(1)?;
        Ok(decoded)
    }
}

/// A sample as an integer of 16 bits.
pub fn quantized(sample: f32) -> i16 {
    let scaled = (sample.clamp(-1.0, 1.0) * 32767.0) as f64;
    // Rounds to the nearest integer, halves away from zero.
    (scaled + 0.5f64.copysign(scaled)) as i16
}

/// The index of the track with the number `track` of `count` ones.
fn index_of(track: usize, count: usize) -> R<usize> {
    let index = track.checked_sub(1).filter(|&index| index < count);
    index.ok_or_else(|| {
        PErr::new("invalid_argument", "track_out_of_range", format!("--track {track} out of range (1..={count})"))
    })
}

/// State in an error which frame has it.
fn in_frame(e: PErr, frame: u64, time: f64, position: u64) -> PErr {
    let time = time.max(0.0);
    let details = format!("{{\"frame\":{frame},\"time\":{time:.6},\"position\":{position}}}");
    PErr { message: format!("frame {frame} at {time:.3} s: {}", e.message), details: Some(details), ..e }
}

/// Collects samples and hands them on in blocks.
struct Blocks<'a> {
    samples: Vec<Vec<f32>>,
    sink: &'a mut dyn FnMut(&[Vec<f32>]) -> R<()>,
}

impl Blocks<'_> {
    fn len(&self) -> usize {
        self.samples[0].len()
    }

    /// Hand the samples on, if there are at least `least` of them.
    fn hand_on(&mut self, least: usize) -> R<()> {
        if self.len() >= least {
            (self.sink)(&self.samples)?;
            self.samples.iter_mut().for_each(Vec::clear);
        }
        Ok(())
    }

    /// Of the samples from `from` on, keep only `range`.
    fn keep(&mut self, from: usize, range: Range<i64>) {
        for samples in &mut self.samples {
            samples.truncate(from + range.end as usize);
            samples.drain(from..from + range.start as usize);
        }
    }

    fn pause(&mut self, mut count: i64) -> R<()> {
        while count > 0 {
            let more = count.min(BLOCK as i64);
            let length = self.len() + more as usize;
            self.samples.iter_mut().for_each(|samples| samples.resize(length, 0.0));
            self.hand_on(BLOCK)?;
            count -= more;
        }
        Ok(())
    }
}

/// What lies in both ranges. An empty part of `a` if nothing does.
fn common(a: Range<i64>, b: &Range<i64>) -> Range<i64> {
    let start = b.start.clamp(a.start, a.end);
    start..b.end.clamp(start, a.end)
}

// ===================== AAC in MP4 and MOV =====================

/// When the frames of a track begin: by the times that the file states, and by
/// their sound.
struct Layout {
    count: usize,
    timescale: u32,
    rate: u32,
    /// For each row of frames with the same duration: its first frame, when
    /// that begins within the media, and the duration.
    rows: Vec<(usize, i64, u32)>,
    /// For each pause: the frame behind it, and the samples of all pauses up to
    /// there.
    pauses: Vec<(usize, i64)>,
}

impl Layout {
    fn new(samples: &Samples, timescale: u32, rate: u32) -> Layout {
        let shift = samples.shifts().runs().first().map_or(0, |run| run.1 as i64);
        let (mut frame, mut time) = (0, samples.start + shift);
        let rows = samples.durations().runs().iter().map(|&(count, duration)| {
            let row = (frame, time, duration);
            frame += count as usize;
            time += count as i64 * duration as i64;
            row
        });
        let rows = rows.collect();
        let layout = Layout { count: samples.count(), timescale, rate, rows, pauses: Vec::new() };
        Layout { pauses: layout.find_pauses(), ..layout }
    }

    /// When a frame begins within the media, in units of its timescale.
    fn time(&self, frame: usize) -> i64 {
        let row = self.rows.partition_point(|row| row.0 <= frame).saturating_sub(1);
        self.rows.get(row).map_or(0, |&(first, time, duration)| time + (frame - first) as i64 * duration as i64)
    }

    /// How long the last frame lasts, in the same units.
    fn last_duration(&self) -> u32 {
        self.rows.last().map_or(0, |row| row.2)
    }

    /// The sample of the sound at which a frame begins. The frames and the
    /// pauses follow each other.
    fn position(&self, frame: usize) -> i64 {
        let before = self.pauses.partition_point(|pause| pause.0 <= frame);
        frame as i64 * FRAME + self.pauses[..before].last().map_or(0, |pause| pause.1)
    }

    /// The last frame that begins at a sample or before it.
    fn frame_at(&self, sample: i64) -> usize {
        partition(self.count, |frame| self.position(frame) <= sample).saturating_sub(1)
    }

    /// The samples in `range` that are pauses.
    fn silence(&self, range: &Range<i64>) -> i64 {
        let first = self.pauses.partition_point(|&(frame, _)| self.position(frame) <= range.start);
        let pauses = (first..self.pauses.len()).map(|i| {
            let (frame, total) = self.pauses[i];
            let end = self.position(frame);
            end - (total - i.checked_sub(1).map_or(0, |before| self.pauses[before].1))..end
        });
        pauses.take_while(|pause| pause.start < range.end).map(|pause| common(pause, range)).map(|p| p.end - p.start).sum()
    }

    /// Find the pauses. Behind one of them, all frames are later than they would
    /// be without it, so the frame in front of it lasts longer.
    fn find_pauses(&self) -> Vec<(usize, i64)> {
        let (rate, timescale) = (self.rate as i128, self.timescale as i128);
        let is_long = |duration: u32| duration as i128 * rate >= (FRAME + PAUSE) as i128 * timescale;
        let ends = self.rows.iter().skip(1).map(|row| row.0).chain([self.count]);
        let long: Vec<Range<usize>> =
            self.rows.iter().zip(ends).filter(|(row, _)| is_long(row.2)).map(|(row, end)| row.0..end).collect();
        if long.iter().map(|row| row.len()).sum::<usize>() * 2 > self.count {
            // The times contradict the sample rate everywhere.
            return Vec::new();
        }
        // How much later a frame is than without any pause: the number of
        // samples, times the timescale.
        let late = |frame: usize| {
            let (time, position) = (self.time(frame) - self.time(0), frame as i64 * FRAME);
            time as i128 * rate - position as i128 * timescale
        };
        let (mut pauses, mut total) = (Vec::new(), 0);
        for frame in long.into_iter().flatten().filter(|frame| frame + 1 < self.count) {
            let (mut before, mut behind) = (late(frame), late(frame + 1));
            let is_pause = (0..NEIGHBOURS).all(|distance| {
                if frame + 1 + distance < self.count {
                    behind = behind.min(late(frame + 1 + distance));
                }
                if let Some(frame) = frame.checked_sub(distance) {
                    before = before.max(late(frame));
                }
                behind - before >= PAUSE as i128 * timescale
            });
            // The sound behind it begins at its time, however long the sound in
            // front of it has become.
            let sum = rounded(behind, timescale) as i64;
            if is_pause && sum > total {
                total = sum;
                pauses.push((frame + 1, total));
            }
        }
        pauses
    }
}

/// a / b, rounded to the nearest integer, halves upwards.
fn rounded(a: i128, b: i128) -> i128 {
    (2 * a + b).div_euclid(2 * b)
}

/// How many of the first `count` numbers fulfil a condition that no number
/// fulfils behind one that does not.
fn partition(count: usize, holds: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (0, count);
    while low < high {
        let middle = low + (high - low) / 2;
        match holds(middle) {
            true => low = middle + 1,
            false => high = middle,
        }
    }
    low
}

/// A part of the media that the output has.
#[derive(Debug, PartialEq)]
struct Part {
    /// The samples of the pause in front of it.
    pause: i64,
    /// Its place in the sound of the media.
    samples: Range<i64>,
    /// The frames that have to be decoded for it.
    frames: Range<usize>,
    /// How much later than its time within the media a frame is played, in
    /// seconds.
    delay: f64,
}

/// The parts of the media that the output has, and when the movie plays them.
struct Placed {
    parts: Vec<Part>,
    start_time: f64,
    drift: f64,
    duration: f64,
    tolerance: f64,
}

fn place(movie: &Movie, index: usize, layout: &Layout) -> R<Placed> {
    let Layout { count, timescale, rate, .. } = *layout;
    let clock = Clock::new([movie.timescale, timescale, rate]);
    let nothing = || unsupported("no_samples", "the file plays no sound of the track");
    let last = count.checked_sub(1).ok_or_else(nothing)?;
    let time = |frame: usize| clock.ticks(layout.time(frame), timescale);

    // The sound ends with the last frame, unless the file states an end that
    // lies at least a unit of the timescale earlier.
    let (full, stated) = (clock.ticks(FRAME, rate), layout.last_duration());
    let is_short = stated > 0 && (stated as i128 + 1) * rate as i128 <= FRAME as i128 * timescale as i128;
    let stated = clock.ticks(stated as i64, timescale);
    let end = time(last) + if is_short { stated } else { full };
    // An end that lies less than a unit of the movie timescale in front of the
    // end of the media cannot be told apart from it.
    let unit = clock.ticks(1, movie.timescale);
    let is_end = |time_of: i128| (time(last) + stated).min(end) - time_of < unit;

    // The sample that is played at a time within the media.
    let sample_at = |at: i128| {
        let frame = partition(count, |frame| time(frame) <= at).saturating_sub(1);
        let start = layout.position(frame);
        let end = if frame < last { layout.position(frame + 1) } else { start + FRAME };
        start + clock.units(at - time(frame), rate).clamp(0, (end - start) as i128) as i64
    };

    let pieces = movie.timeline(index, clock).pieces;
    let most = count as i128 * FRAME as i128 + MORE * rate as i128;
    let (mut parts, mut length, mut drift) = (Vec::new(), 0i64, 0);
    let mut played: Option<Range<i128>> = None;
    for (i, piece) in pieces.iter().enumerate() {
        let mut until = piece.media + piece.end - piece.start;
        if is_end(until) {
            until = end;
        }
        if let Some(next) = pieces.get(i + 1) {
            until = until.min(piece.media + next.start - piece.start);
        }
        let samples = sample_at(piece.media)..sample_at(until);
        if samples.is_empty() {
            continue;
        }
        // Behind a pause, the sound begins at its time again, even if the parts
        // in front of the pause were not exactly as long as the file states.
        let before = played.unwrap_or(piece.start..piece.start);
        let from = before.start;
        let follows = piece.start <= before.end;
        let pause = if follows { 0 } else { (clock.units(piece.start - from, rate) - length as i128).max(0) };
        played = Some(from..piece.start + until - piece.media);
        if length as i128 + pause + (samples.end - samples.start) as i128 > most {
            let message = "the edit list makes the sound more than 24 hours longer than its media";
            return Err(unsupported("unsupported_edit_list", message));
        }
        length += pause as i64;

        // The times at which the output and the movie have the part itself and
        // the frames that begin in it.
        let distance = |sample: i64, at: i128| {
            let output = clock.ticks(length + sample - samples.start, rate);
            (output - (piece.start - from + at - piece.media)).abs()
        };
        let frames = partition(count, |frame| time(frame) < piece.media)..partition(count, |frame| time(frame) < until);
        let distances = frames.map(|frame| distance(layout.position(frame), time(frame)));
        drift = distances.chain([distance(samples.start, piece.media)]).fold(drift, i128::max);

        // The windows of neighbouring frames overlap, so the frame in front is
        // needed, too.
        let first = layout.frame_at(samples.start);
        let first = first + (samples.start >= layout.position(first) + FRAME) as usize;
        let behind = layout.frame_at(samples.end - 1) + 1;
        let frames = if first < behind { first.saturating_sub(1)..behind } else { behind..behind };
        length += samples.end - samples.start;
        parts.push(Part { pause: pause as i64, samples, frames, delay: clock.seconds(piece.start - piece.media) });
    }
    let played = played.ok_or_else(nothing)?;
    let duration = clock.seconds(played.end - played.start);
    Ok(Placed {
        parts,
        start_time: clock.seconds(played.start),
        drift: clock.seconds(drift),
        duration,
        // Clocks that differ by a thousandth are common, and one pair of them
        // is 1000 : 1001.
        tolerance: clock.seconds(full + clock.ticks(1, timescale) + unit) + 0.002 * duration,
    })
}

/// What a sample entry states about the coding of its frames.
fn config_of(movie: &Movie, index: usize, entry: usize) -> R<aac::Config> {
    let track = &movie.tracks[index];
    let (typ, place) = &track.entries[entry];
    let esds = read_esds(&movie.moov, track.stsd_version, place.start, place.end);
    let is_aac = typ == b"mp4a" && esds.object_type_indication.unwrap_or(0x40) == 0x40;
    if !is_aac {
        let codec = movie.describe(index, entry)?.codec;
        return Err(unsupported("unsupported_codec", &format!("track {index} is not MPEG-4 AAC, but {codec}")));
    }
    if esds.asc.is_empty() {
        let message = format!("track {index} has no AudioSpecificConfig in an esds box");
        return Err(corrupt("missing_required_box", &message));
    }
    aac::Config::parse(&esds.asc)
}

impl Sound {
    fn of_movie(movie: Movie, track: usize) -> R<Sound> {
        let audio: Vec<usize> = (0..movie.tracks.len()).filter(|&index| movie.tracks[index].kind == "audio").collect();
        if audio.is_empty() {
            return Err(unsupported("no_audio_track", "the file has no audio track"));
        }
        let index = audio[index_of(track, audio.len())?];
        let selected = &movie.tracks[index];

        let mut entries: BTreeSet<u32> = selected.samples.entries().runs().iter().map(|run| run.1).collect();
        if entries.is_empty() {
            entries.insert(0);
        }
        let configs = entries.into_iter().map(|entry| config_of(&movie, index, entry as usize)).collect::<R<Vec<_>>>()?;
        let config = configs[0];
        if configs.iter().any(|other| *other != config) {
            let message = "the sample entries of the track state different sample rates or channels";
            return Err(unsupported("unsupported_format", message));
        }
        if selected.samples.shifts().runs().len() > 1 {
            let message = "the composition offsets of the frames differ from each other";
            return Err(unsupported("unsupported_format", message));
        }
        if selected.changes_speed() {
            let message = "the edit list plays a part of the track at a speed other than 1.0";
            return Err(unsupported("unsupported_edit_list", message));
        }

        let layout = Layout::new(&selected.samples, selected.timescale, config.sample_rate);
        let Placed { parts, start_time, drift, duration, tolerance } = place(&movie, index, &layout)?;
        let (first, last) = (&parts[0].samples, &parts[parts.len() - 1].samples);
        let sum = |of: &dyn Fn(&Part) -> i64| parts.iter().map(of).sum::<i64>() as u64;
        Ok(Sound {
            codec: "aac",
            profile: "LC",
            audio_tracks: audio.len(),
            track,
            stream_index: index,
            sample_rate: config.sample_rate,
            channels: config.channels,
            frames: layout.count as u64,
            needed: sum(&|part| part.frames.len() as i64),
            samples: sum(&|part| part.pause + part.samples.end - part.samples.start),
            priming: first.start as u64,
            trailing: (layout.position(layout.count - 1) + FRAME - last.end) as u64,
            silence: sum(&|part| part.pause + layout.silence(&part.samples)),
            start_time,
            drift,
            duration,
            tolerance,
            coded: Coded::Aac { config, layout, parts, movie },
        })
    }
}

/// Decode the frames of a part and hand on its samples and pauses. Returns the
/// number of frames.
fn decode_part(
    movie: &Movie,
    samples: &Samples,
    config: aac::Config,
    layout: &Layout,
    part: &Part,
    blocks: &mut Blocks,
) -> R<u64> {
    let within = |range: Range<i64>| {
        let start = range.start;
        let common = common(range, &part.samples);
        common.start - start..common.end - start
    };
    if part.frames.is_empty() {
        blocks.pause(part.samples.end - part.samples.start)?;
    }
    let mut decoder = aac::Decoder::new(config);
    let mut frames = samples.range(part.frames.clone()).peekable();
    let mut number = part.frames.start;
    let mut bytes = Vec::new();
    while let Some(first) = frames.next() {
        // Read the frames that lie one behind the other together.
        let mut row = vec![first];
        let mut end = first.offset + first.size as u64;
        while let Some(next) = frames.next_if(|next| next.offset == end && end - first.offset + next.size as u64 <= RUN) {
            end += next.size as u64;
            row.push(next);
        }
        bytes.resize((end - first.offset) as usize, 0);
        movie.read(first.offset, &mut bytes)?;
        for frame in row {
            let unit = &bytes[(frame.offset - first.offset) as usize..][..frame.size as usize];
            let from = blocks.len();
            decoder.decode(unit, &mut blocks.samples).map_err(|e| {
                let time = part.delay + frame.composition() as f64 / layout.timescale as f64;
                in_frame(e, number as u64, time, frame.offset)
            })?;
            let start = layout.position(number);
            blocks.keep(from, within(start..start + FRAME));
            number += 1;
            if number < layout.count {
                let pause = within(start + FRAME..layout.position(number));
                blocks.pause(pause.end - pause.start)?;
            }
            blocks.hand_on(BLOCK)?;
        }
    }
    Ok(part.frames.len() as u64)
}

// ===================== MP3 =====================

impl Sound {
    fn of_mpeg_audio(input: Input, stream: &mpeg_audio::Stream, track: usize) -> R<Sound> {
        let header = &stream.header;
        if header.layer != 3 {
            let message = format!("only layer III of MPEG audio can be decoded, and this is {}", header.codec());
            return Err(unsupported("unsupported_format", &message));
        }
        index_of(track, 1)?;
        let samples = stream.samples();
        let priming = stream.info.and_then(|info| info.delay_and_padding).map_or(0, |(delay, _)| delay as u64 + 529);
        let all = stream.frames * header.samples() as u64;
        let sound = Sound {
            coded: Coded::Mp3 { input },
            codec: "mp3",
            profile: match header.sample_rate {
                32000.. => "MPEG-1 Layer III",
                16000.. => "MPEG-2 Layer III",
                _ => "MPEG-2.5 Layer III",
            },
            audio_tracks: 1,
            track,
            stream_index: 0,
            sample_rate: header.sample_rate,
            channels: header.channels as usize,
            frames: stream.frames,
            needed: stream.frames,
            samples,
            priming,
            trailing: all.saturating_sub(priming + samples),
            silence: 0,
            start_time: 0.0,
            drift: 0.0,
            duration: samples as f64 / header.sample_rate as f64,
            tolerance: 1e-6,
        };
        if let Some((damage, position, frame)) = stream.damage {
            let e = match damage {
                Damage::Cut => corrupt("truncated", "the file ends inside the frame"),
                Damage::Unknown => corrupt("invalid_bitstream", "bytes that belong to nothing lie in front of the frame"),
                Damage::Other(other) => {
                    let of = |header: &mpeg_audio::Header| {
                        format!("{} with {} Hz and {} channel(s)", header.codec(), header.sample_rate, header.channels)
                    };
                    let message = format!("the file begins as {}, and goes on as {}", of(header), of(&other));
                    unsupported("unsupported_format", &message)
                }
            };
            return Err(in_frame(e, frame, sound.time_of(frame), position));
        }
        if samples == 0 {
            return Err(unsupported("no_samples", "the tag of the file leaves no sample of its frames"));
        }
        Ok(sound)
    }

    /// When a frame of an MP3 file is played, in seconds.
    fn time_of(&self, frame: u64) -> f64 {
        let size = if self.sample_rate < 32000 { 576 } else { 1152 };
        (frame as f64 * size as f64 - self.priming as f64) / self.sample_rate as f64
    }

    fn decode_mpeg_audio(&self, input: &Input, blocks: &mut Blocks) -> R<Decoded> {
        let mut decoder = mp3::Decoder::new();
        let (mut decoded, mut at) = (Decoded { frames: 0, silent_frames: 0 }, 0);
        let part = self.priming as i64..(self.priming + self.samples) as i64;
        mpeg_audio::scan(input, |position, header, frame| {
            let from = blocks.len();
            let is_complete = decoder.decode(frame, &mut blocks.samples);
            let is_complete = is_complete.map_err(|e| in_frame(e, decoded.frames, self.time_of(decoded.frames), position))?;
            decoded.frames += 1;
            decoded.silent_frames += !is_complete as u64;
            let end = at + header.samples() as i64;
            let kept = common(at..end, &part);
            blocks.keep(from, kept.start - at..kept.end - at);
            at = end;
            blocks.hand_on(BLOCK)
        })?;
        Ok(decoded)
    }
}

#[cfg(test)]
#[path = "sound_tests.rs"]
mod tests;
