//! The sound that a file presents: which samples of which frames, in which
//! place, and how far that is from the times that the file states. The rules
//! are those of the decode specification, §3 to §6.

use crate::input::{Input, Source};
use crate::movie::{Clock, Movie, Samples};
use crate::mpeg_audio::{self, Damage};
use crate::parallel::{self, Helpers};
use crate::probe::{self, Kind};
use crate::md5::Md5;
use crate::sample_entry::{entry_content, read_esds, windows_sound};
use crate::{aac, ac3, adpcm_file, corrupt, flac, flac_file, g7xx, mp3, mpeg_audio_codec, unsupported, wav, PErr, R};
use std::collections::{BTreeSet, VecDeque};
use std::ops::Range;
use std::sync::mpsc::{channel, sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::{Scope, ScopedJoinHandle};

/// The samples per channel of a frame of AAC.
const FRAME: i64 = aac::FRAME as i64;
/// A pause between two frames has at least this many samples.
const PAUSE: i64 = FRAME * 3 / 4;
/// The times of so many frames on each side of a frame say whether it has a
/// pause behind it, and whether it only came late.
const NEIGHBOURS: usize = 128;
/// How much longer than the sound of the media the output can be, in seconds.
const MORE: i128 = 24 * 60 * 60;
/// The output is handed on in blocks of about this many samples per channel.
const BLOCK: usize = 1 << 16;
/// So many frames are decoded by a thread in one go, or fewer if they have at
/// least so many bytes. Frames that the standards allow never have.
const PIECE: usize = 64;
const LARGE: usize = 1 << 17;
/// So many bytes at most are read at once, or as many as one frame has.
const ROW: u64 = 1 << 16;
/// A frame of the layers I and II sounds into the 480 samples behind it, and the shortest one
/// has 384.
const MP2_RUN_UP: usize = 2;
/// More threads than this would only wait for the one that takes their samples.
const WORKERS: usize = 8;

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
    /// How many bits the samples have, if the codec has kept all of them.
    pub bits: Option<u32>,
    /// The loudspeakers of the channels, like in a WAV file, if that is stated
    /// and not the usual way.
    pub mask: Option<u32>,
    /// The level of speech that the stream states, in dB of full scale. Players bring it to
    /// -31 dB, and apply the changes of the dynamic range that the stream suggests. Neither is
    /// done here.
    pub dialogue_level: Option<i32>,
    /// The frames of the track, and how many have to be decoded.
    pub frames: u64,
    pub needed: u64,
    /// The samples per channel of the output, and those of the track in front
    /// of it and behind it.
    pub samples: u64,
    pub priming: u64,
    pub trailing: u64,
    /// What states these samples: `edit_list`, `itunsmpb`, `info_tag`, or
    /// `none` if the file states nothing, and everything is output.
    pub trim_source: &'static str,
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
    Track { movie: Movie, config: Config, layout: Layout, parts: Vec<Part> },
    /// The parts lie in the output of the decoder.
    MpegAudio { input: Input, header: mpeg_audio::Header, parts: [Range<u64>; 2] },
    Wav { input: Input, pcm: Pcm, data: Range<u64> },
}

/// The coding of the frames of a track.
#[derive(Clone, PartialEq)]
enum Config {
    Aac(aac::Config),
    /// Also the loudspeakers of the channels, if they are stated.
    Flac(flac::StreamInfo, Option<u32>),
    /// What the first frame states.
    Ac3(Ac3),
    Mp3(mpeg_audio::Header),
    /// The layers I and II.
    Mp2(mpeg_audio::Header),
    Pcm(Pcm),
    Adpcm(adpcm_file::Config),
}

/// Sound that is not compressed, or only by the laws of ITU-T G.711.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Pcm {
    codec: &'static str,
    stored: Stored,
    /// The bytes of a sample.
    width: usize,
    is_little: bool,
    rate: u32,
    channels: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stored {
    Signed,
    /// Half of the range stands for 0.
    Unsigned,
    Float,
    Law(g7xx::Codec),
}

impl Pcm {
    const ALL: [(&'static str, Stored, usize, bool); 14] = [
        ("pcm_u8", Stored::Unsigned, 1, true), ("pcm_s8", Stored::Signed, 1, true),
        ("pcm_s16le", Stored::Signed, 2, true), ("pcm_s16be", Stored::Signed, 2, false),
        ("pcm_s24le", Stored::Signed, 3, true), ("pcm_s24be", Stored::Signed, 3, false),
        ("pcm_s32le", Stored::Signed, 4, true), ("pcm_s32be", Stored::Signed, 4, false),
        ("pcm_f32le", Stored::Float, 4, true), ("pcm_f32be", Stored::Float, 4, false),
        ("pcm_f64le", Stored::Float, 8, true), ("pcm_f64be", Stored::Float, 8, false),
        ("alaw", Stored::Law(g7xx::Codec::Alaw), 1, true), ("mulaw", Stored::Law(g7xx::Codec::Mulaw), 1, true),
    ];

    /// `None` if the codec with this name is another one.
    fn of(codec: &str, rate: u32, channels: usize) -> Option<Pcm> {
        let &(codec, stored, width, is_little) = Pcm::ALL.iter().find(|form| form.0 == codec)?;
        Some(Pcm { codec, stored, width, is_little, rate, channels })
    }

    /// The bits of a sample, if it is an integer.
    fn bits(&self) -> Option<u32> {
        match self.stored {
            Stored::Float => None,
            Stored::Law(_) => Some(16),
            _ => Some(8 * self.width as u32),
        }
    }

    fn bytes(&self, sample: &[u8]) -> [u8; 8] {
        let mut bytes = [0; 8];
        bytes[..sample.len()].copy_from_slice(sample);
        if !self.is_little {
            bytes[..sample.len()].reverse();
        }
        bytes
    }

    fn float(&self, sample: &[u8]) -> f32 {
        let value = u64::from_le_bytes(self.bytes(sample));
        if self.width == 8 { f64::from_bits(value) as f32 } else { f32::from_bits(value as u32) }
    }

    /// A table for the laws, whose 256 values are all that there are.
    fn law(&self) -> R<Vec<i16>> {
        let Stored::Law(law) = self.stored else { return Ok(Vec::new()) };
        g7xx::decode(&(0..=255).collect::<Vec<u8>>(), law)
    }

    /// Read the next `count` samples of every channel, which begin at `offset`.
    fn read<S>(&self, input: &Input, offset: u64, count: usize, value: &impl Fn(&[u8]) -> S, values: &mut [Vec<S>]) -> R<()> {
        let size = count * self.width * self.channels;
        let row = input.bytes(offset, size)?;
        if row.len() < size {
            return Err(corrupt("truncated", "the file ends inside the sound"));
        }
        for (channel, values) in values.iter_mut().enumerate() {
            values.clear();
            values.extend(row.chunks_exact(self.width).skip(channel).step_by(self.channels).map(value));
        }
        Ok(())
    }

    fn integer(&self, law: &[i16], sample: &[u8]) -> i32 {
        let shift = 32 - 8 * self.width as u32;
        let value = u64::from_le_bytes(self.bytes(sample)) as u32;
        match self.stored {
            Stored::Law(_) => law[sample[0] as usize] as i32,
            Stored::Unsigned => value as i32 - (1 << (8 * self.width - 1)),
            _ => (value << shift) as i32 >> shift,
        }
    }
}

/// The sound of all frames of AC-3 or E-AC-3.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Ac3 {
    is_enhanced: bool,
    rate: u32,
    /// `acmod`, and whether there is a channel for low frequencies.
    mode: usize,
    has_lfe: bool,
    /// How many dB speech lies below full scale.
    dialogue: usize,
}

/// The loudspeakers of AC-3 in the order in which it has them (ETSI TS 102 366, table
/// 4.3), by their bits in the mask of a WAV file. The low frequencies come last.
const SPEAKERS: [&[u32]; 8] = [
    &[0x1, 0x2], &[0x4], &[0x1, 0x2], &[0x1, 0x4, 0x2], &[0x1, 0x2, 0x100], &[0x1, 0x4, 0x2, 0x100],
    &[0x1, 0x2, 0x200, 0x400], &[0x1, 0x4, 0x2, 0x200, 0x400],
];

impl Ac3 {
    fn of(frame: &[u8]) -> R<Ac3> {
        let header = ac3::inspect(frame)?;
        let dialogue = ac3::dialogue_level(frame)?;
        Ok(Ac3 { is_enhanced: header.enhanced(), rate: header.rate as u32, mode: header.mode, has_lfe: header.lfe, dialogue })
    }

    fn speakers(&self) -> Vec<u32> {
        SPEAKERS[self.mode].iter().copied().chain(self.has_lfe.then_some(0x8)).collect()
    }

    /// The mask of a WAV file. `None` for one or two channels that have the usual one.
    fn mask(&self) -> Option<u32> {
        let mask = self.speakers().iter().sum();
        (!matches!(mask, 0x3 | 0x4)).then_some(mask)
    }

