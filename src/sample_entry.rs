//! What a sample entry states about the samples that use it: the codec, the
//! size and shape of the pictures, channels, sample rate and the configuration
//! of the decoder. The rules are those of the probe specification, §5.4 and
//! §5.6.

use crate::movie::text;
use crate::{matroska, parse_boxes, wav, BoxRec};
use std::ops::Range;

/// What an `esds` box states about the decoder.
#[derive(Default)]
pub struct EsdsInfo {
    pub object_type_indication: Option<u8>,
    /// The AudioSpecificConfig. Empty if the box contains none.
    pub asc: Vec<u8>,
    /// Where the fields of the DecoderConfigDescriptor start.
    config: Option<usize>,
}

fn read_desc_len(d: &[u8], pos: &mut usize, end: usize) -> Option<u32> {
    let mut len: u32 = 0;
    let mut count = 0;
    loop {
        if *pos >= end || count >= 4 {
            return None;
        }
        let b = d[*pos];
        *pos += 1;
        len = (len << 7) | (b & 0x7f) as u32;
        count += 1;
        if b & 0x80 == 0 {
            break;
        }
    }
    Some(len)
}

/// Read the `esds` box whose content is `d[cs..ce]`.
fn parse_esds(d: &[u8], cs: usize, ce: usize) -> EsdsInfo {
    let mut info = EsdsInfo::default();
    if cs + 4 > ce {
        return info;
    }
    let mut pos = cs + 4; // skip version/flags
    // Expect tag 0x03 (ES_Descriptor)
    if pos >= ce {
        return info;
    }
    let tag = d[pos];
    pos += 1;
    if tag != 0x03 {
        return info;
    }
    let len = match read_desc_len(d, &mut pos, ce) {
        Some(l) => l,
        None => return info,
    };
    let es_end = (pos as u64 + len as u64).min(ce as u64) as usize;
    // ES_ID u16, flags u8
    if pos + 3 > es_end {
        return info;
    }
    let flags = d[pos + 2];
    pos += 3;
    if flags & 0x80 != 0 {
        // streamDependenceFlag -> dependsOn_ES_ID u16
        pos += 2;
    }
    if flags & 0x40 != 0 {
        // URL_Flag -> URLlength u8 + URL
        if pos >= es_end {
            return info;
        }
        let url_len = d[pos] as usize;
        pos += 1 + url_len;
    }
    if flags & 0x20 != 0 {
        // OCRstreamFlag -> OCR_ES_Id u16
        pos += 2;
    }
    // now parse nested descriptors within [pos, es_end)
    while pos < es_end {
        if pos >= d.len() {
            break;
        }
        let dtag = d[pos];
        pos += 1;
        let dlen = match read_desc_len(d, &mut pos, es_end) {
            Some(l) => l,
            None => break,
        };
        let dend = (pos as u64 + dlen as u64).min(es_end as u64) as usize;
        if dtag == 0x04 {
            // DecoderConfigDescriptor
            if pos < dend && pos < d.len() {
                info.object_type_indication = Some(d[pos]);
                info.config = Some(pos);
            }
            // nested DecoderSpecificInfo (tag 0x05) inside this descriptor,
            // after 13 fixed bytes
            let inner_start = pos + 13;
            if inner_start <= dend {
                let mut ipos = inner_start;
                while ipos < dend {
                    if ipos >= d.len() {
                        break;
                    }
                    let itag = d[ipos];
                    ipos += 1;
                    let ilen = match read_desc_len(d, &mut ipos, dend) {
                        Some(l) => l,
                        None => break,
                    };
                    let iend = (ipos as u64 + ilen as u64).min(dend as u64) as usize;
                    if itag == 0x05 {
                        if ipos <= iend && iend <= d.len() {
                            info.asc = d[ipos..iend].to_vec();
                        }
                    }
                    ipos = iend;
                }
            }
        }
        pos = dend;
    }
    info
}

/// The big-endian integer in the `len` (at most 4) bytes from `at`.
fn be(d: &[u8], at: usize, len: usize) -> Option<u32> {
    Some(d.get(at..at + len)?.iter().fold(0, |v, &b| v << 8 | b as u32))
}

/// The next `len` bits of `d`, of which `at` have been read.
pub(crate) fn bits(d: &[u8], at: &mut usize, len: usize) -> Option<u32> {
    let first = *at;
    *at += len;
    (first..*at).try_fold(0, |v, i| Some(v << 1 | (d.get(i / 8)? >> (7 - i % 8) & 1) as u32))
}

/// Where the fields of the audio sample entry `entry` end and its boxes start.
fn sound_boxes_start(entry: &[u8], stsd_version: u8) -> Option<usize> {
    Some(match be(entry, 16, 2)? {
        // QuickTime: version 1 has four more fields, version 2 states where
        // its fields end.
        1 if stsd_version == 0 => 52,
        2 => be(entry, 36, 4)? as usize,
        _ => 36,
    })
}

/// The boxes in a sample entry of a sound or video track.
pub(crate) fn entry_boxes(entry: &[u8], stsd_version: u8, sound: bool) -> Vec<BoxRec> {
    let start = if sound { sound_boxes_start(entry, stsd_version) } else { Some(86) };
    start.and_then(|start| parse_boxes(entry, start, entry.len()).ok()).unwrap_or_default()
}

/// Where a sample entry states the size of the decoder's buffer, the greatest
/// bit rate and the average bit rate: in the boxes `btrt` and `esds`.
pub(crate) fn bit_rates(entry: &[u8], stsd_version: u8, sound: bool) -> Vec<[Range<usize>; 3]> {
    let mut boxes = entry_boxes(entry, stsd_version, sound);
    let wave = boxes.iter().find(|b| &b.0 == b"wave").and_then(|b| parse_boxes(entry, b.1, b.2).ok());
    boxes.extend(wave.unwrap_or_default());
    let fields = |&(typ, from, to): &BoxRec| {
        let (at, buffer) = match &typ {
            b"btrt" => (from, 4),
            b"esds" => (parse_esds(entry, from, to).config? + 2, 3),
            _ => return None,
        };
        let (greatest, average) = (at + buffer, at + buffer + 4);
        (average + 4 <= to).then_some([at..greatest, greatest..average, average..average + 4])
    };
    boxes.iter().filter_map(fields).collect()
}

