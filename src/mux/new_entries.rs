//! Sample entries for tracks of files that have none, made from what those files
//! state about their codecs (docs/matroska-spec.md, §5).

use super::boxes::boxed;
use super::compose::full;
use crate::sample_entry::bits;
use crate::R;

/// What a file states about the pictures of a track besides their codec.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PictureFacts {
    /// The size of the stored picture.
    pub width: u16,
    pub height: u16,
    /// The shape of a pixel, if it is no square.
    pub pixel: Option<(u32, u32)>,
    /// How many rows and columns are not shown: left, top, right, bottom.
    pub cropped: [u32; 4],
    /// Primaries, transfer characteristics, matrix, and whether all values are used.
    pub color: Option<(u16, u16, u16, bool)>,
    /// The content of `mdcv` and of `clli`.
    pub mastering: Option<[u8; 24]>,
    pub light: Option<[u16; 2]>,
    /// Further boxes.
    pub boxes: Vec<u8>,
}

/// The sample entry `typ` for pictures. `config` are the boxes that the decoder
/// needs.
pub fn pictures(typ: &[u8; 4], config: &[u8], facts: &PictureFacts) -> R<Vec<u8>> {
    let mut entry = vec![0, 0, 0, 0, 0, 0, 0, 1];
    entry.extend([0; 16]);
    entry.extend([facts.width, facts.height].map(u16::to_be_bytes).concat());
    // 72 pixels per inch, one picture per sample, no name of an encoder, 24 bits per
    // pixel, and no table of colours.
    entry.extend([0, 0x48, 0, 0, 0, 0x48, 0, 0, 0, 0, 0, 0, 0, 1]);
    entry.extend([&[0; 32][..], &[0, 24, 0xFF, 0xFF]].concat());
    entry.extend(config);
    if let Some((primaries, transfer, matrix, is_full)) = facts.color {
        let numbers = [primaries, transfer, matrix].map(u16::to_be_bytes).concat();
        entry.extend(boxed(b"colr", &[b"nclx", &numbers[..], &[(is_full as u8) << 7]].concat())?);
    }
    if let Some((across, down)) = facts.pixel {
        entry.extend(boxed(b"pasp", &[across, down].map(u32::to_be_bytes).concat())?);
    }
    let [left, top, right, bottom] = facts.cropped.map(i64::from);
    if [left, top, right, bottom] != [0; 4] {
        let (width, height) = (facts.width as i64 - left - right, facts.height as i64 - top - bottom);
        // The distance of the centres of both pictures, in halves.
        let numbers = [width, 1, height, 1, left - right, 2, top - bottom, 2];
        entry.extend(boxed(b"clap", &numbers.map(|number| (number as i32).to_be_bytes()).concat())?);
    }
    if let Some(mastering) = &facts.mastering {
        entry.extend(boxed(b"mdcv", mastering)?);
    }
    if let Some(light) = facts.light {
        entry.extend(boxed(b"clli", &light.map(u16::to_be_bytes).concat())?);
    }
    entry.extend(&facts.boxes);
    boxed(typ, &entry)
}

/// The sample entry `typ` for sound.
pub fn sound(typ: &[u8; 4], config: &[u8], rate: u32, channels: u16, bits: u16) -> R<Vec<u8>> {
    let mut entry = vec![0, 0, 0, 0, 0, 0, 0, 1];
    // The field has 16 bits in front of the point. A higher rate is stated by the
    // configuration of the codecs that have one for it, and else by a box of its own in
    // an entry of version 1.
    let needs_box = rate > u16::MAX as u32 && !matches!(typ, b"fLaC" | b"alac" | b"mp4a");
    entry.extend([0, needs_box as u8, 0, 0, 0, 0, 0, 0]);
    entry.extend([channels, bits, 0, 0].map(u16::to_be_bytes).concat());
    entry.extend([u16::try_from(rate).unwrap_or(0), 0].map(u16::to_be_bytes).concat());
    if needs_box {
        entry.extend(full(b"srat", &rate.to_be_bytes())?);
    }
    entry.extend(config);
    boxed(typ, &entry)
}

/// The same in version 2, which only QuickTime files have and which can state any rate.
/// `plain` are the bits of a sample without compression and the flags of `lpcm`, and `unit`
/// the bytes and the frames of a packet. All are 0 if they are not known or not constant
/// (Apple's QuickTime File Format, Sound Sample Description version 2).
pub fn quicktime_sound(typ: &[u8; 4], config: &[u8], rate: u32, channels: u16, plain: (u32, u32), unit: (u32, u32)) -> R<Vec<u8>> {
    let mut entry = vec![0, 0, 0, 0, 0, 0, 0, 1, 0, 2, 0, 0, 0, 0, 0, 0];
    entry.extend([3u16, 16, 0xFFFE, 0].map(u16::to_be_bytes).concat());
    entry.extend(0x0001_0000u32.to_be_bytes());
    entry.extend(72u32.to_be_bytes());
    entry.extend((rate as f64).to_bits().to_be_bytes());
    entry.extend([channels as u32, 0x7F00_0000, plain.0, plain.1, unit.0, unit.1].map(u32::to_be_bytes).concat());
    entry.extend(config);
    boxed(typ, &entry)
}

