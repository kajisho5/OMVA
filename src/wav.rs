//! What the chunks of a WAV file state. The rules are those of the probe
//! specification, §7.

use crate::input::Source;
use crate::{corrupt, PErr, R};
use std::ops::Range;

/// What a WAV file has in front of its samples: `samples` of them in each
/// channel, as integers of `bits` bits. A file that is too long for the 32 bits
/// of its sizes is an RF64 file. Behind the samples follows their [`padding`].
pub fn header(sample_rate: u32, channels: u16, bits: u16, samples: u64) -> Vec<u8> {
    header_with(sample_rate, channels, [bits; 2], None, samples)
}

/// Like [`header`]. Each sample takes the first of `bits`, and the second says how
/// many of them, from the highest one on, count. `mask` states the loudspeakers of
/// the channels. Only an extensible header can say so, or that not all bits count.
pub fn header_with(sample_rate: u32, channels: u16, [bits, valid]: [u16; 2], mask: Option<u32>, samples: u64) -> Vec<u8> {
    let frame = channels as u32 * (bits / 8) as u32;
    let length = samples * frame as u64;
    let padded = length + padding(length).len() as u64;
    let more = mask.map(|mask| [&[22, 0], &valid.to_le_bytes()[..], &mask.to_le_bytes(), &[1, 0], &SUBFORMAT].concat());
    let more = more.unwrap_or_default();
    let format = [
        &b"fmt "[..],
        &(16 + more.len() as u32).to_le_bytes(),
        if more.is_empty() { &[1, 0] } else { &[0xFE, 0xFF] },
        &channels.to_le_bytes(),
        &sample_rate.to_le_bytes(),
        &sample_rate.saturating_mul(frame).to_le_bytes(),
        &(frame as u16).to_le_bytes(),
        &bits.to_le_bytes(),
        &more,
        b"data",
    ];
    let format = format.concat();
    // Behind the size of the file come its type, `format` and the size of the data.
    let front = 4 + format.len() as u64 + 4;
    if front + padded < u32::MAX as u64 {
        let sizes = [front + padded, length].map(|size| (size as u32).to_le_bytes());
        [&b"RIFF"[..], &sizes[0], b"WAVE", &format, &sizes[1]].concat()
    } else {
        let sizes = [front + 36 + padded, length, samples].map(u64::to_le_bytes).concat();
        [&b"RF64\xFF\xFF\xFF\xFFWAVEds64\x1C\0\0\0"[..], &sizes, &[0; 4], &format, &[0xFF; 4]].concat()
    }
}

/// What a chunk with `length` bytes of content has behind them: a chunk begins at
/// an even position.
pub fn padding(length: u64) -> &'static [u8] {
    &[0][..(length % 2) as usize]
}

/// The size of a chunk that is stated elsewhere, or not at all.
const UNKNOWN: u32 = u32::MAX;

/// The end of the subformats that stand for a format tag (KSDATAFORMAT).
const SUBFORMAT: [u8; 14] = [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71];

/// The content of the `fmt ` chunk, and where the samples are.
#[derive(Debug, Clone, PartialEq)]
pub struct Wav {
    /// The format tag, or the one that the subformat stands for.
    pub format: u16,
    pub channels: u16,
    pub sample_rate: u32,
    /// The average number of bytes per second.
    pub byte_rate: u32,
    pub block_align: u16,
    pub bits_per_sample: u16,
    /// How many of them count, from the highest one on. An extensible header can state
    /// less than all.
    pub valid_bits: u16,
    /// The loudspeakers of the channels, which only an extensible header states.
    pub mask: Option<u32>,
    /// The content of the `data` chunk.
    pub data: Range<u64>,
    /// The number of samples per channel that the `fact` chunk states.
    pub fact: Option<u32>,
    /// The bytes behind the last chunk.
    pub rest: u64,
}

/// Whether a file that starts with `head` is WAV.
pub fn is_wav(head: &[u8]) -> bool {
    matches!(head.get(..4), Some(b"RIFF" | b"RF64" | b"BW64")) && head.get(8..12) == Some(b"WAVE")
}

fn u16_at(d: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([d[at], d[at + 1]])
}

fn u32_at(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}

fn invalid(message: &str) -> PErr {
    corrupt("invalid_header", message)
}

fn missing(chunk: &str) -> PErr {
    corrupt("missing_required_box", &format!("the {chunk} chunk is missing"))
}

