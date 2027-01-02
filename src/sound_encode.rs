//! The codecs into which convert can turn sound (docs/convert-spec.md §4.7). Each frame is
//! decoded as soon as it was encoded, so that what a player hears of it is known.

use crate::aac::encode as aac;
use crate::adpcm::{Adpcm, Codec as Kind, MS_COEFFICIENTS};
use crate::mux::boxes::boxed;
use crate::mux::compose::full;
use crate::mux::new_entries;
use crate::{ac3, flac, flac_encoder, g7xx, mpeg_audio_codec, PErr, R};

/// How samples are stored that are not compressed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pcm {
    pub bytes: usize,
    pub is_float: bool,
    pub is_little: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Codec {
    Aac,
    Flac,
    Mp2,
    Ac3,
    Pcm(Pcm),
    /// A-law, or µ-law.
    Law(bool),
    Adpcm(Kind),
}

const fn pcm(bytes: usize, is_float: bool, is_little: bool) -> Codec {
    Codec::Pcm(Pcm { bytes, is_float, is_little })
}

/// The names are those with which probe reports the codecs.
pub const CODECS: [(&str, Codec); 21] = [
    ("aac", Codec::Aac),
    ("flac", Codec::Flac),
    ("mp2", Codec::Mp2),
    ("ac3", Codec::Ac3),
    ("pcm_u8", pcm(1, false, true)),
    ("pcm_s16le", pcm(2, false, true)),
    ("pcm_s16be", pcm(2, false, false)),
    ("pcm_s24le", pcm(3, false, true)),
    ("pcm_s24be", pcm(3, false, false)),
    ("pcm_s32le", pcm(4, false, true)),
    ("pcm_s32be", pcm(4, false, false)),
    ("pcm_f32le", pcm(4, true, true)),
    ("pcm_f32be", pcm(4, true, false)),
    ("pcm_f64le", pcm(8, true, true)),
    ("pcm_f64be", pcm(8, true, false)),
    ("alaw", Codec::Law(true)),
    ("mulaw", Codec::Law(false)),
    ("adpcm_ima_qt", Codec::Adpcm(Kind::QuickTime)),
    ("adpcm_ima_wav", Codec::Adpcm(Kind::Ima)),
    ("adpcm_ms", Codec::Adpcm(Kind::Microsoft)),
    ("adpcm_yamaha", Codec::Adpcm(Kind::Yamaha)),
];

/// What the sound is, and what it is to become.
#[derive(Debug, Clone, Copy)]
pub struct Wish {
    pub codec: Codec,
    pub sample_rate: u32,
    pub channels: usize,
    /// Of all samples of a channel.
    pub samples: u64,
    /// For the codecs that have a choice.
    pub bit_rate: u32,
    /// The bits of a sample of FLAC.
    pub depth: u8,
}

fn invalid(message: String) -> PErr {
    PErr::new("invalid_argument", "invalid_request", message)
}

impl Codec {
    pub fn of(name: &str) -> Option<Codec> {
        CODECS.iter().find(|codec| codec.0 == name).map(|codec| codec.1)
    }