    /// For each channel of a WAV file, which one of AC-3 it is.
    fn order(&self) -> Vec<usize> {
        let speakers = self.speakers();
        let mut order: Vec<usize> = (0..speakers.len()).collect();
        order.sort_by_key(|&channel| speakers[channel]);
        order
    }

    /// Decode a sample of a movie, which can consist of several frames of E-AC-3.
    fn decode(&self, order: &[usize], decoder: &mut ac3::Decoder, mut data: &[u8], out: &mut [Vec<f32>]) -> R<()> {
        while !data.is_empty() {
            let header = ac3::outline(data)?;
            let (frame, rest) = data.split_at_checked(header.bytes).ok_or_else(|| {
                corrupt("invalid_bitstream", &format!("a frame of AC-3 has {} bytes, and {} are there", header.bytes, data.len()))
            })?;
            let form = (header.enhanced(), header.rate as u32, header.mode, header.lfe);
            if form != (self.is_enhanced, self.rate, self.mode, self.has_lfe) {
                return Err(unsupported("unsupported_format", "the rate or the channels of AC-3 change within the track"));
            }
            let audio = decoder.decode(frame)?;
            for (out, &channel) in out.iter_mut().zip(order) {
                out.extend_from_slice(&audio.planes[channel]);
            }
            if !self.is_enhanced && !rest.is_empty() {
                let message = format!("{} bytes behind the frame of AC-3 in its sample", rest.len());
                return Err(corrupt("invalid_bitstream", &message));
            }
            data = rest;
        }
        Ok(())
    }
}

impl Config {
    fn rate(&self) -> u32 {
        match self {
            Config::Aac(config) => config.sample_rate,
            Config::Flac(info, _) => info.sample_rate,
            Config::Ac3(config) => config.rate,
            Config::Mp3(header) | Config::Mp2(header) => header.sample_rate,
            Config::Pcm(pcm) => pcm.rate,
            Config::Adpcm(config) => config.rate,
        }
    }

    fn channels(&self) -> usize {
        match self {
            Config::Aac(config) => config.channels,
            Config::Flac(info, _) => info.channels,
            Config::Ac3(config) => config.speakers().len(),
            Config::Mp3(header) | Config::Mp2(header) => header.channels as usize,
            Config::Pcm(pcm) => pcm.channels,
            Config::Adpcm(config) => config.channels,
        }
    }

    /// The coding of frames of which some have this one and some have `other`, if
    /// one decoder can read all of them.
    fn of_both(self, other: Config) -> Option<Config> {
        match (self, other) {
            (one, other) if one == other => Some(one),
            (Config::Flac(one, mask), Config::Flac(other, other_mask)) => {
                let form = |info: &flac::StreamInfo| (info.sample_rate, info.channels, info.bits_per_sample);
                let is_alike = form(&one) == form(&other) && mask == other_mask;
                // Each states the totals of its own recording.
                let both = flac::StreamInfo {
                    min_block_size: one.min_block_size.min(other.min_block_size),
                    max_block_size: one.max_block_size.max(other.max_block_size),
                    min_frame_size: 0,
                    max_frame_size: 0,
                    total_samples: 0,
                    md5: [0; 16],
                    ..one
                };
                is_alike.then_some(Config::Flac(both, mask))
            }
            // The bit rate can change with every frame.
            (Config::Mp3(one), Config::Mp3(other)) if one.matches(&other) => Some(Config::Mp3(one)),
            (Config::Mp2(one), Config::Mp2(other)) if one.matches(&other) => Some(Config::Mp2(one)),
            // Speech can have another level in each recording.
            (Config::Ac3(one), Config::Ac3(other)) => (one == Ac3 { dialogue: one.dialogue, ..other }).then_some(Config::Ac3(one)),
            _ => None,
        }
    }
}

/// What was decoded.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Decoded {
    pub frames: u64,
    /// The frames whose data begins in front of the file.
    pub silent_frames: u64,
    /// The checksum of all samples, if the file states one and it is right.
    pub md5: Option<[u8; 16]>,
}

impl Sound {
    /// Find the sound of the track `track`, counted from 1 among those with
    /// sound, of the file at `path`.
    pub fn open(path: &str, track: usize) -> R<Sound> {
        Sound::of_input(Input::open(path)?, track)
    }

    /// The same, and a WAV file has sound, too. For those who write it in another form.
    pub fn open_any(path: &str, track: usize) -> R<Sound> {
        let input = Input::open(path)?;
        match probe::kind(&input)? {
            Kind::Wav => Sound::of_wav(input, track),
            _ => Sound::of_input(input, track),
        }
    }

    /// The same for a file that is open.
    pub fn of_input(input: Input, track: usize) -> R<Sound> {
        match probe::kind(&input)? {
            Kind::Wav => Err(unsupported("unsupported_format", "a WAV file has nothing to decode")),
            Kind::Movie => Sound::of_movie(Movie::read_input(input)?, track),
            Kind::MpegAudio(stream) => Sound::of_mpeg_audio(input, &stream, track),
        }
    }

    /// Refuse sound that is not where, or not as long as, the file plays it.
    pub fn check_times(&self) -> R<()> {
        let length = self.samples as f64 / self.sample_rate as f64;
        let distance = self.drift.max((length - self.duration).abs());
        if distance <= self.tolerance {
            return Ok(());
        }
        let message = format!("the times of the file differ from its sound by up to {distance:.3} s");
        Err(PErr::new("verification_failed", "mismatch", message))
    }

    /// Refuse what `component` cannot handle: more than two channels, and two that are not
    /// left and right, such as one with the voice and one with the low frequencies.
    pub fn is_mono_or_stereo(&self, component: &str) -> R<()> {
        let message = match self.channels {
            1 | 2 if self.has_usual_speakers() => return Ok(()),
            1 | 2 => format!("the sound is not for the usual loudspeakers (mask 0x{:X}), which is not supported in {component}", self.mask.unwrap_or(0)),
            channels => format!("the sound has {channels} channels; more than 2 are not supported in {component}"),
        };
        Err(unsupported("unsupported_channel_config", &message))
    }

    /// Whether one channel is in the middle, or two are left and right.
    pub fn has_usual_speakers(&self) -> bool {
        matches!((self.channels, self.mask), (1 | 2, None) | (1, Some(0x4)) | (2, Some(0x3)))
    }

    /// Decode the sound. `sink` gets the samples of the output in blocks, with
    /// a vector for each channel.
    pub fn decode(&self, sink: impl FnMut(&[Vec<f32>]) -> R<()>) -> R<Decoded> {
        self.decode_with(threads(), PIECE, sink)
    }

    /// Decode sound that states its [`bits`](Sound::bits). `sink` gets the
    /// samples as they were before they were coded.
    pub fn decode_exact(&self, sink: impl FnMut(&[Vec<i32>]) -> R<()>) -> R<Decoded> {
        self.decode_exact_with(threads(), PIECE, sink)
    }

    /// Decode on so many threads, of which each gets `piece` frames at a time.
    /// Neither number changes the result.
    fn decode_with(&self, workers: usize, piece: usize, mut sink: impl FnMut(&[Vec<f32>]) -> R<()>) -> R<Decoded> {
        if let Some(bits) = self.bits {
            let scale = 1.0 / (1u64 << (bits - 1)) as f64;
            let mut floats = vec![Vec::new(); self.channels];
            return self.decode_exact_with(workers, piece, |block| {
                for (floats, samples) in floats.iter_mut().zip(block) {
                    floats.clear();
                    floats.extend(samples.iter().map(|&sample| (sample as f64 * scale) as f32));
                }
                sink(&floats)
            });
        }
        let mut blocks = Blocks { samples: vec![Vec::new(); self.channels], sink: &mut sink };
        let decoded = match &self.coded {
            Coded::Track { config: Config::Aac(config), .. } => {
                let sizes = [config.channels, FRAME as usize, aac::RUN_UP];
                let new = || aac::Decoder::new(*config);
                self.decode_track([workers, piece], sizes, new, aac::Decoder::decode, |_, _| (), &mut blocks)?
            }
            Coded::Track { config: Config::Ac3(config), layout, .. } => {
                let sizes = [self.channels, layout.largest as usize, 1];
                let order = config.order();
                let decode = |decoder: &mut ac3::Decoder, data: &[u8], out: &mut [Vec<f32>]| config.decode(&order, decoder, data, out);
                self.decode_track([workers, piece], sizes, ac3::Decoder::new, decode, |_, _| (), &mut blocks)?
            }
            Coded::Track { config: Config::Mp3(header), .. } => self.decode_mp3_track(header, [workers, piece], &mut blocks)?,
            Coded::Track { config: Config::Mp2(header), .. } => {
                let sizes = [self.channels, header.samples() as usize, MP2_RUN_UP];
                let decode = |decoder: &mut mpeg_audio_codec::Decoder, data: &[u8], out: &mut [Vec<f32>]| {
                    decoder.decode_planar(whole_frame(data, header)?, out)
                };
                self.decode_track([workers, piece], sizes, mpeg_audio_codec::Decoder::default, decode, |_, _| (), &mut blocks)?
            }
            Coded::Track { config: Config::Pcm(pcm), .. } => self.decode_pcm(pcm, |sample| pcm.float(sample), &mut blocks)?,
            Coded::Track { config: Config::Flac(..) | Config::Adpcm(_), .. } => unreachable!("sound without loss states its bits"),
            Coded::Wav { input, pcm, data } => decode_wav(input, pcm, data, |sample| pcm.float(sample), &mut blocks)?,
            Coded::MpegAudio { input, header, parts } => {
                decode_mpeg_audio(input, header, parts, [workers, piece], &mut blocks)?
            }
        };
        blocks.hand_on(1)?;
        Ok(decoded)
    }

