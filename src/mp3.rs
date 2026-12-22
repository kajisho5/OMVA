//! Self-implemented MPEG-1/2/2.5 Layer III ("MP3") audio decoder.
//!
//! This module decodes MP3 bitstreams entirely from scratch using only
//! the Rust standard library -- no external crates are used for parsing,
//! Huffman decoding, requantization, stereo processing, the IMDCT, or the
//! polyphase synthesis filterbank.
//!
//! All large constant tables (Huffman code tables, scale-factor band
//! tables, pretab, antialias coefficients, the synthesis window, etc.)
//! live in `crate::mp3_tables` and were mechanically transcribed from the
//! reference FFmpeg and mpg123 sources. Those tables have been separately
//! verified (Kraft-equality checks on the Huffman tables, scale-factor
//! band sum checks against the expected 576/192-coefficient totals, and
//! spot cross-checks of numeric constants against both reference
//! implementations). This module never regenerates or mutates those
//! tables -- it only consumes them.
//!
//! The decoder is written for robustness against malformed or truncated
//! bitstreams: all indexing derived from bitstream contents is bounds
//! checked, and bit-reads past the end of available data are tolerated
//! (treated as zero bits) rather than causing a panic.

use crate::mp3_tables::*;
use crate::{corrupt, unsupported, DecodedTrack, R};

/// Public summary information about a decoded MP3 stream.
pub struct Mp3Info {
    pub profile: String,
    pub frames: u64,
    pub total_samples: u64,
    pub priming_samples: u64,
    pub sample_rate: u32,
    pub channels: u32,
}