/// A sample entry of a sound or video track, with its boxes.
struct Entry<'a> {
    d: &'a [u8],
    boxes: Vec<BoxRec>,
}

impl<'a> Entry<'a> {
    fn new(d: &'a [u8], stsd_version: u8, sound: bool) -> Entry<'a> {
        let mut boxes = entry_boxes(d, stsd_version, sound);
        // QuickTime puts what the decoder of sound needs into a box `wave`.
        let wave = boxes.iter().find(|b| sound && &b.0 == b"wave").and_then(|b| parse_boxes(d, b.1, b.2).ok());
        boxes.extend(wave.unwrap_or_default());
        Entry { d, boxes }
    }

    /// The content of the box `name`.
    fn content(&self, name: &[u8; 4]) -> Option<&'a [u8]> {
        self.boxes.iter().find(|b| &b.0 == name).map(|b| &self.d[b.1..b.2])
    }

    fn esds(&self) -> EsdsInfo {
        self.content(b"esds").map(|b| parse_esds(b, 0, b.len())).unwrap_or_default()
    }

    /// The last fields of STREAMINFO, the first metadata block of FLAC: 20
    /// bits of sample rate, 3 of channels minus 1, and others.
    fn streaminfo(&self) -> Option<u32> {
        let metadata = self.content(b"dfLa")?;
        be(metadata, 18, 4).filter(|_| metadata[4] & 0x7f == 0)
    }
}

/// What the `esds` box of the audio sample entry `d[start..end]` states.
/// `stsd_version` is the version of the box that contains the entry.
pub fn read_esds(d: &[u8], stsd_version: u8, start: usize, end: usize) -> EsdsInfo {
    d.get(start..end).map(|entry| Entry::new(entry, stsd_version, true).esds()).unwrap_or_default()
}

/// What the `esds` box of a sample entry for pictures states.
pub fn picture_esds(d: &[u8]) -> EsdsInfo {
    Entry::new(d, 0, false).esds()
}

/// The content of the box `name` in the sample entry `d` of a track of sound or pictures.
pub fn entry_content<'a>(d: &'a [u8], stsd_version: u8, sound: bool, name: &[u8; 4]) -> Option<&'a [u8]> {
    Entry::new(d, stsd_version, sound).content(name)
}

/// The sample rates that an AudioSpecificConfig states by a number.
pub const AAC_RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];

/// What an AudioSpecificConfig states about the output of the decoder.
#[derive(Default, Debug, PartialEq)]
struct AudioConfig {
    object_type: u32,
    /// `None` if it can be half of the output rate: up to 65535 Hz, HE-AAC
    /// does not have to signal SBR.
    rate: Option<u32>,
    channels: Option<u32>,
}

impl AudioConfig {
    fn read(asc: &[u8]) -> Option<AudioConfig> {
        let at = &mut 0;
        let object = |at: &mut usize| match bits(asc, at, 5)? {
            31 => Some(32 + bits(asc, at, 6)?),
            object_type => Some(object_type),
        };
        let rate = |at: &mut usize| match bits(asc, at, 4)? {
            15 => bits(asc, at, 24),
            i => AAC_RATES.get(i as usize).copied(),
        };
        let object_type = object(at)?;
        let mut config = AudioConfig { object_type, ..AudioConfig::default() };
        let core = rate(at);
        let Some(configuration) = core.and_then(|_| bits(asc, at, 4)) else { return Some(config) };
        config.rate = core.filter(|&r| r > 65535);
        config.channels = match configuration {
            1..=6 => Some(configuration),
            7 | 12 | 14 => Some(8),
            11 => Some(7),
            _ => None,
        };
        let mut decoder = object_type;
        if matches!(object_type, 5 | 29) {
            config.rate = rate(at);
            decoder = object(at).unwrap_or(0);
        }
        let mut stereo = object_type == 29;
        if matches!(decoder, 1..=4 | 6 | 7 | 17 | 19..=23) && general_audio(asc, at).is_some() {
            if configuration == 0 {
                config.channels = elements(asc, at);
            } else if object_type == 2 {
                // SBR and parametric stereo, signalled behind the part that
                // decoders without them read.
                if bits(asc, at, 11) == Some(0x2b7) && bits(asc, at, 5) == Some(5) && bits(asc, at, 1) == Some(1) {
                    config.rate = rate(at).or(config.rate);
                    stereo = bits(asc, at, 11) == Some(0x548) && bits(asc, at, 1) == Some(1);
                }
            }
        }
        config.channels = config.channels.map(|n| if n == 1 && stereo { 2 } else { n });
        Some(config)
    }
}

/// The sample rate of the frames of AAC with this AudioSpecificConfig, and how many
/// samples a frame has. With SBR, a decoder gives twice as many at twice the rate.
/// `None` for objects of other types.
pub fn aac_frames(asc: &[u8]) -> Option<(u32, u32)> {
    let at = &mut 0;
    let mut object = bits(asc, at, 5)?;
    let mut rate = || match bits(asc, at, 4)? {
        15 => bits(asc, at, 24),
        index => AAC_RATES.get(index as usize).copied(),
    };
    let core = rate().filter(|&rate| rate > 0)?;
    bits(asc, at, 4)?;
    if matches!(object, 5 | 29) {
        if bits(asc, at, 4)? == 15 {
            bits(asc, at, 24)?;
        }
        object = bits(asc, at, 5)?;
    }
    let is_short = bits(asc, at, 1)? == 1;
    match object {
        1..=4 | 6 | 17 | 19 | 20 => Some((core, if is_short { 960 } else { 1024 })),
        23 => Some((core, if is_short { 480 } else { 512 })),
        _ => None,
    }
}