    fn decode_exact_with(&self, workers: usize, piece: usize, mut sink: impl FnMut(&[Vec<i32>]) -> R<()>) -> R<Decoded> {
        if let Coded::Track { config: Config::Pcm(pcm), .. } = &self.coded {
            let law = pcm.law()?;
            let mut blocks = Blocks { samples: vec![Vec::new(); self.channels], sink: &mut sink };
            let decoded = self.decode_pcm(pcm, |sample| pcm.integer(&law, sample), &mut blocks)?;
            blocks.hand_on(1)?;
            return Ok(decoded);
        }
        if let Coded::Wav { input, pcm, data } = &self.coded {
            let law = pcm.law()?;
            let mut blocks = Blocks { samples: vec![Vec::new(); self.channels], sink: &mut sink };
            let decoded = decode_wav(input, pcm, data, |sample| pcm.integer(&law, sample), &mut blocks)?;
            blocks.hand_on(1)?;
            return Ok(decoded);
        }
        if let Coded::Track { config: Config::Adpcm(config), .. } = &self.coded {
            let mut blocks = Blocks { samples: vec![Vec::new(); self.channels], sink: &mut sink };
            let decoded = self.decode_adpcm(config, [workers, piece], &mut blocks)?;
            blocks.hand_on(1)?;
            return Ok(decoded);
        }
        let Coded::Track { movie, config: Config::Flac(info, _), layout, parts } = &self.coded else {
            return Err(unsupported("unsupported_codec", &format!("{} does not keep the samples as they were", self.codec)));
        };
        let mut blocks = Blocks { samples: vec![Vec::new(); self.channels], sink: &mut sink };
        // Frames can be much longer than those of other codecs.
        let largest = layout.largest as usize;
        let piece = (PIECE * 2 * FRAME as usize / (largest * self.channels)).clamp(1, piece);
        // The checksum is about the whole stream. A part that was cut out of it
        // still states the one of the whole.
        let is_whole = parts.len() == 1 && parts[0].frames == (0..layout.count);
        // A file of its own is whole even if it does not state its length.
        let is_length = info.total_samples == layout.plain(layout.count) as u64
            || info.total_samples == 0 && movie.foreign.as_ref().is_some_and(|foreign| foreign.format == "flac");
        let is_whole = is_whole && is_length && info.md5 != [0; 16];
        let width = info.bits_per_sample.div_ceil(8) as usize;
        let new = || flac::Decoder::new(info.clone());
        let sizes = [self.channels, largest, 0];
        let (decoded, md5) = std::thread::scope(|scope| {
            let mut checksum = is_whole.then(|| Checksum::new(scope, self.channels, width, workers > 1));
            let whole = |samples: &[Vec<i32>], range: Range<usize>| {
                if let Some(checksum) = &mut checksum {
                    checksum.update(samples, range);
                }
            };
            let decoded = self.decode_track([workers, piece], sizes, new, flac::Decoder::decode, whole, &mut blocks)?;
            blocks.hand_on(1)?;
            Ok((decoded, checksum.map(Checksum::finish)))
        })?;
        if md5.is_some_and(|md5| md5 != info.md5) {
            return Err(corrupt("invalid_bitstream", "the decoded samples do not have the MD5 checksum that the file states"));
        }
        Ok(Decoded { md5, ..decoded })
    }

    /// Read the samples of a track that is not compressed. Each can be a frame of its own.
    fn decode_pcm<S: Copy + Default>(&self, pcm: &Pcm, value: impl Fn(&[u8]) -> S, blocks: &mut Blocks<S>) -> R<Decoded> {
        let Coded::Track { movie, layout, parts, .. } = &self.coded else { unreachable!("only tracks have a layout") };
        let samples = &movie.tracks[self.stream_index].samples;
        let (chunks, stride) = (samples.chunks(), pcm.width * pcm.channels);
        let mut values = vec![Vec::with_capacity(BLOCK); pcm.channels];
        for part in parts {
            blocks.pause(part.pause)?;
            let mut at = part.samples.start;
            let mut frame = part.frames.start;
            while frame < part.frames.end {
                // Up to the end of the chunk, or to the next pause.
                let chunk = chunks.partition_point(|chunk| chunk.first <= frame).saturating_sub(1);
                let end = chunks.get(chunk + 1).map_or(layout.count, |next| next.first).min(part.frames.end);
                let pause = layout.pauses.partition_point(|pause| pause.0 <= frame);
                let end = layout.pauses.get(pause).map_or(end, |pause| pause.0.min(end));
                let start = layout.position(frame);
                let kept = common(start..start + layout.plain(end) - layout.plain(frame), &part.samples);
                let mut offset = chunks[chunk].offset + samples.bytes(chunks[chunk].first..frame);
                frame = end;
                if kept.is_empty() {
                    continue;
                }
                blocks.pause(kept.start - at)?;
                offset += (kept.start - start) as u64 * stride as u64;
                at = kept.start;
                while at < kept.end {
                    let count = (kept.end - at).min(BLOCK as i64) as usize;
                    pcm.read(movie.input(), offset, count, &value, &mut values)?;
                    blocks.add(&values, 0..count)?;
                    offset += (count * stride) as u64;
                    at += count as i64;
                }
            }
            blocks.pause(part.samples.end - at)?;
        }
        Ok(Decoded { frames: parts.iter().map(|part| part.frames.len() as u64).sum(), ..Decoded::default() })
    }

    /// Decode the blocks of ADPCM of a track, each with what the ones in front of it have left.
    fn decode_adpcm(&self, config: &adpcm_file::Config, threads: [usize; 2], blocks: &mut Blocks<i32>) -> R<Decoded> {
        let Coded::Track { movie, layout, parts, .. } = &self.coded else { unreachable!("only tracks have a layout") };
        let samples = &movie.tracks[self.stream_index].samples;
        let mut playing = Playing { layout, parts: parts.iter(), now: None, blocks };
        let mut stream = config.stream()?;
        let take = |samples: &[Vec<i32>], range: Range<usize>| playing.frame(samples, range);
        let spread = |_: &mut (), samples: &Vec<i16>, out: &mut [Vec<i32>]| {
            for (channel, out) in out.iter_mut().enumerate() {
                out.extend(samples.iter().skip(channel).step_by(self.channels).map(|&sample| sample as i32));
            }
            Ok(())
        };
        decode_frames(threads, [self.channels, layout.largest as usize, 0], || (), spread, take, |push| {
            read_frames(movie, samples, layout, parts, &mut |coming| {
                if coming.is_first {
                    stream = config.stream()?;
                }
                let Coming { unit: InRow { row, place }, size, number, time, position, is_first } = coming;
                let unit = stream.decode(&row[place]).map_err(|e| in_frame(e, number, time, position))?;
                push(Coming { unit, size, number, time, position, is_first })
            })
        })?;
        playing.begin_part()?;
        Ok(Decoded { frames: parts.iter().map(|part| part.frames.len() as u64).sum(), ..Decoded::default() })
    }

    /// Decode the frames of MP3 of a track. Their data can begin in frames before.
    fn decode_mp3_track(&self, header: &mpeg_audio::Header, threads: [usize; 2], blocks: &mut Blocks<f32>) -> R<Decoded> {
        let Coded::Track { movie, layout, parts, .. } = &self.coded else { unreachable!("only tracks have a layout") };
        let samples = &movie.tracks[self.stream_index].samples;
        let mut playing = Playing { layout, parts: parts.iter(), now: None, blocks };
        let sizes = [self.channels, layout.largest as usize, mp3::RUN_UP];
        let (mut reservoir, mut silent_frames) = (mp3::Reservoir::default(), 0);
        // The first frame of each part that is heard. What is missing in those right in front
        // of it changes how it sounds.
        let mut heard = parts.iter().filter(|part| !part.frames.is_empty()).map(|part| layout.frame_at(part.samples.start) as u64);
        let mut first = 0;
        let take = |samples: &[Vec<f32>], range: Range<usize>| playing.frame(samples, range);
        decode_frames(threads, sizes, mp3::Decoder::new, mp3::Decoder::decode, take, |push| {
            read_frames(movie, samples, layout, parts, &mut |coming| {
                if coming.is_first {
                    reservoir = mp3::Reservoir::default();
                    first = heard.next().unwrap_or(0);
                }
                let Coming { unit: InRow { row, place }, size, number, time, position, is_first } = coming;
                let unit = whole_frame(&row[place], header).and_then(|frame| reservoir.next(frame));
                let unit = unit.map_err(|e| in_frame(e, number, time, position))?;
                let near = if header.samples() == 1152 { 1 } else { mp3::RUN_UP as u64 };
                silent_frames += (number + near >= first && !unit.is_complete()) as u64;
                push(Coming { unit, size, number, time, position, is_first })
            })
        })?;
        playing.begin_part()?;
        Ok(Decoded { frames: parts.iter().map(|part| part.frames.len() as u64).sum(), silent_frames, md5: None })
    }