/// A chunk that a file cannot do without ends behind the end of the file.
fn truncated(chunk: &str, stated: u64, present: u64) -> PErr {
    PErr::with_details(
        "corrupt_file",
        "truncated",
        format!("the {chunk} chunk has {stated} bytes, but the file has only {present} of them"),
        format!("{{\"chunk\":\"{}\",\"stated_bytes\":{stated},\"present_bytes\":{present}}}", chunk.trim()),
    )
}

/// Read the chunks of `source`, a file for which [`is_wav`] is true.
pub fn read<S: Source + ?Sized>(source: &S) -> R<Wav> {
    let length = source.length();
    let head = source.bytes(0, 12)?;
    let is_long = head.get(..4) != Some(b"RIFF");
    let mut riff_size = head.get(4..8).map_or(0, |d| u32_at(d, 0)) as u64;

    let (mut format, mut data, mut fact, mut long_size) = (None, None, None, None);
    let mut at = 12u64;
    while at + 8 <= length {
        let header = source.bytes(at, 8)?;
        let (name, stated) = (&header[..4], u32_at(&header, 4));
        let (body, left) = (at + 8, length - at - 8);
        let size = match (name, stated) {
            (b"data", UNKNOWN) if is_long => Some(long_size.ok_or_else(|| missing("ds64"))?),
            (b"data", UNKNOWN) => None,
            _ => Some(stated as u64),
        };
        // A program that could not go back to state the sizes leaves the
        // numbers with which it has begun.
        let is_stated = |&size: &u64| name != b"data" || size > 0 || riff_size > 0;
        let size = size.filter(is_stated).unwrap_or(left);
        if size > left {
            match name {
                b"data" => return Err(truncated("data", size, left)),
                b"fmt " => return Err(truncated("fmt ", size, left)),
                _ => break,
            }
        }
        match name {
            b"fmt " if format.is_some() => return Err(invalid("the file has more than one fmt chunk")),
            b"fmt " if size < 16 => return Err(corrupt("truncated", "the fmt chunk ends inside its fields")),
            b"fmt " => format = Some(source.bytes(body, 40.min(size as usize))?),
            b"data" if data.is_some() => return Err(invalid("the file has more than one data chunk")),
            b"data" => data = Some(body..body + size),
            b"fact" if size >= 4 => fact = Some(u32_at(&source.bytes(body, 4)?, 0)),
            b"ds64" if size >= 16 => {
                let sizes = source.bytes(body, 16)?;
                let long = |at: usize| u32_at(&sizes, at) as u64 | (u32_at(&sizes, at + 4) as u64) << 32;
                (riff_size, long_size) = (long(0), Some(long(8)));
            }
            _ => {}
        }
        // The byte of padding can be missing at the end of the file.
        at = (body + size + size % 2).min(length);
    }

    let d = format.ok_or_else(|| missing("fmt"))?;
    let data = data.ok_or_else(|| missing("data"))?;
    let tag = u16_at(&d, 0);
    let is_subformat = tag == 0xFFFE && d.get(26..40) == Some(&SUBFORMAT[..]);
    let bits_per_sample = u16_at(&d, 14);
    let valid_bits = if tag == 0xFFFE && d.len() >= 20 { u16_at(&d, 18) } else { bits_per_sample };
    let wav = Wav {
        format: if is_subformat { u16_at(&d, 24) } else { tag },
        channels: u16_at(&d, 2),
        sample_rate: u32_at(&d, 4),
        byte_rate: u32_at(&d, 8),
        block_align: u16_at(&d, 12),
        bits_per_sample,
        valid_bits: if (1..bits_per_sample).contains(&valid_bits) { valid_bits } else { bits_per_sample },
        mask: (tag == 0xFFFE && d.len() >= 24).then(|| u32_at(&d, 20)),
        data,
        fact,
        rest: length - at,
    };
    if wav.channels == 0 || wav.sample_rate == 0 {
        return Err(invalid("the fmt chunk states no channels or a sample rate of 0"));
    }
    if wav.is_uniform() {
        let frame = wav.channels as u32 * wav.sample_width();
        if frame == 0 || wav.block_align as u32 != frame {
            return Err(invalid("block_align does not match channels and bits_per_sample"));
        }
    }
    Ok(wav)
}

impl Wav {
    /// Whether the samples of all channels at one time have the same number of
    /// bytes throughout: PCM, IEEE float, A-law and µ-law.
    pub fn is_uniform(&self) -> bool {
        matches!(self.format, 1 | 3 | 6 | 7)
    }

    /// The number of bytes in which a sample is stored.
    pub fn sample_width(&self) -> u32 {
        (self.bits_per_sample as u32).div_ceil(8)
    }

    fn data_bytes(&self) -> u64 {
        self.data.end - self.data.start
    }

