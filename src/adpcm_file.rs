//! Sound whose samples are stored as differences with few bits (ADPCM): what the formats
//! state about it, and the files WAV and CAF that have it. Microsoft, "New Multimedia Data
//! Types and Data Techniques"; Apple, "QuickTime File Format" and "Core Audio Format".
use crate::adpcm::{Adpcm, Codec};
use crate::input::{Input, Source};
use crate::movie::{Sample, Samples};
use crate::mux::boxes::boxed;
use crate::mux::foreign::{self, Facts, Foreign, ForeignTrack, Played};
use crate::mux::new_entries;
use crate::{corrupt, unsupported, wav, PErr, R};
use std::ops::Range;

/// What a decoder has to know.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    codec: Codec,
    bits: u8,
    /// The predictors of Microsoft's kind.
    coefficients: Vec<(i16, i16)>,
    pub rate: u32,
    pub channels: usize,
    /// The bytes of a block. A sample of the movie can have several of them.
    block: usize,
    /// How many samples of each channel the format states for a block.
    stated: Option<usize>,
}

fn bad(message: &str) -> PErr {
    corrupt("invalid_header", message)
}

fn short(d: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([d[at], d[at + 1]])
}

/// The kind with a format tag of Windows (RFC 2361, appendix A).
fn codec_of(tag: u16) -> Option<Codec> {
    Some(match tag {
        0x02 => Codec::Microsoft,
        0x11 => Codec::Ima,
        0x10 | 0x17 => Codec::Oki,
        0x20 => Codec::Yamaha,
        _ => return None,
    })
}

impl Config {
    /// That of `header`, a WAVEFORMATEX. `None` if it is for another codec.
    pub fn of_windows(header: &[u8]) -> R<Option<Config>> {
        let Some(codec) = header.get(..2).and_then(|d| codec_of(short(d, 0))) else { return Ok(None) };
        if header.len() < 16 {
            return Err(corrupt("truncated", "the description of ADPCM ends inside its fields"));
        }
        let (channels, block, bits) = (short(header, 2) as usize, short(header, 12) as usize, short(header, 14));
        let rate = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        let extra = match header.get(16..18) {
            Some(d) => header.get(18..18 + short(d, 0) as usize).ok_or_else(|| corrupt("truncated", "the description of ADPCM ends inside its extension"))?,
            None => &[],
        };
        let mut coefficients = Vec::new();
        if codec == Codec::Microsoft {
            let count = extra.get(2..4).map_or(0, |d| short(d, 0) as usize);
            let pairs = extra.get(4..4 + 4 * count).filter(|pairs| !pairs.is_empty());
            let pairs = pairs.ok_or_else(|| bad("the predictors of ADPCM are missing"))?;
            coefficients = pairs.chunks_exact(4).map(|d| (short(d, 0) as i16, short(d, 2) as i16)).collect();
        }
        let stated = extra.get(..2).map(|d| short(d, 0) as usize).filter(|_| matches!(codec, Codec::Microsoft | Codec::Ima));
        let bits = u8::try_from(bits).map_err(|_| bad("ADPCM with an impossible number of bits"))?;
        Config { codec, bits, coefficients, rate, channels, block, stated }.checked().map(Some)
    }

    /// That of QuickTime, whose blocks always have the same size.
    pub fn of_quicktime(rate: u32, channels: usize) -> R<Config> {
        Config { codec: Codec::QuickTime, bits: 4, coefficients: Vec::new(), rate, channels, block: 34 * channels, stated: None }.checked()
    }

    fn checked(self) -> R<Config> {
        if self.rate == 0 || self.block == 0 {
            return Err(bad("ADPCM with a sample rate or blocks of 0"));
        }
        let frames = self.decoder()?.block_frames(self.block)?;
        if self.stated.is_some_and(|stated| stated != frames) {
            let message = format!("a block of ADPCM with {} bytes has {frames} samples, and not as many as the file states", self.block);
            return Err(bad(&message));
        }
        Ok(self)
    }

    fn decoder(&self) -> R<Adpcm> {
        let decoder = Adpcm::new(self.codec, self.channels)?.with_bits(self.bits)?;
        if self.coefficients.is_empty() { Ok(decoder) } else { decoder.with_coefficients(&self.coefficients) }
    }