/// MSB-first bit reader over a byte slice. Reads past the end of the
/// slice are tolerated and contribute zero bits; `pos` still advances.
pub(crate) struct MainBits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> MainBits<'a> {
    fn new(data: &'a [u8]) -> Self {
        MainBits { data, pos: 0 }
    }

    fn bits(&mut self, n: u32) -> u32 {
        let mut v: u32 = 0;
        for _ in 0..n {
            let byte_idx = self.pos / 8;
            let bit_idx = 7 - (self.pos % 8);
            let bit = if byte_idx < self.data.len() {
                (self.data[byte_idx] >> bit_idx) & 1
            } else {
                0
            };
            v = (v << 1) | (bit as u32);
            self.pos += 1;
        }
        v
    }

    fn bit(&mut self) -> u32 {
        self.bits(1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Version {
    Mpeg1,
    Mpeg2,
    Mpeg25,
}

pub(crate) struct Header {
    version: Version,
    lsf: bool,
    bitrate_bps: u32,
    sample_rate: u32,
    rate_index: usize,
    padding: bool,
    mode: u32,
    mode_ext: u32,
    channels: usize,
    crc_present: bool,
    frame_len: usize,
    spf: usize,
    granules: usize,
    side_info_size: usize,
}

enum HeaderErr {
    Invalid,
    WrongLayer,
}

fn parse_header(data: &[u8]) -> Result<Header, HeaderErr> {
    let b0 = data[0];
    let b1 = data[1];
    let b2 = data[2];
    let b3 = data[3];

    if !(b0 == 0xFF && (b1 & 0xE0) == 0xE0) {
        return Err(HeaderErr::Invalid);
    }

    let version_bits = (b1 >> 3) & 3;
    let version = match version_bits {
        3 => Version::Mpeg1,
        2 => Version::Mpeg2,
        0 => Version::Mpeg25,
        _ => return Err(HeaderErr::Invalid),
    };

    let layer_bits = (b1 >> 1) & 3;
    match layer_bits {
        1 => {} // Layer III
        2 | 3 => return Err(HeaderErr::WrongLayer),
        _ => return Err(HeaderErr::Invalid),
    }

    let crc_present = (b1 & 1) == 0;

    let bitrate_index = ((b2 >> 4) & 15) as usize;
    if bitrate_index == 0 || bitrate_index == 15 {
        return Err(HeaderErr::Invalid);
    }

    let sr_index = ((b2 >> 2) & 3) as usize;
    if sr_index == 3 {
        return Err(HeaderErr::Invalid);
    }

    let lsf = version != Version::Mpeg1;

    let bitrate_table: &[u32; 14] = if !lsf {
        &[32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320]
    } else {
        &[8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
    };
    let bitrate_kbps = bitrate_table[bitrate_index - 1];
    let bitrate_bps = bitrate_kbps * 1000;

    let (sr_table, rate_base): (&[u32; 3], usize) = match version {
        Version::Mpeg1 => (&[44100, 48000, 32000], 0),
        Version::Mpeg2 => (&[22050, 24000, 16000], 3),
        Version::Mpeg25 => (&[11025, 12000, 8000], 6),
    };
    let sample_rate = sr_table[sr_index];
    let rate_index = rate_base + sr_index;

    let padding = (b2 >> 1) & 1 == 1;
    let mode = ((b3 >> 6) & 3) as u32;
    let mode_ext = ((b3 >> 4) & 3) as u32;
    let channels: usize = if mode == 3 { 1 } else { 2 };

    let spf: usize = if matches!(version, Version::Mpeg1) {
        1152
    } else {
        576
    };
    let granules: usize = if matches!(version, Version::Mpeg1) { 2 } else { 1 };

    let side_info_size: usize = if matches!(version, Version::Mpeg1) {
        if channels == 1 {
            17
        } else {
            32
        }
    } else {
        if channels == 1 {
            9
        } else {
            17
        }
    };

    let frame_len: usize = if matches!(version, Version::Mpeg1) {
        ((144u64 * bitrate_bps as u64) / sample_rate as u64) as usize + if padding { 1 } else { 0 }
    } else {
        ((72u64 * bitrate_bps as u64) / sample_rate as u64) as usize + if padding { 1 } else { 0 }
    };

    Ok(Header {
        version,
        lsf,
        bitrate_bps,
        sample_rate,
        rate_index,
        padding,
        mode,
        mode_ext,
        channels,
        crc_present,
        frame_len,
        spf,
        granules,
        side_info_size,
    })
}

#[derive(Clone)]
pub(crate) struct Granule {
    part2_3_length: u32,
    big_values: u32,
    global_gain: i32,
    scalefac_compress: u32,
    block_type: u32,
    switch_point: bool,
    table_select: [usize; 3],
    subblock_gain: [u32; 3],
    region_size: [u32; 3],
    preflag: bool,
    scalefac_scale: u32,
    count1table_select: usize,
    long_end: usize,
    short_start: usize,
    sf: [u8; 40],
    is_illegal: u64,
}

impl Granule {
    fn new() -> Self {
        Granule {
            part2_3_length: 0,
            big_values: 0,
            global_gain: 0,
            scalefac_compress: 0,
            block_type: 0,
            switch_point: false,
            table_select: [0; 3],
            subblock_gain: [0; 3],
            region_size: [0; 3],
            preflag: false,
            scalefac_scale: 0,
            count1table_select: 0,
            long_end: 22,
            short_start: 13,
            sf: [0; 40],
            is_illegal: 0,
        }
    }
}

pub(crate) struct ChannelState {
    prev: [[f32; 18]; 32],
}

impl ChannelState {
    fn new() -> Self {
        ChannelState {
            prev: [[0.0; 18]; 32],
        }
    }
}

fn parse_side_info(side: &[u8], hdr: &Header) -> R<(u32, [u8; 2], Vec<Vec<Granule>>)> {
    let mut bits = MainBits::new(side);

    let main_data_begin: u32;
    if !hdr.lsf {
        main_data_begin = bits.bits(9);
        let priv_bits = if hdr.channels == 1 { 5 } else { 3 };
        bits.bits(priv_bits);
    } else {
        main_data_begin = bits.bits(8);
        let priv_bits = hdr.channels as u32;
        bits.bits(priv_bits);
    }

    let mut scfsi: [u8; 2] = [0, 0];
    if !hdr.lsf {
        for ch in 0..hdr.channels {
            let v = bits.bits(4) as u8;
            scfsi[ch] = v;
        }
    }

    let mut granules: Vec<Vec<Granule>> = Vec::with_capacity(hdr.granules);

    for _gr in 0..hdr.granules {
        let mut gr_channels: Vec<Granule> = Vec::with_capacity(hdr.channels);
        for _ch in 0..hdr.channels {
            let mut g = Granule::new();
            g.part2_3_length = bits.bits(12);
            g.big_values = bits.bits(9);
            if g.big_values > 288 {
                return Err(corrupt("invalid_data", "big_values out of range"));
            }
            g.global_gain = bits.bits(8) as i32;
            let sfc_bits: u32 = if !hdr.lsf { 4 } else { 9 };
            g.scalefac_compress = bits.bits(sfc_bits);

            let mut region0_count: usize = 0;
            let mut region1_count: usize = 0;
            let blocksplit = bits.bit() == 1;
            if blocksplit {
                let bt = bits.bits(2);
                if bt == 0 {
                    return Err(corrupt("invalid_data", "block_type 0 with blocksplit"));
                }
                g.block_type = bt;
                g.switch_point = bits.bit() == 1;
                g.table_select[0] = bits.bits(5) as usize;
                g.table_select[1] = bits.bits(5) as usize;
                g.table_select[2] = 0;
                g.subblock_gain[0] = bits.bits(3);
                g.subblock_gain[1] = bits.bits(3);
                g.subblock_gain[2] = bits.bits(3);
            } else {
                g.block_type = 0;
                g.switch_point = false;
                g.table_select[0] = bits.bits(5) as usize;
                g.table_select[1] = bits.bits(5) as usize;
                g.table_select[2] = bits.bits(5) as usize;
                region0_count = bits.bits(4) as usize;
                region1_count = bits.bits(3) as usize;
            }

            let mut widths = [0u32; 39];
            let mut widths_len: usize = 0;
            if g.block_type == 2 && g.switch_point {
                let sfb_mixed = &MP3_SFB_MIXED[hdr.rate_index];
                for i in 0..39 {
                    widths[i] = sfb_mixed[i] as u32;
                }
                widths_len = 39;
            } else if g.block_type == 2 {
                let sfb_short = &MP3_SFB_SHORT[hdr.rate_index];
                let mut idx = 0usize;
                for i in 0..13 {
                    let w = sfb_short[i] as u32;
                    widths[idx] = w;
                    widths[idx + 1] = w;
                    widths[idx + 2] = w;
                    idx += 3;
                }
                widths_len = idx;
            } else {
                let sfb_long = &MP3_SFB_LONG[hdr.rate_index];
                for i in 0..22 {
                    widths[i] = sfb_long[i] as u32;
                }
                widths_len = 22;
            }

            let counts: [u32; 3] = if blocksplit {
                if g.block_type == 2 && !g.switch_point {
                    [8, 255, 255]
                } else {
                    [7, 255, 255]
                }
            } else {
                [region0_count as u32, region1_count as u32, 255]
            };

            let mut pos: u32 = 0;
            let mut wi: usize = 0;
            for r in 0..3 {
                let mut left = counts[r] + 1;
                let mut size: u32 = 0;
                while left > 0 && wi < widths_len && pos < g.big_values {
                    let take = (widths[wi] / 2).min(g.big_values - pos);
                    size += take;
                    pos += take;
                    wi += 1;
                    left -= 1;
                }
                g.region_size[r] = size;
            }

            g.preflag = if !hdr.lsf { bits.bit() == 1 } else { false };
            g.scalefac_scale = bits.bit();
            g.count1table_select = bits.bit() as usize;

            if hdr.mode == 1 && hdr.mode_ext == 2 {
                g.global_gain -= 2;
            }

            if g.block_type == 2 {
                if g.switch_point {
                    g.long_end = if hdr.rate_index <= 2 { 8 } else { 6 };
                    g.short_start = 3;
                } else {
                    g.long_end = 0;
                    g.short_start = 0;
                }
            } else {
                g.long_end = 22;
                g.short_start = 13;
            }

            gr_channels.push(g);
        }
        granules.push(gr_channels);
    }

    Ok((main_data_begin, scfsi, granules))
}

fn parse_xing(frame: &[u8], hdr: &Header) -> Option<(u32, u32)> {
    let crc_extra = if hdr.crc_present { 2 } else { 0 };
    let start = 4usize + crc_extra + hdr.side_info_size;
    if start + 8 > frame.len() {
        return None;
    }
    let tag = &frame[start..start + 4];
    if tag != b"Xing" && tag != b"Info" {
        return None;
    }
    let flags = u32::from_be_bytes([
        frame[start + 4],
        frame[start + 5],
        frame[start + 6],
        frame[start + 7],
    ]);
    let mut pos = start + 8;
    if flags & 1 != 0 {
        if pos + 4 > frame.len() {
            return None;
        }
        pos += 4;
    }
    if flags & 2 != 0 {
        if pos + 4 > frame.len() {
            return None;
        }
        pos += 4;
    }
    if flags & 4 != 0 {
        if pos + 100 > frame.len() {
            return None;
        }
        pos += 100;
    }
    if flags & 8 != 0 {
        if pos + 4 > frame.len() {
            return None;
        }
        pos += 4;
    }

    if frame.len().saturating_sub(pos) >= 24 {
        let prefix = &frame[pos..pos + 4];
        if prefix == b"LAME" || prefix == b"Lavf" || prefix == b"Lavc" {
            if pos + 24 <= frame.len() {
                let v = u32::from_be_bytes([0, frame[pos + 21], frame[pos + 22], frame[pos + 23]]);
                let delay = v >> 12;
                let padding = v & 0xFFF;
                return Some((delay, padding));
            }
        }
    }
    None
}

pub fn looks_like_mp3(data: &[u8]) -> bool {
    if data.len() >= 10
        && &data[0..3] == b"ID3"
        && data[3] != 0xFF
        && data[4] != 0xFF
        && data[6] < 0x80
        && data[7] < 0x80
        && data[8] < 0x80
        && data[9] < 0x80
    {
        return true;
    }
    if data.len() >= 4 {
        match parse_header(data) {
            Ok(_) => return true,
            // Route Layer I/II files into the MP3 path so they are rejected
            // with the specific "MPEG Layer I/II not supported" error.
            Err(HeaderErr::WrongLayer) => return true,
            Err(_) => {}
        }
    }
    false
}

pub fn decode_mp3(data: &[u8]) -> R<(DecodedTrack, Mp3Info)> {
    let mut offset: usize = 0;

    if data.len() >= 10 && &data[0..3] == b"ID3" {
        let b5 = data[5];
        let sz_bytes = &data[6..10];
        if sz_bytes.iter().any(|&b| b & 0x80 != 0) {
            return Err(unsupported("unsupported_format", "malformed ID3v2 header"));
        }
        let size = ((sz_bytes[0] as usize) << 21)
            | ((sz_bytes[1] as usize) << 14)
            | ((sz_bytes[2] as usize) << 7)
            | (sz_bytes[3] as usize);
        let extra = if b5 & 0x10 != 0 { 10 } else { 0 };
        offset = 10usize
            .checked_add(size)
            .and_then(|v| v.checked_add(extra))
            .ok_or_else(|| unsupported("unsupported_format", "malformed ID3v2 header"))?;
        if offset > data.len() {
            return Err(unsupported("unsupported_format", "malformed ID3v2 header"));
        }
    }

    let mut first_hdr: Option<(Version, u32, usize, usize)> = None; // version, sample_rate, channels, rate_index(for sanity)
    let mut reservoir: Vec<u8> = Vec::new();
    let mut states: Vec<ChannelState> = Vec::new();
    let mut synth_state = SynthState::new();
    let mut xing_first = false;
    let mut first_spf: usize = 0;
    let mut pcm: Vec<Vec<f32>> = Vec::new();
    let mut frame_count: u64 = 0;
    let mut gapless: Option<(u32, u32)> = None;
    let mut is_first_frame = true;
    let mut profile_str = String::new();

    loop {
        let remaining = data.len().saturating_sub(offset);
        if remaining == 0 {
            break;
        }
        if remaining >= 128 && &data[offset..offset + 3] == b"TAG" {
            break;
        }
        if remaining < 4 {
            if is_first_frame {
                return Err(corrupt("invalid_data", "no MP3 frame sync"));
            } else {
                if data[offset..].iter().all(|&b| b == 0) {
                    break;
                }
                return Err(corrupt("invalid_data", "frame sync lost mid-stream"));
            }
        }

        let hdr = match parse_header(&data[offset..]) {
            Ok(h) => h,
            Err(e) => {
                if is_first_frame {
                    match e {
                        HeaderErr::Invalid => {
                            return Err(corrupt("invalid_data", "no MP3 frame sync"))
                        }
                        HeaderErr::WrongLayer => {
                            return Err(unsupported(
                                "unsupported_format",
                                "MPEG Layer I/II not supported",
                            ))
                        }
                    }
                } else {
                    if remaining < 128 || data[offset..].iter().all(|&b| b == 0) {
                        break;
                    }
                    return Err(corrupt("invalid_data", "frame sync lost mid-stream"));
                }
            }
        };

        if let Some((fv, fsr, fch, _fri)) = first_hdr {
            if fv != hdr.version || fsr != hdr.sample_rate || fch != hdr.channels {
                return Err(corrupt(
                    "invalid_data",
                    "stream parameters change mid-file",
                ));
            }
        } else {
            first_hdr = Some((hdr.version, hdr.sample_rate, hdr.channels, hdr.rate_index));
            first_spf = hdr.spf;
            for _ in 0..hdr.channels {
                states.push(ChannelState::new());
                pcm.push(Vec::new());
            }
            profile_str = match hdr.version {
                Version::Mpeg1 => "MPEG-1 Layer III".to_string(),
                Version::Mpeg2 => "MPEG-2 Layer III".to_string(),
                Version::Mpeg25 => "MPEG-2.5 Layer III".to_string(),
            };
        }

        if offset.checked_add(hdr.frame_len).map_or(true, |end| end > data.len()) {
            return Err(corrupt("truncated", "truncated MP3 frame"));
        }

        let frame_bytes = &data[offset..offset + hdr.frame_len];

        if is_first_frame {
            gapless = parse_xing(frame_bytes, &hdr);
            let xing_start = 4usize + if hdr.crc_present { 2 } else { 0 } + hdr.side_info_size;
            if xing_start + 4 <= frame_bytes.len() {
                let tag = &frame_bytes[xing_start..xing_start + 4];
                xing_first = tag == b"Xing" || tag == b"Info";
            }
        }

        let crc_extra = if hdr.crc_present { 2 } else { 0 };
        let side_start = 4usize + crc_extra;
        let side_end = side_start + hdr.side_info_size;
        if side_end > frame_bytes.len() {
            return Err(corrupt("truncated", "truncated MP3 frame side info"));
        }
        let side = &frame_bytes[side_start..side_end];
        let main_data = &frame_bytes[side_end..];

        let (main_data_begin, scfsi, mut granules) = parse_side_info(side, &hdr)?;

        let mdb = main_data_begin as usize;
        let back = mdb.min(reservoir.len());
        let zero_pad = mdb.saturating_sub(back);
        let mut stream: Vec<u8> = Vec::with_capacity(zero_pad + back + main_data.len());
        stream.extend(std::iter::repeat(0u8).take(zero_pad));
        if back > 0 {
            let start = reservoir.len() - back;
            stream.extend_from_slice(&reservoir[start..]);
        }
        stream.extend_from_slice(main_data);

        let mut bits = MainBits::new(&stream);

        for gr in 0..hdr.granules {
            let mut spec: Vec<[f32; 576]> = Vec::with_capacity(hdr.channels);

            for ch in 0..hdr.channels {
                let granule_start = bits.pos;

                let prev_sf: Option<[u8; 40]> = if !hdr.lsf && gr == 1 {
                    Some(granules[0][ch].sf)
                } else {
                    None
                };

                {
                    let scfsi_val = if ch < 2 { scfsi[ch] } else { 0 };
                    let (left, right) = granules.split_at_mut(gr);
                    let g = &mut right[0][ch];
                    let prev_ref: Option<&[u8; 40]> = if !hdr.lsf && gr == 1 {
                        Some(&left[0][ch].sf)
                    } else {
                        None
                    };
                    let _ = prev_sf;
                    crate::mp3::parse_scalefactors(&mut bits, &hdr, gr, ch, g, scfsi_val, prev_ref);
                }

                let g = &granules[gr][ch];
                let exp = crate::mp3::compute_exponents(g, hdr.rate_index);

                let part2_3 = g.part2_3_length as usize;
                let granule_end = granule_start.saturating_add(part2_3);

                let is_arr = crate::mp3::huffman_decode(&mut bits, g, &exp, granule_end);

                bits.pos = granule_end;

                spec.push(is_arr);
            }

            if hdr.channels == 2 && hdr.mode == 1 {
                let (s0, s1) = spec.split_at_mut(1);
                crate::mp3::stereo_process(&mut s0[0], &mut s1[0], &granules[gr][1], &hdr);
            }

            let mut instants: Vec<[f32; 576]> = Vec::with_capacity(hdr.channels);
            for ch in 0..hdr.channels {
                let g = &granules[gr][ch];
                let is_arr = &mut spec[ch];
                crate::mp3::reorder(is_arr, g, hdr.rate_index);
                crate::mp3::antialias(is_arr, g);
                let inst = crate::mp3::imdct_granule(is_arr, g, &mut states[ch].prev);
                instants.push(inst);
            }
            let mut grbuf: Vec<f32> = Vec::with_capacity(576 * hdr.channels);
            for ch in 0..hdr.channels {
                grbuf.extend_from_slice(&instants[ch]);
            }
            let out = crate::mp3::synth_granule(&mut synth_state, &mut grbuf, 18, hdr.channels);
            for (n, &v) in out.iter().enumerate() {
                let ch = n % hdr.channels;
                pcm[ch].push(v);
            }
        }

        let consumed = (bits.pos + 7) / 8;
        let consumed = consumed.min(stream.len());
        reservoir = stream[consumed..].to_vec();
        if reservoir.len() > 511 {
            let drop = reservoir.len() - 511;
            reservoir.drain(0..drop);
        }

        frame_count += 1;
        offset += hdr.frame_len;
        is_first_frame = false;
    }

    if frame_count == 0 {
        return Err(corrupt("invalid_data", "no MP3 frames"));
    }

    let (sample_rate, channels) = match first_hdr {
        Some((_, sr, ch, _)) => (sr, ch as u32),
        None => return Err(corrupt("invalid_data", "no MP3 frames")),
    };

    let total_samples_per_ch = pcm.get(0).map(|v| v.len()).unwrap_or(0) as u64;

    let mut start_trim: u64 = 0;
    let mut end_trim: u64 = 0;
    {
        // The Xing/Info tag frame carries no audio: its samples-per-frame
        // worth of (silent) decoder output is dropped. Gapless trims use
        // the decoder-domain delay (encoder delay + 529 filterbank delay)
        // at the start and padding - 529 at the end.
        let mut st: u64 = if xing_first { first_spf as u64 } else { 0 };
        let mut et: u64 = 0;
        if let Some((delay, padding)) = gapless {
            st += delay as u64 + 529;
            et = (padding as u64).saturating_sub(529);
        }
        if st + et < total_samples_per_ch {
            start_trim = st;
            end_trim = et;
        }
    }

    if start_trim > 0 || end_trim > 0 {
        for ch_pcm in pcm.iter_mut() {
            let len = ch_pcm.len();
            let st = (start_trim as usize).min(len);
            let et = (end_trim as usize).min(len.saturating_sub(st));
            let new_len = len.saturating_sub(st).saturating_sub(et);
            if st > 0 || et > 0 {
                let end = len - et;
                ch_pcm.drain(end..len);
                ch_pcm.drain(0..st);
                let _ = new_len;
            }
        }
    }

    let total_samples = pcm.get(0).map(|v| v.len()).unwrap_or(0) as u64;

    let track = DecodedTrack {
        sample_rate,
        channels: channels as usize,
        pcm,
        frames_decoded: frame_count as usize,
        priming_skipped: start_trim as usize,
        trailing_skipped: end_trim as usize,
    };

    let info = Mp3Info {
        profile: profile_str,
        frames: frame_count,
        total_samples,
        priming_samples: start_trim,
        sample_rate,
        channels,
    };

    Ok((track, info))
}fn lsf_sf_expand(slen: &mut [u32; 4], sf: u32, n1: u32, n2: u32, n3: u32) {
    let mut v = sf;
    slen[3] = if n3 > 0 { let r = v % n3; v /= n3; r } else { 0 };
    slen[2] = if n2 > 0 { let r = v % n2; v /= n2; r } else { 0 };
    slen[1] = if n1 > 0 { let r = v % n1; v /= n1; r } else { 0 };
    slen[0] = v;
}

pub(crate) fn parse_scalefactors(
    bits: &mut MainBits,
    hdr: &Header,
    gr: usize,
    ch: usize,
    g: &mut Granule,
    scfsi: u8,
    prev_sf: Option<&[u8; 40]>,
) {
    g.sf = [0u8; 40];
    g.is_illegal = 0u64;

    if !hdr.lsf {
        let sfc = (g.scalefac_compress as usize) & 0xF;
        let slen1 = *MP3_SLEN[0].get(sfc).unwrap_or(&0) as u32;
        let slen2 = *MP3_SLEN[1].get(sfc).unwrap_or(&0) as u32;

        if g.block_type == 2 {
            let n = if g.switch_point { 17 } else { 18 };
            let mut j = 0usize;
            for _ in 0..n {
                let v = if slen1 > 0 { bits.bits(slen1 as u32) as u8 } else { 0 };
                if j < 40 {
                    g.sf[j] = v;
                }
                j += 1;
            }
            for _ in 0..18 {
                let v = if slen2 > 0 { bits.bits(slen2 as u32) as u8 } else { 0 };
                if j < 40 {
                    g.sf[j] = v;
                }
                j += 1;
            }
            for _ in 0..3 {
                if j < 40 {
                    g.sf[j] = 0;
                }
                j += 1;
            }
        } else {
            let mut j = 0usize;
            for k in 0..4usize {
                let count = if k == 0 { 6 } else { 5 };
                let slen = if k < 2 { slen1 } else { slen2 };
                let use_prev = gr == 1 && ((scfsi >> (3 - k)) & 1) == 1;
                if use_prev {
                    if let Some(prev) = prev_sf {
                        for i in 0..count {
                            if j + i < 40 {
                                g.sf[j + i] = prev[j + i];
                            }
                        }
                    } else {
                        for _ in 0..count {
                            let v = if slen > 0 { bits.bits(slen as u32) as u8 } else { 0 };
                            if j < 40 {
                                g.sf[j] = v;
                            }
                            j += 1;
                        }
                        j -= count;
                    }
                } else {
                    for i in 0..count {
                        let v = if slen > 0 { bits.bits(slen as u32) as u8 } else { 0 };
                        if j + i < 40 {
                            g.sf[j + i] = v;
                        }
                    }
                }
                j += count;
            }
            if j < 40 {
                g.sf[j] = 0;
            }
        }
    } else {
        let tindex: usize = if g.block_type == 2 {
            if g.switch_point { 2 } else { 1 }
        } else {
            0
        };
        let mut sf_val = g.scalefac_compress as u32;
        let mut slen: [u32; 4] = [0; 4];
        let tindex2: usize;

        if ch == 1 && hdr.mode == 1 && (hdr.mode_ext & 1) == 1 {
            sf_val >>= 1;
            if sf_val < 180 {
                lsf_sf_expand(&mut slen, sf_val, 6, 6, 0);
                tindex2 = 3;
            } else if sf_val < 244 {
                lsf_sf_expand(&mut slen, sf_val - 180, 4, 4, 0);
                tindex2 = 4;
            } else {
                lsf_sf_expand(&mut slen, sf_val.saturating_sub(244), 3, 0, 0);
                tindex2 = 5;
            }
        } else {
            if sf_val < 400 {
                lsf_sf_expand(&mut slen, sf_val, 5, 4, 4);
                tindex2 = 0;
            } else if sf_val < 500 {
                lsf_sf_expand(&mut slen, sf_val - 400, 5, 4, 0);
                tindex2 = 1;
            } else {
                lsf_sf_expand(&mut slen, sf_val.saturating_sub(500), 3, 0, 0);
                tindex2 = 2;
                g.preflag = true;
            }
        }

        let mut j = 0usize;
        for k in 0..4usize {
            let n = *MP3_LSF_NSF
                .get(tindex2)
                .and_then(|a| a.get(tindex))
                .and_then(|a| a.get(k))
                .unwrap_or(&0) as usize;
            let sl = *slen.get(k).unwrap_or(&0);
            if sl > 0 {
                for _ in 0..n {
                    let v = bits.bits(sl) as u8;
                    if j < 40 {
                        g.sf[j] = v;
                        if (v as u32) == (1u32 << sl) - 1 {
                            if j < 64 {
                                g.is_illegal |= 1u64 << j;
                            }
                        }
                    }
                    j += 1;
                }
            } else {
                for _ in 0..n {
                    if j < 40 {
                        g.sf[j] = 0;
                    }
                    j += 1;
                }
            }
        }
        for i in j..40 {
            g.sf[i] = 0;
        }
    }
}

pub(crate) fn compute_exponents(g: &Granule, rate_index: usize) -> [i32; 576] {
    let mut exp = [0i32; 576];
    let gain = g.global_gain as i32 - 210;
    let shift = g.scalefac_scale as i32 + 1;
    let zero_pretab = [0u8; 22];
    let pretab: &[u8; 22] = if g.preflag { &MP3_PRETAB } else { &zero_pretab };

    let long_sfb: &[u16; 22] = MP3_SFB_LONG.get(rate_index).unwrap_or(&MP3_SFB_LONG[0]);
    let short_sfb: &[u16; 13] = MP3_SFB_SHORT.get(rate_index).unwrap_or(&MP3_SFB_SHORT[0]);

    let mut pos = 0usize;
    let long_end = (g.long_end as usize).min(22);
    for band in 0..long_end {
        let sf = *g.sf.get(band).unwrap_or(&0) as i32;
        let pt = *pretab.get(band).unwrap_or(&0) as i32;
        let v = gain - ((sf + pt) << shift) + 400;
        let len = *long_sfb.get(band).unwrap_or(&0) as usize;
        for _ in 0..len {
            if pos < 576 {
                exp[pos] = v;
                pos += 1;
            }
        }
    }

    let short_start = g.short_start as usize;
    if short_start < 13 {
        let mut gains = [0i32; 3];
        for l in 0..3 {
            let sbg = *g.subblock_gain.get(l).unwrap_or(&0) as i32;
            gains[l] = gain - (sbg << 3);
        }
        let mut k = long_end;
        for band in short_start..13 {
            let len = *short_sfb.get(band).unwrap_or(&0) as usize;
            for l in 0..3 {
                let sf = *g.sf.get(k).unwrap_or(&0) as i32;
                let v = gains[l] - (sf << shift) + 400;
                k += 1;
                for _ in 0..len {
                    if pos < 576 {
                        exp[pos] = v;
                        pos += 1;
                    }
                }
            }
        }
    }

    if pos > 0 && pos < 576 {
        let last = exp[pos - 1];
        for i in pos..576 {
            exp[i] = last;
        }
    }

    exp
}

fn huff_scan(table: &[(u32, u8, u8)], bits: &mut MainBits) -> u8 {
    let mut peek: u32 = 0;
    for i in 0..24u32 {
        let bitpos = bits.pos + i as usize;
        let byte_idx = bitpos / 8;
        let bit_idx = bitpos % 8;
        let bitval: u32 = if byte_idx < bits.data.len() {
            ((bits.data[byte_idx] >> (7 - bit_idx)) & 1) as u32
        } else {
            0
        };
        peek = (peek << 1) | bitval;
    }

    for &(code, len, sym) in table.iter() {
        if len == 0 || len > 24 {
            continue;
        }
        let shifted = peek >> (24 - len as u32);
        if shifted == code {
            bits.pos += len as usize;
            return sym;
        }
    }

    bits.pos += 1;
    0
}

pub(crate) fn huffman_decode(
    bits: &mut MainBits,
    g: &Granule,
    exp: &[i32; 576],
    granule_end: usize,
) -> [f32; 576] {
    let mut is = [0f32; 576];

    fn requant(v: u32, e: i32) -> f32 {
        (v as f32).powf(4.0 / 3.0) * 2f32.powf((e - 400) as f32 * 0.25)
    }

    let mut s: usize = 0;

    for region in 0..3usize {
        let j = *g.region_size.get(region).unwrap_or(&0) as usize;
        if j == 0 {
            continue;
        }
        let tsel = *g.table_select.get(region).unwrap_or(&0) as usize;
        let (group, linbits) = *MP3_HUFF_DATA.get(tsel).unwrap_or(&(0, 0));
        if group == 0 {
            s = (s + 2 * j).min(576);
            continue;
        }
        let gidx = (group as usize).saturating_sub(1);
        let table: &[(u32, u8, u8)] = MP3_HUFF.get(gidx).copied().unwrap_or(&[]);

        for _ in 0..j {
            let sym = huff_scan(table, bits);
            let x = (sym >> 4) & 0xF;
            let y = sym & 0xF;

            for (idx, val) in [(s, x), (s + 1, y)] {
                if idx >= 576 {
                    continue;
                }
                if val == 0 {
                    is[idx] = 0.0;
                } else if val < 15 {
                    let e = *exp.get(idx).unwrap_or(&0);
                    let mut c = requant(val as u32, e);
                    if bits.bit() == 1 {
                        c = -c;
                    }
                    is[idx] = c;
                } else {
                    let extra = bits.bits(linbits as u32);
                    let v = val as u32 + extra;
                    let e = *exp.get(idx).unwrap_or(&0);
                    let mut c = requant(v, e);
                    if bits.bit() == 1 {
                        c = -c;
                    }
                    is[idx] = c;
                }
            }
            s += 2;
        }
    }

    let quad_tbl: &[(u32, u8, u8)] = MP3_HUFF_QUAD
        .get((g.count1table_select as usize) & 1)
        .copied()
        .unwrap_or(&[]);

    while s <= 572 && bits.pos < granule_end {
        let q = huff_scan(quad_tbl, bits);
        for p in 0..4usize {
            if (q & (8 >> p)) != 0 {
                let idx = s + p;
                if idx < 576 {
                    let e = *exp.get(idx).unwrap_or(&0);
                    let mut c = requant(1, e);
                    if bits.bit() == 1 {
                        c = -c;
                    }
                    is[idx] = c;
                }
            }
        }
        s += 4;
    }

    is
}use crate::mp3_tables::*;

pub(crate) fn stereo_process(is0: &mut [f32; 576], is1: &mut [f32; 576], g1: &Granule, hdr: &Header) {
    const ISQRT2: f32 = 0.70710678118654752440_f32;
    let mode_ext = hdr.mode_ext;
    let intensity = mode_ext & 1 != 0;
    let ms = mode_ext & 2 != 0;

    if !intensity && !ms {
        return;
    }

    if intensity {
        let mut tab_l = [0.0f32; 32];
        let mut tab_r = [0.0f32; 32];
        let sf_max: u8;
        let illegal: u64;
        if !hdr.lsf {
            for i in 0..7 {
                tab_l[i] = MP3_IS_L[i];
                tab_r[i] = MP3_IS_R[i];
            }
            sf_max = 7;
            illegal = 0;
        } else {
            let j = g1.scalefac_compress & 1;
            for sf in 0..32usize {
                let e = -((j as i32) + 1) * (((sf as i32) + 1) >> 1);
                let f = 2f32.powf(e as f32 * 0.25);
                if sf % 2 == 0 {
                    tab_l[sf] = 1.0;
                    tab_r[sf] = f;
                } else {
                    tab_l[sf] = f;
                    tab_r[sf] = 1.0;
                }
            }
            sf_max = 32;
            illegal = g1.is_illegal;
        }

        let mut nzf_short = [false; 3];
        let rate_index = hdr.rate_index;
        let mut k: i32 = (13 - g1.short_start as i32) * 3 + g1.long_end as i32 - 3;
        let mut end: usize = 576;

        if g1.short_start < 13 {
            let mut i = 12i32;
            while i >= g1.short_start as i32 {
                let iu = i as usize;
                if i != 11 {
                    k -= 3;
                }
                let len = MP3_SFB_SHORT[rate_index][iu] as usize;
                let mut l = 2i32;
                while l >= 0 {
                    let lu = l as usize;
                    if end < len {
                        // bounds safety guard; shouldn't happen with valid streams
                        l -= 1;
                        continue;
                    }
                    end -= len;
                    let seg_start = end;
                    let seg_end = end + len;
                    if !nzf_short[lu] {
                        let all_zero = is1[seg_start..seg_end].iter().all(|&v| v == 0.0);
                        if all_zero {
                            let idx = k + l as i32;
                            if idx >= 0 {
                                let idxu = idx as usize;
                                if idxu < 40 {
                                    let sf = g1.sf[idxu];
                                    if sf < sf_max && (illegal >> idxu) & 1 == 0 {
                                        let sfu = sf as usize;
                                        if sfu < 32 {
                                            for ii in seg_start..seg_end {
                                                let v = is0[ii];
                                                is0[ii] = v * tab_l[sfu];
                                                is1[ii] = v * tab_r[sfu];
                                            }
                                            l -= 1;
                                            continue;
                                        }
                                    }
                                }
                            }
                        } else {
                            nzf_short[lu] = true;
                        }
                    }
                    if ms {
                        for ii in seg_start..seg_end {
                            let a = is0[ii];
                            let b = is1[ii];
                            is0[ii] = (a + b) * ISQRT2;
                            is1[ii] = (a - b) * ISQRT2;
                        }
                    }
                    l -= 1;
                }
                i -= 1;
            }
        }

        let mut nzf = nzf_short[0] || nzf_short[1] || nzf_short[2];

        let mut i = g1.long_end as i32 - 1;
        while i >= 0 {
            let iu = i as usize;
            let len = MP3_SFB_LONG[rate_index][iu] as usize;
            if end < len {
                i -= 1;
                continue;
            }
            end -= len;
            let seg_start = end;
            let seg_end = end + len;
            if !nzf {
                let all_zero = is1[seg_start..seg_end].iter().all(|&v| v == 0.0);
                if all_zero {
                    let kk = if iu == 21 { 20 } else { iu };
                    if kk < 40 {
                        let sf = g1.sf[kk];
                        if sf < sf_max && (illegal >> kk) & 1 == 0 {
                            let sfu = sf as usize;
                            if sfu < 32 {
                                for ii in seg_start..seg_end {
                                    let v = is0[ii];
                                    is0[ii] = v * tab_l[sfu];
                                    is1[ii] = v * tab_r[sfu];
                                }
                                i -= 1;
                                continue;
                            }
                        }
                    }
                } else {
                    nzf = true;
                }
            }
            if ms {
                for ii in seg_start..seg_end {
                    let a = is0[ii];
                    let b = is1[ii];
                    is0[ii] = (a + b) * ISQRT2;
                    is1[ii] = (a - b) * ISQRT2;
                }
            }
            i -= 1;
        }
    } else if ms {
        for idx in 0..576 {
            let a = is0[idx];
            let b = is1[idx];
            is0[idx] = a + b;
            is1[idx] = a - b;
        }
    }
}

pub(crate) fn reorder(is: &mut [f32; 576], g: &Granule, rate_index: usize) {
    if g.block_type != 2 {
        return;
    }
    let start: usize = if g.switch_point {
        if rate_index == 8 { 72 } else { 36 }
    } else {
        0
    };
    let mut pos = start;
    for band in (g.short_start as usize)..13 {
        if band >= MP3_SFB_SHORT[rate_index].len() {
            break;
        }
        let len = MP3_SFB_SHORT[rate_index][band] as usize;
        if len == 0 {
            continue;
        }
        let total = 3 * len;
        if pos + total > 576 {
            break;
        }
        let seg: Vec<f32> = is[pos..pos + total].to_vec();
        for j in 0..len {
            for w in 0..3 {
                let dst = pos + j * 3 + w;
                let src = w * len + j;
                if dst < 576 && src < seg.len() {
                    is[dst] = seg[src];
                }
            }
        }
        pos += total;
    }
}

pub(crate) fn antialias(is: &mut [f32; 576], g: &Granule) {
    let n: usize = if g.block_type == 2 {
        if g.switch_point { 1 } else { 0 }
    } else {
        31
    };
    for b in 0..n {
        let c = (b + 1) * 18;
        for j in 0..8usize {
            if c < 1 + j || c + j >= 576 {
                continue;
            }
            let lo = is[c - 1 - j];
            let hi = is[c + j];
            is[c - 1 - j] = lo * MP3_AA_CS[j] - hi * MP3_AA_CA[j];
            is[c + j] = lo * MP3_AA_CA[j] + hi * MP3_AA_CS[j];
        }
    }
}

fn imdct_window(block_type: u32, i: usize) -> f32 {
    let pi = std::f32::consts::PI;
    match block_type {
        0 => (pi / 36.0 * (i as f32 + 0.5)).sin(),
        1 => {
            if i < 18 {
                (pi / 36.0 * (i as f32 + 0.5)).sin()
            } else if i < 24 {
                1.0
            } else if i < 30 {
                (pi / 12.0 * ((i - 18) as f32 + 0.5)).sin()
            } else {
                0.0
            }
        }
        3 => {
            if i < 6 {
                0.0
            } else if i < 12 {
                (pi / 12.0 * ((i - 6) as f32 + 0.5)).sin()
            } else if i < 18 {
                1.0
            } else {
                (pi / 36.0 * (i as f32 + 0.5)).sin()
            }
        }
        _ => (pi / 36.0 * (i as f32 + 0.5)).sin(),
    }
}

const INVERT_INPUT: bool = true;

pub(crate) struct SynthState {
    qmf: [f32; 15 * 64],
}

impl SynthState {
    pub(crate) fn new() -> Self {
        SynthState { qmf: [0.0; 15 * 64] }
    }
}

fn mp3_long_kernel() -> &'static [[f32; 18]; 36] {
    static X: std::sync::OnceLock<[[f32; 18]; 36]> = std::sync::OnceLock::new();
    X.get_or_init(|| {
        let mut table = [[0.0f32; 18]; 36];
        for i in 0..36 {
            for k in 0..18 {
                table[i][k] = ((std::f32::consts::PI / 72.0)
                    * (2 * i + 19) as f32
                    * (2 * k + 1) as f32)
                    .cos();
            }
        }
        table
    })
}

fn mp3_short_kernel() -> &'static [[f32; 6]; 12] {
    static X: std::sync::OnceLock<[[f32; 6]; 12]> = std::sync::OnceLock::new();
    X.get_or_init(|| {
        let mut table = [[0.0f32; 6]; 12];
        for i in 0..12 {
            for k in 0..6 {
                table[i][k] = ((std::f32::consts::PI / 24.0)
                    * (2 * i + 7) as f32
                    * (2 * k + 1) as f32)
                    .cos();
            }
        }
        table
    })
}

fn mp3_long_windows() -> &'static [[f32; 36]; 4] {
    static X: std::sync::OnceLock<[[f32; 36]; 4]> = std::sync::OnceLock::new();
    X.get_or_init(|| {
        let mut table = [[0.0f32; 36]; 4];
        for bt in 0..4 {
            for i in 0..36 {
                table[bt][i] = imdct_window(bt as u32, i);
            }
        }
        table
    })
}