    pub fn name(self) -> &'static str {
        CODECS.iter().find(|codec| codec.1 == self).map_or("", |codec| codec.0)
    }

    /// The rates in bits per second among which the codec has a choice. `None` if it has
    /// any, and nothing if the codec decides.
    fn rates(self, sample_rate: u32, channels: usize) -> Option<Vec<u32>> {
        let channels = channels as u32;
        let works = |kbps: &u32| match self {
            Codec::Mp2 => mpeg_audio_codec::Encoder::new(sample_rate, channels as u8, *kbps).is_ok(),
            _ => ac3::Encoder::new(sample_rate as usize, channels as usize, *kbps as usize).is_ok(),
        };
        match self {
            Codec::Aac => None,
            Codec::Mp2 | Codec::Ac3 => Some((1..=80).map(|eighths| 8 * eighths).filter(works).map(|kbps| 1000 * kbps).collect()),
            _ => Some(Vec::new()),
        }
    }

    /// The rate to use if `requested` is asked for, or if nothing is and `usual` would fit
    /// for AAC.
    pub fn bit_rate(self, requested: Option<u32>, usual: u32, sample_rate: u32, channels: usize) -> R<u32> {
        let name = self.name();
        let Some(rates) = self.rates(sample_rate, channels) else { return Ok(requested.unwrap_or(usual)) };
        let Some(&most) = rates.last() else {
            return match (requested, self) {
                (None, Codec::Mp2 | Codec::Ac3) => Err(invalid(format!("{name} has no frames for {sample_rate} Hz"))),
                (None, _) => Ok(0),
                (Some(_), _) => Err(invalid(format!("--sound-bit-rate has no meaning for {name}, whose samples decide how many bits it has"))),
            };
        };
        match requested {
            Some(rate) if rates.contains(&rate) => Ok(rate),
            Some(rate) => {
                let all: Vec<String> = rates.iter().map(u32::to_string).collect();
                Err(invalid(format!("{name} has no bit rate of {rate} for {sample_rate} Hz and {channels} channels; possible are {}", all.join(", "))))
            }
            // These codecs are older than AAC and need more bits for the same quality.
            None => Ok(rates.iter().copied().find(|&rate| rate >= usual.max(128_000 * channels as u32)).unwrap_or(most)),
        }
    }

    /// Whether what a player hears is exactly what was there before, if the samples fit.
    pub fn is_exact(self) -> bool {
        matches!(self, Codec::Flac | Codec::Pcm(_))
    }

    /// Whether only QuickTime files have a name for the codec, and not MP4 files.
    pub fn needs_quicktime(self) -> bool {
        matches!(self, Codec::Law(_) | Codec::Adpcm(_)) || matches!(self, Codec::Pcm(Pcm { bytes: 1, .. }))
    }

    /// The samples of each channel in front of the sound.
    pub fn priming(self) -> usize {
        match self {
            Codec::Aac => aac::PRIMING,
            // The filters of the encoder and of the decoder together (ISO/IEC 11172-3, C.1.3).
            Codec::Mp2 => 481,
            Codec::Ac3 => 256,
            _ => 0,
        }
    }
}

/// An encoded piece of sound, and what a decoder plays for it.
pub struct Frame {
    pub data: Vec<u8>,
    pub played: Vec<Vec<f32>>,
    /// Whether each point in time is a sample of its own in the file.
    pub is_divided: bool,
}

impl Frame {
    /// The samples of each channel.
    pub fn length(&self) -> usize {
        self.played.first().map_or(0, Vec::len)
    }
}

enum Coder {
    /// `None` when it has finished.
    Aac(Option<Box<aac::Encoder>>),
    Flac(Box<flac_encoder::Encoder>),
    Mp2(Box<mpeg_audio_codec::Encoder>, Box<mpeg_audio_codec::Decoder>),
    Ac3(Box<ac3::Encoder>, Box<ac3::Decoder>),
    Pcm(Pcm),
    Law(g7xx::Codec),
    Adpcm { encoder: Adpcm, decoder: Adpcm, block: usize },
}

pub struct Encoder {
    wish: Wish,
    settings: Option<aac::Settings>,
    coder: Coder,
    /// The samples of a channel in a full frame. 0 if any number will do.
    length: usize,
    /// The samples of all channels in turn that do not fill a frame yet.
    waiting: Vec<i16>,
    /// How many samples were beyond full scale and are now at it.
    pub clipped: u64,
}

/// The nearest of the integers with so many bits. 1 is full scale and just beyond them.
fn whole(sample: f32, bits: u32, clipped: &mut u64) -> i64 {
    let most = 1i64 << (bits - 1);
    let value = (sample as f64 * most as f64).round();
    // A value of exactly 1 is the largest one. Nobody hears the last bit.
    *clipped += (value > most as f64 || value < -most as f64) as u64;
    (value as i64).clamp(-most, most - 1)
}

fn divided(samples: &[i16], channels: usize) -> Vec<Vec<f32>> {
    let channel = |channel| samples.iter().skip(channel).step_by(channels).map(|&sample| sample as f32 / 32768.0).collect();
    (0..channels).map(channel).collect()
}

fn mismatch(what: &str) -> PErr {
    PErr::new("verification_failed", "mismatch", format!("the decoder does not give back what was encoded as {what}"))
}