    pub fn name(&self) -> &'static str {
        match self.codec {
            Codec::Ima => "adpcm_ima_wav",
            Codec::QuickTime => "adpcm_ima_qt",
            Codec::Oki => "adpcm_ima_oki",
            Codec::Microsoft => "adpcm_ms",
            Codec::Xa => "adpcm_xa",
            Codec::Yamaha => "adpcm_yamaha",
        }
    }

    /// Whether a block needs all those in front of it, because it does not state where it begins.
    /// Those of QuickTime state it less exactly than the one before has left it.
    pub fn is_continuous(&self) -> bool {
        matches!(self.codec, Codec::Oki | Codec::Yamaha | Codec::QuickTime)
    }

    /// The samples of each channel in `bytes` bytes, which are blocks up to the last one.
    pub fn frames(&self, bytes: usize) -> R<usize> {
        let decoder = self.decoder()?;
        let last = bytes % self.block;
        let last = if last == 0 { 0 } else { decoder.block_frames(last)? };
        let whole = (bytes / self.block).checked_mul(decoder.block_frames(self.block)?);
        whole.and_then(|whole| whole.checked_add(last)).ok_or_else(|| bad("ADPCM with too many samples"))
    }

    /// The sample entry of a movie for such sound. `header` is the WAVEFORMATEX, if the codec is one
    /// of Windows.
    pub fn entry(&self, typ: &[u8; 4], header: &[u8]) -> R<Vec<u8>> {
        let config = if header.is_empty() { Vec::new() } else { boxed(typ, header)? };
        // Codes without blocks are divided as it suits.
        let frames = if matches!(self.codec, Codec::Oki | Codec::Yamaha) { 0 } else { self.frames(self.block)? };
        new_entries::quicktime_packets(typ, &config, self.rate, self.channels as u16, frames as u32)
    }

    /// `samples` with one sample for each block. MKV and AVI put several blocks into a packet, and
    /// decoders take a sample of a movie for a single block. The timescale has to be the rate.
    pub fn divided(&self, samples: Samples) -> R<Samples> {
        if self.block < 16 {
            return Ok(samples);
        }
        let mut divided = Samples::default();
        for whole in samples.iter() {
            let (count, rest) = (whole.size / self.block as u32, whole.size % self.block as u32);
            if count == 0 || (count, rest) == (1, 0) || self.frames(whole.size as usize)? != whole.duration as usize {
                divided.push(1, &whole);
                continue;
            }
            let duration = self.frames(self.block)? as u32;
            divided.push(count, &Sample { size: self.block as u32, duration, ..whole });
            if rest > 0 {
                let (offset, time) = (whole.offset + u64::from(whole.size - rest), whole.time + i64::from(duration) * i64::from(count));
                divided.push(1, &Sample { offset, size: rest, time, duration: self.frames(rest as usize)? as u32, ..whole });
            }
        }
        Ok(divided)
    }

    /// The bytes of a block and of its header, the samples that the header has, and the channels.
    pub fn blocks(&self) -> Option<[u32; 4]> {
        let channels = self.channels as u32;
        let (header, first) = match self.codec {
            Codec::Ima if self.bits == 4 => (4 * channels, 1),
            Codec::Microsoft => (7 * channels, 2),
            Codec::Oki | Codec::Yamaha => return Some([self.block as u32 * channels, 0, 0, channels]),
            _ => return None,
        };
        Some([self.block as u32, header, first, channels])
    }

    /// A decoder for blocks that follow each other.
    pub fn stream(&self) -> R<Stream> {
        Ok(Stream { decoder: self.decoder()?, block: self.block, is_oki: self.codec == Codec::Oki })
    }
}

pub struct Stream {
    decoder: Adpcm,
    block: usize,
    is_oki: bool,
}

impl Stream {
    /// The samples of all channels in turn.
    pub fn decode(&mut self, data: &[u8]) -> R<Vec<i16>> {
        // Where a block has no header of its own, all of them are one.
        let block = if self.block <= 2 { data.len().max(1) } else { self.block };
        let mut samples = Vec::new();
        for block in data.chunks(block) {
            samples.extend(self.decoder.decode(block)?);
        }
        if self.is_oki {
            // Its samples have 12 bits.
            samples.iter_mut().for_each(|sample| *sample *= 16);
        }
        Ok(samples)
    }
}