fn mp3_short_window() -> &'static [f32; 12] {
    static X: std::sync::OnceLock<[f32; 12]> = std::sync::OnceLock::new();
    X.get_or_init(|| {
        let mut table = [0.0f32; 12];
        for i in 0..12 {
            table[i] = ((std::f32::consts::PI / 12.0) * (i as f32 + 0.5)).sin();
        }
        table
    })
}

pub(crate) fn imdct_granule(
    is: &[f32; 576],
    g: &Granule,
    prev: &mut [[f32; 18]; 32],
) -> [f32; 576] {
    let long_kernel = mp3_long_kernel();
    let short_kernel = mp3_short_kernel();
    let long_windows = mp3_long_windows();
    let short_window = mp3_short_window();

    let mut inst = [0.0f32; 576];
    for sb in 0..32 {
        let x = &is[sb * 18..(sb + 1) * 18];
        let long_path = g.block_type != 2 || (g.switch_point && sb < 2);
        let mut z = [0.0f32; 36];
        if long_path {
            let bt = if g.block_type == 2 { 0 } else { g.block_type };
            for i in 0..36 {
                let mut acc = 0.0f32;
                for k in 0..18 {
                    acc += x[k] * long_kernel[i][k];
                }
                z[i] = acc * long_windows[bt as usize][i] * 0.5;
            }
        } else {
            for m in 0..3 {
                for i in 0..12 {
                    let mut acc = 0.0f32;
                    for k in 0..6 {
                        acc += x[3 * k + m] * short_kernel[i][k];
                    }
                    z[6 + 6 * m + i] += acc * short_window[i] * 0.5;
                }
            }
        }
        for t in 0..18 {
            inst[sb * 18 + t] = z[t] + prev[sb][t];
        }
        for t in 0..18 {
            prev[sb][t] = z[18 + t];
        }
    }
    if INVERT_INPUT {
        let mut sb = 1;
        while sb < 32 {
            let mut t = 1;
            while t < 18 {
                inst[sb * 18 + t] = -inst[sb * 18 + t];
                t += 2;
            }
            sb += 2;
        }
    }
    inst
}