/// The bytes of a block of ADPCM: more for higher rates, so that each lasts about as long.
fn block_of(kind: Kind, sample_rate: u32, channels: usize) -> usize {
    match kind {
        Kind::QuickTime => 34 * channels,
        _ => 256 * channels * (sample_rate as usize / 11025).clamp(1, 8),
    }
}

impl Encoder {
    pub fn new(wish: Wish) -> R<Encoder> {
        let Wish { codec, sample_rate, channels, samples, bit_rate, depth } = wish;
        if !(1..=2).contains(&channels) {
            return Err(crate::unsupported("unsupported_format", "only one or two channels can be encoded"));
        }
        let mut settings = None;
        let (coder, length) = match codec {
            Codec::Aac => {
                let chosen = aac::Settings::new(aac::Request { sample_rate, channels, bit_rate })?;
                let encoder = aac::Encoder::new(&chosen);
                settings = Some(chosen);
                (Coder::Aac(Some(Box::new(encoder))), 0)
            }
            Codec::Flac => (Coder::Flac(Box::new(flac_encoder::Encoder::new(sample_rate, channels as u8, depth, samples, None)?)), 0),
            Codec::Mp2 => {
                let encoder = mpeg_audio_codec::Encoder::new(sample_rate, channels as u8, bit_rate / 1000)?;
                (Coder::Mp2(Box::new(encoder), Box::default()), 1152)
            }
            Codec::Ac3 => {
                let encoder = ac3::Encoder::new(sample_rate as usize, channels, bit_rate as usize / 1000)?;
                (Coder::Ac3(Box::new(encoder), Box::new(ac3::Decoder::new())), ac3::SAMPLES)
            }
            Codec::Pcm(pcm) => (Coder::Pcm(pcm), 0),
            Codec::Law(is_a) => (Coder::Law(if is_a { g7xx::Codec::Alaw } else { g7xx::Codec::Mulaw }), 0),
            Codec::Adpcm(kind) => {
                let coder = Adpcm::new(kind, channels)?;
                let block = block_of(kind, sample_rate, channels);
                let length = coder.block_frames(block)?;
                (Coder::Adpcm { encoder: coder.clone(), decoder: coder, block }, length)
            }
        };
        Ok(Encoder { wish, settings, coder, length, waiting: Vec::new(), clipped: 0 })
    }

    /// Take the next samples of all channels, as many of each.
    pub fn push(&mut self, samples: &[&[f32]]) -> R<Vec<Frame>> {
        let count = samples.first().map_or(0, |samples| samples.len());
        let Wish { channels, depth, .. } = self.wish;
        match &mut self.coder {
            Coder::Aac(encoder) => {
                let frames = encoder.as_mut().map_or(Ok(Vec::new()), |encoder| encoder.push(samples))?;
                Ok(frames.into_iter().map(of_aac).collect())
            }
            Coder::Flac(encoder) => {
                let bytes = depth.div_ceil(8) as usize;
                let mut pcm = Vec::with_capacity(count * channels * bytes);
                for at in 0..count {
                    for channel in samples {
                        pcm.extend(&whole(channel[at], depth as u32, &mut self.clipped).to_le_bytes()[..bytes]);
                    }
                }
                let mut frames = Vec::new();
                encoder.add(&pcm, &mut |frame| {
                    frames.push(frame);
                    Ok(())
                })?;
                self.of_flac(frames)
            }
            Coder::Pcm(pcm) => {
                let (pcm, mut data) = (*pcm, Vec::with_capacity(count * channels * pcm.bytes));
                let mut played = vec![Vec::with_capacity(count); channels];
                for at in 0..count {
                    for (channel, played) in samples.iter().zip(&mut played) {
                        played.push(pcm.write(channel[at], &mut data, &mut self.clipped));
                    }
                }
                Ok(vec![Frame { data, played, is_divided: true }])
            }
            Coder::Law(law) => {
                let law = *law;
                self.take(samples);
                let data = g7xx::encode(&self.waiting, law)?;
                self.waiting.clear();
                let played = divided(&g7xx::decode(&data, law)?, channels);
                Ok(vec![Frame { data, played, is_divided: true }])
            }
            Coder::Mp2(..) | Coder::Ac3(..) | Coder::Adpcm { .. } => {
                self.take(samples);
                let size = self.length * channels;
                let whole = self.waiting.len() / size * size;
                let rest = self.waiting.split_off(whole);
                let full = std::mem::replace(&mut self.waiting, rest);
                full.chunks_exact(size).map(|samples| self.frame(samples)).collect()
            }
        }
    }