    /// Decode the frames of a track. `whole` gets each of them before anything
    /// is cut off.
    fn decode_track<S: Copy + Default + Send, D>(
        &self,
        threads: [usize; 2],
        sizes: [usize; 3],
        decoder: impl Fn() -> D + Sync,
        decode: impl Fn(&mut D, &[u8], &mut [Vec<S>]) -> R<()> + Sync,
        mut whole: impl FnMut(&[Vec<S>], Range<usize>),
        blocks: &mut Blocks<S>,
    ) -> R<Decoded> {
        let Coded::Track { movie, layout, parts, .. } = &self.coded else { unreachable!("only tracks have a layout") };
        let samples = &movie.tracks[self.stream_index].samples;
        let mut playing = Playing { layout, parts: parts.iter(), now: None, blocks };
        let decode = |decoder: &mut D, unit: &InRow, out: &mut [Vec<S>]| decode(decoder, &unit.row[unit.place.clone()], out);
        let take = |samples: &[Vec<S>], range: Range<usize>| {
            whole(samples, range.clone());
            playing.frame(samples, range)
        };
        decode_frames(threads, sizes, decoder, decode, take, |push| read_frames(movie, samples, layout, parts, push))?;
        // Behind the last frame there can be pauses.
        playing.begin_part()?;
        Ok(Decoded { frames: parts.iter().map(|part| part.frames.len() as u64).sum(), ..Decoded::default() })
    }
}

/// The MD5 checksum of the samples of all channels in turn. Each of its steps needs the
/// one before, so that it cannot be divided among threads, but one of its own can do it
/// while others decode.
enum Checksum<'s> {
    Here(Interleaved),
    Beside {
        held: Vec<Vec<i32>>,
        full: SyncSender<Vec<Vec<i32>>>,
        empty: Receiver<Vec<Vec<i32>>>,
        thread: ScopedJoinHandle<'s, [u8; 16]>,
    },
}

#[derive(Default)]
struct Interleaved {
    md5: Md5,
    /// The bytes of a sample.
    width: usize,
    bytes: Vec<u8>,
}

impl Interleaved {
    fn update(&mut self, samples: &[Vec<i32>], range: Range<usize>) {
        interleave(samples, range, self.width, &mut self.bytes, i32::to_le_bytes);
        self.md5.update(&self.bytes);
    }
}

impl<'s> Checksum<'s> {
    /// How many samples of each channel are handed over at once.
    const PART: usize = 1 << 14;

    fn new<'e>(scope: &'s Scope<'s, 'e>, channels: usize, width: usize, is_beside: bool) -> Checksum<'s> {
        let sum = || Interleaved { width, ..Interleaved::default() };
        // A thread that cannot be started is not an error.
        let beside = if is_beside { Checksum::beside(scope, channels, sum()) } else { None };
        beside.unwrap_or_else(|| Checksum::Here(sum()))
    }

    fn beside<'e>(scope: &'s Scope<'s, 'e>, channels: usize, mut sum: Interleaved) -> Option<Checksum<'s>> {
        // Whoever decodes waits when two parts are not read yet.
        let ((full, parts), (used, empty)) = (sync_channel::<Vec<Vec<i32>>>(2), channel());
        let thread = std::thread::Builder::new().spawn_scoped(scope, move || {
            for mut part in parts {
                sum.update(&part, 0..part[0].len());
                part.iter_mut().for_each(Vec::clear);
                // At the end nobody takes it any more.
                let _ = used.send(part);
            }
            sum.md5.finish()
        });
        Some(Checksum::Beside { held: vec![Vec::new(); channels], full, empty, thread: thread.ok()? })
    }

    fn update(&mut self, samples: &[Vec<i32>], range: Range<usize>) {
        match self {
            Checksum::Here(sum) => sum.update(samples, range),
            Checksum::Beside { held, full, empty, .. } => {
                for (held, samples) in held.iter_mut().zip(samples) {
                    held.extend_from_slice(&samples[range.clone()]);
                }
                if held[0].len() >= Self::PART {
                    let next = empty.try_recv().unwrap_or_else(|_| vec![Vec::new(); held.len()]);
                    // This only fails after a panic of the thread, which `finish` hands on.
                    let _ = full.send(std::mem::replace(held, next));
                }
            }
        }
    }

    fn finish(self) -> [u8; 16] {
        match self {
            Checksum::Here(sum) => sum.md5.finish(),
            Checksum::Beside { held, full, thread, .. } => {
                let _ = full.send(held);
                drop(full);
                thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            }
        }
    }
}

/// The samples in `range` of all channels in turn, each as the first `width` bytes of
/// what `stored` makes of it.
pub fn interleave(samples: &[Vec<i32>], range: Range<usize>, width: usize, bytes: &mut Vec<u8>, stored: impl Fn(i32) -> [u8; 4]) {
    fn fill<const WIDTH: usize>(samples: &[Vec<i32>], range: Range<usize>, bytes: &mut [u8], stored: impl Fn(i32) -> [u8; 4]) {
        for (at, channel) in samples.iter().enumerate() {
            let places = bytes.as_chunks_mut::<WIDTH>().0.iter_mut().skip(at).step_by(samples.len());
            for (place, &sample) in places.zip(&channel[range.clone()]) {
                let bytes = stored(sample);
                *place = std::array::from_fn(|i| bytes[i]);
            }
        }
    }
    bytes.resize(width * samples.len() * range.len(), 0);
    match width {
        1 => fill::<1>(samples, range, bytes, stored),
        2 => fill::<2>(samples, range, bytes, stored),
        3 => fill::<3>(samples, range, bytes, stored),
        4 => fill::<4>(samples, range, bytes, stored),
        other => unreachable!("a sample has up to four bytes, not {other}"),
    }
}

fn threads() -> usize {
    parallel::processors().min(WORKERS)
}

/// A sample as the nearest integer of 16 bits: 1 becomes 32767, as does
/// everything above it. NaN becomes 0.
#[inline]
pub fn quantized(sample: f32) -> i16 {
    // From 2²³ to 2²⁴ the last bit of a number counts 1. The sum is therefore
    // the nearest integer, and its last bits are that integer. This takes no
    // conversion, so that a processor can do it for several samples at once.
    const SHIFT: f32 = 12582912.0;
    let scaled = sample.clamp(-1.0, 1.0) * 32767.0;
    let sum = scaled + SHIFT;
    // A half goes to the even neighbour in the sum. It has to go away from
    // zero.
    let rest = scaled - (sum - SHIFT);
    let away = (rest == 0.5 && scaled > 0.0) as i32 - (rest == -0.5 && scaled < 0.0) as i32;
    let step = (sum.to_bits() as i32).wrapping_add(away) as i16;
    if scaled.is_nan() {
        0
    } else {
        step
    }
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

/// A coded frame, and what an error about it states.
#[derive(Clone)]
struct Coming<U> {
    unit: U,
    size: usize,
    number: u64,
    time: f64,
    position: u64,
    /// Whether decoding begins anew with it.
    is_first: bool,
}

/// Frames that a thread decodes in one go.
struct Piece<U> {
    /// The first ones only prepare the decoder.
    run_up: usize,
    frames: Vec<Coming<U>>,
}

/// Decode the frames that `feed` hands over on several threads. `take` gets the
/// samples of each frame, usually `size` in each channel, in the order of the
/// frames.
///
/// The samples of a frame depend on the `run_up` frames in front of it and on no
/// others. So a new decoder that has decoded those goes on like one that has
/// decoded everything.
fn decode_frames<S: Copy + Send, U: Clone + Send, D>(
    [workers, piece]: [usize; 2],
    [channels, size, run_up]: [usize; 3],
    decoder: impl Fn() -> D + Sync,
    decode: impl Fn(&mut D, &U, &mut [Vec<S>]) -> R<()> + Sync,
    mut take: impl FnMut(&[Vec<S>], Range<usize>) -> R<()>,
    feed: impl FnOnce(&mut dyn FnMut(Coming<U>) -> R<()>) -> R<()>,
) -> R<()> {
    // The samples up to the first error, where each frame ends in them, and that
    // error.
    let job = |piece: Piece<U>| {
        let mut samples: Vec<Vec<S>> = (0..channels).map(|_| Vec::with_capacity(piece.frames.len() * size)).collect();
        let (mut decoder, mut ends) = (decoder(), Vec::with_capacity(piece.frames.len()));
        for (i, frame) in piece.frames.iter().enumerate() {
            if i == piece.run_up {
                samples.iter_mut().for_each(Vec::clear);
            }
            if let Err(e) = decode(&mut decoder, &frame.unit, &mut samples) {
                // An error of the run-up has already ended the piece before.
                return (samples, ends, Err(in_frame(e, frame.number, frame.time, frame.position)));
            }
            if i >= piece.run_up {
                ends.push(samples[0].len());
            }
        }
        (samples, ends, Ok(()))
    };
    let sink = |(samples, ends, end): (Vec<Vec<S>>, Vec<usize>, R<()>)| {
        let mut start = 0;
        for end in ends {
            take(&samples, start..end)?;
            start = end;
        }
        end
    };
    parallel::in_order(&Helpers::new(workers - 1), job, sink, |push, _| {
        let mut next = Piece { run_up: 0, frames: Vec::new() };
        let mut has_failed = false;
        let bytes = |piece: &Piece<U>| piece.frames.iter().map(|frame| frame.size).sum::<usize>();
        let fed = feed(&mut |frame| {
            let count = next.frames.len() - next.run_up;
            let is_full = count == piece || count > 0 && bytes(&next) >= LARGE;
            if is_full || frame.is_first && !next.frames.is_empty() {
                let last = if frame.is_first { next.frames.len() } else { next.frames.len().saturating_sub(run_up) };
                let frames = next.frames[last..].to_vec();
                let full = std::mem::replace(&mut next, Piece { run_up: frames.len(), frames });
                let size = bytes(&full);
                push(full, size).inspect_err(|_| has_failed = true)?;
            }
            next.frames.push(frame);
            Ok(())
        });
        if !has_failed && next.frames.len() > next.run_up {
            let size = bytes(&next);
            push(next, size)?;
        }
        fed
    })
}

/// Collects samples and hands them on in blocks.
struct Blocks<'a, S> {
    samples: Vec<Vec<S>>,
    sink: &'a mut dyn FnMut(&[Vec<S>]) -> R<()>,
}