    /// The number of samples per channel, if it is known.
    pub fn samples(&self) -> Option<u64> {
        match self.is_uniform() {
            true => Some(self.data_bytes() / self.block_align as u64),
            false => self.fact.filter(|&n| n != 0 && n != UNKNOWN).map(u64::from),
        }
    }

    /// The length in seconds, if it is known.
    pub fn duration(&self) -> Option<f64> {
        let by_rate = || (self.byte_rate > 0).then(|| self.data_bytes() as f64 / self.byte_rate as f64);
        self.samples().map(|n| n as f64 / self.sample_rate as f64).or_else(by_rate)
    }

    /// In bit/s, if it is known.
    pub fn bit_rate(&self) -> Option<u64> {
        match self.is_uniform() {
            true => Some(self.block_align as u64 * 8 * self.sample_rate as u64),
            false => crate::probe::bit_rate(self.data_bytes(), self.duration()?),
        }
    }

    /// The bytes that belong to no sample: an incomplete last one, and what
    /// lies behind the last chunk.
    pub fn unrecognized(&self) -> u64 {
        self.rest + if self.is_uniform() { self.data_bytes() % self.block_align as u64 } else { 0 }
    }

    pub fn codec(&self) -> String {
        codec(self.format, self.sample_width())
    }
}