    /// The last frames.
    pub fn finish(&mut self) -> R<Vec<Frame>> {
        let channels = self.wish.channels;
        match &mut self.coder {
            Coder::Aac(encoder) => {
                let frames = encoder.take().map_or(Ok(Vec::new()), |encoder| encoder.finish())?;
                Ok(frames.into_iter().map(of_aac).collect())
            }
            Coder::Flac(encoder) => {
                let mut frames = Vec::new();
                encoder.finish(&mut |frame| {
                    frames.push(frame);
                    Ok(())
                })?;
                self.of_flac(frames)
            }
            Coder::Pcm(_) | Coder::Law(_) => Ok(Vec::new()),
            Coder::Mp2(..) | Coder::Ac3(..) | Coder::Adpcm { .. } => {
                // What comes late out of the decoder has to come out too.
                let behind = self.wish.codec.priming() * channels;
                let size = self.length * channels;
                let length = (self.waiting.len() + behind).next_multiple_of(size);
                let mut last = std::mem::take(&mut self.waiting);
                last.resize(length, 0);
                last.chunks_exact(size).map(|samples| self.frame(samples)).collect()
            }
        }
    }

    fn take(&mut self, samples: &[&[f32]]) {
        for at in 0..samples.first().map_or(0, |samples| samples.len()) {
            for channel in samples {
                self.waiting.push(whole(channel[at], 16, &mut self.clipped) as i16);
            }
        }
    }

    /// Encode as many samples as belong into a frame.
    fn frame(&mut self, samples: &[i16]) -> R<Frame> {
        let channels = self.wish.channels;
        let (data, played) = match &mut self.coder {
            Coder::Mp2(encoder, decoder) => {
                let (data, mut played) = (encoder.encode(samples)?, vec![Vec::new(); channels]);
                decoder.decode_planar(&data, &mut played)?;
                (data, played)
            }
            Coder::Ac3(encoder, decoder) => {
                let data = encoder.encode(samples)?;
                let played = decoder.decode(&data)?.planes;
                (data, played)
            }
            Coder::Adpcm { encoder, decoder, .. } => {
                let data = encoder.encode(samples)?;
                let played = divided(&decoder.decode(&data)?, channels);
                (data, played)
            }
            _ => return Err(mismatch("frames of a codec that has none")),
        };
        match played.len() == channels && played.iter().all(|played| played.len() == self.length) {
            true => Ok(Frame { data, played, is_divided: false }),
            false => Err(mismatch(self.wish.codec.name())),
        }
    }

    /// Decode frames of FLAC. They state themselves which one they are, and have checksums.
    fn of_flac(&self, frames: Vec<Vec<u8>>) -> R<Vec<Frame>> {
        let Coder::Flac(encoder) = &self.coder else { return Ok(Vec::new()) };
        let info = flac::StreamInfo::parse(&encoder.head()[8..42])?;
        let mut decoder = flac::Decoder::new(info);
        let scale = 1.0 / (1i64 << (self.wish.depth - 1)) as f32;
        let frame = |data: Vec<u8>| {
            let mut samples = vec![Vec::new(); self.wish.channels];
            decoder.decode(&data, &mut samples)?;
            let played = samples.iter().map(|samples| samples.iter().map(|&sample| sample as f32 * scale).collect()).collect();
            Ok(Frame { data, played, is_divided: false })
        };
        frames.into_iter().map(frame).collect()
    }