/// Skip the start of the GASpecificConfig.
fn general_audio(asc: &[u8], at: &mut usize) -> Option<()> {
    *at += 1; // frameLengthFlag
    if bits(asc, at, 1)? == 1 {
        *at += 14; // coreCoderDelay
    }
    bits(asc, at, 1).map(|_| ()) // extensionFlag
}

/// The number of channels in a program_config_element.
fn elements(asc: &[u8], at: &mut usize) -> Option<u32> {
    *at += 10; // element_instance_tag, object_type, sampling_frequency_index
    let mut single_or_pair = 0;
    for _ in ["front", "side", "back"] {
        single_or_pair += bits(asc, at, 4)?;
    }
    let low_frequency = bits(asc, at, 2)?;
    *at += 7; // num_assoc_data_elements, num_valid_cc_elements
    for mixdown in [4, 4, 3] {
        if bits(asc, at, 1)? == 1 {
            *at += mixdown;
        }
    }
    let mut channels = single_or_pair + low_frequency;
    for _ in 0..single_or_pair {
        channels += bits(asc, at, 1)?;
        *at += 4; // the tag of the element
    }
    Some(channels)
}

/// The channels of AC-3 by `acmod` and `lfeon`, the four bits from `at` on.
fn ac3_channels(d: &[u8], at: usize) -> Option<u32> {
    let mode = bits(d, &mut { at }, 4)?;
    Some([2, 1, 2, 3, 3, 4, 4, 5][mode as usize >> 1] + (mode & 1))
}

/// The number of channels of the first program of E-AC-3.
fn eac3_channels(d: &[u8]) -> Option<u32> {
    let channels = ac3_channels(d, 28)?;
    if bits(d, &mut 35, 4)? == 0 {
        return Some(channels);
    }
    // The channels of the dependent substreams, from the lowest bit on.
    let places = bits(d, &mut 39, 9)?;
    let more = [2, 2, 1, 1, 2, 2, 2, 1, 1].iter().enumerate().map(|(i, n)| (places >> i & 1) * n);
    Some(channels + more.sum::<u32>())
}

/// The channels and the sample rate that an audio sample entry states.
fn sound(entry: &Entry, esds: &EsdsInfo) -> Option<(u32, u32)> {
    let field = |at, len| be(entry.d, at, len);
    let typ: &[u8; 4] = entry.d.get(4..8)?.try_into().ok()?;
    let is_aac = typ == b"mp4a" && matches!(esds.object_type_indication, Some(0x40 | 0x66 | 0x67 | 0x68));
    let config = AudioConfig::read(&esds.asc).filter(|_| is_aac).unwrap_or_default();

    // The field is a copy. A decoder follows its configuration.
    let stated = match typ {
        b"mp4a" => config.channels,
        b"ac-3" => entry.content(b"dac3").and_then(|d| ac3_channels(d, 10)),
        b"ec-3" => entry.content(b"dec3").and_then(eac3_channels),
        b"Opus" => entry.content(b"dOps").and_then(|d| be(d, 1, 1)),
        b"fLaC" => entry.streaminfo().map(|v| (v >> 9 & 7) + 1),
        b"alac" => entry.content(b"alac").and_then(|d| be(d, 13, 1)),
        _ => None,
    };
    let channels = |field: u32| stated.filter(|&n| n > 0).unwrap_or(field);
    if field(16, 2)? == 2 {
        // QuickTime, for what the fields of the other versions cannot hold.
        let rate = f64::from_be_bytes(entry.d.get(40..48)?.try_into().ok()?);
        let stated = channels(field(48, 4)?);
        return (rate > 0.0 && rate <= u32::MAX as f64).then_some((stated, rate as u32));
    }
    let channels = channels(field(24, 2)?);
    let rate = field(32, 4)?;

    // The field is a 16.16 number and ends at 65535 Hz. The rate itself is in
    // a box of its own or in the configuration of the decoder.
    let sampling_rate_box = entry.content(b"srat").and_then(|d| be(d, 4, 4));
    let configuration = match typ {
        b"mlpa" => Some(rate),
        b"mp4a" => config.rate.filter(|_| esds.object_type_indication == Some(0x40)),
        b"fLaC" => entry.streaminfo().map(|v| v >> 12),
        b"alac" => entry.content(b"alac").and_then(|d| be(d, 24, 4)),
        _ => None,
    };
    let stated = sampling_rate_box.filter(|&r| r > 0).or(configuration.filter(|&r| r > 0));
    Some((channels, stated.unwrap_or(rate >> 16)))
}

// ===================== Names of codecs =====================

/// What a sample entry states about the samples that use it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Description {
    pub codec: String,
    /// The number of pixels that are stored.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// The width and height of a pixel, of which only the ratio counts.
    pub pixel: Option<(u32, u32)>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    /// Whether this is MPEG audio of a layer that only its frames state.
    pub is_mpeg_audio: bool,
}

/// The name of the codec in the format that a track of the type `mkv ` comes from.
pub fn foreign_codec<'a>(d: &'a [u8], stsd_version: u8, kind: &str) -> &'a [u8] {
    foreign_box(d, stsd_version, kind, b"mkvc").unwrap_or_default()
}

/// What its decoder needs. `None` if the samples are not as that codec has them.
pub fn foreign_private<'a>(d: &'a [u8], stsd_version: u8, kind: &str) -> Option<&'a [u8]> {
    foreign_box(d, stsd_version, kind, b"mkvp")
}

fn foreign_box<'a>(d: &'a [u8], stsd_version: u8, kind: &str, name: &[u8; 4]) -> Option<&'a [u8]> {
    let boxes = match kind {
        "video" | "audio" => entry_boxes(d, stsd_version, kind == "audio"),
        _ => parse_boxes(d, 16, d.len()).unwrap_or_default(),
    };
    boxes.iter().find(|b| &b.0 == name).map(|b| &d[b.1..b.2])
}