/// What a file says: its `fmt ` chunk or its description of the same kind, where the
/// sound is, and which of its samples count.
struct Found {
    config: Config,
    entry: Vec<u8>,
    data: Range<u64>,
    skipped: u64,
    frames: Option<u64>,
    format: &'static str,
}

/// The content of the `fmt ` chunk of a WAV file with ADPCM.
fn wave_format<S: Source + ?Sized>(source: &S) -> R<Option<Vec<u8>>> {
    if !wav::is_wav(&source.bytes(0, 12)?) {
        return Ok(None);
    }
    let mut at = 12;
    while at + 8 <= source.length() {
        let head = source.bytes(at, 8)?;
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        if &head[..4] == b"fmt " {
            let format = source.bytes(at + 8, size.min(1 << 16) as usize)?;
            return Ok(Some(format).filter(|d| d.len() >= 16 && codec_of(short(d, 0)).is_some()));
        }
        // The description stands in front of the sound.
        if &head[..4] == b"data" {
            break;
        }
        at += 8 + u64::from(size) + u64::from(size % 2);
    }
    Ok(None)
}

pub fn is_adpcm<S: Source + ?Sized>(source: &S) -> R<bool> {
    let head = source.bytes(0, 32)?;
    Ok(head.starts_with(b"caff") && head.get(28..32) == Some(b"ima4") || wave_format(source)?.is_some())
}

fn wave(input: &Input, format: Vec<u8>) -> R<Found> {
    let wav = wav::read(input)?;
    let config = Config::of_windows(&format)?.ok_or_else(|| bad("the sound is no ADPCM"))?;
    let [a, b] = wav.format.to_be_bytes();
    let entry = config.entry(&[b'm', b's', a, b], &format)?;
    // Some programs write 0 for a number that they do not know.
    let frames = wav.fact.filter(|&count| count != 0 && count != u32::MAX).map(u64::from);
    Ok(Found { config, entry, data: wav.data, skipped: 0, frames, format: "wav" })
}

fn caf(input: &Input) -> R<Found> {
    let (mut config, mut data, mut packets) = (None, None, None);
    let mut at = 8;
    while at < input.length() {
        let head = input.bytes(at, 12)?;
        let Some(&size) = head.last_chunk::<8>().filter(|_| head.len() == 12) else {
            return Err(corrupt("truncated", "the CAF file ends inside the head of a chunk"));
        };
        let (left, stated) = (input.length() - at - 12, u64::from_be_bytes(size));
        // The last chunk of a file that is still written does not state its size.
        let size = if &head[..4] == b"data" && stated == u64::MAX { left } else { stated };
        if size > left {
            return Err(corrupt("truncated", "a chunk of the CAF file ends behind the file"));
        }
        let (from, name) = (at + 12, &head[..4]);
        let is_repeated = match name {
            b"desc" => {
                let d = input.bytes(from, 32)?;
                let number = |at: usize| u32::from_be_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]);
                if size != 32 {
                    return Err(bad("the desc chunk of CAF has another size than 32"));
                }
                let rate = f64::from_be_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]);
                if !(1.0..=u32::MAX as f64).contains(&rate) || rate.fract() != 0.0 {
                    return Err(unsupported("unsupported_format", "CAF whose sample rate is no whole number"));
                }
                let next = Config::of_quicktime(rate as u32, number(24) as usize)?;
                if (number(16) as usize, number(20)) != (next.block, 64) {
                    return Err(bad("the packets of ima4 in CAF do not have 34 bytes for each channel and 64 samples"));
                }
                config.replace(next).is_some()
            }
            b"data" if size < 4 => return Err(corrupt("truncated", "the data chunk of CAF ends inside its first field")),
            b"data" => data.replace(from + 4..from + size).is_some(),
            b"pakt" => {
                let d = input.bytes(from, 24)?;
                let Some((valid, rest)) = d.get(8..).and_then(|d| d.split_first_chunk::<8>()) else {
                    return Err(corrupt("truncated", "the pakt chunk of CAF ends inside its fields"));
                };
                let Some(&[a, b, c, d]) = rest.first_chunk() else {
                    return Err(corrupt("truncated", "the pakt chunk of CAF ends inside its fields"));
                };
                packets.replace((u64::from_be_bytes(*valid), u32::from_be_bytes([a, b, c, d]))).is_some()
            }
            _ => false,
        };
        if is_repeated {
            return Err(bad("the CAF file has a chunk twice that can be there only once"));
        }
        at = from + size;
    }
    let config = config.ok_or_else(|| bad("the desc chunk of CAF is missing"))?;
    let data = data.ok_or_else(|| bad("the data chunk of CAF is missing"))?;
    let entry = config.entry(b"ima4", &[])?;
    let (frames, skipped) = packets.map_or((None, 0), |(valid, skipped)| (Some(valid), skipped.into()));
    Ok(Found { config, entry, data, skipped, frames, format: "caf" })
}