fn dct_ii(grbuf: &mut [f32], n: usize) {
    for k in 0..n {
        let mut flat = [0.0f32; 32];
        let base = k;
        for i in 0..8 {
            let x0 = grbuf[base + i * 18];
            let x1 = grbuf[base + (15 - i) * 18];
            let x2 = grbuf[base + (16 + i) * 18];
            let x3 = grbuf[base + (31 - i) * 18];
            let t0 = x0 + x3;
            let t1 = x1 + x2;
            let t2 = (x1 - x2) * MP3_G_SEC[3 * i];
            let t3 = (x0 - x3) * MP3_G_SEC[3 * i + 1];
            flat[i] = t0 + t1;
            flat[8 + i] = (t0 - t1) * MP3_G_SEC[3 * i + 2];
            flat[16 + i] = t3 + t2;
            flat[24 + i] = (t3 - t2) * MP3_G_SEC[3 * i + 2];
        }
        for i in 0..4 {
            let b = i * 8;
            let mut x0 = flat[b];
            let mut x1 = flat[b + 1];
            let mut x2 = flat[b + 2];
            let mut x3 = flat[b + 3];
            let mut x4 = flat[b + 4];
            let mut x5 = flat[b + 5];
            let mut x6 = flat[b + 6];
            let x7v = flat[b + 7];

            let xt = x0 - x7v;
            x0 += x7v;
            let mut x7 = x1 - x6;
            x1 += x6;
            let mut x6v = x2 - x5;
            x2 += x5;
            let mut x5v = x3 - x4;
            x3 += x4;
            let x4v = x0 - x3;
            x0 += x3;
            let x3v = x1 - x2;
            x1 += x2;

            flat[b + 0] = x0 + x1;
            flat[b + 4] = (x0 - x1) * 0.70710677;

            x5v += x6v;
            x6v = (x6v + x7) * 0.70710677;
            x7 += xt;
            let mut x3f = (x3v + x4v) * 0.70710677;
            x5v -= x7 * 0.198912367;
            x7 += x5v * 0.382683432;
            x5v -= x7 * 0.198912367;
            let x0f = xt - x6v;
            let xtf = xt + x6v;

            flat[b + 1] = (xtf + x7) * 0.50979561;
            flat[b + 2] = (x4v + x3f) * 0.54119611;
            flat[b + 3] = (x0f - x5v) * 0.60134488;
            flat[b + 5] = (x0f + x5v) * 0.89997619;
            flat[b + 6] = (x4v - x3f) * 1.30656302;
            flat[b + 7] = (xtf - x7) * 2.56291556;
            let _ = &mut x3f;
        }
        let mut y = base;
        for i in 0..7 {
            grbuf[y + 0 * 18] = flat[i];
            grbuf[y + 1 * 18] = flat[16 + i] + flat[24 + i] + flat[24 + i + 1];
            grbuf[y + 2 * 18] = flat[8 + i] + flat[8 + i + 1];
            grbuf[y + 3 * 18] = flat[16 + i + 1] + flat[24 + i] + flat[24 + i + 1];
            y += 4 * 18;
        }
        grbuf[y + 0 * 18] = flat[7];
        grbuf[y + 1 * 18] = flat[16 + 7] + flat[24 + 7];
        grbuf[y + 2 * 18] = flat[8 + 7];
        grbuf[y + 3 * 18] = flat[24 + 7];
    }
}