/// The WAVEFORMATEX of a sample entry for a codec of Windows: as AVI and WAV have it, or in
/// the box of QuickTime that is named like the entry.
pub fn windows_sound<'a>(d: &'a [u8], stsd_version: u8, typ: &[u8; 4]) -> Option<&'a [u8]> {
    let entry = Entry::new(d, stsd_version, true);
    entry.content(b"strf").or_else(|| entry.content(typ))
}

/// Read the sample entry `d` of a track of the type `kind`.
pub fn describe(d: &[u8], stsd_version: u8, kind: &str) -> Description {
    let typ: [u8; 4] = d.get(4..8).and_then(|t| t.try_into().ok()).unwrap_or_default();
    let own = || match &typ {
        // The codes of Windows have a name of their own each.
        b"mkv " if matches!(foreign_codec(d, stsd_version, kind), b"V_MS/VFW/FOURCC") => {
            let header = foreign_box(d, stsd_version, kind, b"strf").or_else(|| foreign_private(d, stsd_version, kind));
            let code = header.and_then(|d| d.get(16..20)).and_then(|code| code.try_into().ok()).unwrap_or(b"vfw ");
            let plain = matches!(code, [0, 0, 0, 0] | b"I420" | b"IYUV" | b"YV12" | b"NV12" | b"P010" | b"Y42B" | b"Y800" | b"GREY");
            picture_codec(code, None).unwrap_or_else(|| if plain { "rawvideo".to_string() } else { text(code).trim().to_lowercase() })
        }
        // The entry of a MOV file, with its size in front of its type.
        b"mkv " if let (b"V_QUICKTIME", Some(inner)) = (foreign_codec(d, stsd_version, kind), foreign_private(d, stsd_version, kind)) => {
            let code = inner.get(4..8).and_then(|code| code.try_into().ok()).unwrap_or(b"mkv ");
            picture_codec(code, None).unwrap_or_else(|| text(code).trim().to_lowercase())
        }
        b"mkv " => matroska::codec_name(foreign_codec(d, stsd_version, kind)),
        typ => text(typ).trim().to_lowercase(),
    };
    match kind {
        "video" => {
            let entry = Entry::new(d, stsd_version, false);
            let shape = |b: &[u8]| Some((be(b, 0, 4)?, be(b, 4, 4)?));
            Description {
                codec: picture_codec(&typ, entry.esds().object_type_indication).unwrap_or_else(own),
                width: be(d, 32, 2),
                height: be(d, 34, 2),
                pixel: entry.content(b"pasp").and_then(shape).filter(|p| p.0 > 0 && p.1 > 0),
                ..Description::default()
            }
        }
        "audio" => {
            let entry = Entry::new(d, stsd_version, true);
            let esds = entry.esds();
            let (channels, sample_rate) = sound(&entry, &esds).unzip();
            let object_type = esds.object_type_indication;
            Description {
                codec: sound_codec(&typ, &entry, &esds).unwrap_or_else(own),
                sample_rate,
                channels,
                is_mpeg_audio: match &typ {
                    b"mp4a" => matches!(object_type, Some(0x69 | 0x6B)),
                    typ => matches!(typ, b".mp3" | b"ms\0\x55"),
                },
                ..Description::default()
            }
        }
        _ => Description { codec: own(), ..Description::default() },
    }
}

/// `None` if the type of the entry is its own name.
fn picture_codec(typ: &[u8; 4], object_type: Option<u8>) -> Option<String> {
    let name = match typ {
        b"avc1" | b"avc2" | b"avc3" | b"avc4" | b"dva1" | b"dvav" => "h264",
        b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" => "hevc",
        b"vvc1" | b"vvi1" => "vvc",
        b"av01" | b"dav1" => "av1",
        b"vp08" => "vp8",
        b"vp09" => "vp9",
        b"apch" | b"apcn" | b"apcs" | b"apco" | b"ap4h" | b"ap4x" => "prores",
        b"AVdn" | b"AVdh" => "dnxhd",
        b"jpeg" | b"mjpa" => "mjpeg",
        b"mjp2" | b"jp2 " => "jpeg2000",
        b"m1v " => "mpeg1video",
        b"m2v1" => "mpeg2video",
        b"s263" | b"h263" | b"H263" => "h263",
        b"h261" | b"H261" => "h261",
        b"Hap1" | b"Hap5" | b"HapY" | b"HapM" | b"HapA" | b"Hap7" | b"HapH" => "hap",
        b"2vuy" | b"2Vuy" | b"UYVY" | b"yuvs" | b"YUY2" | b"yuv2" | b"v216" | b"b16g" | b"b48r" | b"b64a" | b"raw " | b"24BG" | b"BGRA" | b"RGBA" | b"L555" => "rawvideo",
        b"mp4v" => match object_type {
            None | Some(0x20) => "mpeg4",
            Some(0x21) => "h264",
            Some(0x23) => "hevc",
            Some(0x60..=0x65) => "mpeg2video",
            Some(0x6A) => "mpeg1video",
            Some(0x6C) => "mjpeg",
            Some(0x6D) => "png",
            Some(0x6E) => "jpeg2000",
            Some(0xA3) => "vc1",
            Some(0xA4) => "dirac",
            Some(0xB1) => "vp9",
            Some(other) => return Some(format!("mp4v.{other:02x}")),
        },
        _ => return None,
    };
    Some(name.to_string())
}