    /// The sample entry for the sound, which is complete only after [`Encoder::finish`].
    /// AAC has its own in [`compose`](crate::mux::compose::aac_entry).
    pub fn entry(&self, is_quicktime: bool, first: &[u8]) -> R<Vec<u8>> {
        let Wish { codec, sample_rate: rate, channels, depth, .. } = self.wish;
        let count = channels as u16;
        // For a codec that does not state its rate itself. Only version 2 has room for more
        // than 65,535 Hz in QuickTime files.
        let plain = |typ: &[u8; 4], config: &[u8], bits: u16, unit: (u32, u32)| match is_quicktime && rate > u16::MAX as u32 {
            true => new_entries::quicktime_sound(typ, config, rate, count, (if typ == b"raw " { 8 } else { 0 }, 0), unit),
            false => new_entries::sound(typ, config, rate, count, bits),
        };
        let packets = |typ: &[u8; 4], config: &[u8]| match is_quicktime {
            true => new_entries::quicktime_packets(typ, config, rate, count, self.length as u32),
            false => new_entries::sound(typ, config, rate, count, 16),
        };
        match (&self.coder, codec) {
            (Coder::Flac(encoder), _) => {
                let config = full(b"dfLa", &encoder.head()[4..])?;
                new_entries::sound(b"fLaC", &config, rate, count, depth.into())
            }
            (Coder::Mp2(..), _) => {
                // MPEG-1, or the lower rates of MPEG-2 (ISO/IEC 14496-1, table 5).
                let number = if rate >= 32000 { 0x6B } else { 0x69 };
                packets(b"mp4a", &new_entries::esds(number, true, &[])?)
            }
            (Coder::Ac3(..), _) => packets(b"ac-3", &new_entries::ac3(first)?.ok_or_else(|| mismatch("AC-3"))?),
            (Coder::Pcm(Pcm { bytes: 1, .. }), _) => plain(b"raw ", &[], 8, (count.into(), 1)),
            (Coder::Pcm(pcm), _) if is_quicktime => pcm.quicktime_entry(rate, channels),
            (Coder::Pcm(pcm), _) => {
                let config = full(b"pcmC", &[pcm.is_little as u8, 8 * pcm.bytes as u8])?;
                new_entries::sound(if pcm.is_float { b"fpcm" } else { b"ipcm" }, &config, rate, count, 8 * pcm.bytes as u16)
            }
            (Coder::Law(law), _) => {
                let typ = if *law == g7xx::Codec::Alaw { b"alaw" } else { b"ulaw" };
                plain(typ, &[], 16, (count.into(), 1))
            }
            (Coder::Adpcm { .. }, Codec::Adpcm(Kind::QuickTime)) => packets(b"ima4", &[]),
            (Coder::Adpcm { block, .. }, Codec::Adpcm(kind)) => {
                let (tag, extra) = match kind {
                    Kind::Microsoft => (2u16, [&(self.length as u16).to_le_bytes()[..], &7u16.to_le_bytes(), &MS_COEFFICIENTS.map(|(a, b)| [a, b].map(i16::to_le_bytes).concat()).concat()].concat()),
                    Kind::Ima => (0x11, (self.length as u16).to_le_bytes().to_vec()),
                    _ => (0x20, Vec::new()),
                };
                let each_second = (rate as u64 * *block as u64 / self.length as u64) as u32;
                let header = [
                    &tag.to_le_bytes()[..], &count.to_le_bytes(), &rate.to_le_bytes(), &each_second.to_le_bytes(),
                    &(*block as u16).to_le_bytes(), &4u16.to_le_bytes(), &(extra.len() as u16).to_le_bytes(), &extra,
                ];
                // QuickTime names the box like the codec.
                let typ = [b'm', b's', 0, tag as u8];
                match is_quicktime {
                    true => packets(&typ, &boxed(&typ, &header.concat())?),
                    false => new_entries::sound(&typ, &boxed(b"strf", &header.concat())?, rate, count, 4),
                }
            }
            _ => Err(mismatch("a codec without a sample entry")),
        }
    }

    /// The AudioSpecificConfig of AAC.
    pub fn config(&self) -> Option<Vec<u8>> {
        self.settings.as_ref().map(|settings| settings.config())
    }
}

fn of_aac(frame: aac::Encoded) -> Frame {
    Frame { data: frame.data, played: frame.played, is_divided: false }
}