impl<S: Copy + Default> Blocks<'_, S> {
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

    /// Take over the samples in `range`.
    fn add(&mut self, samples: &[Vec<S>], range: Range<usize>) -> R<()> {
        for (all, samples) in self.samples.iter_mut().zip(samples) {
            all.extend_from_slice(&samples[range.clone()]);
        }
        self.hand_on(BLOCK)
    }

    fn pause(&mut self, mut count: i64) -> R<()> {
        while count > 0 {
            let more = count.min(BLOCK as i64);
            let length = self.len() + more as usize;
            self.samples.iter_mut().for_each(|samples| samples.resize(length, S::default()));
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

// ===================== Tracks of movies =====================

/// When the frames of a track begin: by the times that the file states, and by
/// their sound.
struct Layout {
    count: usize,
    timescale: u32,
    rate: u32,
    /// For each row of frames with the same number of samples: its first frame,
    /// the sample at which that begins if there are no pauses, and the number.
    sizes: Vec<(usize, i64, i64)>,
    largest: i64,
    /// How many frames in front of it a frame needs to be decoded.
    run_up: usize,
    /// For each row of frames with the same duration: its first frame, when
    /// that begins within the media, and the duration.
    rows: Vec<(usize, i64, u32)>,
    /// For each pause: the frame behind it, and the samples of all pauses up to
    /// there.
    pauses: Vec<(usize, i64)>,
}

impl Layout {
    fn new(samples: &Samples, timescale: u32, rate: u32, sizes: Vec<(usize, i64, i64)>, run_up: usize) -> Layout {
        let shift = samples.shifts().runs().first().map_or(0, |run| run.1 as i64);
        let (mut frame, mut time) = (0, samples.start + shift);
        let rows = samples.durations().runs().iter().map(|&(count, duration)| {
            let row = (frame, time, duration);
            frame += count as usize;
            time += count as i64 * duration as i64;
            row
        });
        let rows = rows.collect();
        let largest = sizes.iter().map(|row| row.2).max().unwrap_or(FRAME);
        let layout = Layout { count: samples.count(), timescale, rate, sizes, largest, run_up, rows, pauses: Vec::new() };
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

    fn size_row(&self, frame: usize) -> (usize, i64, i64) {
        self.sizes[self.sizes.partition_point(|row| row.0 <= frame).saturating_sub(1)]
    }

    /// How many samples a frame has.
    fn size(&self, frame: usize) -> i64 {
        self.size_row(frame).2
    }

    /// How many samples the frames in front of a frame have.
    fn plain(&self, frame: usize) -> i64 {
        let (first, position, size) = self.size_row(frame);
        position + (frame - first) as i64 * size
    }

    /// The sample of the sound at which a frame begins. The frames and the
    /// pauses follow each other.
    fn position(&self, frame: usize) -> i64 {
        let before = self.pauses.partition_point(|pause| pause.0 <= frame);
        self.plain(frame) + self.pauses[..before].last().map_or(0, |pause| pause.1)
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

    /// How much later a frame begins than without any pause: the number of
    /// samples, times the timescale.
    fn late(&self, frame: usize) -> i128 {
        let (time, position) = (self.time(frame) - self.time(0), self.plain(frame));
        time as i128 * self.rate as i128 - position as i128 * self.timescale as i128
    }

    /// Find the pauses. Behind one of them, all frames are later than they would
    /// be without it, so the frame in front of it lasts longer.
    fn find_pauses(&self) -> Vec<(usize, i64)> {
        let timescale = self.timescale as i128;
        // A frame can be as long as others and have fewer samples.
        let is_long = |frame: usize| {
            let duration = self.rows[self.rows.partition_point(|row| row.0 <= frame).saturating_sub(1)].2;
            duration as i128 * self.rate as i128 >= (self.size(frame) + PAUSE) as i128 * timescale
        };
        let starts = self.rows.iter().map(|row| row.0).chain(self.sizes.iter().map(|row| row.0));
        let starts: Vec<usize> = starts.chain([self.count]).collect::<BTreeSet<_>>().into_iter().collect();
        let long: Vec<Range<usize>> = starts.windows(2).filter(|w| is_long(w[0])).map(|w| w[0]..w[1]).collect();
        if long.iter().map(|row| row.len()).sum::<usize>() * 2 > self.count {
            // The times contradict the sample rate everywhere.
            return Vec::new();
        }
        let (mut before, mut behind) = (Least::default(), Least::default());
        let (mut pauses, mut total) = (Vec::new(), 0);
        for frame in long.into_iter().flatten().filter(|frame| frame + 1 < self.count) {
            let latest_before = -before.over((frame + 1).saturating_sub(NEIGHBOURS)..frame + 1, |frame| -self.late(frame));
            let behind = behind.over(frame + 1..(frame + 1 + NEIGHBOURS).min(self.count), |frame| self.late(frame));
            // The sound behind it begins at its time, however long the sound in
            // front of it has become.
            let sum = rounded(behind, timescale) as i64;
            if behind - latest_before >= PAUSE as i128 * timescale && sum > total {
                total = sum;
                pauses.push((frame + 1, total));
            }
        }
        pauses
    }

    /// How many samples a frame is later than others both in front of it and
    /// behind it, at most. The times of a recording are uneven like that if
    /// they say when its frames arrived. The times of a file with a wrong rate
    /// go ever further in one direction.
    fn unevenness(&self) -> i64 {
        if self.rows.len() == 1 && self.sizes.len() == 1 {
            // Each frame is later than the one before by the same time.
            return 0;
        }
        let late = |frame: usize| self.late(frame);
        let (mut before, mut behind) = (Least::default(), Least::default());
        let later = (0..self.count).map(|frame| {
            let before = before.over(frame.saturating_sub(NEIGHBOURS)..frame + 1, late);
            let behind = behind.over(frame..(frame + 1 + NEIGHBOURS).min(self.count), late);
            late(frame) - before.max(behind)
        });
        rounded(later.max().unwrap_or(0), self.timescale as i128) as i64
    }
}

/// The least value in a window that moves over the frames.
#[derive(Default)]
struct Least {
    /// The frames of the window whose values are less than all behind them.
    frames: VecDeque<(usize, i128)>,
    /// The end of the window.
    end: usize,
}

impl Least {
    /// Move the window, and return the least value in it. It has at least one
    /// frame, and neither its start nor its end moves back.
    fn over(&mut self, window: Range<usize>, value: impl Fn(usize) -> i128) -> i128 {
        for frame in window.start.max(self.end)..window.end {
            let value = value(frame);
            while self.frames.back().is_some_and(|last| last.1 >= value) {
                self.frames.pop_back();
            }
            self.frames.push_back((frame, value));
        }
        self.end = window.end;
        while self.frames.front().is_some_and(|first| first.0 < window.start) {
            self.frames.pop_front();
        }
        self.frames[0].1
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
    let (full, stated) = (clock.ticks(layout.size(last), rate), layout.last_duration());
    let is_short = stated > 0 && (stated as i128 + 1) * rate as i128 <= layout.size(last) as i128 * timescale as i128;
    let stated = clock.ticks(stated as i64, timescale);
    let end = time(last) + if is_short { stated } else { full };
    // What lies behind the recording is not part of the sound.
    let recording = movie.tracks[index].recording.as_ref();
    let end = recording.map_or(end, |recording| clock.ticks(recording.end, timescale).min(end));
    // An end that lies less than a unit of the movie timescale in front of the
    // end of the media cannot be told apart from it.
    let unit = clock.ticks(1, movie.timescale);
    let is_end = |time_of: i128| (time(last) + stated).min(end) - time_of < unit;

    // The sample that is played at a time within the media. If several frames
    // begin at that time, it is the first sample of the first one.
    let sample_at = |at: i128| {
        let next = partition(count, |frame| time(frame) < at);
        let begins = next < count && time(next) == at;
        let frame = if begins { next } else { next.saturating_sub(1) };
        let start = layout.position(frame);
        let end = if frame < last { layout.position(frame + 1) } else { start + layout.size(last) };
        start + clock.units(at - time(frame), rate).clamp(0, (end - start) as i128) as i64
    };

    let pieces = movie.timeline(index, clock).pieces;
    let most = layout.plain(count) as i128 + MORE * rate as i128;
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

        let first = layout.frame_at(samples.start);
        let first = first + (samples.start >= layout.position(first) + layout.size(first)) as usize;
        let behind = layout.frame_at(samples.end - 1) + 1;
        let frames = if first < behind { first.saturating_sub(layout.run_up)..behind } else { behind..behind };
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
        tolerance: clock.seconds(clock.ticks(layout.largest.min(FRAME) + layout.unevenness(), rate) + clock.ticks(1, timescale) + unit)
            + 0.002 * duration,
    })
}

/// The frame of MPEG audio that is all of `data`.
fn whole_frame<'a>(data: &'a [u8], first: &mpeg_audio::Header) -> R<&'a [u8]> {
    let name = first.codec().to_uppercase();
    let header = mpeg_audio::Header::read(data).filter(|header| header.layer == first.layer);
    let header = header.ok_or_else(|| corrupt("invalid_bitstream", &format!("the sample is no frame of {name}")))?;
    if !header.matches(first) {
        return Err(unsupported("unsupported_format", &format!("the rate or the channels of {name} change within the track")));
    }
    if header.length as usize != data.len() {
        let message = format!("a frame of {name} has {} bytes, and its sample has {}", header.length, data.len());
        return Err(corrupt("invalid_bitstream", &message));
    }
    Ok(data)
}

/// How many frames of a track of MP3 that are heard lack data, because it was in frames in
/// front of the recording. None for other sound.
pub fn lacking_mp3(movie: &Movie, track: usize, clock: Clock) -> R<usize> {
    if movie.tracks[track].entries.is_empty() || !matches!(config_of(movie, track, 0), Ok(Config::Mp3(_))) {
        return Ok(0);
    }
    let heard = movie.timeline(track, clock).span().map_or(usize::MAX, |span| span.start);
    let (mut reservoir, mut gathered, mut count) = (mp3::Reservoir::default(), 0, 0);
    for (number, sample) in movie.tracks[track].samples.iter().enumerate() {
        let data = movie.input().bytes(sample.offset, sample.size as usize)?;
        let Some(header) = mpeg_audio::Header::read(&data).filter(|header| header.layer == 3) else { break };
        let (distance, others) = mp3::reach(header.sample_rate, header.channels as u32);
        let Ok(unit) = reservoir.next(&data) else { break };
        count += (!unit.is_complete() && number >= heard) as usize;
        gathered += sample.size.saturating_sub(others);
        if gathered >= distance {
            break;
        }
    }
    Ok(count)
}

/// How many frames in front of it a frame of MP3 needs, if none has fewer bytes than `least`.
fn mp3_run_up(header: &mpeg_audio::Header, least: u32) -> usize {
    let (distance, others) = mp3::reach(header.sample_rate, header.channels as u32);
    mp3::RUN_UP + u32::div_ceil(distance, least.saturating_sub(others).max(1)) as usize
}

/// How frames of MPEG audio like this one are decoded.
fn config_of_frame(header: mpeg_audio::Header) -> R<Config> {
    match header.layer {
        3 => Ok(Config::Mp3(header)),
        // Nobody has written down what the other layers mean at these rates.
        _ if header.sample_rate < 16000 => {
            Err(unsupported("unsupported_profile", &format!("layer {} of MPEG audio with {} Hz", header.layer, header.sample_rate)))
        }
        _ => Ok(Config::Mp2(header)),
    }
}

/// What a sample entry states about the coding of its frames.
fn config_of(movie: &Movie, index: usize, entry: usize) -> R<Config> {
    let track = &movie.tracks[index];
    let (typ, place) = &track.entries[entry];
    if typ == b"fLaC" {
        let content = entry_content(&movie.moov[place.clone()], track.stsd_version, true, b"dfLa");
        // Behind the version and the flags lies STREAMINFO with its header.
        let blocks = content.and_then(|d| d.get(4..)).filter(|d| d.len() >= 38 && d[0] & 0x7F == 0);
        let missing = || corrupt("missing_required_box", &format!("track {index} has no STREAMINFO in a dfLa box"));
        let blocks = blocks.ok_or_else(missing)?;
        let info = flac::StreamInfo::parse(&blocks[4..38])?;
        let mask = flac_file::stated_mask(blocks, info.channels);
        return Ok(Config::Flac(info, mask));
    }
    let esds = read_esds(&movie.moov, track.stsd_version, place.start, place.end);
    // Some writers put AC-3 into the entry of AAC.
    let is_other = typ == b"mp4a" && matches!(esds.object_type_indication, Some(0xA5 | 0xA6));
    let stated = movie.describe(index, entry)?;
    if let (Some(rate), Some(channels)) = (stated.sample_rate, stated.channels) {
        if let Some(pcm) = Pcm::of(&stated.codec, rate, channels as usize).filter(|_| rate > 0 && channels > 0) {
            return Ok(Config::Pcm(pcm));
        }
    }
    if let Some(config) = windows_sound(&movie.moov[place.clone()], track.stsd_version, typ).map(adpcm_file::Config::of_windows).transpose()?.flatten() {
        return Ok(Config::Adpcm(config));
    }
    if typ == b"ima4" {
        let (rate, channels) = (stated.sample_rate.unwrap_or(0), stated.channels.unwrap_or(0));
        return adpcm_file::Config::of_quicktime(rate, channels as usize).map(Config::Adpcm);
    }
    let layer = ["mp1", "mp2", "mp3"].iter().position(|name| *name == stated.codec).map(|index| index as u8 + 1);
    if typ == b"ac-3" || typ == b"ec-3" || is_other || layer.is_some() {
        // What the entry states is a copy. The first frame that uses it counts.
        let (samples, mut first) = (&track.samples, 0);
        for &(count, of) in samples.entries().runs() {
            if of as usize == entry {
                break;
            }
            first += count as usize;
        }
        let sample = samples.range(first..samples.count()).next();
        let sample = sample.ok_or_else(|| unsupported("no_samples", "the file plays no sound of the track"))?;
        let frame = movie.input().bytes(sample.offset, sample.size as usize)?;
        let config = if let Some(layer) = layer {
            let header = mpeg_audio::Header::read(&frame).filter(|header| header.layer == layer);
            let header = header.ok_or_else(|| corrupt("invalid_bitstream", &format!("the sample is no frame of {}", stated.codec.to_uppercase())));
            header.and_then(config_of_frame)
        } else {
            Ac3::of(&frame).map(Config::Ac3)
        };
        return config.map_err(|e| in_frame(e, first as u64, 0.0, sample.offset));
    }
    let is_aac = typ == b"mp4a" && esds.object_type_indication.unwrap_or(0x40) == 0x40;
    if !is_aac {
        let message = format!("the sound of track {index} is {}, which cannot be decoded", stated.codec);
        return Err(unsupported("unsupported_codec", &message));
    }
    if esds.asc.is_empty() {
        let message = format!("track {index} has no AudioSpecificConfig in an esds box");
        return Err(corrupt("missing_required_box", &message));
    }
    aac::Config::parse(&esds.asc).map(Config::Aac)
}

/// What [`sizes_of`] is for samples that are not compressed.
fn pcm_sizes(samples: &Samples, pcm: &Pcm) -> R<Vec<(usize, i64, i64)>> {
    let (mut rows, mut frame, mut position): (Vec<(usize, i64, i64)>, _, _) = (Vec::new(), 0, 0);
    let stride = (pcm.width * pcm.channels) as u32;
    for &(count, bytes) in samples.sizes().runs() {
        if bytes % stride != 0 {
            let message = format!("a sample of the sound has {bytes} bytes, which are no multiple of {stride}");
            return Err(in_frame(corrupt("invalid_bitstream", &message), frame as u64, position as f64 / pcm.rate as f64, 0));
        }
        let size = (bytes / stride) as i64;
        if rows.last().is_none_or(|row| row.2 != size) {
            rows.push((frame, position, size));
        }
        frame += count as usize;
        position += count as i64 * size;
    }
    if rows.is_empty() {
        rows.push((0, 0, 1));
    }
    Ok(rows)
}

/// What [`sizes_of`] is for ADPCM.
fn adpcm_sizes(samples: &Samples, config: &adpcm_file::Config) -> R<Vec<(usize, i64, i64)>> {
    let (mut rows, mut frame, mut position): (Vec<(usize, i64, i64)>, _, _) = (Vec::new(), 0, 0);
    for &(count, bytes) in samples.sizes().runs() {
        let size = config.frames(bytes as usize).map_err(|e| in_frame(e, frame as u64, position as f64 / config.rate as f64, 0))? as i64;
        if rows.last().is_none_or(|row| row.2 != size) {
            rows.push((frame, position, size));
        }
        frame += count as usize;
        position += count as i64 * size;
    }
    if rows.is_empty() {
        rows.push((0, 0, 1));
    }
    Ok(rows)
}

/// The rows of frames with the same number of samples, as in [`Layout`].
fn sizes_of(movie: &Movie, samples: &Samples, config: &Config) -> R<Vec<(usize, i64, i64)>> {
    match config {
        Config::Aac(_) => return Ok(vec![(0, 0, FRAME)]),
        Config::Ac3(Ac3 { is_enhanced: false, .. }) => return Ok(vec![(0, 0, ac3::SAMPLES as i64)]),
        Config::Mp3(header) | Config::Mp2(header) => return Ok(vec![(0, 0, header.samples() as i64)]),
        Config::Pcm(pcm) => return pcm_sizes(samples, pcm),
        Config::Adpcm(config) => return adpcm_sizes(samples, config),
        _ => {}
    }
    let (mut rows, mut position): (Vec<(usize, i64, i64)>, _) = (Vec::new(), 0);
    for (frame, sample) in samples.range(0..samples.count()).enumerate() {
        let start = |offset: u64, left: u32| {
            let mut d = [0; flac::LONGEST_HEADER];
            let count = left.min(flac::LONGEST_HEADER as u32) as usize;
            movie.read(offset, &mut d[..count]).map(|_| (d, count))
        };
        let size = || match config {
            Config::Flac(info, _) => {
                let (d, count) = start(sample.offset, sample.size)?;
                Ok(flac::Header::read(&d[..count], info)?.count as i64)
            }
            // All frames of the sample follow each other.
            _ => {
                let (mut at, mut size) = (0, 0);
                while at < sample.size {
                    let (d, count) = start(sample.offset + at as u64, sample.size - at)?;
                    let header = ac3::outline(&d[..count])?;
                    at = at.saturating_add(header.bytes as u32);
                    size += header.blocks as i64 * 256;
                }
                Ok(size)
            }
        };
        let seconds = position as f64 / config.rate() as f64;
        let size = size().map_err(|e| in_frame(e, frame as u64, seconds, sample.offset))?;
        if rows.last().is_none_or(|row| row.2 != size) {
            rows.push((frame, position, size));
        }
        position += size;
    }
    if rows.is_empty() {
        rows.push((0, 0, FRAME));
    }
    Ok(rows)
}

impl Sound {
    /// Find the sound of the track `track`, counted like in [`Sound::open`].
    pub fn of_movie(movie: Movie, track: usize) -> R<Sound> {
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
        let different = || {
            let message = "the sample entries of the track state different sample rates or channels";
            unsupported("unsupported_format", message)
        };
        let mut configs = configs.into_iter();
        let first = configs.next().expect("a track has an entry");
        let config = configs.try_fold(first, Config::of_both).ok_or_else(different)?;
        if selected.samples.shifts().runs().len() > 1 {
            let message = "the composition offsets of the frames differ from each other";
            return Err(unsupported("unsupported_format", message));
        }
        if selected.changes_speed() {
            let message = "the edit list plays a part of the track at a speed other than 1.0";
            return Err(unsupported("unsupported_edit_list", message));
        }

        let (run_up, codec, profile) = match &config {
            Config::Aac(_) => (aac::RUN_UP, "aac", "LC"),
            Config::Flac(..) => (0, "flac", "lossless"),
            Config::Ac3(Ac3 { is_enhanced: false, .. }) => (1, "ac3", "AC-3"),
            Config::Ac3(_) => (1, "eac3", "E-AC-3"),
            Config::Mp3(header) => {
                let least = selected.samples.sizes().runs().iter().map(|run| run.1).min().unwrap_or(0);
                (mp3_run_up(header, least), "mp3", profile_of(header))
            }
            Config::Mp2(header) => (MP2_RUN_UP, header.codec(), profile_of(header)),
            Config::Pcm(pcm) => (0, pcm.codec, "uncompressed"),
            Config::Adpcm(config) => (if config.is_continuous() { selected.samples.count() } else { 0 }, config.name(), "ADPCM"),
        };
        let sizes = sizes_of(&movie, &selected.samples, &config)?;
        let layout = Layout::new(&selected.samples, selected.timescale, config.rate(), sizes, run_up);
        let Placed { parts, start_time, drift, duration, tolerance } = place(&movie, index, &layout)?;
        let (first, last) = (&parts[0].samples, &parts[parts.len() - 1].samples);
        let sum = |of: &dyn Fn(&Part) -> i64| parts.iter().map(of).sum::<i64>() as u64;
        Ok(Sound {
            codec,
            profile,
            audio_tracks: audio.len(),
            track,
            stream_index: index,
            sample_rate: config.rate(),
            channels: config.channels(),
            bits: match &config {
                Config::Aac(_) | Config::Ac3(_) | Config::Mp3(_) | Config::Mp2(_) => None,
                Config::Pcm(pcm) => pcm.bits(),
                Config::Adpcm(_) => Some(16),
                Config::Flac(info, _) => Some(info.bits_per_sample),
            },
            mask: match &config {
                Config::Aac(_) | Config::Mp3(_) | Config::Mp2(_) | Config::Adpcm(_) => None,
                // Nothing says which loudspeakers more than two channels are for.
                Config::Pcm(pcm) => (pcm.channels > 2).then_some(0),
                Config::Flac(_, mask) => *mask,
                Config::Ac3(config) => config.mask(),
            },
            dialogue_level: match &config {
                Config::Ac3(config) => Some(-(config.dialogue as i32)),
                _ => None,
            },
            frames: layout.count as u64,
            needed: sum(&|part| part.frames.len() as i64),
            samples: sum(&|part| part.pause + part.samples.end - part.samples.start),
            priming: first.start as u64,
            trailing: (layout.position(layout.count - 1) + layout.size(layout.count - 1) - last.end) as u64,
            trim_source: match (&selected.recording, selected.edits.as_deref()) {
                (Some(_), _) => "itunsmpb",
                (None, Some([_, ..])) => "edit_list",
                _ => "none",
            },
            silence: sum(&|part| part.pause + layout.silence(&part.samples)),
            start_time,
            drift,
            duration,
            tolerance,
            coded: Coded::Track { config, layout, parts, movie },
        })
    }
}

/// What a part plays of the samples in `range`, counted from its start.
fn played(part: &Part, range: Range<i64>) -> Range<i64> {
    let start = range.start;
    let common = common(range, &part.samples);
    common.start - start..common.end - start
}

/// The samples and the pauses of the parts, in the order in which they are
/// played.
struct Playing<'a, 'b, S> {
    layout: &'a Layout,
    /// The parts that have not begun yet.
    parts: std::slice::Iter<'a, Part>,
    /// The part that is played, and the number of its next frame.
    now: Option<(&'a Part, usize)>,
    blocks: &'a mut Blocks<'b, S>,
}

impl<S: Copy + Default> Playing<'_, '_, S> {
    /// Go on to the next part that has frames.
    fn begin_part(&mut self) -> R<()> {
        while self.now.is_none() {
            let Some(part) = self.parts.next() else { break };
            self.blocks.pause(part.pause)?;
            if part.frames.is_empty() {
                self.blocks.pause(part.samples.end - part.samples.start)?;
            } else {
                self.now = Some((part, part.frames.start));
            }
        }
        Ok(())
    }

    /// Play the next frame.
    fn frame(&mut self, samples: &[Vec<S>], range: Range<usize>) -> R<()> {
        self.begin_part()?;
        let Some((part, number)) = self.now else { return Ok(()) };
        let start = self.layout.position(number);
        let end = start + self.layout.size(number);
        let kept = played(part, start..end);
        self.blocks.add(samples, range.start + kept.start as usize..range.start + kept.end as usize)?;
        if number + 1 < self.layout.count {
            let pause = played(part, end..self.layout.position(number + 1));
            self.blocks.pause(pause.end - pause.start)?;
        }
        self.now = (number + 1 < part.frames.end).then_some((part, number + 1));
        Ok(())
    }
}

/// A frame among others that were read together.
#[derive(Clone)]
struct InRow {
    row: Arc<Vec<u8>>,
    place: Range<usize>,
}

/// Hand the frames of the parts to `push`.
fn read_frames(
    movie: &Movie,
    samples: &Samples,
    layout: &Layout,
    parts: &[Part],
    push: &mut dyn FnMut(Coming<InRow>) -> R<()>,
) -> R<()> {
    for part in parts {
        let mut frames = samples.range(part.frames.clone()).enumerate().peekable();
        while let Some(first) = frames.next() {
            // Read frames together that lie one behind the other.
            let (mut found, start) = (vec![first], first.1.offset);
            let mut end = start + first.1.size as u64;
            while let Some(next) =
                frames.next_if(|(_, next)| next.offset == end && end - start + next.size as u64 <= ROW)
            {
                end += next.1.size as u64;
                found.push(next);
            }
            let mut row = vec![0; (end - start) as usize];
            movie.read(start, &mut row)?;
            let row = Arc::new(row);
            for (i, frame) in found {
                let at = (frame.offset - start) as usize;
                push(Coming {
                    unit: InRow { row: row.clone(), place: at..at + frame.size as usize },
                    size: frame.size as usize,
                    number: (part.frames.start + i) as u64,
                    time: part.delay + frame.composition() as f64 / layout.timescale as f64,
                    position: frame.offset,
                    is_first: i == 0,
                })?;
            }
        }
    }
    Ok(())
}

// ===================== MP3 =====================

impl Sound {
    fn of_mpeg_audio(input: Input, stream: &mpeg_audio::Stream, track: usize) -> R<Sound> {
        let header = &stream.header;
        config_of_frame(*header)?;
        index_of(track, 1)?;
        let samples = stream.samples();
        let parts = stream.parts();
        let priming = parts.iter().find(|part| !part.is_empty()).map_or(0, |part| part.start);
        let end = parts.iter().rfind(|part| !part.is_empty()).map_or(0, |part| part.end);
        let time = |frame| time_of(frame, header, &parts);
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
            return Err(in_frame(e, frame, time(frame), position));
        }
        if samples == 0 {
            return Err(unsupported("no_samples", "the tag of the file leaves no sample of its frames"));
        }
        Ok(Sound {
            coded: Coded::MpegAudio { input, header: stream.header, parts },
            codec: header.codec(),
            profile: profile_of(header),
            audio_tracks: 1,
            track,
            stream_index: 0,
            sample_rate: header.sample_rate,
            channels: header.channels as usize,
            bits: None,
            mask: None,
            dialogue_level: None,
            frames: stream.frames,
            needed: stream.frames,
            samples,
            priming,
            trailing: stream.frames * header.samples() as u64 - end,
            trim_source: match stream.info.and_then(|info| info.delay_and_padding) {
                Some(_) => "info_tag",
                None => "none",
            },
            silence: 0,
            start_time: 0.0,
            drift: 0.0,
            duration: samples as f64 / header.sample_rate as f64,
            tolerance: 1e-6,
        })
    }
}

/// What the mask of a WAV file says about so many channels: the bits above the first 18 are
/// reserved, and of more bits than channels the highest ones don't count (Microsoft,
/// WAVEFORMATEXTENSIBLE in ksmedia.h, remarks).
fn loudspeakers(mask: u32, channels: usize) -> u32 {
    (0..18).map(|bit| mask & 1 << bit).filter(|&bit| bit > 0).take(channels).sum()
}

impl Sound {
    fn of_wav(input: Input, track: usize) -> R<Sound> {
        index_of(track, 1)?;
        let wav = wav::read(&input)?;
        let pcm = Pcm::of(&wav.codec(), wav.sample_rate, wav.channels as usize);
        let pcm = pcm.filter(|pcm| wav.is_uniform() && pcm.width * pcm.channels == wav.block_align as usize);
        let pcm = pcm.ok_or_else(|| unsupported("unsupported_codec", &format!("the WAV file has {} in it, which cannot be decoded", wav.codec())))?;
        let samples = wav.samples().filter(|&samples| samples > 0);
        let samples = samples.ok_or_else(|| unsupported("no_samples", "the WAV file has no samples"))?;
        let start = wav.data.start;
        Ok(Sound {
            codec: pcm.codec,
            profile: "uncompressed",
            audio_tracks: 1,
            track,
            stream_index: 0,
            sample_rate: pcm.rate,
            channels: pcm.channels,
            bits: pcm.bits(),
            mask: match wav.mask.map(|mask| loudspeakers(mask, pcm.channels)) {
                Some(mask) => (!matches!((pcm.channels, mask), (1, 0 | 0x4) | (2, 0 | 0x3))).then_some(mask),
                None => (pcm.channels > 2).then_some(0),
            },
            dialogue_level: None,
            frames: samples,
            needed: samples,
            samples,
            priming: 0,
            trailing: 0,
            trim_source: "none",
            silence: 0,
            start_time: 0.0,
            drift: 0.0,
            duration: samples as f64 / pcm.rate as f64,
            tolerance: 1e-6,
            coded: Coded::Wav { input, pcm, data: start..start + samples * wav.block_align as u64 },
        })
    }
}

fn decode_wav<S: Copy + Default>(
    input: &Input,
    pcm: &Pcm,
    data: &Range<u64>,
    value: impl Fn(&[u8]) -> S,
    blocks: &mut Blocks<S>,
) -> R<Decoded> {
    let stride = (pcm.width * pcm.channels) as u64;
    let (mut values, mut at, mut frames) = (vec![Vec::with_capacity(BLOCK); pcm.channels], data.start, 0);
    while at < data.end {
        let count = ((data.end - at) / stride).min(BLOCK as u64) as usize;
        pcm.read(input, at, count, &value, &mut values)?;
        blocks.add(&values, 0..count)?;
        at += count as u64 * stride;
        frames += count as u64;
    }
    Ok(Decoded { frames, ..Decoded::default() })
}

fn profile_of(header: &mpeg_audio::Header) -> &'static str {
    match (header.layer, header.sample_rate) {
        (1, 32000..) => "MPEG-1 Layer I",
        (1, _) => "MPEG-2 Layer I",
        (2, 32000..) => "MPEG-1 Layer II",
        (2, _) => "MPEG-2 Layer II",
        (_, 32000..) => "MPEG-1 Layer III",
        (_, 16000..) => "MPEG-2 Layer III",
        _ => "MPEG-2.5 Layer III",
    }
}