#[inline]
fn scale(x: f32) -> f32 {
    x * (1.0 / 32768.0)
}

fn synth_pair(pcm: &mut [f32], pcm_off: usize, nch: usize, lins: &[f32], z_off: usize) {
    let mut a = (lins[z_off + 14 * 64] - lins[z_off]) * 29.0f32;
    a += (lins[z_off + 1 * 64] + lins[z_off + 13 * 64]) * 213.0f32;
    a += (lins[z_off + 12 * 64] - lins[z_off + 2 * 64]) * 459.0f32;
    a += (lins[z_off + 3 * 64] + lins[z_off + 11 * 64]) * 2037.0f32;
    a += (lins[z_off + 10 * 64] - lins[z_off + 4 * 64]) * 5153.0f32;
    a += (lins[z_off + 5 * 64] + lins[z_off + 9 * 64]) * 6574.0f32;
    a += (lins[z_off + 8 * 64] - lins[z_off + 6 * 64]) * 37489.0f32;
    a += lins[z_off + 7 * 64] * 75038.0f32;
    if pcm_off < pcm.len() {
        pcm[pcm_off] = scale(a);
    }

    let z2 = z_off + 2;
    let mut a2 = lins[z2 + 14 * 64] * 104.0f32;
    a2 += lins[z2 + 12 * 64] * 1567.0f32;
    a2 += lins[z2 + 10 * 64] * 9727.0f32;
    a2 += lins[z2 + 8 * 64] * 64019.0f32;
    a2 += lins[z2 + 6 * 64] * -9975.0f32;
    a2 += lins[z2 + 4 * 64] * -45.0f32;
    a2 += lins[z2 + 2 * 64] * 146.0f32;
    a2 += lins[z2 + 0 * 64] * -5.0f32;
    let idx2 = pcm_off + 16 * nch;
    if idx2 < pcm.len() {
        pcm[idx2] = scale(a2);
    }
}