/// `None` if the type of the entry is its own name.
fn sound_codec(typ: &[u8; 4], entry: &Entry, esds: &EsdsInfo) -> Option<String> {
    let field = |at, len| be(entry.d, at, len);
    let is_version_2 = field(16, 2) == Some(2);
    let size = field(26, 2).filter(|_| !is_version_2).or_else(|| field(56, 4)).unwrap_or(0);
    let little = entry.content(b"enda").and_then(|d| be(d, 0, 2)) == Some(1);
    let pcm = |kind: &str, bits: u32, little: bool| {
        let order = if bits == 8 { "" } else if little { "le" } else { "be" };
        let is_whole = matches!(bits, 8 | 16 | 24 | 32 | 64);
        is_whole.then(|| format!("pcm_{kind}{bits}{order}"))
    };
    let name = match typ {
        b"mp4a" => return Some(object_codec(esds)),
        b".mp2" => "mp2",
        b".mp3" => "mp3",
        [b'm', b's', a, b] if !a.is_ascii_alphanumeric() => return Some(wav::codec(u16::from_be_bytes([*a, *b]), size.div_ceil(8))),
        b"ac-3" => "ac3",
        b"ec-3" => "eac3",
        b"ac-4" => "ac4",
        b"dtsc" | b"dtsh" | b"dtsl" | b"dtse" => "dts",
        b"mlpa" => "truehd",
        b"ima4" => "adpcm_ima_qt",
        b"samr" => "amr_nb",
        b"sawb" => "amr_wb",
        b"ulaw" => "mulaw",
        b"raw " => return pcm("u", size, true).filter(|_| size == 8),
        b"NONE" | [0, 0, 0, 0] if size == 8 => "pcm_u8",
        b"NONE" | [0, 0, 0, 0] if size == 16 => "pcm_s16be",
        b"sowt" | b"twos" => return pcm("s", size, typ == b"sowt").filter(|_| size <= 16),
        b"in24" => return pcm("s", 24, little),
        b"in32" => return pcm("s", 32, little),
        b"fl32" => return pcm("f", 32, little),
        b"fl64" => return pcm("f", 64, little),
        b"lpcm" if is_version_2 => {
            let flags = field(60, 4)?;
            let kind = if flags & 1 != 0 { "f" } else if flags & 4 != 0 { "s" } else { "u" };
            return pcm(kind, size, flags & 2 == 0);
        }
        b"ipcm" | b"fpcm" => {
            let config = entry.content(b"pcmC")?;
            let kind = if typ == b"fpcm" { "f" } else { "s" };
            return pcm(kind, be(config, 5, 1)?, be(config, 4, 1)? & 1 == 1);
        }
        _ => return None,
    };
    Some(name.to_string())
}