/// When a frame of an MP3 file is played, in seconds.
fn time_of(frame: u64, header: &mpeg_audio::Header, parts: &[Range<u64>; 2]) -> f64 {
    let at = frame * header.samples() as u64;
    let played: u64 = parts.iter().map(|part| at.clamp(part.start, part.end) - part.start).sum();
    played as f64 / header.sample_rate as f64
}

fn decode_mpeg_audio(
    input: &Input,
    header: &mpeg_audio::Header,
    parts: &[Range<u64>; 2],
    threads: [usize; 2],
    blocks: &mut Blocks<f32>,
) -> R<Decoded> {
    let size = header.samples() as i64;
    let mut decoded = Decoded::default();
    let mut at = 0;
    let take = |samples: &[Vec<f32>], range: Range<usize>| {
        // The second part begins with a frame.
        let part = &parts[(at >= parts[1].start as i64) as usize];
        let kept = common(at..at + size, &(part.start as i64..part.end as i64));
        let kept = range.start + (kept.start - at) as usize..range.start + (kept.end - at) as usize;
        at += size;
        blocks.add(samples, kept)
    };
    if header.layer < 3 {
        let sizes = [header.channels as usize, size as usize, MP2_RUN_UP];
        let decode = |decoder: &mut mpeg_audio_codec::Decoder, frame: &Vec<u8>, out: &mut [Vec<f32>]| decoder.decode_planar(frame, out);
        decode_frames(threads, sizes, mpeg_audio_codec::Decoder::default, decode, take, |push| {
            mpeg_audio::scan(input, |position, _, frame| {
                let (number, time) = (decoded.frames, time_of(decoded.frames, header, parts));
                decoded.frames += 1;
                push(Coming { unit: frame.to_vec(), size: frame.len(), number, time, position, is_first: number == 0 })
            })?;
            Ok(())
        })?;
        return Ok(decoded);
    }
    let sizes = [header.channels as usize, size as usize, mp3::RUN_UP];
    decode_frames(threads, sizes, mp3::Decoder::new, mp3::Decoder::decode, take, |push| {
        let mut reservoir = mp3::Reservoir::default();
        mpeg_audio::scan(input, |position, _, frame| {
            let (number, time) = (decoded.frames, time_of(decoded.frames, header, parts));
            let unit = reservoir.next(frame).map_err(|e| in_frame(e, number, time, position))?;
            decoded.frames += 1;
            decoded.silent_frames += !unit.is_complete() as u64;
            push(Coming { unit, size: frame.len(), number, time, position, is_first: number == 0 })
        })?;
        Ok(())
    })?;
    Ok(decoded)
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// All 2³² samples.
    #[kani::proof]
    fn a_sample_becomes_the_nearest_step() {
        let sample: f32 = kani::any();
        let step = quantized(sample);
        if sample >= -1.0 && sample <= 1.0 {
            assert!(((sample * 32767.0) as f64 - step as f64).abs() <= 0.5);
        } else {
            assert!(step == if sample.is_nan() { 0 } else if sample > 0.0 { 32767 } else { -32767 });
        }
    }
}

#[cfg(test)]
#[path = "sound_tests.rs"]
mod tests;