fn synth(
    xl: &[f32],
    xl_off: usize,
    pcm: &mut [f32],
    dst_off: usize,
    nch: usize,
    lins: &mut [f32],
    lins_off: usize,
) {
    let xr_off = xl_off + 576 * (nch - 1);
    let dstr_off = dst_off + (nch - 1);
    let zlin = lins_off + 15 * 64;

    let get_xl = |idx: usize| -> f32 {
        if xl_off + idx < xl.len() {
            xl[xl_off + idx]
        } else {
            0.0
        }
    };
    let get_xr = |idx: usize| -> f32 {
        if xr_off + idx < xl.len() {
            xl[xr_off + idx]
        } else {
            0.0
        }
    };

    lins[zlin + 4 * 15 + 0] = get_xl(18 * 16);
    lins[zlin + 4 * 15 + 1] = get_xr(18 * 16);
    lins[zlin + 4 * 15 + 2] = get_xl(0);
    lins[zlin + 4 * 15 + 3] = get_xr(0);
    lins[zlin + 4 * 31 + 0] = get_xl(1 + 18 * 16);
    lins[zlin + 4 * 31 + 1] = get_xr(1 + 18 * 16);
    lins[zlin + 4 * 31 + 2] = get_xl(1);
    lins[zlin + 4 * 31 + 3] = get_xr(1);

    synth_pair(pcm, dstr_off, nch, lins, lins_off + 4 * 15 + 1);
    synth_pair(pcm, dstr_off + 32 * nch, nch, lins, lins_off + 4 * 15 + 64 + 1);
    synth_pair(pcm, dst_off, nch, lins, lins_off + 4 * 15);
    synth_pair(pcm, dst_off + 32 * nch, nch, lins, lins_off + 4 * 15 + 64);

    let mut w: usize = 0;
    let zlin_i: i64 = zlin as i64;

    for i in (0..=14i64).rev() {
        let idx_zi0 = (zlin_i + 4 * i + 0) as usize;
        let idx_zi1 = (zlin_i + 4 * i + 1) as usize;
        let idx_zi2 = (zlin_i + 4 * i + 2) as usize;
        let idx_zi3 = (zlin_i + 4 * i + 3) as usize;
        lins[idx_zi0] = get_xl(18 * (31 - i as usize));
        lins[idx_zi1] = get_xr(18 * (31 - i as usize));
        lins[idx_zi2] = get_xl(1 + 18 * (31 - i as usize));
        lins[idx_zi3] = get_xr(1 + 18 * (31 - i as usize));

        let idx_p16_0 = (zlin_i + 4 * (i + 16) + 0) as usize;
        let idx_p16_1 = (zlin_i + 4 * (i + 16) + 1) as usize;
        lins[idx_p16_0] = get_xl(1 + 18 * (1 + i as usize));
        lins[idx_p16_1] = get_xr(1 + 18 * (1 + i as usize));

        let idx_m16_2 = (zlin_i + 4 * (i - 16) + 2) as usize;
        let idx_m16_3 = (zlin_i + 4 * (i - 16) + 3) as usize;
        lins[idx_m16_2] = get_xl(18 * (1 + i as usize));
        lins[idx_m16_3] = get_xr(18 * (1 + i as usize));

        let mut a = [0.0f32; 4];
        let mut b = [0.0f32; 4];

        for kk in 0i64..8 {
            let w0 = MP3_G_WIN[w];
            let w1 = MP3_G_WIN[w + 1];
            w += 2;

            let mut vz = [0.0f32; 4];
            let mut vy = [0.0f32; 4];
            for j in 0..4i64 {
                let idx_z = (zlin_i + 4 * i - kk * 64 + j) as usize;
                let idx_y = (zlin_i + 4 * i - (15 - kk) * 64 + j) as usize;
                vz[j as usize] = lins[idx_z];
                vy[j as usize] = lins[idx_y];
            }

            if kk == 0 {
                for j in 0..4 {
                    b[j] = vz[j] * w1 + vy[j] * w0;
                    a[j] = vz[j] * w0 - vy[j] * w1;
                }
            } else if kk % 2 == 1 {
                for j in 0..4 {
                    b[j] += vz[j] * w1 + vy[j] * w0;
                    a[j] += vy[j] * w1 - vz[j] * w0;
                }
            } else {
                for j in 0..4 {
                    b[j] += vz[j] * w1 + vy[j] * w0;
                    a[j] += vz[j] * w0 - vy[j] * w1;
                }
            }
        }

        let iu = i as usize;

        let set = |pcm: &mut [f32], idx: usize, v: f32| {
            if idx < pcm.len() {
                pcm[idx] = v;
            }
        };

        set(pcm, dstr_off + (15 - iu) * nch, scale(a[1]));
        set(pcm, dstr_off + (17 + iu) * nch, scale(b[1]));
        set(pcm, dst_off + (15 - iu) * nch, scale(a[0]));
        set(pcm, dst_off + (17 + iu) * nch, scale(b[0]));
        set(pcm, dstr_off + (47 - iu) * nch, scale(a[3]));
        set(pcm, dstr_off + (49 + iu) * nch, scale(b[3]));
        set(pcm, dst_off + (47 - iu) * nch, scale(a[2]));
        set(pcm, dst_off + (49 + iu) * nch, scale(b[2]));
    }
}

pub(crate) fn synth_granule(
    state: &mut SynthState,
    grbuf: &mut [f32],
    nbands: usize,
    nch: usize,
) -> Vec<f32> {
    for ch in 0..nch {
        let start = ch * 576;
        let end = start + 576;
        if end <= grbuf.len() {
            dct_ii(&mut grbuf[start..end], nbands);
        }
    }

    let mut lins = vec![0.0f32; (15 + 18) * 64];
    for i in 0..15 * 64 {
        lins[i] = state.qmf[i];
    }

    let mut pcm = vec![0.0f32; 32 * nbands * nch];

    let mut i = 0usize;
    while i < nbands {
        synth(grbuf, i, &mut pcm, 32 * nch * i, nch, &mut lins, i * 64);
        i += 2;
    }

    if nch == 1 {
        let mut i = 0usize;
        while i < 15 * 64 {
            let src = nbands * 64 + i;
            if src < lins.len() {
                state.qmf[i] = lins[src];
            }
            i += 2;
        }
    } else {
        let base = nbands * 64;
        for i in 0..15 * 64 {
            let src = base + i;
            if src < lins.len() {
                state.qmf[i] = lins[src];
            }
        }
    }

    pcm
}