/// An entry for compressed sound as QuickTime files have it, whose samples are packets of `frames`
/// points in time each, or 0 if their number is not known or not constant (Apple's QuickTime File
/// Format, Sound Sample Description version 1). Apple's software refuses a file in which such
/// sound has version 0. `config` are boxes for the decoder.
pub fn quicktime_packets(typ: &[u8; 4], config: &[u8], rate: u32, channels: u16, frames: u32) -> R<Vec<u8>> {
    let wave = match config.is_empty() {
        true => Vec::new(),
        // The box with the name of the codec belongs to `mp4a`, and a box without a name ends the list.
        false => {
            let own = if typ == b"mp4a" { boxed(typ, &[0; 4])? } else { Vec::new() };
            boxed(b"wave", &[&boxed(b"frma", typ)?[..], &own, config, &boxed(&[0; 4], &[])?].concat())?
        }
    };
    let Ok(short) = u16::try_from(rate) else {
        return quicktime_sound(typ, &wave, rate, channels, (0, 0), (0, frames));
    };
    let mut entry = vec![0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0];
    // -2: the tables of the track are about packets, and not about single samples.
    entry.extend([channels, 16, 0xFFFE, 0, short, 0].map(u16::to_be_bytes).concat());
    entry.extend([frames, 0, 0, 2].map(u32::to_be_bytes).concat());
    entry.extend(wave);
    boxed(typ, &entry)
}

/// The box `esds` for a codec with this number. `is_sound` tells sound from
/// pictures.
pub fn esds(object_type: u8, is_sound: bool, config: &[u8]) -> R<Vec<u8>> {
    let descriptor = |tag: u8, content: &[u8]| {
        // Seven bits per byte. All but the last one have the highest bit set.
        let length = content.len() as u32;
        let count = (1..4).find(|count| length >> (7 * count) == 0).unwrap_or(4);
        let length = (0..count).rev().map(|n| (length >> (7 * n) & 0x7F) as u8 | if n > 0 { 0x80 } else { 0 });
        [tag].into_iter().chain(length).chain(content.iter().copied()).collect::<Vec<u8>>()
    };
    let config = if config.is_empty() { Vec::new() } else { descriptor(5, config) };
    // The sizes of buffers and the numbers of bits per second are not known.
    let kind = if is_sound { 0x15 } else { 0x11 };
    let decoder = [&[object_type, kind][..], &[0; 11], &config].concat();
    let stream = [&[0; 3][..], &descriptor(4, &decoder), &descriptor(6, &[2])].concat();
    full(b"esds", &descriptor(3, &stream))
}

/// `dOps` from the identification header of Opus (RFC 7845, §5.1), whose numbers
/// have their lowest byte in front.
pub fn opus(header: &[u8]) -> R<Option<Vec<u8>>> {
    let Some([channels, skip @ ..]) = header.strip_prefix(b"OpusHead").and_then(|h| h.get(1..)) else { return Ok(None) };
    let Some((&[a, b, c, d, e, f, g, h, family], mapping)) = skip.split_first_chunk() else { return Ok(None) };
    let mapping = if family == 0 { Some(&[][..]) } else { mapping.get(..2 + *channels as usize) };
    let Some(mapping) = mapping else { return Ok(None) };
    boxed(b"dOps", &[&[0, *channels, b, a, f, e, d, c, h, g, family], mapping].concat()).map(Some)
}

/// `dac3` from the start of a frame of AC-3.
pub fn ac3(frame: &[u8]) -> R<Option<Vec<u8>>> {
    let read = || {
        // Behind the sync word and a checksum.
        let (d, mut at) = (frame.strip_prefix(&[0x0B, 0x77])?, 16);
        let mut take = |count| bits(d, &mut at, count);
        let (rate, size) = (take(2)?, take(6)?);
        let (version, mode, channels) = (take(5)?, take(3)?, take(3)?);
        let skipped = (channels & 1 == 1 && channels != 1) as usize + (channels & 4 != 0) as usize + (channels == 2) as usize;
        take(2 * skipped)?;
        let low = take(1)?;
        Some(rate << 22 | version << 17 | mode << 14 | channels << 11 | low << 10 | (size >> 1) << 5)
    };
    read().map(|content| boxed(b"dac3", &content.to_be_bytes()[1..])).transpose()
}

/// `dec3` from the start of a frame of E-AC-3, how many samples the frame has,
/// and its sample rate. `None` also if the frame depends on another one.
pub fn eac3(frame: &[u8]) -> R<Option<(Vec<u8>, u32, u32)>> {
    let read = || {
        let (d, mut at) = (frame.strip_prefix(&[0x0B, 0x77])?, 0);
        let mut take = |count| bits(d, &mut at, count);
        let (kind, number, size) = (take(2)?, take(3)?, take(11)?);
        let (rate, blocks) = (take(2)?, take(2)?);
        let (channels, low, version) = (take(3)?, take(1)?, take(5)?);
        let hertz = match (rate, blocks) {
            (3, 3) => return None,
            (3, half) => [24_000, 22_050, 16_000][half as usize],
            (rate, _) => [48_000, 44_100, 32_000][rate as usize],
        };
        let samples = if rate == 3 { 1536 } else { [1, 2, 3, 6][blocks as usize] * 256 };
        let bytes = 2 * (size + 1);
        // A frame behind it that depends on it has more channels.
        let depends = frame.get(bytes as usize..).is_some_and(|next| next.starts_with(&[0x0B, 0x77]) && next.get(2).is_some_and(|b| b >> 6 == 1));
        (kind != 1 && number == 0 && !depends).then_some(())?;
        let front = (bytes * 8 * (hertz / 50) / (samples * 20)).min(0x1FFF) << 3;
        let fields = rate << 22 | version << 17 | channels << 9 | low << 8;
        Some(([&front.to_be_bytes()[2..], &fields.to_be_bytes()[1..]].concat(), samples, hertz))
    };
    read().map(|(content, samples, rate)| Ok((boxed(b"dec3", &content)?, samples, rate))).transpose()
}