impl Pcm {
    /// Add a sample to `data`, and return what it is now.
    fn write(self, sample: f32, data: &mut Vec<u8>, clipped: &mut u64) -> f32 {
        let (start, played) = (data.len(), match (self.is_float, self.bytes) {
            (true, 8) => {
                data.extend((sample as f64).to_le_bytes());
                sample
            }
            (true, _) => {
                data.extend(sample.to_le_bytes());
                sample
            }
            (false, 1) => {
                let value = whole(sample, 8, clipped);
                data.push((value + 128) as u8);
                value as f32 / 128.0
            }
            (false, bytes) => {
                let value = whole(sample, 8 * bytes as u32, clipped);
                data.extend(&value.to_le_bytes()[..bytes]);
                (value as f64 / (1i64 << (8 * bytes - 1)) as f64) as f32
            }
        });
        if !self.is_little {
            data[start..].reverse();
        }
        played
    }

    /// A sound description of version 2, which states everything in numbers of their own
    /// (QuickTime File Format, "Sound Sample Description (Version 2)").
    fn quicktime_entry(self, rate: u32, channels: usize) -> R<Vec<u8>> {
        let bits = 8 * self.bytes as u32;
        // Real numbers, the high byte in front, numbers with a sign, no bits without a use.
        let flags = self.is_float as u32 | (!self.is_little as u32) << 1 | (!self.is_float as u32) << 2 | 8;
        new_entries::quicktime_sound(b"lpcm", &[], rate, channels as u16, (bits, flags), (self.bytes as u32 * channels as u32, 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::sin_pi;

    fn tone(count: usize, channels: usize, rate: u32) -> Vec<Vec<f32>> {
        let of = |channel: usize| move |at: usize| (sin_pi(2.0 * (440 + 220 * channel) as f64 * at as f64 / rate as f64) * 0.5) as f32;
        (0..channels).map(|channel| (0..count).map(of(channel)).collect()).collect()
    }

    #[test]
    fn entries_of_quicktime_state_every_rate() {
        for rate in [8000, 48_000, 96_000, 192_000] {
            for (name, codec) in CODECS {
                if !codec.needs_quicktime() && !matches!(codec, Codec::Pcm(_)) {
                    continue;
                }
                let encoder = Encoder::new(Wish { codec, sample_rate: rate, channels: 2, samples: 0, bit_rate: 0, depth: 16 }).unwrap();
                let entry = encoder.entry(true, &[]).unwrap();
                let read = crate::sample_entry::describe(&entry, 0, "audio");
                assert_eq!((&read.codec[..], read.sample_rate, read.channels), (name, Some(rate), Some(2)), "{rate}");
                if name == "adpcm_ms" {
                    assert!(crate::sample_entry::windows_sound(&entry, 0, b"ms\0\x02").is_some_and(|format| format[0] == 2));
                }
                // Apple's software refuses packets in an entry of version 0.
                if matches!(codec, Codec::Adpcm(_)) {
                    assert_eq!(entry[16..18], [0, if rate > 65_535 { 2 } else { 1 }], "{name}");
                    assert_eq!(entry[28..30], [0xFF, 0xFE], "{name}");
                    let frames = if rate > 65_535 { &entry[68..72] } else { &entry[36..40] };
                    assert_eq!(frames, (encoder.length as u32).to_be_bytes(), "{name}");
                }
            }
        }
    }

    fn encoded(wish: Wish, sound: &[Vec<f32>], step: usize) -> (Encoder, Vec<Frame>) {
        let (mut encoder, mut frames, mut at) = (Encoder::new(wish).unwrap(), Vec::new(), 0);
        while at < sound[0].len() {
            let end = (at + step).min(sound[0].len());
            frames.extend(encoder.push(&sound.iter().map(|samples| &samples[at..end]).collect::<Vec<_>>()).unwrap());
            at = end;
        }
        frames.extend(encoder.finish().unwrap());
        (encoder, frames)
    }

    fn wish(codec: Codec, sample_rate: u32, channels: usize, samples: u64) -> Wish {
        let bit_rate = codec.bit_rate(None, 96_000 * channels as u32, sample_rate, channels).unwrap();
        Wish { codec, sample_rate, channels, samples, bit_rate, depth: 16 }
    }

    /// The signal comes out again at its place, with little noise, in every codec.
    #[test]
    fn a_decoder_plays_the_sound_at_its_place() {
        for (name, codec) in CODECS {
            for (channels, rate) in [(1, 44100), (2, 48000)] {
                let sound = tone(20_001, channels, rate);
                let (encoder, frames) = encoded(wish(codec, rate, channels, 20_001), &sound, 1000);
                assert_eq!(encoder.clipped, 0, "{name}");
                // Eight bits leave 49 dB, and logarithms 38.
                let least = match codec {
                    Codec::Pcm(Pcm { bytes: 1, .. }) => 42.0,
                    Codec::Pcm(Pcm { bytes: 2, .. }) | Codec::Flac => 90.0,
                    Codec::Pcm(Pcm { bytes: 3, .. }) => 135.0,
                    Codec::Pcm(_) => 140.0,
                    Codec::Law(_) => 35.0,
                    Codec::Adpcm(_) => 25.0,
                    _ => 30.0,
                };
                for channel in 0..channels {
                    let played: Vec<f32> = frames.iter().flat_map(|frame| &frame.played[channel]).copied().collect();
                    assert!(played.len() >= 20_001 + codec.priming(), "{name}: {}", played.len());
                    let (mut signal, mut noise) = (0.0, 0.0);
                    for (played, sample) in played[codec.priming()..].iter().zip(&sound[channel]) {
                        signal += (sample * sample) as f64;
                        noise += ((played - sample) as f64) * ((played - sample) as f64);
                    }
                    let ratio = 10.0 * crate::math::log10(signal / noise.max(1e-30));
                    assert!(ratio > least, "{name} {channels}: {ratio}");
                }
            }
        }
    }

    #[test]
    fn the_parts_in_which_sound_comes_change_nothing() {
        let sound = tone(9_000, 2, 48000);
        for (name, codec) in CODECS {
            let [one, other] = [1, 7_001].map(|step| {
                let (_, frames) = encoded(wish(codec, 48000, 2, 9_000), &sound, step);
                frames.into_iter().flat_map(|frame| frame.data).collect::<Vec<u8>>()
            });
            assert!(one == other, "{name}");
        }
    }

    #[test]
    fn what_is_beyond_full_scale_is_counted() {
        let sound = [vec![1.0, 1.5, -1.0, -1.5, 0.99999]];
        for (name, expected) in [("pcm_s16le", [32767, 32767, -32768, -32768, 32767]), ("pcm_s16be", [32767, 32767, -32768, -32768, 32767])] {
            let (encoder, frames) = encoded(wish(Codec::of(name).unwrap(), 8000, 1, 5), &sound, 5);
            let bytes = |value: i16| if name == "pcm_s16le" { value.to_le_bytes() } else { value.to_be_bytes() };
            assert_eq!(frames[0].data, expected.map(bytes).concat(), "{name}");
            assert_eq!(encoder.clipped, 2, "{name}");
        }
        let (encoder, frames) = encoded(wish(Codec::of("pcm_f32le").unwrap(), 8000, 1, 5), &sound, 5);
        assert!(frames[0].played == sound && encoder.clipped == 0);
    }

    #[test]
    fn a_rate_that_a_codec_lacks_is_refused_with_those_that_it_has() {
        let rate = |name: &str, requested, sample_rate, channels| Codec::of(name).unwrap().bit_rate(requested, 192_000, sample_rate, channels).map_err(|e| e.message);
        assert_eq!(rate("mp2", None, 48000, 2), Ok(256_000));
        assert_eq!(rate("ac3", None, 48000, 2), Ok(256_000));
        assert_eq!(rate("ac3", Some(448_000), 48000, 2), Ok(448_000));
        assert_eq!(rate("aac", Some(100_001), 48000, 2), Ok(100_001));
        assert!(rate("mp2", Some(100_000), 48000, 2).unwrap_err().ends_with("possible are 64000, 96000, 112000, 128000, 160000, 192000, 224000, 256000, 320000, 384000"));
        assert!(rate("ac3", None, 22050, 2).unwrap_err().contains("no frames for 22050 Hz"));
        assert!(rate("flac", Some(100_000), 48000, 2).unwrap_err().contains("no meaning"));
        assert_eq!(rate("flac", None, 48000, 2), Ok(0));
    }
}