/// The codec of an `mp4a` entry.
fn object_codec(esds: &EsdsInfo) -> String {
    let name = match esds.object_type_indication {
        None => "mp4a",
        Some(0x40) => match AudioConfig::read(&esds.asc).map(|c| c.object_type) {
            None | Some(1..=6 | 17 | 19 | 20 | 23 | 29 | 39 | 42) => "aac",
            Some(32) => "mp1",
            Some(33) => "mp2",
            Some(34) => "mp3",
            Some(other) => return format!("mp4a.40.{other}"),
        },
        Some(0x66..=0x68) => "aac",
        Some(0xA5) => "ac3",
        Some(0xA6) => "eac3",
        Some(0xA9..=0xAC) => "dts",
        Some(0xAD) => "opus",
        Some(0xDD) => "vorbis",
        Some(other) => return format!("mp4a.{other:02x}"),
    };
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::{boxed, full};

    fn bytes(hex: &str) -> Vec<u8> {
        let digits: Vec<u32> = hex.chars().filter_map(|c| c.to_digit(16)).collect();
        digits.chunks(2).map(|p| (p[0] << 4 | p[1]) as u8).collect()
    }

    /// An entry of version 0 or 1 with two channels and the given 32-bit
    /// value in the field of the sample rate, followed by `rest`.
    fn entry(codec: &[u8; 4], version: u8, field: u32, rest: &str) -> Vec<u8> {
        let rest = bytes(rest);
        let mut e = (36 + rest.len() as u32).to_be_bytes().to_vec();
        e.extend_from_slice(codec);
        e.extend([0, 0, 0, 0, 0, 0, 0, 1, 0, version, 0, 0, 0, 0, 0, 0, 0, 2, 0, 16, 0, 0, 0, 0]);
        e.extend(field.to_be_bytes());
        e.extend(rest);
        e
    }

    fn read_as(e: &[u8], stsd_version: u8) -> Option<(u32, u32)> {
        let entry = Entry::new(e, stsd_version, true);
        sound(&entry, &entry.esds())
    }

    fn read(e: &[u8]) -> Option<(u32, u32)> {
        read_as(e, 0)
    }

    // The boxes and entries below were written by ffmpeg 9.1.
    const SRAT: &str = "00000010 73726174 00000000 00017700  00000016 63686e6c 00000000 01 02 0000000000000000";
    const DFLA: &str = "00000032 64664c61 00000000 80000022 0400 0400 000060 000174 2ee002f0 0000e100
                        00000000 00000000 00000000 00000000";
    const ALAC: &str = "00000024 616c6163 00000000 00001000 00 10 28 0a 0e 02 0000 00004004 002ee000 00017700";
    /// AAC at 88200 Hz in a MOV file: version 2 with `wave` and `chan`.
    const VERSION_2: &str = "000000be 6d703461 000000000000 0001 0002 0000 00000000 0003 0010 fffe 0000 00010000
                             00000048 40f5888000000000 00000002 7f000000 00000000 00000000 00000000 00000400
                             0000005e 77617665  0000000c 66726d61 6d703461  0000000c 6d703461 00000000
                             00000036 65736473 00000000 0380808025 0001 00 0480808017 40 15 000000
                             000181e7 000181e7 0580808005 109056e500 0680808001 02  00000008 00000000
                             00000018 6368616e 00000000 00650002 00000000 00000000";

    /// `esds` with the given ES_ID, objectTypeIndication and
    /// AudioSpecificConfig of five bytes.
    fn esds_with_id(id: &str, object_type_indication: &str, asc: &str) -> String {
        format!(
            "00000036 65736473 00000000 0380808025 {id} 00 0480808017 {object_type_indication} 15 000000
             0001fe0c 0001fe0c 0580808005 {asc} 0680808001 02"
        )
    }

    fn esds(object_type_indication: &str, asc: &str) -> String {
        esds_with_id("0001", object_type_indication, asc)
    }

    #[test]
    fn a_version_2_entry_states_the_rate_as_a_float64() {
        let e = bytes(VERSION_2);
        assert_eq!(e.len(), 0xbe);
        assert_eq!(read(&e), Some((2, 88200)));
        assert_eq!(read(&e[..52]), Some((2, 88200)));
        assert_eq!(read(&e[..51]), None);
        for bad in ["0000000000000000", "c0f5888000000000", "7ff8000000000000", "41f0000000000000"] {
            assert_eq!(read(&bytes(&VERSION_2.replace("40f5888000000000", bad))), None, "{bad}");
        }
    }

    #[test]
    fn a_rate_that_does_not_fit_the_field_is_read_from_the_configuration() {
        let half = 48000 << 16;
        assert_eq!(read(&entry(b"mp4a", 0, half, &esds("40", "101056e500"))), Some((2, 96000)));
        assert_eq!(read(&entry(b"mp4a", 0, 44100 << 16, &esds("40", "109056e500"))), Some((2, 88200)));
        assert_eq!(read(&entry(b"fLaC", 0, half, DFLA)), Some((2, 192000)));
        assert_eq!(read(&entry(b"alac", 0, half, ALAC)), Some((2, 96000)));
        // FDK AAC and FAAC write the lower 16 bits of the rate.
        assert_eq!(read(&entry(b"mp4a", 0, (96000 & 0xffff) << 16, &esds("40", "101056e500"))), Some((2, 96000)));
        // Dolby TrueHD uses all 32 bits of the field for the integer.
        assert_eq!(read(&entry(b"mlpa", 0, 96000, "")), Some((2, 96000)));
    }

    #[test]
    fn the_configuration_of_aac_counts_if_it_states_the_output_rate() {
        for (asc, rate) in [
            // Object types 5 and 29: rate of the core, then rate of the output.
            ("2990 08 00", Some(96000)),
            ("e988 08 00", Some(96000)),
            ("2b92 08 00", Some(44100)),
            // AAC-LC at 48000 Hz with the rate of SBR behind it, with
            // coreCoderDelay in between, and with SBR marked as absent.
            ("1190 56e580", Some(96000)),
            ("1192 0001 5b9600", Some(96000)),
            ("1190 56e500", None),
            // AAC-LC without the signal: at 24000 Hz it can be HE-AAC.
            ("1310", None),
            ("1010", Some(96000)),
            ("1090", Some(88200)),
            // Explicit rates of 96000 and 48000 Hz.
            ("1780 bb80 10", Some(96000)),
            ("1780 5dc0 10", None),
            // Reserved index, and nothing behind the object type.
            ("1690", None),
            ("28", None),
            ("", None),
        ] {
            assert_eq!(AudioConfig::read(&bytes(asc)).and_then(|c| c.rate), rate, "{asc}");
        }
        // The entry states the rate of the core.
        assert_eq!(read(&entry(b"mp4a", 0, 24000 << 16, &esds("40", "131056e598"))), Some((2, 48000)));
    }

    #[test]
    fn otherwise_the_field_counts() {
        // HE-AAC that states only the rate of its core, 24000 Hz.
        assert_eq!(read(&entry(b"mp4a", 0, 48000 << 16, &esds("40", "131056e500"))), Some((2, 48000)));
        // Not AAC, a first metadata block that is not STREAMINFO, no box, a
        // box that runs past the end of the entry, and a rate of 0.
        let field = |codec, boxes: &str| read(&entry(codec, 0, 48000 << 16, boxes));
        assert_eq!(field(b"mp4a", &esds("6b", "101056e500")), Some((2, 48000)));
        assert_eq!(field(b"fLaC", &DFLA.replace("80000022", "84000022")), Some((2, 48000)));
        assert_eq!(field(b"alac", ""), Some((2, 48000)));
        assert_eq!(field(b"alac", &ALAC.replace("00000024", "00000025")), Some((2, 48000)));
        assert_eq!(field(b"alac", &ALAC.replace("00017700", "00000000")), Some((2, 48000)));
        assert_eq!(field(b"twos", ALAC), Some((2, 48000)));
        let e = entry(b"twos", 0, 0, "");
        assert_eq!(read(&e), Some((2, 0)));
        assert_eq!(read(&e[..35]), None);
    }

    #[test]
    fn the_sampling_rate_box_is_the_rate_itself() {
        let e = entry(b"ipcm", 1, 48000 << 16, SRAT);
        assert_eq!(read_as(&e, 1), Some((2, 96000)));
        // In QuickTime, version 1 has four more fields in front of the boxes.
        assert_eq!(read_as(&e, 0), Some((2, 48000)));
        let e = entry(b"ipcm", 1, 1 << 16, &SRAT.replace("00017700", "0000bb80"));
        assert_eq!(read_as(&e, 1), Some((2, 48000)));
        let e = entry(b"mp4a", 1, 48000 << 16, &(SRAT.replace("00017700", "00015888") + &esds("40", "101056e500")));
        assert_eq!(read_as(&e, 1), Some((2, 88200)));
    }

    #[test]
    fn the_decoder_configuration_is_found_in_every_kind_of_entry() {
        let found = |e: &[u8], stsd_version| {
            let info = read_esds(e, stsd_version, 0, e.len());
            (info.object_type_indication, info.asc)
        };
        let config = (Some(0x40), bytes("109056e500"));
        let boxes = esds("40", "109056e500");
        assert_eq!(found(&bytes(VERSION_2), 0), config);
        assert_eq!(found(&entry(b"mp4a", 0, 44100 << 16, &boxes), 0), config);
        assert_eq!(found(&entry(b"mp4a", 1, 44100 << 16, &boxes), 1), config);
        // QuickTime, version 1: four more fields, with and without `wave`.
        let fields = "00000400 00000000 00000000 00000002";
        let wave = VERSION_2[VERSION_2.find("0000005e").unwrap()..].replace("000181e7", "0001fe0c");
        assert_eq!(found(&entry(b"mp4a", 1, 44100 << 16, &format!("{fields}{wave}")), 0), config);
        assert_eq!(found(&entry(b"mp4a", 1, 44100 << 16, &format!("{fields}{boxes}")), 0), config);
        // No box, and an offset behind the end of the entry.
        assert_eq!(found(&entry(b"mp4a", 0, 0, ""), 0), (None, vec![]));
        assert_eq!(found(&bytes(&VERSION_2.replace("00000048 40f5", "00001048 40f5")), 0), (None, vec![]));
    }

    #[test]
    fn the_id_of_the_stream_is_not_taken_for_a_descriptor() {
        // ffmpeg uses the number of the track, and 4 is also the tag of the
        // descriptor that contains the objectTypeIndication.
        for id in ["0004", "0401", "0404"] {
            let e = entry(b"mp4a", 0, 48000 << 16, &esds_with_id(id, "6b", "119056e500"));
            assert_eq!(read_esds(&e, 0, 0, e.len()).object_type_indication, Some(0x6b), "{id}");
        }
    }

    /// An audio entry with two channels of `bits` bits, and boxes.
    fn sound_entry(codec: &[u8; 4], bits: u16, boxes: &[u8]) -> Vec<u8> {
        let mut fields = vec![0; 28];
        fields[17] = 2;
        fields[18..20].copy_from_slice(&bits.to_be_bytes());
        fields[24..26].copy_from_slice(&48000u16.to_be_bytes());
        boxed(codec, &[&fields[..], boxes].concat())
    }

    /// A video entry of 320 × 180 pixels.
    fn picture_entry(codec: &[u8; 4], boxes: &[u8]) -> Vec<u8> {
        let mut fields = vec![0; 78];
        fields[24..28].copy_from_slice(&[1, 64, 0, 180]);
        boxed(codec, &[&fields[..], boxes].concat())
    }

    /// `esds` with an objectTypeIndication and a DecoderSpecificInfo.
    fn object(object_type_indication: u8, config: &str) -> Vec<u8> {
        let config = bytes(config);
        let decoder = [&[object_type_indication], &[0; 12][..], &[5, config.len() as u8], &config].concat();
        let stream = [&[0, 1, 0, 4, decoder.len() as u8], &decoder[..]].concat();
        full(b"esds", 0, 0, &[&[3, stream.len() as u8], &stream[..]].concat())
    }

    /// The names of codecs of video entries, sound entries and others.
    #[test]
    fn the_name_of_a_codec_follows_from_the_entry() {
        let picture = |codec, boxes: &[u8]| describe(&picture_entry(codec, boxes), 0, "video").codec;
        for (codec, name) in [
            (b"avc1", "h264"), (b"avc3", "h264"), (b"dvh1", "hevc"), (b"vvi1", "vvc"), (b"av01", "av1"),
            (b"vp08", "vp8"), (b"vp09", "vp9"), (b"apco", "prores"), (b"AVdh", "dnxhd"), (b"jpeg", "mjpeg"),
            (b"png ", "png"), (b"m2v1", "mpeg2video"), (b"s263", "h263"), (b"mp4v", "mpeg4"), (b"encv", "encv"), (b"2vuy", "rawvideo"), (b"HapM", "hap"), (b"v210", "v210"), (b"R10k", "r10k"),
        ] {
            assert_eq!(picture(codec, &[]), name);
        }
        for (object_type, name) in [
            (0x20, "mpeg4"), (0x21, "h264"), (0x23, "hevc"), (0x61, "mpeg2video"), (0x6A, "mpeg1video"),
            (0x6C, "mjpeg"), (0x6D, "png"), (0x6E, "jpeg2000"), (0xB1, "vp9"), (0xC0, "mp4v.c0"),
        ] {
            assert_eq!(picture(b"mp4v", &object(object_type, "00")), name);
        }

        let sound = |codec, bits, boxes: &[u8]| describe(&sound_entry(codec, bits, boxes), 0, "audio").codec;
        for (codec, bits, name) in [
            (b"mp4a", 16, "mp4a"), (b"ac-3", 16, "ac3"), (b"ec-3", 16, "eac3"), (b"dtsl", 16, "dts"),
            (b"mlpa", 16, "truehd"), (b"samr", 16, "amr_nb"),
            (b"ima4", 16, "adpcm_ima_qt"), (b"Opus", 16, "opus"), (b"ulaw", 16, "mulaw"), (b"alaw", 16, "alaw"),
            (b"raw ", 8, "pcm_u8"), (b"raw ", 16, "raw"), (b"NONE", 8, "pcm_u8"), (&[0; 4], 16, "pcm_s16be"),
            (b"twos", 8, "pcm_s8"), (b"twos", 16, "pcm_s16be"), (b"sowt", 16, "pcm_s16le"), (b"sowt", 24, "sowt"),
            (b"in24", 16, "pcm_s24be"), (b"fl64", 16, "pcm_f64be"), (b"ms\0\x02", 16, "adpcm_ms"),
            (b"ms\0\x11", 16, "adpcm_ima_wav"), (b"ms\0\x55", 16, "mp3"), (b"ms\0\x01", 16, "pcm_s16le"),
            (b"msab", 16, "msab"), (b".mp3", 16, "mp3"), (b"enca", 16, "enca"), (b"ipcm", 16, "ipcm"),
        ] {
            assert_eq!(sound(codec, bits, &[]), name);
        }
        for (object_type, config, name) in [
            (0x40, "1190", "aac"), (0x40, "", "aac"), (0x40, "f8464000", "mp3"), (0x40, "f8864000", "mp4a.40.36"),
            (0x67, "1190", "aac"), (0x6B, "", "mp4a.6b"), (0xA5, "", "ac3"), (0xA9, "", "dts"), (0xAD, "", "opus"),
            (0xDD, "", "vorbis"), (0xDE, "", "mp4a.de"),
        ] {
            assert_eq!(sound(b"mp4a", 16, &object(object_type, config)), name);
        }
        assert_eq!(sound(b"in24", 16, &boxed(b"wave", &boxed(b"enda", &[0, 1]))), "pcm_s24le");
        assert_eq!(sound(b"ipcm", 16, &full(b"pcmC", 0, 0, &[1, 24])), "pcm_s24le");
        assert_eq!(sound(b"fpcm", 16, &full(b"pcmC", 0, 0, &[0, 32])), "pcm_f32be");
        assert_eq!(sound(b"ipcm", 16, &full(b"pcmC", 0, 0, &[0, 20])), "ipcm");
        let lpcm = |bits: u8, flags: u8| {
            let mut entry = bytes(VERSION_2);
            entry[4..8].copy_from_slice(b"lpcm");
            (entry[59], entry[63]) = (bits, flags);
            describe(&entry, 0, "audio").codec
        };
        assert_eq!([lpcm(24, 12), lpcm(32, 9), lpcm(16, 14), lpcm(8, 8)], ["pcm_s24le", "pcm_f32le", "pcm_s16be", "pcm_u8"]);
        assert_eq!(describe(&boxed(b"tx3g", &[0; 30]), 0, "subtitle").codec, "tx3g");
        assert_eq!(describe(&boxed(b"a\xE9 \x07", &[0; 8]), 0, "data").codec, "a\u{e9} \u{fffd}");
    }

    #[test]
    fn the_layer_of_mpeg_audio_is_not_in_the_entry() {
        let is_open = |codec, boxes: &[u8]| describe(&sound_entry(codec, 16, boxes), 0, "audio").is_mpeg_audio;
        assert!(is_open(b"mp4a", &object(0x69, "")) && is_open(b"mp4a", &object(0x6B, "")));
        assert!(is_open(b".mp3", &[]) && is_open(b"ms\0\x55", &[]));
        assert!(!is_open(b"mp4a", &object(0x40, "1190")) && !is_open(b"mp4a", &[]) && !is_open(b"ac-3", &[]));
    }

    #[test]
    fn the_configuration_states_the_number_of_channels() {
        let of = |codec, boxes: &[u8]| describe(&sound_entry(codec, 16, boxes), 0, "audio").channels.unwrap();
        let aac = |config: &str| of(b"mp4a", &object(0x40, config));
        for (config, channels) in [
            // By channelConfiguration, of which 13 is not known here.
            ("1188", 1), ("1190", 2), ("11b0", 6), ("11b8", 8), ("11d8", 7), ("11e0", 8), ("11f0", 8), ("11e8", 2),
            // By the program_config_element: 2.1, quad, 6.1 (back) and
            // octagonal, as ffmpeg 9.1 writes them. Without the element, and
            // with one that is cut off, the field counts.
            ("118004c4010020000d4c61766336332e32342e31303056e500", 3),
            ("118004c4040021100d4c61766336332e32342e31303056e500", 4),
            ("118004c80900010884000d4c61766336332e32342e31303056e500", 7),
            ("118004c80c000108c8200d4c61766336332e32342e31303056e500", 8),
            ("1180", 2), ("118004c80c", 2),
            // Parametric stereo, stated in front of the core and behind it,
            // and the same without it.
            ("eb098800", 2), ("130856e59d4880", 2), ("130856e598", 1), ("2b098800", 1),
        ] {
            assert_eq!(aac(config), channels, "{config}");
        }
        assert_eq!(of(b"mp4a", &object(0x67, "1188")), 1);
        assert_eq!(of(b"mp4a", &object(0xDD, "1188")), 2);
        // Written by ffmpeg 9.1 for one channel and for 5.1.
        for (codec, content, channels) in [
            (b"ac-3", "0000000b 64616333 1008c0", 1),
            (b"ac-3", "0000000b 64616333 103de0", 6),
            (b"ec-3", "0000000d 64656333 0e00200f00", 6),
            (b"Opus", "0000001b 644f7073 00060138 0000bb80 0000 01 04 02 000401020305", 6),
            (b"fLaC", "00000032 64664c61 00000000 80000022 0400 0400 0000de 00019a 0bb80af000005dc0
                       6d4d4641e459c6b0ec0ca6a159518383", 6),
            (b"alac", "00000024 616c6163 00000000 00001000 00 10 28 0a 0e 06 0000 00c00400 46500000 00bb8000", 6),
            // 7.1: the first substream has 5.1, another one two more channels.
            (b"ec-3", "0000000e 64656333 0e00200f0202", 8),
            // Boxes that end early, and one that states no channel.
            (b"ac-3", "00000009 64616333 10", 2),
            (b"Opus", "0000000a 644f7073 0000", 2),
        ] {
            assert_eq!(of(codec, &bytes(content)), channels, "{content}");
        }
        assert_eq!(of(b"twos", &[]), 2);
    }

    #[test]
    fn a_picture_has_a_size_and_pixels_with_a_shape() {
        let read = |boxes: &[u8]| describe(&picture_entry(b"avc1", boxes), 0, "video");
        let shape = |w: u32, h: u32| read(&boxed(b"pasp", &[w.to_be_bytes(), h.to_be_bytes()].concat())).pixel;
        assert_eq!((read(&[]).width, read(&[]).height, read(&[]).pixel), (Some(320), Some(180), None));
        assert_eq!([shape(4, 3), shape(0, 3), shape(4, 0)], [Some((4, 3)), None, None]);
        assert_eq!(read(&boxed(b"pasp", &[0; 7])).pixel, None);
        let short = describe(&picture_entry(b"avc1", &[])[..34], 0, "video");
        assert_eq!((short.codec.as_str(), short.width, short.height), ("h264", Some(320), None));
        assert_eq!((read(&[]).channels, read(&[]).sample_rate), (None, None));
    }
}
