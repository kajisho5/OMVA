//! What the sample entry of an audio track states: channels, sample rate and
//! the configuration of the decoder. The rules are those of the probe
//! specification, §5.4.

use crate::{parse_boxes, BoxRec};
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
fn bits(d: &[u8], at: &mut usize, len: usize) -> Option<u32> {
    let first = *at;
    *at += len;
    (first..*at).try_fold(0, |v, i| Some(v << 1 | (d.get(i / 8)? >> (7 - i % 8) & 1) as u32))
}

/// Where the fields of the audio sample entry `entry` end and its boxes start.
fn boxes_start(entry: &[u8], stsd_version: u8) -> Option<usize> {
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
    let start = if sound { boxes_start(entry, stsd_version) } else { Some(86) };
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

/// The content of the box `name` in the audio sample entry `entry`.
fn content<'a>(entry: &'a [u8], stsd_version: u8, name: &[u8; 4]) -> Option<&'a [u8]> {
    let start = boxes_start(entry, stsd_version)?;
    let find = |boxes: &[BoxRec], name: &[u8; 4]| boxes.iter().find(|b| &b.0 == name).map(|b| (b.1, b.2));
    let boxes = parse_boxes(entry, start, entry.len()).ok()?;
    let (from, to) = find(&boxes, name).or_else(|| {
        // QuickTime puts what the decoder needs into a box `wave`.
        let (from, to) = find(&boxes, b"wave")?;
        find(&parse_boxes(entry, from, to).ok()?, name)
    })?;
    Some(&entry[from..to])
}

/// What the `esds` box of the audio sample entry `d[start..end]` states.
/// `stsd_version` is the version of the box that contains the entry.
pub fn read_esds(d: &[u8], stsd_version: u8, start: usize, end: usize) -> EsdsInfo {
    let esds = d.get(start..end).and_then(|entry| content(entry, stsd_version, b"esds"));
    esds.map(|b| parse_esds(b, 0, b.len())).unwrap_or_default()
}

/// The output rate that an AudioSpecificConfig states. `None` if it can be
/// half of the output rate: up to 65535 Hz, HE-AAC does not have to signal SBR.
fn aac_rate(asc: &[u8]) -> Option<u32> {
    const RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
    let mut at = 0;
    let rate = |at: &mut usize| match bits(asc, at, 4)? {
        15 => bits(asc, at, 24),
        i => RATES.get(i as usize).copied(),
    };
    let mut object_type = bits(asc, &mut at, 5)?;
    if object_type == 31 {
        object_type = 32 + bits(asc, &mut at, 6)?;
    }
    let core = rate(&mut at)?;
    let channel_configuration = bits(asc, &mut at, 4)?;
    if matches!(object_type, 5 | 29) {
        return rate(&mut at);
    }
    // SBR signalled behind the part that decoders without SBR read.
    let mut sbr = || {
        if object_type != 2 || channel_configuration == 0 {
            return None;
        }
        at += 1; // frameLengthFlag
        if bits(asc, &mut at, 1)? == 1 {
            at += 14; // coreCoderDelay
        }
        at += 1; // extensionFlag
        let sync = bits(asc, &mut at, 11)?;
        let extension = bits(asc, &mut at, 5)?;
        let present = bits(asc, &mut at, 1)?;
        if (sync, extension, present) == (0x2b7, 5, 1) { rate(&mut at) } else { None }
    };
    sbr().or(Some(core).filter(|&r| r > 65535))
}

/// Channels and sample rate that the audio sample entry `d[start..end]`
/// states. `stsd_version` is the version of the box that contains the entry.
pub fn read_audio_entry(d: &[u8], stsd_version: u8, start: usize, end: usize) -> Option<(u32, u32)> {
    let entry = d.get(start..end)?;
    if be(entry, 16, 2)? == 2 {
        // QuickTime, for what the fields of the other versions cannot hold.
        let rate = f64::from_be_bytes(entry.get(40..48)?.try_into().ok()?);
        let channels = be(entry, 48, 4)?;
        return (rate > 0.0 && rate <= u32::MAX as f64).then_some((channels, rate as u32));
    }
    let channels = be(entry, 24, 2)?;
    let field = be(entry, 32, 4)?;
    let content = |name| content(entry, stsd_version, name);

    // The field is a 16.16 number and ends at 65535 Hz. The rate itself is in
    // a box of its own or in the configuration of the decoder.
    let sampling_rate_box = || be(content(b"srat")?, 4, 4);
    let configuration = || match &entry[4..8] {
        b"mlpa" => Some(field),
        b"mp4a" => {
            let esds = read_esds(d, stsd_version, start, end);
            aac_rate(&esds.asc).filter(|_| esds.object_type_indication == Some(0x40))
        }
        b"fLaC" => {
            let metadata = content(b"dfLa")?;
            let is_streaminfo = be(metadata, 4, 1)? & 0x7f == 0;
            be(metadata, 18, 4).filter(|_| is_streaminfo).map(|v| v >> 12)
        }
        b"alac" => be(content(b"alac")?, 24, 4),
        _ => None,
    };
    let stated = sampling_rate_box().filter(|&r| r > 0).or_else(|| configuration().filter(|&r| r > 0));
    Some((channels, stated.unwrap_or(field >> 16)))
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn read(e: &[u8]) -> Option<(u32, u32)> {
        read_audio_entry(e, 0, 0, e.len())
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
            assert_eq!(aac_rate(&bytes(asc)), rate, "{asc}");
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
        assert_eq!(read_audio_entry(&e, 1, 0, e.len()), Some((2, 96000)));
        // In QuickTime, version 1 has four more fields in front of the boxes.
        assert_eq!(read_audio_entry(&e, 0, 0, e.len()), Some((2, 48000)));
        let e = entry(b"ipcm", 1, 1 << 16, &SRAT.replace("00017700", "0000bb80"));
        assert_eq!(read_audio_entry(&e, 1, 0, e.len()), Some((2, 48000)));
        let e = entry(b"mp4a", 1, 48000 << 16, &(SRAT.replace("00017700", "00015888") + &esds("40", "101056e500")));
        assert_eq!(read_audio_entry(&e, 1, 0, e.len()), Some((2, 88200)));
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
}