/// The name of the codec with the format tag `format`, whose samples are
/// stored in `width` bytes.
pub(crate) fn codec(format: u16, width: u32) -> String {
    let name = match (format, width) {
        (1, 1) => "pcm_u8",
        (1, 2) => "pcm_s16le",
        (1, 3) => "pcm_s24le",
        (1, 4) => "pcm_s32le",
        (1, 8) => "pcm_s64le",
        (3, 4) => "pcm_f32le",
        (3, 8) => "pcm_f64le",
        (2, _) => "adpcm_ms",
        (6, _) => "alaw",
        (7, _) => "mulaw",
        (0x10 | 0x0203, _) => "adpcm_ima_oki",
        (0x11, _) => "adpcm_ima_wav",
        (0x20, _) => "adpcm_yamaha",
        (0x50, _) => "mp2",
        (0x55, _) => "mp3",
        (0xFF, _) => "aac",
        (0x2000, _) => "ac3",
        (0x2001, _) => "dts",
        _ => return format!("0x{format:04x}"),
    };
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let padding = &[0][..content.len() % 2];
        [&name[..], &(content.len() as u32).to_le_bytes(), content, padding].concat()
    }

    fn fmt(format: u16, channels: u16, rate: u32, bits: u16) -> Vec<u8> {
        let block = channels * bits.div_ceil(8);
        let mut d = [format, channels].map(u16::to_le_bytes).concat();
        d.extend([rate, rate * block as u32].map(u32::to_le_bytes).concat());
        d.extend([block, bits].map(u16::to_le_bytes).concat());
        chunk(b"fmt ", &d)
    }

    fn file(kind: &[u8; 4], chunks: &[Vec<u8>]) -> Vec<u8> {
        let body = chunks.concat();
        [&kind[..], &(body.len() as u32 + 4).to_le_bytes(), b"WAVE", &body].concat()
    }

    fn state(size: u32, mut chunk: Vec<u8>) -> Vec<u8> {
        chunk[4..8].copy_from_slice(&size.to_le_bytes());
        chunk
    }

    fn code(content: &[u8]) -> String {
        read(content).err().map(|e| e.code).unwrap_or_default()
    }

    /// Duration, bit rate, unrecognized bytes and codec.
    fn facts(content: &[u8]) -> (Option<f64>, Option<u64>, u64, String) {
        let wav = read(content).unwrap();
        (wav.duration(), wav.bit_rate(), wav.unrecognized(), wav.codec())
    }

    #[test]
    fn the_length_follows_from_the_data_and_the_size_of_a_frame() {
        let good = |rest: u64| (Some(1.0), Some(1_536_000), rest, "pcm_s16le".to_string());
        let (format, data) = (fmt(1, 2, 48000, 16), chunk(b"data", &[7; 192_000]));
        assert_eq!(facts(&file(b"RIFF", &[format.clone(), data.clone()])), good(0));
        // The order of the chunks is free, and other chunks lie in between.
        assert_eq!(facts(&file(b"RIFF", &[data.clone(), chunk(b"LIST", &[1, 2, 3]), format.clone()])), good(0));
        // A wrong byte rate changes nothing.
        let mut wrong = format.clone();
        wrong[16..20].copy_from_slice(&96000u32.to_le_bytes());
        assert_eq!(facts(&file(b"RIFF", &[wrong, data.clone()])), good(0));
        // What follows is no chunk, and the last frame is not complete.
        let more = [file(b"RIFF", &[format.clone(), data]), vec![0xEE; 500]].concat();
        assert_eq!(facts(&more), good(500));
        assert_eq!(facts(&file(b"RIFF", &[format, chunk(b"data", &[7; 192_003])])), good(3));
    }

    #[test]
    fn a_program_that_could_not_go_back_leaves_the_size_open() {
        let (format, data) = (fmt(1, 1, 8000, 16), chunk(b"data", &[7; 16000]));
        let open = |riff: u32, size: u32| {
            let mut d = file(b"RIFF", &[format.clone(), state(size, data.clone())]);
            d[4..8].copy_from_slice(&riff.to_le_bytes());
            d
        };
        for (riff, size) in [(u32::MAX, u32::MAX), (36, u32::MAX), (0, 0)] {
            assert_eq!(facts(&open(riff, size)).0, Some(1.0), "{riff} {size}");
        }
        // An empty chunk in a file whose size is stated is empty.
        assert_eq!(read(&open(36, 0)[..44]).unwrap().duration(), Some(0.0));
        let e = read(&open(36, 16002)[..]).unwrap_err();
        assert_eq!(e.code, "truncated");
        assert_eq!(e.details.unwrap(), r#"{"chunk":"data","stated_bytes":16002,"present_bytes":16000}"#);
    }

    #[test]
    fn long_files_state_their_sizes_in_ds64() {
        let size = |n: u64| chunk(b"ds64", &[[0; 8], n.to_le_bytes(), [0; 8]].concat());
        let data = state(u32::MAX, chunk(b"data", &[7; 16000]));
        for kind in [b"RF64", b"BW64"] {
            let d = file(kind, &[size(16000), fmt(1, 1, 8000, 16), data.clone(), chunk(b"LIST", &[0; 4])]);
            assert_eq!(facts(&d), (Some(1.0), Some(128_000), 0, "pcm_s16le".to_string()));
            assert_eq!(code(&file(kind, &[size(17000), fmt(1, 1, 8000, 16), data.clone()])), "truncated");
            assert_eq!(code(&file(kind, &[fmt(1, 1, 8000, 16), data.clone()])), "missing_required_box");
            // Written to a pipe: both sizes are 0.
            assert_eq!(facts(&file(kind, &[size(0), fmt(1, 1, 8000, 16), data.clone()])).0, Some(1.0));
        }
    }

    /// A file of `length` bytes that begins with `start`.
    struct Sparse {
        start: Vec<u8>,
        length: u64,
    }

    impl Source for Sparse {
        fn length(&self) -> u64 {
            self.length
        }

        fn read_at(&self, at: u64, into: &mut [u8]) -> R<()> {
            into.fill(0);
            let at = (at as usize).min(self.start.len());
            into.iter_mut().zip(&self.start[at..]).for_each(|(into, byte)| *into = *byte);
            Ok(())
        }
    }

    #[test]
    fn a_header_states_what_follows_it() {
        let written = |channels: u16, bits: u16, samples: u64| {
            let start = header(48000, channels, bits, samples);
            let frame = channels as u64 * bits as u64 / 8;
            let end = start.len() as u64 + samples * frame;
            let source = Sparse { start: start.clone(), length: end + padding(samples * frame).len() as u64 };
            assert_eq!(source.length % 2, 0);
            let wav = read(&source).unwrap();
            assert_eq!((wav.samples(), wav.rest, wav.data.end), (Some(samples), 0, end));
            assert_eq!((wav.codec(), wav.channels, wav.sample_rate), (codec(1, bits as u32 / 8), channels, 48000));
            assert_eq!((wav.byte_rate as u64, wav.block_align as u64), (48000 * frame, frame));
            // An exit verification also looks at the size of the whole file.
            assert!(crate::measure::wav::Pcm::written(source, "test").is_ok());
            (start[..4].to_vec(), start.len())
        };
        let (short, long) = ((b"RIFF".to_vec(), 44), (b"RF64".to_vec(), 80));
        for bits in [8, 16, 24, 32] {
            for samples in [0, 1, 2, 3, 48000] {
                assert_eq!(written(1, bits, samples), short);
                assert_eq!(written(2, bits, samples), short);
            }
            // Ten hours.
            assert_eq!(written(2, bits, 48000 * 36000), if bits == 8 { short.clone() } else { long.clone() });
        }
        // The longest file that a short header can state.
        for (channels, bits, most) in [(1, 16, 2147483629), (2, 16, 1073741814), (1, 8, 4294967258)] {
            assert_eq!(written(channels, bits, most), short);
            assert_eq!(written(channels, bits, most + 1), long);
        }
        // The size of the file without its first 8 bytes.
        let long = header(48000, 2, 16, 1 << 40);
        assert_eq!(long[20..28], (72 + (4u64 << 40)).to_le_bytes());
        assert_eq!(long[36..44], (1u64 << 40).to_le_bytes());
    }

    #[test]
    fn an_extensible_header_states_the_bits_that_count() {
        // Three channels with 20 of 24 bits: left, right, and low frequencies.
        let d = header_with(48000, 3, [24, 20], Some(0xB), 2);
        let expected = [&[0xFE, 0xFF, 3, 0, 0x80, 0xBB, 0, 0, 0x80, 0x97, 6, 0, 9, 0, 24, 0, 22, 0, 20, 0, 0xB, 0, 0, 0, 1, 0][..], &SUBFORMAT].concat();
        assert_eq!((&d[12..20], &d[20..60]), (&b"fmt \x28\0\0\0"[..], &expected[..]));
    }

    #[test]
    fn what_contradicts_itself_is_refused() {
        let (format, data) = (fmt(1, 2, 48000, 16), chunk(b"data", &[0; 8]));
        let with = |at: usize, value: u16| {
            let mut format = format.clone();
            format[8 + at..10 + at].copy_from_slice(&value.to_le_bytes());
            file(b"RIFF", &[format, data.clone()])
        };
        assert_eq!(code(&with(0, 1)), "");
        for (at, value) in [(2, 0), (12, 2), (12, 0), (14, 0), (14, 24)] {
            assert_eq!(code(&with(at, value)), "invalid_header", "{value} at {at}");
        }
        let mut silent = fmt(1, 2, 0, 16);
        silent[16] = 1;
        assert_eq!(code(&file(b"RIFF", &[silent, data.clone()])), "invalid_header");
        for twice in [vec![format.clone(), format.clone(), data.clone()], vec![format.clone(), data.clone(), data.clone()]] {
            assert_eq!(code(&file(b"RIFF", &twice)), "invalid_header");
        }
        assert_eq!(code(&file(b"RIFF", &[format.clone()])), "missing_required_box");
        assert_eq!(code(&file(b"RIFF", &[data.clone()])), "missing_required_box");
        assert_eq!(code(&file(b"RIFF", &[chunk(b"fmt ", &[1; 14]), data])), "truncated");
        assert_eq!(code(&file(b"RIFF", &[format])[..30]), "truncated");
    }

    #[test]
    fn the_subformat_counts_only_with_the_identifier_of_microsoft() {
        let mut d = fmt(0xFFFE, 1, 48000, 24)[8..].to_vec();
        d.extend([22, 0, 20, 0, 4, 0, 0, 0, 1, 0]);
        d.extend(SUBFORMAT);
        let data = chunk(b"data", &[0; 6]);
        let name = |d: &[u8]| read(&file(b"RIFF", &[chunk(b"fmt ", d), data.clone()])[..]).unwrap().codec();
        assert_eq!(name(&d), "pcm_s24le");
        d[24] = 3;
        d[14] = 32;
        d[12] = 4;
        assert_eq!(name(&d), "pcm_f32le");
        d[39] = 0;
        assert_eq!(name(&d), "0xfffe");
    }

    #[test]
    fn other_codecs_state_their_length_in_fact() {
        let data = chunk(b"data", &[0; 8000]);
        let mut format = fmt(0x55, 2, 48000, 0);
        format[16..20].copy_from_slice(&16000u32.to_le_bytes());
        let fact = |n: u32| chunk(b"fact", &n.to_le_bytes());
        let of = |chunks: &[Vec<u8>]| facts(&file(b"RIFF", chunks));
        let named = |duration, rate| (Some(duration), Some(rate), 0, "mp3".to_string());
        assert_eq!(of(&[format.clone(), fact(24000), data.clone()]), named(0.5, 128_000));
        assert_eq!(of(&[format.clone(), fact(48000), data.clone()]), named(1.0, 64_000));
        // Without a number, the average rate has to do.
        for more in [vec![], fact(0), fact(u32::MAX)] {
            assert_eq!(of(&[format.clone(), more, data.clone()]), named(0.5, 128_000));
        }
        format[16..20].fill(0);
        assert_eq!(of(&[format, data]), (None, None, 0, "mp3".to_string()));
        assert_eq!((codec(1, 5), codec(0x161, 2)), ("0x0001".to_string(), "0x0161".to_string()));
    }
}