pub fn read(input: Input) -> R<(Input, Foreign)> {
    let found = match wave_format(&input)? {
        Some(format) => wave(&input, format)?,
        None => caf(&input)?,
    };
    let Found { config, entry, data, skipped, frames, format } = found;
    let bytes = data.end - data.start;
    if bytes == 0 {
        return Err(unsupported("no_samples", "the file has no sound"));
    }
    let too_long = |_| foreign::too_long();
    // Each block is a sample of the movie. Where blocks have no header, they have only a few
    // bytes, and about a thousand frames form a sample.
    let blocks = if config.block < 16 { 1024 / config.frames(config.block)? } else { 1 };
    let each = (config.block * blocks.max(1)) as u64;
    let (count, last) = (u32::try_from(bytes / each).map_err(too_long)?, (bytes % each) as u32);
    let mut samples = Samples::default();
    let sample = |offset: u64, time: i64, size: u32| {
        let duration = u32::try_from(config.frames(size as usize)?).map_err(|_| foreign::too_long())?;
        R::Ok(Sample { offset, size, time, duration, shift: 0, sync: true, depends: 0, entry: 0 })
    };
    if count > 0 {
        samples.push(count, &sample(0, 0, each as u32)?);
    }
    if last > 0 {
        samples.push(1, &sample(count as u64 * each, samples.length(), last)?);
    }
    let whole = samples.length() as u64;
    let length = frames.unwrap_or(whole.saturating_sub(skipped));
    if length == 0 || skipped.checked_add(length).is_none_or(|end| end > whole) {
        return Err(bad(&format!("the file states {length} samples behind the first {skipped}, and its blocks have {whole}")));
    }
    let track = ForeignTrack {
        handler: *b"soun",
        entry,
        timescale: config.rate,
        samples,
        played: vec![Played { start: 0, media: skipped as i64, length: length as i64 }],
        size: (0.0, 0.0),
        matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        language: *b"und",
        language_tag: None,
        name: String::new(),
        is_enabled: true,
        groups: Vec::new(),
    };
    let size = input.length();
    let (movie, _) = foreign::movie(input.part(data), vec![track], Facts::default())?;
    Ok((movie, Foreign { format, size, unrecognized: 0, left_out: Vec::new() }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adpcm::AudioFile;
    use crate::sound::Sound;

    fn tone(frames: usize, channels: usize) -> Vec<i16> {
        (0..frames * channels).map(|i| ((i / channels * (300 + 70 * (i % channels))) % 20000) as i16 - 10000).collect()
    }

    fn decoded(file: &[u8]) -> R<(u32, Vec<i16>)> {
        let sound = Sound::of_movie(crate::movie::Movie::read_input(Input::from(file.to_vec()))?, 1)?;
        let mut all = Vec::new();
        sound.decode_exact(|block| {
            for i in 0..block[0].len() {
                all.extend(block.iter().map(|channel| channel[i] as i16));
            }
            Ok(())
        })?;
        Ok((sound.sample_rate, all))
    }

    #[test]
    fn a_rate_of_zero_is_an_error() {
        assert_eq!(Config::of_quicktime(0, 2).map(|_| ()).unwrap_err().code, "invalid_header");
        assert!(Config::of_quicktime(8000, 2).is_ok());
    }

    #[test]
    fn packets_are_divided_into_blocks() {
        let config = Config::of_quicktime(8000, 1).unwrap();
        let packet = |offset: u64, time: i64, size: u32, duration: u32| Sample { offset, size, time, duration, shift: 0, sync: true, depends: 0, entry: 0 };
        let of = |packets: &[Sample]| {
            let mut samples = Samples::default();
            packets.iter().for_each(|packet| samples.push(1, packet));
            config.divided(samples).unwrap().iter().map(|s| (s.offset, s.size, s.time, s.duration)).collect::<Vec<_>>()
        };
        assert_eq!(of(&[packet(100, 0, 68, 128), packet(500, 128, 34, 64)]), [(100, 34, 0, 64), (134, 34, 64, 64), (500, 34, 128, 64)]);
        // Of a duration that the blocks do not explain, nobody knows which block has which part.
        assert_eq!(of(&[packet(100, 0, 68, 100)]), [(100, 68, 0, 100)]);
    }

    #[test]
    fn files_with_adpcm_give_what_the_codec_gives() {
        for channels in [1, 2] {
            let pcm = tone(5000, channels);
            let wave = |codec: Codec, align: usize| Adpcm::new(codec, channels).unwrap().write_wave(&pcm, 22050, align).unwrap();
            for file in [
                wave(Codec::Microsoft, 256 * channels),
                wave(Codec::Ima, 256 * channels),
                wave(Codec::Yamaha, 1),
                wave(Codec::Oki, 1),
                Adpcm::new(Codec::QuickTime, channels).unwrap().write_caf(&pcm, 22050).unwrap(),
            ] {
                let wanted = AudioFile::read(&file).unwrap().decode(false).unwrap();
                assert!(wanted.len() == pcm.len() && is_adpcm(&file[..]).unwrap());
                assert!(decoded(&file).unwrap() == (22050, wanted), "{channels}");
            }
        }
    }

    #[test]
    fn a_count_that_the_blocks_contradict_is_refused() {
        let pcm = tone(3000, 1);
        let mut file = Adpcm::new(Codec::Ima, 1).unwrap().write_wave(&pcm, 8000, 256).unwrap();
        let at = file.windows(4).position(|d| d == b"fact").unwrap() + 8;
        file[at..at + 4].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(decoded(&file).unwrap().1.len(), 1000);
        file[at..at + 4].copy_from_slice(&30000u32.to_le_bytes());
        assert_eq!(decoded(&file).unwrap_err().code, "invalid_header");
        file[at..at + 4].copy_from_slice(&1000u32.to_le_bytes());
        // The number of samples in a block.
        let at = file.windows(4).position(|d| d == b"fmt ").unwrap() + 8 + 18;
        file[at] ^= 1;
        assert_eq!(decoded(&file).unwrap_err().code, "invalid_header");
    }

    #[test]
    fn packets_of_caf_have_34_bytes_and_64_samples() {
        let file = Adpcm::new(Codec::QuickTime, 2).unwrap().write_caf(&tone(3000, 2), 8000).unwrap();
        let at = file.windows(4).position(|d| d == b"ima4").unwrap();
        // The bytes and the samples of a packet.
        for field in [at + 8, at + 12] {
            let mut wrong = file.clone();
            wrong[field + 3] += 2;
            assert_eq!(decoded(&wrong).unwrap_err().code, "invalid_header");
        }
    }

    #[test]
    fn a_length_of_matroska_is_that_of_the_decoder() {
        for (codec, channels, block) in [(Codec::Microsoft, 2, 512), (Codec::Ima, 2, 1024), (Codec::Ima, 1, 256), (Codec::Yamaha, 1, 1)] {
            let file = Adpcm::new(codec, channels).unwrap().write_wave(&tone(4000, channels), 22050, block).unwrap();
            let config = Config::of_windows(&wave_format(&file[..]).unwrap().unwrap()).unwrap().unwrap();
            let [bytes, header, first, all] = config.blocks().unwrap();
            assert_eq!((first + (bytes - header) * 2 / all) as usize, config.frames(bytes as usize).unwrap());
        }
    }
}
