//! omva-cpu-h264 : pure-Rust H.264 (ITU-T H.264 / ISO/IEC 14496-10) decoder backend.
//!
//! This file (h264.rs) contains:
//!   - the public backend API (Config/AccessUnitIn/DecodedFrame/Capabilities/decode)
//!   - the bitstream reader
//!   - SPS/PPS/slice header parsing (Annex §7.3.2.x / §7.3.3)
//!   - scaling list resolution (§8.5.5 / §7.4.2.1.1 / §7.4.2.2.1)
//!   - picture/slice decode orchestration, dispatching MB-level entropy decoding,
//!     reconstruction and deblocking to the sibling modules.
//!
//! Sibling modules (entropy decoding / prediction+reconstruction / deblocking)
//! reach back into this module via `crate::h264::...`.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::iter::Peekable;
use std::sync::Arc;
use std::time::Instant;

use crate::parallel::{self, Helpers};
use crate::{PErr, R};

#[path = "h264_fields.rs"]
mod fields;
pub use fields::decode_annex_b;
#[path = "h264_tables.rs"]
pub mod tables;
#[path = "h264_transform.rs"]
pub mod transform;
#[path = "h264_pred.rs"]
pub mod pred;
#[path = "h264_cavlc.rs"]
pub mod cavlc;
#[path = "h264_cabac.rs"]
pub mod cabac;
#[path = "h264_deblock.rs"]
pub mod deblock;
#[path = "h264_dpb.rs"]
pub mod dpb;
#[cfg(test)]
pub(crate) use dpb::fields::tests as field_tests;
#[path = "h264_inter.rs"]
pub mod inter;
#[path = "h264_mc.rs"]
pub mod mc;
#[path = "h264_encode.rs"]
pub mod encode;

// ---------------------------------------------------------------------------
// Local error helper (root crate does not provide `invalid_arg`).
// ---------------------------------------------------------------------------

fn invalid_request(msg: &str) -> PErr {
    PErr::new("invalid_argument", "invalid_request", msg)
}

fn invalid_bitstream(msg: &str) -> PErr {
    crate::corrupt("invalid_bitstream", msg)
}

fn truncated(msg: &str) -> PErr {
    crate::corrupt("truncated", msg)
}

fn timeout(msg: &str) -> PErr {
    PErr::new("aborted", "timeout", msg)
}

fn backend_failure(msg: &str) -> PErr {
    crate::io_err("backend_failure", msg)
}

// ---------------------------------------------------------------------------
// Public API types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
    pub nal_length_size: usize,
}

pub struct AccessUnitIn {
    pub data: Vec<u8>,
    pub pts: i64,
    pub dts: i64,
}

pub struct Plane {
    pub data: Vec<u8>,
    pub stride: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ColorInfo {
    pub colour_primaries: Option<u8>,
    pub transfer_characteristics: Option<u8>,
    pub matrix_coefficients: Option<u8>,
    pub full_range: bool,
    /// Where the samples of colour lie: `chroma_sample_loc_type` of frames. `None` if
    /// the stream does not state it, which means 0.
    pub chroma_location: Option<u8>,
}

pub struct DecodedFrame {
    pub source_index: u32,
    pub pts: i64,
    pub random_access: bool,
    pub width: u32,
    pub height: u32,
    pub planes: [Plane; 3],
    /// How opaque each pixel is, if the picture is transparent in parts.
    pub alpha: Option<Vec<u8>>,
    /// For how many samples of luma there is one of each colour: across and down. 2 and 2
    /// is 4:2:0.
    pub places: (u32, u32),
    pub color: ColorInfo,
    /// The width and the height of a sample, if the stream states them.
    pub sample_aspect: Option<(u16, u16)>,
    /// The odd lines were taken at another moment than the even ones, or may have been.
    pub is_interlaced: bool,
}

pub struct Capabilities {
    pub backend_id: &'static str,
    pub kind: &'static str,
    pub codec: &'static str,
    pub profiles: Vec<u32>,
    pub chroma_formats: Vec<u32>,
    pub bit_depths: Vec<u32>,
    pub max_width: u32,
    pub max_height: u32,
    pub interlaced: bool,
    /// When true, every access unit of a request must be an IDR picture.
    pub random_access_only: bool,
    /// When true, this backend decodes I slices only. When false, P and B
    /// slices are decoded as well; a request must still start at an IDR
    /// access unit.
    pub intra_only: bool,
}

pub fn capabilities() -> Capabilities {
    Capabilities {
        backend_id: "omva-cpu-h264",
        kind: "cpu",
        codec: "h264",
        // I, P and B slices of the Baseline, Main and High profiles.
        profiles: vec![66, 77, 100],
        chroma_formats: vec![1],
        bit_depths: vec![8],
        max_width: 8192,
        max_height: 8192,
        interlaced: true,
        random_access_only: false,
        intra_only: false,
    }
}

// ---------------------------------------------------------------------------
// Bit reader over RBSP bytes
// ---------------------------------------------------------------------------

pub struct BitReader<'a> {
    data: &'a [u8],
    pos: usize, // in bits
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        BitReader { data, pos: 0 }
    }

    pub fn bits_remaining(&self) -> usize {
        self.data.len() * 8 - self.pos.min(self.data.len() * 8)
    }

    pub fn pos_bits(&self) -> usize {
        self.pos
    }

    pub fn byte_aligned(&self) -> bool {
        self.pos % 8 == 0
    }

    pub fn align_to_byte(&mut self) {
        let r = self.pos % 8;
        if r != 0 {
            self.pos += 8 - r;
        }
    }

    pub fn bit(&mut self) -> R<u32> {
        let byte_idx = self.pos / 8;
        if byte_idx >= self.data.len() {
            return Err(invalid_bitstream("bitstream read past end"));
        }
        let shift = 7 - (self.pos % 8);
        let v = (self.data[byte_idx] >> shift) & 1;
        self.pos += 1;
        Ok(v as u32)
    }

    /// The next 32 bits without consuming them, zero-filled past the
    /// end of the data.
    #[inline]
    pub fn peek32(&self) -> u32 {
        let i = self.pos >> 3;
        let w = match self.data.get(i..i + 8) {
            Some(b) => u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
            None => {
                let mut b = [0u8; 8];
                if i < self.data.len() {
                    let n = self.data.len() - i;
                    b[..n].copy_from_slice(&self.data[i..]);
                }
                u64::from_be_bytes(b)
            }
        };
        ((w << (self.pos & 7)) >> 32) as u32
    }

    /// Consume `n` bits that the caller has checked to be available.
    #[inline]
    pub fn skip(&mut self, n: u32) {
        self.pos += n as usize;
    }

    pub fn bits(&mut self, n: u32) -> R<u32> {
        if n > 32 {
            return Err(invalid_bitstream("bit read width too large"));
        }
        if n == 0 {
            return Ok(0);
        }
        if n as usize <= self.bits_remaining() {
            let v = self.peek32() >> (32 - n);
            self.pos += n as usize;
            return Ok(v);
        }
        // Not enough data: read bit by bit so the failure is reported
        // exactly where the data ends.
        let mut v: u32 = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Ok(v)
    }

    pub fn byte(&mut self) -> R<u8> {
        Ok(self.bits(8)? as u8)
    }

    pub fn ue(&mut self) -> R<u32> {
        // Codes of up to 31 bits that lie wholly inside the data are
        // read from one 32-bit window; anything else takes the
        // bit-by-bit path below, which also reports the errors.
        let w = self.peek32();
        let lz = w.leading_zeros();
        if lz <= 15 && (2 * lz + 1) as usize <= self.bits_remaining() {
            self.pos += (2 * lz + 1) as usize;
            return Ok((w >> (31 - 2 * lz)) - 1);
        }
        let mut leading_zeros: u32 = 0;
        loop {
            let b = self.bit()?;
            if b == 1 {
                break;
            }
            leading_zeros += 1;
            if leading_zeros > 31 {
                return Err(invalid_bitstream("exp-golomb code too long"));
            }
        }
        if leading_zeros == 0 {
            return Ok(0);
        }
        let suffix = self.bits(leading_zeros)?;
        let val = (1u64 << leading_zeros) - 1 + suffix as u64;
        if val > u32::MAX as u64 {
            return Err(invalid_bitstream("exp-golomb value overflow"));
        }
        Ok(val as u32)
    }

    /// te(v) (ITU-T H.264 9.1): `range` is the largest value the syntax
    /// element can take. A range of 1 is coded as one inverted bit.
    pub fn te(&mut self, range: u32) -> R<u32> {
        if range == 1 {
            Ok(1 - self.bit()?)
        } else {
            self.ue()
        }
    }

    pub fn se(&mut self) -> R<i32> {
        let code = self.ue()? as i64;
        let v = if code % 2 == 0 {
            -(code / 2)
        } else {
            (code + 1) / 2
        };
        if v > i32::MAX as i64 || v < i32::MIN as i64 {
            return Err(invalid_bitstream("signed exp-golomb overflow"));
        }
        Ok(v as i32)
    }
}

/// Remove emulation-prevention bytes (0x000003 -> 0x0000) from a NAL payload
/// that has already had its 1-byte header stripped.
pub fn rbsp(nal_payload_after_header: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal_payload_after_header.len());
    let mut zero_run = 0usize;
    let mut i = 0usize;
    while i < nal_payload_after_header.len() {
        let b = nal_payload_after_header[i];
        if zero_run >= 2 && b == 0x03 {
            // drop emulation prevention byte
            zero_run = 0;
            i += 1;
            continue;
        }
        out.push(b);
        if b == 0 {
            zero_run += 1;
        } else {
            zero_run = 0;
        }
        i += 1;
    }
    out
}

/// Split an access unit into NAL payloads (including the 1-byte header),
/// using the length-prefixed (AVCC-style) framing with the given prefix size.
pub fn split_nals(data: &[u8], nal_length_size: usize) -> R<Vec<&[u8]>> {
    if data.is_empty() {
        return Err(truncated("access unit data is empty"));
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        if pos + nal_length_size > data.len() {
            return Err(truncated("NAL length prefix exceeds remaining AU bytes"));
        }
        let mut len: u64 = 0;
        for i in 0..nal_length_size {
            len = (len << 8) | data[pos + i] as u64;
        }
        pos += nal_length_size;
        if len == 0 {
            return Err(invalid_bitstream("zero-length NAL unit"));
        }
        if pos as u64 + len > data.len() as u64 {
            return Err(truncated("NAL length prefix exceeds remaining AU bytes"));
        }
        let end = pos + len as usize;
        out.push(without_rest(&data[pos..end])?);
        pos = end;
    }
    Ok(out)
}

/// A slice or a parameter set without what stands behind it within the same length.
///
/// Three bytes 0, 0, 1 cannot occur in such a unit (§7.4.1). Some programs leave the start
/// code of a byte stream (Annex B) and an end of sequence there. Units that say nothing about
/// samples are left out. Others are refused: whoever leaves out this access unit because no
/// picture refers to it would not know of them. In units of other types, such as SEI, some
/// programs forget to mask these bytes, and nothing depends on them.
fn without_rest(unit: &[u8]) -> R<&[u8]> {
    let is_read = |first: Option<&u8>| matches!(first.map(|byte| byte & 31), Some(1..=5 | 7 | 8));
    let Some(code) = start_code(unit).filter(|_| is_read(unit.first())) else { return Ok(unit) };
    let mut rest = &unit[code + 3..];
    loop {
        if rest.is_empty() || is_read(rest.first()) {
            return Err(invalid_bitstream("a NAL unit contains a start code"));
        }
        let Some(code) = start_code(rest) else { break };
        rest = &rest[code + 3..];
    }
    let zeros = unit[..code].iter().rev().take_while(|&&byte| byte == 0).count();
    Ok(&unit[..code - zeros])
}

/// Where the first bytes 0, 0, 1 stand.
pub(crate) fn start_code(data: &[u8]) -> Option<usize> {
    // In coded data few bytes are that small. Every third one is looked at.
    let mut at = 2;
    while let Some(&byte) = data.get(at) {
        match byte {
            0 => at += 1,
            1 if data[at - 1] == 0 && data[at - 2] == 0 => return Some(at - 2),
            _ => at += 3,
        }
    }
    None
}

fn nal_type_of(nal: &[u8]) -> R<u32> {
    if nal.is_empty() {
        return Err(invalid_bitstream("zero-length NAL unit"));
    }
    Ok((nal[0] & 0x1f) as u32)
}

fn nal_ref_idc_of(nal: &[u8]) -> u32 {
    if nal.is_empty() {
        0
    } else {
        ((nal[0] >> 5) & 0x3) as u32
    }
}

// ---------------------------------------------------------------------------
// SPS
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct Sps {
    pub id: u32,
    pub profile_idc: u32,
    pub constraint_set1_flag: bool,
    pub level_idc: u32,
    pub chroma_format_idc: u32,
    pub separate_colour_plane_flag: bool,
    pub bit_depth_luma_minus8: u32,
    pub bit_depth_chroma_minus8: u32,
    pub qpprime_y_zero_transform_bypass_flag: bool,
    pub seq_scaling_matrix_present: bool,
    pub scaling_4x4: [[u8; 16]; 6],
    pub scaling_8x8: [[u8; 64]; 6],
    pub scaling_4x4_present: [bool; 6],
    pub scaling_8x8_present: [bool; 6],
    pub log2_max_frame_num_minus4: u32,
    pub pic_order_cnt_type: u32,
    pub log2_max_pic_order_cnt_lsb_minus4: u32,
    pub delta_pic_order_always_zero_flag: bool,
    pub offset_for_non_ref_pic: i32,
    pub offset_for_top_to_bottom_field: i32,
    pub num_ref_frames_in_pic_order_cnt_cycle: u32,
    pub offset_for_ref_frame: Vec<i32>,
    pub max_num_ref_frames: u32,
    /// `num_units_in_tick` and `time_scale`. A frame lasts two of these ticks (§E.2.1).
    pub tick: Option<(u32, u32)>,
    pub gaps_in_frame_num_value_allowed_flag: bool,
    pub pic_width_in_mbs_minus1: u32,
    pub pic_height_in_map_units_minus1: u32,
    pub frame_mbs_only_flag: bool,
    pub mb_adaptive_frame_field_flag: bool,
    pub direct_8x8_inference_flag: bool,
    pub frame_cropping_flag: bool,
    pub crop_left: u32,
    pub crop_right: u32,
    pub crop_top: u32,
    pub crop_bottom: u32,
    pub colour_primaries: Option<u8>,
    pub transfer_characteristics: Option<u8>,
    pub matrix_coefficients: Option<u8>,
    pub full_range: bool,
    pub chroma_loc_top: Option<u32>,
    pub chroma_loc_bottom: Option<u32>,
    pub sample_aspect: Option<(u16, u16)>,
    /// How many bits precede pic_struct in the picture timing message (D.1.3). None if
    /// the stream does not have it.
    pub pic_struct_at: Option<u32>,
}

/// Table E-1, by `aspect_ratio_idc`.
pub(crate) const SAMPLE_ASPECTS: [(u16, u16); 17] = [
    (0, 0), (1, 1), (12, 11), (10, 11), (16, 11), (40, 33), (24, 11), (20, 11), (32, 11), (80, 33), (18, 11), (15, 11),
    (64, 33), (160, 99), (4, 3), (3, 2), (2, 1),
];

impl Sps {
    /// What the samples mean.
    pub fn color(&self) -> ColorInfo {
        ColorInfo {
            colour_primaries: self.colour_primaries,
            transfer_characteristics: self.transfer_characteristics,
            matrix_coefficients: self.matrix_coefficients,
            full_range: self.full_range,
            chroma_location: self.chroma_loc_top.and_then(|place| u8::try_from(place).ok()),
        }
    }

    /// The greatest number for a size that is greater. No backend supports it.
    pub fn frame_width(&self) -> u32 {
        self.pic_width_in_mbs_minus1.saturating_add(1).saturating_mul(16)
    }
    pub fn frame_height(&self) -> u32 {
        let units = self.pic_height_in_map_units_minus1.saturating_add(1);
        units.saturating_mul(16 * (2 - self.frame_mbs_only_flag as u32))
    }
    pub fn display_size(&self) -> (u32, u32) {
        let w = self.frame_width();
        let h = self.frame_height();
        if !self.frame_cropping_flag {
            return (w, h);
        }
        // §7.4.2.1.1: the units are samples of colour, and pairs of rows if there can be fields.
        let (sub_w, sub_h) = match self.chroma_format_idc {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let sub_h = sub_h * (2 - self.frame_mbs_only_flag as u32);
        let left = |size: u32, a: u32, b: u32, sub: u32| size.saturating_sub(a.saturating_add(b).saturating_mul(sub));
        (left(w, self.crop_left, self.crop_right, sub_w), left(h, self.crop_top, self.crop_bottom, sub_h))
    }
}

/// Parse a single scaling list of `size` entries (§7.3.2.1.1.1).
/// Returns (list, use_default_flag).
fn parse_scaling_list(br: &mut BitReader, size: usize) -> R<(Vec<u8>, bool)> {
    let mut list = vec![0u8; size];
    let mut last_scale: i32 = 8;
    let mut next_scale: i32 = 8;
    let mut use_default = false;
    for j in 0..size {
        if next_scale != 0 {
            let delta_scale = br.se()?;
            next_scale = (last_scale + delta_scale + 256) % 256;
            if j == 0 && next_scale == 0 {
                use_default = true;
            }
        }
        list[j] = if next_scale == 0 {
            last_scale as u8
        } else {
            next_scale as u8
        };
        last_scale = list[j] as i32;
    }
    Ok((list, use_default))
}

pub(crate) fn parse_sps(data: &[u8]) -> R<Sps> {
    let mut br = BitReader::new(data);
    let profile_idc = br.bits(8)?;
    let constraint_set1_flag = br.bits(8)? & 0x40 != 0;
    let level_idc = br.bits(8)?;
    let id = br.ue()?;

    let mut chroma_format_idc = 1u32;
    let mut separate_colour_plane_flag = false;
    let mut bit_depth_luma_minus8 = 0u32;
    let mut bit_depth_chroma_minus8 = 0u32;
    let mut qpprime_y_zero_transform_bypass_flag = false;
    let mut seq_scaling_matrix_present = false;
    let mut scaling_4x4 = [[0u8; 16]; 6];
    let mut scaling_8x8 = [[0u8; 64]; 6];
    let mut scaling_4x4_present = [false; 6];
    let mut scaling_8x8_present = [false; 6];

    let hi_profile = matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    );

    if hi_profile {
        chroma_format_idc = br.ue()?;
        if chroma_format_idc == 3 {
            separate_colour_plane_flag = br.bit()? == 1;
        }
        bit_depth_luma_minus8 = br.ue()?;
        bit_depth_chroma_minus8 = br.ue()?;
        qpprime_y_zero_transform_bypass_flag = br.bit()? == 1;
        seq_scaling_matrix_present = br.bit()? == 1;
        if seq_scaling_matrix_present {
            let n_lists = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..n_lists {
                let present = br.bit()? == 1;
                if i < 6 {
                    if present {
                        let (list, use_default) = parse_scaling_list(&mut br, 16)?;
                        scaling_4x4_present[i] = true;
                        if use_default {
                            let def = if i < 3 {
                                tables::DEFAULT_SCALING_4X4_INTRA
                            } else {
                                tables::DEFAULT_SCALING_4X4_INTER
                            };
                            scaling_4x4[i] = def;
                        } else {
                            scaling_4x4[i].copy_from_slice(&list);
                        }
                    }
                } else {
                    let idx = i - 6;
                    if idx < 6 && present {
                        let (list, use_default) = parse_scaling_list(&mut br, 64)?;
                        scaling_8x8_present[idx] = true;
                        if use_default {
                            let def = if idx % 2 == 0 {
                                tables::DEFAULT_SCALING_8X8_INTRA
                            } else {
                                tables::DEFAULT_SCALING_8X8_INTER
                            };
                            scaling_8x8[idx] = def;
                        } else {
                            scaling_8x8[idx].copy_from_slice(&list);
                        }
                    }
                }
            }
        }
    }

    let log2_max_frame_num_minus4 = br.ue()?;
    if log2_max_frame_num_minus4 > 12 {return Err(invalid_bitstream("SPS frame_num width exceeds 16 bits"));}
    let pic_order_cnt_type = br.ue()?;
    let mut log2_max_pic_order_cnt_lsb_minus4 = 0u32;
    let mut delta_pic_order_always_zero_flag = false;
    let mut offset_for_non_ref_pic = 0i32;
    let mut offset_for_top_to_bottom_field = 0i32;
    let mut num_ref_frames_in_pic_order_cnt_cycle = 0u32;
    let mut offset_for_ref_frame = Vec::new();

    if pic_order_cnt_type == 0 {
        log2_max_pic_order_cnt_lsb_minus4 = br.ue()?;
        if log2_max_pic_order_cnt_lsb_minus4 > 12 {return Err(invalid_bitstream("SPS POC width exceeds 16 bits"));}
    } else if pic_order_cnt_type == 1 {
        delta_pic_order_always_zero_flag = br.bit()? == 1;
        offset_for_non_ref_pic = br.se()?;
        offset_for_top_to_bottom_field = br.se()?;
        num_ref_frames_in_pic_order_cnt_cycle = br.ue()?;
        if num_ref_frames_in_pic_order_cnt_cycle > 256 {
            return Err(invalid_bitstream("num_ref_frames_in_pic_order_cnt_cycle too large"));
        }
        for _ in 0..num_ref_frames_in_pic_order_cnt_cycle {
            offset_for_ref_frame.push(br.se()?);
        }
    }

    let max_num_ref_frames = br.ue()?;
    let gaps_in_frame_num_value_allowed_flag = br.bit()? == 1;
    let pic_width_in_mbs_minus1 = br.ue()?;
    let pic_height_in_map_units_minus1 = br.ue()?;
    let frame_mbs_only_flag = br.bit()? == 1;
    let mut mb_adaptive_frame_field_flag = false;
    if !frame_mbs_only_flag {
        mb_adaptive_frame_field_flag = br.bit()? == 1;
    }
    let direct_8x8_inference_flag = br.bit()? == 1;
    if !frame_mbs_only_flag && !direct_8x8_inference_flag {
        return Err(invalid_bitstream("direct_8x8_inference_flag is 0 in a stream that can have fields (7.4.2.1.1)"));
    }
    let frame_cropping_flag = br.bit()? == 1;
    let mut crop_left = 0u32;
    let mut crop_right = 0u32;
    let mut crop_top = 0u32;
    let mut crop_bottom = 0u32;
    if frame_cropping_flag {
        crop_left = br.ue()?;
        crop_right = br.ue()?;
        crop_top = br.ue()?;
        crop_bottom = br.ue()?;
    }

    let mut colour_primaries = None;
    let mut transfer_characteristics = None;
    let mut matrix_coefficients = None;
    let mut full_range = false;
    let mut chroma_loc_top = None;
    let mut chroma_loc_bottom = None;
    let mut tick = None;
    let mut sample_aspect = (0, 0);
    let mut pic_struct_at = None;

    let vui_present = br.bit()? == 1;
    if vui_present {
        let aspect_ratio_info_present = br.bit()? == 1;
        if aspect_ratio_info_present {
            let aspect_ratio_idc = br.bits(8)?;
            if aspect_ratio_idc == 255 {
                sample_aspect = (br.bits(16)? as u16, br.bits(16)? as u16);
            } else {
                sample_aspect = SAMPLE_ASPECTS.get(aspect_ratio_idc as usize).copied().unwrap_or((0, 0));
            }
        }
        let overscan_info_present = br.bit()? == 1;
        if overscan_info_present {
            let _overscan_appropriate_flag = br.bit()?;
        }
        let video_signal_type_present = br.bit()? == 1;
        if video_signal_type_present {
            let _video_format = br.bits(3)?;
            full_range = br.bit()? == 1;
            let colour_description_present = br.bit()? == 1;
            if colour_description_present {
                colour_primaries = Some(br.bits(8)? as u8);
                transfer_characteristics = Some(br.bits(8)? as u8);
                matrix_coefficients = Some(br.bits(8)? as u8);
            }
        }
        let chroma_loc_info_present = br.bit()? == 1;
        if chroma_loc_info_present {
            chroma_loc_top = Some(br.ue()?);
            chroma_loc_bottom = Some(br.ue()?);
        }
        let timing_info_present = br.bit()? == 1;
        if timing_info_present {
            tick = Some((br.bits(32)?, br.bits(32)?));
            let _fixed_frame_rate_flag = br.bit()?;
        }
        let mut delays = 0;
        let nal_hrd_present = br.bit()? == 1;
        if nal_hrd_present {
            delays = parse_hrd_parameters(&mut br)?;
        }
        let vcl_hrd_present = br.bit()? == 1;
        if vcl_hrd_present {
            // The lengths are those of the other one, if there are two (E.2.2).
            delays = parse_hrd_parameters(&mut br)?;
        }
        if nal_hrd_present || vcl_hrd_present {
            let _low_delay_hrd_flag = br.bit()?;
        }
        pic_struct_at = (br.bit()? == 1).then_some(delays);
        let bitstream_restriction_present = br.bit()? == 1;
        if bitstream_restriction_present {
            let _motion_vectors_over_pic_boundaries_flag = br.bit()?;
            let _max_bytes_per_pic_denom = br.ue()?;
            let _max_bits_per_mb_denom = br.ue()?;
            let _log2_max_mv_length_horizontal = br.ue()?;
            let _log2_max_mv_length_vertical = br.ue()?;
            let _max_num_reorder_frames = br.ue()?;
            let _max_dec_frame_buffering = br.ue()?;
        }
    }

    let sps = Sps {
        id,
        profile_idc,
        constraint_set1_flag,
        level_idc,
        chroma_format_idc,
        separate_colour_plane_flag,
        bit_depth_luma_minus8,
        bit_depth_chroma_minus8,
        qpprime_y_zero_transform_bypass_flag,
        seq_scaling_matrix_present,
        scaling_4x4,
        scaling_8x8,
        scaling_4x4_present,
        scaling_8x8_present,
        log2_max_frame_num_minus4,
        pic_order_cnt_type,
        log2_max_pic_order_cnt_lsb_minus4,
        delta_pic_order_always_zero_flag,
        offset_for_non_ref_pic,
        offset_for_top_to_bottom_field,
        num_ref_frames_in_pic_order_cnt_cycle,
        offset_for_ref_frame,
        max_num_ref_frames,
        tick,
        gaps_in_frame_num_value_allowed_flag,
        pic_width_in_mbs_minus1,
        pic_height_in_map_units_minus1,
        frame_mbs_only_flag,
        mb_adaptive_frame_field_flag,
        direct_8x8_inference_flag,
        frame_cropping_flag,
        crop_left,
        crop_right,
        crop_top,
        crop_bottom,
        colour_primaries,
        transfer_characteristics,
        matrix_coefficients,
        full_range,
        chroma_loc_top,
        chroma_loc_bottom,
        // A 0 in either field means that the shape is not known.
        sample_aspect: Some(sample_aspect).filter(|shape| shape.0 > 0 && shape.1 > 0),
        pic_struct_at,
    };
    let (width, height) = sps.display_size();
    if width == 0 || height == 0 {
        return Err(invalid_bitstream("the cropping leaves nothing of the pictures"));
    }
    Ok(sps)
}

/// How many bits the two delays of a picture timing message have together.
fn parse_hrd_parameters(br: &mut BitReader) -> R<u32> {
    let cpb_cnt_minus1 = br.ue()?;
    let _bit_rate_scale = br.bits(4)?;
    let _cpb_size_scale = br.bits(4)?;
    for _ in 0..=cpb_cnt_minus1 {
        let _bit_rate_value_minus1 = br.ue()?;
        let _cpb_size_value_minus1 = br.ue()?;
        let _cbr_flag = br.bit()?;
    }
    let _initial_cpb_removal_delay_length_minus1 = br.bits(5)?;
    let cpb_removal_delay_length_minus1 = br.bits(5)?;
    let dpb_output_delay_length_minus1 = br.bits(5)?;
    let _time_offset_length = br.bits(5)?;
    Ok(cpb_removal_delay_length_minus1 + dpb_output_delay_length_minus1 + 2)
}

/// pic_struct of the picture timing message among `nals` (table D-1). None if there is no
/// such message, or if it cannot be read: no sample depends on it.
fn pic_struct(nals: &[&[u8]], at: u32) -> Option<u32> {
    nals.iter().filter(|nal| nal[0] & 31 == 6).find_map(|nal| {
        let data = rbsp_of_nal(nal).ok()?;
        let mut rest = &data[..];
        loop {
            let mut numbers = [0usize; 2]; // payloadType, payloadSize (7.3.2.3.1)
            for number in &mut numbers {
                loop {
                    let (&byte, behind) = rest.split_first()?;
                    rest = behind;
                    *number += byte as usize;
                    if byte != 255 {
                        break;
                    }
                }
            }
            let payload = rest.get(..numbers[1])?;
            if numbers[0] == 1 {
                let mut br = BitReader::new(payload);
                for _ in 0..at {
                    br.bit().ok()?;
                }
                return br.bits(4).ok();
            }
            rest = &rest[numbers[1]..];
        }
    })
}

// ---------------------------------------------------------------------------
// PPS
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct Pps {
    pub id: u32,
    pub sps_id: u32,
    pub entropy_coding_mode_flag: bool,
    pub bottom_field_pic_order_in_frame_present_flag: bool,
    pub num_slice_groups_minus1: u32,
    pub num_ref_idx_l0_default_active_minus1: u32,
    pub num_ref_idx_l1_default_active_minus1: u32,
    pub weighted_pred_flag: bool,
    pub weighted_bipred_idc: u32,
    pub pic_init_qp_minus26: i32,
    pub pic_init_qs_minus26: i32,
    pub chroma_qp_index_offset: i32,
    pub second_chroma_qp_index_offset: i32,
    pub deblocking_filter_control_present_flag: bool,
    pub constrained_intra_pred_flag: bool,
    pub redundant_pic_cnt_present_flag: bool,
    pub transform_8x8_mode_flag: bool,
    pub pic_scaling_matrix_present: bool,
    pub scaling_4x4: [[u8; 16]; 6],
    pub scaling_8x8: [[u8; 64]; 6],
    pub scaling_4x4_present: [bool; 6],
    pub scaling_8x8_present: [bool; 6],
}

pub(crate) fn parse_pps(data: &[u8], sps_map: &HashMap<u32, Sps>) -> R<Pps> {
    let mut br = BitReader::new(data);
    let id = br.ue()?;
    let sps_id = br.ue()?;
    let entropy_coding_mode_flag = br.bit()? == 1;
    let bottom_field_pic_order_in_frame_present_flag = br.bit()? == 1;
    let num_slice_groups_minus1 = br.ue()?;
    if num_slice_groups_minus1 > 7 {
        return Err(crate::corrupt("invalid_bitstream", "a picture parameter set states more than eight slice groups (A.2)"));
    }
    if num_slice_groups_minus1 > 0 {
        // Parse fully to stay bitstream-synchronised; FMO itself is gated
        // at slice-decode time with a backend_failure error.
        let slice_group_map_type = br.ue()?;
        match slice_group_map_type {
            0 => {
                for _ in 0..=num_slice_groups_minus1 {
                    let _run_length_minus1 = br.ue()?;
                }
            }
            2 => {
                for _ in 0..num_slice_groups_minus1 {
                    let _top_left = br.ue()?;
                    let _bottom_right = br.ue()?;
                }
            }
            3 | 4 | 5 => {
                let _slice_group_change_direction_flag = br.bit()?;
                let _slice_group_change_rate_minus1 = br.ue()?;
            }
            6 => {
                let pic_size_in_map_units_minus1 = br.ue()?;
                let bits = ceil_log2(num_slice_groups_minus1 + 1);
                for _ in 0..=pic_size_in_map_units_minus1 {
                    let _slice_group_id = br.bits(bits)?;
                }
            }
            _ => {}
        }
    }
    let num_ref_idx_l0_default_active_minus1 = br.ue()?;
    let num_ref_idx_l1_default_active_minus1 = br.ue()?;
    let weighted_pred_flag = br.bit()? == 1;
    let weighted_bipred_idc = br.bits(2)?;
    let pic_init_qp_minus26 = br.se()?;
    let pic_init_qs_minus26 = br.se()?;
    let chroma_qp_index_offset = br.se()?;
    let deblocking_filter_control_present_flag = br.bit()? == 1;
    let constrained_intra_pred_flag = br.bit()? == 1;
    let redundant_pic_cnt_present_flag = br.bit()? == 1;

    let mut transform_8x8_mode_flag = false;
    let mut pic_scaling_matrix_present = false;
    let mut scaling_4x4 = [[0u8; 16]; 6];
    let mut scaling_8x8 = [[0u8; 64]; 6];
    let mut scaling_4x4_present = [false; 6];
    let mut scaling_8x8_present = [false; 6];
    let mut second_chroma_qp_index_offset = chroma_qp_index_offset;

    if br.bits_remaining() > 0 && more_rbsp_data(&br) {
        transform_8x8_mode_flag = br.bit()? == 1;
        pic_scaling_matrix_present = br.bit()? == 1;
        if pic_scaling_matrix_present {
            let chroma_format_idc = sps_map.get(&sps_id).map(|s| s.chroma_format_idc).unwrap_or(1);
            // Without the 8x8 transform its lists are not there (§7.3.2.2).
            let n_8x8 = match (transform_8x8_mode_flag, chroma_format_idc) {
                (false, _) => 0,
                (true, 3) => 6,
                (true, _) => 2,
            };
            let n_lists = 6 + n_8x8;
            for i in 0..n_lists {
                let present = br.bit()? == 1;
                if i < 6 {
                    if present {
                        let (list, use_default) = parse_scaling_list(&mut br, 16)?;
                        scaling_4x4_present[i] = true;
                        if use_default {
                            let def = if i < 3 {
                                tables::DEFAULT_SCALING_4X4_INTRA
                            } else {
                                tables::DEFAULT_SCALING_4X4_INTER
                            };
                            scaling_4x4[i] = def;
                        } else {
                            scaling_4x4[i].copy_from_slice(&list);
                        }
                    }
                } else {
                    let idx = i - 6;
                    if idx < 6 && present {
                        let (list, use_default) = parse_scaling_list(&mut br, 64)?;
                        scaling_8x8_present[idx] = true;
                        if use_default {
                            let def = if idx % 2 == 0 {
                                tables::DEFAULT_SCALING_8X8_INTRA
                            } else {
                                tables::DEFAULT_SCALING_8X8_INTER
                            };
                            scaling_8x8[idx] = def;
                        } else {
                            scaling_8x8[idx].copy_from_slice(&list);
                        }
                    }
                }
            }
        }
        second_chroma_qp_index_offset = br.se()?;
    }

    Ok(Pps {
        id,
        sps_id,
        entropy_coding_mode_flag,
        bottom_field_pic_order_in_frame_present_flag,
        num_slice_groups_minus1,
        num_ref_idx_l0_default_active_minus1,
        num_ref_idx_l1_default_active_minus1,
        weighted_pred_flag,
        weighted_bipred_idc,
        pic_init_qp_minus26,
        pic_init_qs_minus26,
        chroma_qp_index_offset,
        second_chroma_qp_index_offset,
        deblocking_filter_control_present_flag,
        constrained_intra_pred_flag,
        redundant_pic_cnt_present_flag,
        transform_8x8_mode_flag,
        pic_scaling_matrix_present,
        scaling_4x4,
        scaling_8x8,
        scaling_4x4_present,
        scaling_8x8_present,
    })
}

fn ceil_log2(v: u32) -> u32 {
    let mut n = 0u32;
    let mut x = 1u32;
    while x < v {
        x <<= 1;
        n += 1;
    }
    n
}

/// RBSP trailing bits detection: are there more RBSP data bits remaining
/// (§7.2, "more_rbsp_data")?
fn more_rbsp_data(br: &BitReader) -> bool {
    let remaining = br.bits_remaining();
    if remaining == 0 {
        return false;
    }
    // Find the rbsp_stop_one_bit: the last 1 bit followed only by zero bits.
    let data = br.data;
    let mut last_one_bit_pos: Option<usize> = None;
    for i in (0..data.len() * 8).rev() {
        let byte_idx = i / 8;
        let shift = 7 - (i % 8);
        if (data[byte_idx] >> shift) & 1 == 1 {
            last_one_bit_pos = Some(i);
            break;
        }
    }
    match last_one_bit_pos {
        Some(p) => br.pos < p,
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Scaling list resolution (§8.5.5, §7.4.2.1.1, §7.4.2.2.1)
// ---------------------------------------------------------------------------

pub struct ScalingLists {
    pub l4: [[u8; 16]; 6],
    pub l8: [[u8; 64]; 6],
}

pub fn resolve_scaling_lists(sps: &Sps, pps: &Pps) -> ScalingLists {
    let mut l4 = [[0u8; 16]; 6];
    let mut l8 = [[0u8; 64]; 6];

    let flat16 = [16u8; 16];
    let flat64 = [16u8; 64];

    if !sps.seq_scaling_matrix_present && !pps.pic_scaling_matrix_present {
        // All flat (Flat_4x4_16 / Flat_8x8_16) per default behaviour used
        // when scaling lists are not present at all.
        for i in 0..6 {
            l4[i] = flat16;
        }
        for i in 0..6 {
            l8[i] = flat64;
        }
        return ScalingLists { l4, l8 };
    }

    // Base SPS-level lists: resolved with SPS internal fallback rule
    // A (Table 7-2) when seq_scaling_matrix_present, else default.
    let mut sps4 = [[0u8; 16]; 6];
    let mut sps8 = [[0u8; 64]; 6];
    if sps.seq_scaling_matrix_present {
        // 4x4: index 0 falls back to Default_4x4_Intra if absent,
        // index1 falls back to list0, index2 to list1,
        // index3 falls back to Default_4x4_Inter, index4 to list3, index5 to list4.
        for i in 0..6 {
            if sps.scaling_4x4_present[i] {
                sps4[i] = sps.scaling_4x4[i];
            } else if i == 0 {
                sps4[i] = tables::DEFAULT_SCALING_4X4_INTRA;
            } else if i == 3 {
                sps4[i] = tables::DEFAULT_SCALING_4X4_INTER;
            } else {
                sps4[i] = sps4[i - 1];
            }
        }
        for i in 0..6 {
            if sps.scaling_8x8_present[i] {
                sps8[i] = sps.scaling_8x8[i];
            } else if i == 0 {
                sps8[i] = tables::DEFAULT_SCALING_8X8_INTRA;
            } else if i == 1 {
                sps8[i] = tables::DEFAULT_SCALING_8X8_INTER;
            } else {
                sps8[i] = sps8[i - 2];
            }
        }
    } else {
        for i in 0..6 {
            sps4[i] = flat16;
        }
        for i in 0..6 {
            sps8[i] = flat64;
        }
    }

    if !pps.pic_scaling_matrix_present {
        return ScalingLists { l4: sps4, l8: sps8 };
    }

    // PPS-level lists: fallback rule B (Table 7-2) — falls back to the
    // corresponding SPS-resolved list (if seq matrix present) or default
    // (if not), then chains intra-forward as above.
    let seq_present = sps.seq_scaling_matrix_present;
    for i in 0..6 {
        if pps.scaling_4x4_present[i] {
            l4[i] = pps.scaling_4x4[i];
        } else if i == 0 {
            l4[i] = if seq_present { sps4[0] } else { tables::DEFAULT_SCALING_4X4_INTRA };
        } else if i == 3 {
            l4[i] = if seq_present { sps4[3] } else { tables::DEFAULT_SCALING_4X4_INTER };
        } else {
            l4[i] = l4[i - 1];
        }
    }
    for i in 0..6 {
        if pps.scaling_8x8_present[i] {
            l8[i] = pps.scaling_8x8[i];
        } else if i == 0 {
            l8[i] = if seq_present { sps8[0] } else { tables::DEFAULT_SCALING_8X8_INTRA };
        } else if i == 1 {
            l8[i] = if seq_present { sps8[1] } else { tables::DEFAULT_SCALING_8X8_INTER };
        } else {
            l8[i] = l8[i - 2];
        }
    }

    ScalingLists { l4, l8 }
}

// ---------------------------------------------------------------------------
// Slice header
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SliceKind {
    P,
    B,
    I,
}

/// One ref_pic_list_modification operation (ITU-T H.264 7.3.3.1).
#[derive(Clone, Copy, Debug)]
pub enum RefListMod {
    /// modification_of_pic_nums_idc 0: abs_diff_pic_num_minus1, subtracted.
    Sub(u32),
    /// modification_of_pic_nums_idc 1: abs_diff_pic_num_minus1, added.
    Add(u32),
    /// modification_of_pic_nums_idc 2: long_term_pic_num.
    LongTerm(u32),
}

/// One memory_management_control_operation (ITU-T H.264 7.3.3.3).
#[derive(Clone, Copy, Debug)]
pub enum Mmco {
    /// 1: difference_of_pic_nums_minus1
    UnmarkShort(u32),
    /// 2: long_term_pic_num
    UnmarkLong(u32),
    /// 3: difference_of_pic_nums_minus1, long_term_frame_idx
    ShortToLong(u32, u32),
    /// 4: max_long_term_frame_idx_plus1
    MaxLongTermIdx(u32),
    /// 5
    ClearAll,
    /// 6: long_term_frame_idx
    CurrentToLong(u32),
}

/// pred_weight_table (ITU-T H.264 7.3.3.2). Entries are (weight, offset);
/// entries whose flag was 0 carry the default weight 2^denom and offset 0.
#[derive(Clone, Debug)]
pub struct PredWeightTable {
    pub luma_log2_denom: u32,
    pub chroma_log2_denom: u32,
    pub luma: [Vec<(i32, i32)>; 2],
    pub chroma: [Vec<[(i32, i32); 2]>; 2],
}

pub struct SliceHeader {
    pub field_pic: bool,
    pub bottom_field: bool,
    pub first_mb_in_slice: u32,
    pub slice_type: u32,
    pub slice_type_mod5: u32,
    pub kind: SliceKind,
    pub pps_id: u32,
    pub frame_num: u32,
    pub nal_ref_idc: u32,
    pub is_idr: bool,
    pub idr_pic_id: Option<u32>,
    pub pic_order_cnt_lsb: u32,
    pub delta_pic_order_cnt_bottom: i32,
    pub delta_pic_order_cnt: [i32; 2],
    pub redundant_pic_cnt: u32,
    pub direct_spatial_mv_pred: bool,
    pub num_ref_idx_active: [u32; 2],
    pub ref_list_mods: [Vec<RefListMod>; 2],
    pub pwt: Option<PredWeightTable>,
    pub long_term_reference_flag: bool,
    pub adaptive_marking: bool,
    pub mmcos: Vec<Mmco>,
    pub cabac_init_idc: u32,
    pub slice_qp_delta: i32,
    pub disable_deblocking_filter_idc: u32,
    pub slice_alpha_c0_offset_div2: i32,
    pub slice_beta_offset_div2: i32,
}

fn weight_entry(br: &mut BitReader) -> R<(i32, i32)> {
    let w = br.se()?;
    let o = br.se()?;
    if !(-128..=127).contains(&w) || !(-128..=127).contains(&o) {
        return Err(invalid_bitstream("pred_weight_table weight or offset out of range"));
    }
    Ok((w, o))
}

pub fn parse_slice_header(
    br: &mut BitReader,
    sps: &Sps,
    pps: &Pps,
    nal_type: u32,
    nal_ref_idc: u32,
) -> R<SliceHeader> {
    let first_mb_in_slice = br.ue()?;
    let slice_type = br.ue()?;
    if slice_type > 9 {
        return Err(invalid_bitstream("slice_type out of range"));
    }
    let slice_type_mod5 = slice_type % 5;
    let kind = match slice_type_mod5 {
        0 => SliceKind::P,
        1 => SliceKind::B,
        2 => SliceKind::I,
        // SP and SI slices exist only in the Extended profile, which the
        // capability check has already refused.
        _ => return Err(invalid_bitstream("SP/SI slice found in a Baseline/Main/High stream")),
    };
    let pps_id = br.ue()?;

    if sps.separate_colour_plane_flag {
        let _colour_plane_id = br.bits(2)?;
    }

    let frame_num_bits = sps.log2_max_frame_num_minus4 + 4;
    let frame_num = br.bits(frame_num_bits)?;

    let field_pic = !sps.frame_mbs_only_flag && br.bit()? == 1;
    let bottom_field = field_pic && br.bit()? == 1;

    let is_idr = nal_type == 5;
    let idr_pic_id = if is_idr { Some(br.ue()?) } else { None };

    let mut pic_order_cnt_lsb = 0u32;
    let mut delta_pic_order_cnt_bottom = 0i32;
    let mut delta_pic_order_cnt = [0i32; 2];
    if sps.pic_order_cnt_type == 0 {
        let poc_bits = sps.log2_max_pic_order_cnt_lsb_minus4 + 4;
        pic_order_cnt_lsb = br.bits(poc_bits)?;
        if pps.bottom_field_pic_order_in_frame_present_flag && !field_pic {
            delta_pic_order_cnt_bottom = br.se()?;
        }
    } else if sps.pic_order_cnt_type == 1 && !sps.delta_pic_order_always_zero_flag {
        delta_pic_order_cnt[0] = br.se()?;
        if pps.bottom_field_pic_order_in_frame_present_flag && !field_pic {
            delta_pic_order_cnt[1] = br.se()?;
        }
    }

    let redundant_pic_cnt = if pps.redundant_pic_cnt_present_flag {
        br.ue()?
    } else {
        0
    };

    let direct_spatial_mv_pred = if kind == SliceKind::B { br.bit()? == 1 } else { false };

    let nlists = match kind {
        SliceKind::I => 0,
        SliceKind::P => 1,
        SliceKind::B => 2,
    };

    let mut num_ref_idx_active = [0u32; 2];
    if nlists > 0 {
        let mut minus1 = [
            pps.num_ref_idx_l0_default_active_minus1,
            pps.num_ref_idx_l1_default_active_minus1,
        ];
        let num_ref_idx_active_override_flag = br.bit()? == 1;
        if num_ref_idx_active_override_flag {
            for m in minus1.iter_mut().take(nlists) {
                *m = br.ue()?;
            }
        }
        for l in 0..nlists {
            if minus1[l] > (if field_pic { 31 } else { 15 }) {
                return Err(invalid_bitstream("num_ref_idx_active_minus1 out of range"));
            }
            num_ref_idx_active[l] = minus1[l] + 1;
        }
    }

    // ref_pic_list_modification (7.3.3.1)
    let mut ref_list_mods: [Vec<RefListMod>; 2] = [Vec::new(), Vec::new()];
    for l in 0..nlists {
        let ref_pic_list_modification_flag = br.bit()? == 1;
        if !ref_pic_list_modification_flag {
            continue;
        }
        loop {
            let idc = br.ue()?;
            let op = match idc {
                0 => RefListMod::Sub(br.ue()?),
                1 => RefListMod::Add(br.ue()?),
                2 => RefListMod::LongTerm(br.ue()?),
                3 => break,
                _ => return Err(invalid_bitstream("modification_of_pic_nums_idc out of range")),
            };
            // 7.4.3.1: at most num_ref_idx_active operations per list.
            if ref_list_mods[l].len() as u32 >= num_ref_idx_active[l] {
                return Err(invalid_bitstream("too many reference list modification operations"));
            }
            ref_list_mods[l].push(op);
        }
    }

    // pred_weight_table (7.3.3.2)
    let mut pwt = None;
    if (pps.weighted_pred_flag && kind == SliceKind::P)
        || (pps.weighted_bipred_idc == 1 && kind == SliceKind::B)
    {
        let luma_log2_denom = br.ue()?;
        let chroma_log2_denom = if sps.chroma_format_idc != 0 { br.ue()? } else { 0 };
        if luma_log2_denom > 7 || chroma_log2_denom > 7 {
            return Err(invalid_bitstream("pred_weight_table log2 denominator out of range"));
        }
        let mut luma: [Vec<(i32, i32)>; 2] = [Vec::new(), Vec::new()];
        let mut chroma: [Vec<[(i32, i32); 2]>; 2] = [Vec::new(), Vec::new()];
        for l in 0..nlists {
            for _ in 0..num_ref_idx_active[l] {
                let luma_weight_flag = br.bit()? == 1;
                luma[l].push(if luma_weight_flag {
                    weight_entry(br)?
                } else {
                    (1 << luma_log2_denom, 0)
                });
                let mut c = [(1i32 << chroma_log2_denom, 0i32); 2];
                if sps.chroma_format_idc != 0 {
                    let chroma_weight_flag = br.bit()? == 1;
                    if chroma_weight_flag {
                        c[0] = weight_entry(br)?;
                        c[1] = weight_entry(br)?;
                    }
                }
                chroma[l].push(c);
            }
        }
        pwt = Some(PredWeightTable {
            luma_log2_denom,
            chroma_log2_denom,
            luma,
            chroma,
        });
    }

    // dec_ref_pic_marking (7.3.3.3) — only present when nal_ref_idc != 0.
    let mut long_term_reference_flag = false;
    let mut adaptive_marking = false;
    let mut mmcos: Vec<Mmco> = Vec::new();
    if nal_ref_idc != 0 {
        if is_idr {
            let _no_output_of_prior_pics_flag = br.bit()?;
            long_term_reference_flag = br.bit()? == 1;
        } else {
            adaptive_marking = br.bit()? == 1;
            if adaptive_marking {
                loop {
                    let op = br.ue()?;
                    let m = match op {
                        0 => break,
                        1 => Mmco::UnmarkShort(br.ue()?),
                        2 => Mmco::UnmarkLong(br.ue()?),
                        3 => {
                            let d = br.ue()?;
                            Mmco::ShortToLong(d, br.ue()?)
                        }
                        4 => Mmco::MaxLongTermIdx(br.ue()?),
                        5 => Mmco::ClearAll,
                        6 => Mmco::CurrentToLong(br.ue()?),
                        _ => {
                            return Err(invalid_bitstream(
                                "memory_management_control_operation out of range",
                            ))
                        }
                    };
                    if mmcos.len() >= 66 {
                        return Err(invalid_bitstream("too many memory management control operations"));
                    }
                    mmcos.push(m);
                }
            }
        }
    }

    let mut cabac_init_idc = 0u32;
    if pps.entropy_coding_mode_flag && kind != SliceKind::I {
        cabac_init_idc = br.ue()?;
        if cabac_init_idc > 2 {
            return Err(invalid_bitstream("cabac_init_idc out of range"));
        }
    }

    let slice_qp_delta = br.se()?;

    let mut disable_deblocking_filter_idc = 0u32;
    let mut slice_alpha_c0_offset_div2 = 0i32;
    let mut slice_beta_offset_div2 = 0i32;
    if pps.deblocking_filter_control_present_flag {
        disable_deblocking_filter_idc = br.ue()?;
        if disable_deblocking_filter_idc != 1 {
            slice_alpha_c0_offset_div2 = br.se()?;
            slice_beta_offset_div2 = br.se()?;
        }
    }

    Ok(SliceHeader {
        field_pic, bottom_field,
        first_mb_in_slice,
        slice_type,
        slice_type_mod5,
        kind,
        pps_id,
        frame_num,
        nal_ref_idc,
        is_idr,
        idr_pic_id,
        pic_order_cnt_lsb,
        delta_pic_order_cnt_bottom,
        delta_pic_order_cnt,
        redundant_pic_cnt,
        direct_spatial_mv_pred,
        num_ref_idx_active,
        ref_list_mods,
        pwt,
        long_term_reference_flag,
        adaptive_marking,
        mmcos,
        cabac_init_idc,
        slice_qp_delta,
        disable_deblocking_filter_idc,
        slice_alpha_c0_offset_div2,
        slice_beta_offset_div2,
    })
}

// ---------------------------------------------------------------------------
// Picture / macroblock state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub enum MbKind {
    INxN,
    I16,
    IPcm,
    Inter,
}

#[derive(Clone)]
pub struct MbInfo {
    pub field_mb: bool,
    pub present: bool,
    pub slice_id: u32,
    pub kind: MbKind,
    pub qp: i32,
    pub cbp: u32,
    pub use_8x8: bool,
    /// Of each 4x4 block. An 8x8 block has its mode in all four of its blocks.
    pub intra4_modes: [u8; 16],
    pub intra16_mode: u8,
    pub chroma_mode: u8,
    /// How many levels each block has: the 4x4 luma blocks in raster order (with
    /// CABAC an 8x8 block has its number in all four of its blocks), the DC
    /// block of an Intra_16x16 macroblock, the chroma AC and DC blocks. An
    /// I_PCM macroblock counts as if every block had all levels.
    pub tc_luma: [u8; 16],
    pub tc_luma_dc: u8,
    pub tc_chroma: [u8; 8],
    pub tc_chroma_dc: [u8; 2],
    /// P_Skip / B_Skip macroblock.
    pub skip: bool,
    /// B_Skip or B_Direct_16x16 macroblock (CABAC mb_type context).
    pub direct16: bool,
    /// Per 8x8 quadrant: predicted in direct mode (B_Skip, B_Direct_16x16
    /// or a B_Direct_8x8 sub-macroblock).
    pub direct: [bool; 4],
    /// Motion vectors per list and 4x4 block (raster by*4+bx), in
    /// quarter-sample units. Zero when the list is unused: the deblocking
    /// filter compares all of them.
    pub mv: [[[i16; 2]; 16]; 2],
    /// Reference index per list and 8x8 quadrant; -1 when the list is unused.
    pub ref_idx: [[i8; 4]; 2],
    /// Identity of the referenced picture per list and quadrant; -1 for none.
    pub ref_id: [[i32; 4]; 2],
    /// |mvd| per list, 4x4 block and component, clipped to 70 (CABAC context).
    pub mvd: [[[u8; 2]; 16]; 2],
}

impl Default for MbInfo {
    fn default() -> Self {
        MbInfo {
            field_mb: false,
            present: false,
            slice_id: 0,
            kind: MbKind::INxN,
            qp: 0,
            cbp: 0,
            use_8x8: false,
            intra4_modes: [0; 16],
            intra16_mode: 0,
            chroma_mode: 0,
            tc_luma: [0; 16],
            tc_luma_dc: 0,
            tc_chroma: [0; 8],
            tc_chroma_dc: [0; 2],
            skip: false,
            direct16: false,
            direct: [false; 4],
            mv: [[[0; 2]; 16]; 2],
            ref_idx: [[-1; 4]; 2],
            ref_id: [[-1; 4]; 2],
            mvd: [[[0; 2]; 16]; 2],
        }
    }
}

pub struct Picture {
    pub width_mbs: u32,
    pub height_mbs: u32,
    pub luma_w: usize,
    pub luma_h: usize,
    pub luma: Vec<u8>,
    pub cb: Vec<u8>,
    pub cr: Vec<u8>,
    pub mbs: Vec<MbInfo>,
    pool: Arc<dpb::Pool>,
}

impl Picture {
    /// Working picture for one access unit. It takes the memory of an earlier
    /// picture that is no longer needed, if there is one. That holds stale
    /// samples: every macroblock of the picture is reconstructed before
    /// anything reads them (`Task::run` refuses a picture with a macroblock
    /// missing). The macroblock array is reused the same way, with `present`
    /// cleared; each macroblock is reset when it is decoded.
    fn new(pool: &Arc<dpb::Pool>) -> Self {
        let (luma_w, luma_h) = pool.size;
        let (width_mbs, height_mbs) = (luma_w / 16, luma_h / 16);
        let new = || {
            let chroma_len = if pool.only_luma { 0 } else { luma_w / 2 * (luma_h / 2) };
            let mbs = vec![MbInfo::default(); width_mbs * height_mbs];
            dpb::Part { luma: vec![0; luma_w * luma_h], cb: vec![0; chroma_len], cr: vec![0; chroma_len], mbs }
        };
        let dpb::Part { luma, cb, cr, mut mbs } = pool.take(true).unwrap_or_else(new);
        mbs.iter_mut().for_each(|mb| mb.present = false);
        let (width_mbs, height_mbs, pool) = (width_mbs as u32, height_mbs as u32, pool.clone());
        Picture { width_mbs, height_mbs, luma_w, luma_h, luma, cb, cr, mbs, pool }
    }

    /// False in a request for the luma samples alone.
    pub fn has_chroma(&self) -> bool {
        !self.cb.is_empty()
    }

    /// Moves the content out.
    pub fn take(&mut self) -> dpb::Part {
        let [luma, cb, cr] = [&mut self.luma, &mut self.cb, &mut self.cr].map(std::mem::take);
        dpb::Part { luma, cb, cr, mbs: std::mem::take(&mut self.mbs) }
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        if !self.luma.is_empty() {
            let part = self.take();
            self.pool.give(true, part);
        }
    }
}

// ---------------------------------------------------------------------------
// Decoder (per-picture working state)
// ---------------------------------------------------------------------------

pub struct Decoder {
    pub field_mb: bool,
    pub bottom_field: bool,
    pub mbaff: bool,
    aff: Option<Box<fields::Pairs>>,
    pub pic: Picture,
    /// Hands the finished rows to later pictures. None if none refers to this one.
    publisher: Option<dpb::Publisher>,
    pub sps: Sps,
    pub pps: Pps,
    pub scale: transform::LevelScale,
    pub slice_qp: i32,
    pub slice_id: u32,
    pub prev_mb_qp_delta_nonzero: bool,
    pub slice_kind: SliceKind,
    /// Reference picture lists of the current slice (after modification).
    pub ref_lists: [Vec<Option<dpb::RefSlot>>; 2],
    pub num_ref_idx_active: [u32; 2],
    pub direct_spatial: bool,
    /// 0 = default, 1 = explicit, 2 = implicit weighted prediction.
    pub weight_mode: u8,
    pub pwt: Option<PredWeightTable>,
    pub cabac_init_idc: u32,
    /// Picture order count of the current picture (frame: min of top/bottom).
    pub cur_poc: i32,
    field_pocs: [i32;2],
    /// Deblocking parameters per slice, indexed by slice_id.
    pub slice_deblock: Vec<SliceDeblock>,
    pub deblock_above: deblock::Above,
    /// The address behind the last macroblock of the row that is being decoded.
    row_end: usize,
    /// Last macroblock address passed to `mb_xy` and its position.
    pub xy_cache: std::cell::Cell<(usize, u32, u32)>,
}

/// Deblocking controls of one slice (7.4.3).
#[derive(Clone, Copy)]
pub struct SliceDeblock {
    /// What has to be added to QP_Y for QP_C of Cb and Cr.
    pub chroma_offsets: [i32; 2],
    pub idc: u32,
    pub alpha_c0_offset: i32,
    pub beta_offset: i32,
}

/// Map a luma 4x4 block index (bitstream order, ITU-T H.264 Table 6-13)
/// to its (x, y) position in 4x4-block units inside the macroblock.
pub fn luma4_pos(idx: usize) -> (usize, usize) {
    let q = idx / 4;
    let s = idx % 4;
    ((q % 2) * 2 + (s % 2), (q / 2) * 2 + (s / 2))
}

impl Decoder {
    /// Before the first slice of a picture.
    fn new(sps: Sps, pps: Pps, pic: Picture, publisher: Option<dpb::Publisher>, poc: i32) -> Decoder {
        let width_mbs = pic.width_mbs as usize;
        Decoder {
            field_mb: false, bottom_field: false, mbaff: false, aff: None,
            deblock_above: deblock::Above::new(width_mbs),
            row_end: width_mbs,
            pic,
            publisher,
            scale: transform::LevelScale::new(&resolve_scaling_lists(&sps, &pps)),
            sps,
            pps,
            slice_qp: 0,
            slice_id: 0,
            prev_mb_qp_delta_nonzero: false,
            slice_kind: SliceKind::I,
            ref_lists: [Vec::new(), Vec::new()],
            num_ref_idx_active: [0, 0],
            direct_spatial: false,
            weight_mode: 0,
            pwt: None,
            cabac_init_idc: 0,
            cur_poc: poc,
            field_pocs: [poc;2],
            slice_deblock: Vec::new(),
            xy_cache: std::cell::Cell::new((usize::MAX, 0, 0)),
        }
    }

    /// Takes over what the header of the next slice states.
    fn begin_slice(&mut self, number: usize, sh: SliceHeader, ref_lists: [Vec<Option<dpb::RefSlot>>; 2]) {
        self.slice_qp = clamp_i32(26 + self.pps.pic_init_qp_minus26 + sh.slice_qp_delta, 0, 51);
        self.slice_id = number as u32;
        self.prev_mb_qp_delta_nonzero = false;
        self.slice_kind = sh.kind;
        self.num_ref_idx_active = sh.num_ref_idx_active;
        self.direct_spatial = sh.direct_spatial_mv_pred;
        self.weight_mode = match sh.kind {
            SliceKind::P if self.pps.weighted_pred_flag => 1,
            SliceKind::B if self.pps.weighted_bipred_idc == 1 => 1,
            SliceKind::B if self.pps.weighted_bipred_idc == 2 => 2,
            _ => 0,
        };
        self.pwt = sh.pwt;
        self.cabac_init_idc = sh.cabac_init_idc;
        self.ref_lists = ref_lists;
        self.slice_deblock.push(SliceDeblock {
            chroma_offsets: [self.pps.chroma_qp_index_offset, self.pps.second_chroma_qp_index_offset],
            idc: sh.disable_deblocking_filter_idc,
            alpha_c0_offset: sh.slice_alpha_c0_offset_div2 * 2,
            beta_offset: sh.slice_beta_offset_div2 * 2,
        });
    }

    /// Has to follow the last macroblock: the filter for the last row.
    fn end_picture(&mut self) -> R<()> {
        let (width, height) = (self.pic.width_mbs as usize, self.pic.height_mbs as usize);
        if self.row_end != (height + 1) * width {
            return Err(invalid_bitstream("picture has undecoded macroblocks"));
        }
        deblock::deblock_row(self, height - 1)
    }

    /// How the levels of a macroblock are scaled, by its QP_Y (§8.5.8).
    pub fn quantiser(&self, inter: bool, qp: i32) -> transform::Quantiser {
        let chroma = |offset: i32| tables::QP_C_MAP[(qp + offset).clamp(0, 51) as usize];
        let offsets = (self.pps.chroma_qp_index_offset, self.pps.second_chroma_qp_index_offset);
        transform::Quantiser { inter, qp: [qp, chroma(offsets.0), chroma(offsets.1)] }
    }

    pub fn mb_xy(&self, addr: usize) -> (u32, u32) {
        // Asked several times per macroblock (neighbour lookups), so the
        // last answer is kept and the division runs once per macroblock.
        let (a, x, y) = self.xy_cache.get();
        if a == addr {
            return (x, y);
        }
        let w = self.pic.width_mbs as usize;
        let r = ((addr % w) as u32, (addr / w) as u32);
        self.xy_cache.set((addr, r.0, r.1));
        r
    }

    pub fn mb_avail(&self, addr_signed: i64) -> bool {
        if addr_signed < 0 {
            return false;
        }
        let addr = addr_signed as usize;
        addr < self.pic.mbs.len() && self.pic.mbs[addr].present
    }

    /// Address of the MB at (mb_x+dx, mb_y+dy) relative to `mb_addr`,
    /// if inside the picture and already decoded (present).
    pub fn neighbour(&self, mb_addr: usize, dx: i32, dy: i32) -> Option<usize> {
        let (x, y) = self.mb_xy(mb_addr);
        let nx = x as i64 + dx as i64;
        let ny = y as i64 + dy as i64;
        if nx < 0 || ny < 0 {
            return None;
        }
        let nx = nx as u32;
        let ny = ny as u32;
        if nx >= self.pic.width_mbs || ny >= self.pic.height_mbs {
            return None;
        }
        let addr = (ny * self.pic.width_mbs + nx) as usize;
        if self.pic.mbs[addr].present {
            Some(addr)
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Staged capability check (§5.4 of the backend contract)
// ---------------------------------------------------------------------------

struct Requirements {
    profile_idc: u32,
    chroma_format_idc: u32,
    bit_depth: u32,
    width: u32,
    height: u32,
    interlaced: bool,
}

fn requirements_of(sps: &Sps) -> Requirements {
    Requirements {
        // Annex A.2.2 includes Main-compatible interlaced sequences
        // signalled as Extended. Keep the signalled profile in the SPS.
        profile_idc: if !sps.frame_mbs_only_flag && sps.profile_idc==88 && sps.constraint_set1_flag {
            77
        } else {sps.profile_idc},
        chroma_format_idc: sps.chroma_format_idc,
        bit_depth: 8 + sps.bit_depth_luma_minus8.max(sps.bit_depth_chroma_minus8),
        width: sps.frame_width(),
        height: sps.frame_height(),
        interlaced: !sps.frame_mbs_only_flag,
    }
}

fn check_capabilities(reqs: &Requirements, caps: &Capabilities) -> R<()> {
    if !caps.profiles.contains(&reqs.profile_idc) {
        return Err(crate::unsupported(
            "unsupported_profile",
            &format!("profile_idc {} is not supported", reqs.profile_idc),
        ));
    }
    if !caps.chroma_formats.contains(&reqs.chroma_format_idc) {
        return Err(crate::unsupported(
            "unsupported_chroma_format",
            &format!("chroma_format_idc {} is not supported", reqs.chroma_format_idc),
        ));
    }
    if !caps.bit_depths.contains(&reqs.bit_depth) {
        return Err(crate::unsupported(
            "unsupported_bit_depth",
            &format!("bit depth {} is not supported", reqs.bit_depth),
        ));
    }
    if reqs.width > caps.max_width || reqs.height > caps.max_height || reqs.width == 0 || reqs.height == 0 {
        return Err(crate::unsupported(
            "dimensions_exceeded",
            &format!("dimensions {}x{} exceed backend limits", reqs.width, reqs.height),
        ));
    }
    if reqs.interlaced && !caps.interlaced {
        return Err(crate::unsupported(
            "interlaced_not_supported",
            "interlaced streams are not supported",
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// NAL helpers: strip header + remove emulation prevention
// ---------------------------------------------------------------------------

fn rbsp_of_nal(nal: &[u8]) -> R<Vec<u8>> {
    if nal.is_empty() {
        return Err(invalid_bitstream("zero-length NAL unit"));
    }
    Ok(rbsp(&nal[1..]))
}

fn add_inband_params(nal: &[u8], sps_map: &mut HashMap<u32, Sps>, pps_map: &mut HashMap<u32, Pps>) -> R<()> {
    let nt = nal_type_of(nal)?;
    if nt == 7 {
        let data = rbsp_of_nal(nal)?;
        let sps = parse_sps(&data)?;
        sps_map.insert(sps.id, sps);
    } else if nt == 8 {
        let data = rbsp_of_nal(nal)?;
        let pps = parse_pps(&data, sps_map)?;
        pps_map.insert(pps.id, pps);
    }
    Ok(())
}

/// Parse just enough of a slice header to resolve first_mb/slice_type/pps_id,
/// without requiring the SPS/PPS (used only for the very first capability probe).
fn peek_pps_id(nal: &[u8]) -> R<u32> {
    let data = rbsp_of_nal(nal)?;
    let mut br = BitReader::new(&data);
    let _first_mb_in_slice = br.ue()?;
    let _slice_type = br.ue()?;
    let pps_id = br.ue()?;
    Ok(pps_id)
}

// ---------------------------------------------------------------------------
// Top-level decode()
// ---------------------------------------------------------------------------

pub fn decode(
    codec: &str,
    config: &Config,
    access_units: &[AccessUnitIn],
    timescale: u32,
    deadline_ms: Option<u64>,
) -> R<(String, Vec<DecodedFrame>)> {
    decode_with_workers(codec, config, access_units, timescale, deadline_ms, parallel::processors())
}

/// `decode` with an explicit number of threads. The response does not depend on
/// it (backend contract §8).
pub fn decode_with_workers(
    codec: &str,
    config: &Config,
    access_units: &[AccessUnitIn],
    timescale: u32,
    deadline_ms: Option<u64>,
    workers: usize,
) -> R<(String, Vec<DecodedFrame>)> {
    check_request(codec, config, access_units.is_empty(), timescale, deadline_ms)?;
    let mut sequence = Sequence::new(codec, config, false, timescale, deadline_ms)?;
    let mut frames = Vec::with_capacity(access_units.len());
    let helpers = Helpers::new(workers.saturating_sub(1));
    let units = access_units.iter().map(Ok).peekable();
    sequence.side_by_side(&helpers, units, |picture, _| picture.into_frame(), |frame| Ok(frames.push(frame)))?;
    frames.sort_by_key(|frame| (frame.pts, frame.source_index));
    Ok((sequence.caps.backend_id.to_string(), frames))
}

/// Decode the access units like [`decode`], but return only the frame of the
/// last one (`last_only`, backend contract §6.1). They are taken one after the
/// other, so that the memory does not grow with their number.
pub fn decode_last(
    codec: &str,
    config: &Config,
    access_units: impl IntoIterator<Item = R<AccessUnitIn>>,
    timescale: u32,
    deadline_ms: Option<u64>,
) -> R<(String, DecodedFrame)> {
    decode_last_with_workers(codec, config, access_units, timescale, deadline_ms, parallel::processors())
}

/// `decode_last` with an explicit number of threads.
pub fn decode_last_with_workers(
    codec: &str,
    config: &Config,
    access_units: impl IntoIterator<Item = R<AccessUnitIn>>,
    timescale: u32,
    deadline_ms: Option<u64>,
    workers: usize,
) -> R<(String, DecodedFrame)> {
    let mut access_units = access_units.into_iter().peekable();
    check_request(codec, config, access_units.peek().is_none(), timescale, deadline_ms)?;
    let mut sequence = Sequence::new(codec, config, false, timescale, deadline_ms)?;
    let mut last = None;
    let helpers = Helpers::new(workers.saturating_sub(1));
    sequence.side_by_side(&helpers, access_units, |picture, is_last| Ok(is_last.then_some(picture)), |picture| Ok(last = picture))?;
    let last = last.ok_or_else(|| backend_failure("the request has no last access unit"))?;
    Ok((sequence.caps.backend_id.to_string(), last.into_frame()?))
}

/// The sequential form of a request on several threads: this one and those that are
/// free among `helpers`. Any of them hands a frame to `finish`, and this one hands
/// the results to `sink`, in decoding order. Only a few frames exist at any time.
/// The first error ends the request.
pub(crate) fn decode_each<T: Send>(
    config: &Config,
    access_units: impl Iterator<Item = R<AccessUnitIn>>,
    timescale: u32,
    helpers: &Helpers,
    finish: impl Fn(DecodedFrame) -> R<T> + Sync,
    sink: impl FnMut(T) -> R<()>,
) -> R<()> {
    let mut access_units = access_units.peekable();
    check_request("h264", config, access_units.peek().is_none(), timescale, None)?;
    let mut sequence = Sequence::new("h264", config, false, timescale, None)?;
    sequence.side_by_side(helpers, access_units, |picture, _| finish(picture.into_frame()?), sink)
}

/// What the parameter sets of a stream state about its pictures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stated {
    pub width: u32,
    pub height: u32,
    pub color: ColorInfo,
    /// The width and the height of a sample.
    pub sample_aspect: Option<(u16, u16)>,
}

/// `None` if the sequence parameter sets do not agree. The capabilities of the
/// backend have to include every one of them.
pub fn stated(config: &Config) -> R<Option<Stated>> {
    let mut stated = Vec::new();
    for set in &config.sps {
        let sps = parse_sps(&rbsp_of_nal(set)?)?;
        check_capabilities(&requirements_of(&sps), &capabilities())?;
        let (width, height) = sps.display_size();
        stated.push(Stated { width, height, color: sps.color(), sample_aspect: sps.sample_aspect });
    }
    Ok(stated.first().copied().filter(|first| stated.iter().all(|other| other == first)))
}

/// The sequential form of a request (backend contract §6.3): the frames one
/// after the other, in decoding order. An access unit is decoded when its frame
/// is asked for, so that the memory does not grow with their number. The first
/// error is the last item.
pub struct Frames<'a, I: Iterator<Item = R<AccessUnitIn>>> {
    access_units: Peekable<I>,
    sequence: Sequence<'a>,
    has_failed: bool,
}

impl<'a, I: Iterator<Item = R<AccessUnitIn>>> Frames<'a, I> {
    pub fn new(codec: &str, config: &'a Config, access_units: I, timescale: u32, deadline_ms: Option<u64>) -> R<Self> {
        let start = Instant::now();
        let mut access_units = access_units.peekable();
        check_request(codec, config, access_units.peek().is_none(), timescale, deadline_ms)?;
        let sequence = Sequence { start, ..Sequence::new(codec, config, false, timescale, deadline_ms)? };
        Ok(Frames { access_units, sequence, has_failed: false })
    }

    pub fn backend_id(&self) -> &'static str {
        self.sequence.caps.backend_id
    }
}

impl<I: Iterator<Item = R<AccessUnitIn>>> Iterator for Frames<'_, I> {
    type Item = R<DecodedFrame>;

    fn next(&mut self) -> Option<R<DecodedFrame>> {
        if self.has_failed {
            return None;
        }
        let access_unit = self.access_units.next()?;
        let frame = access_unit.and_then(|au| self.sequence.prepare(&au, dpb::WHOLE)?.run()?.into_frame());
        self.has_failed = frame.is_err();
        Some(frame)
    }
}

/// A request in the sequential form that gets each access unit by a call. After
/// an error it must not be used any more.
struct Sequence<'a> {
    config: &'a Config,
    deadline_ms: Option<u64>,
    start: Instant,
    caps: Capabilities,
    sps_map: HashMap<u32, Sps>,
    pps_map: HashMap<u32, Pps>,
    refstate: dpb::RefState,
    only_luma: bool,
    /// Memory for pictures of the size that the last one had.
    pool: Option<Arc<dpb::Pool>>,
    /// The number of the next access unit.
    next_unit: u32,
    /// That of the next coded picture. Two fields are two of them.
    next: u32,
}

/// A request in the sequential form for the luma samples alone. It gets each
/// access unit by a call, so that the caller can choose it when it has seen the
/// pictures in front (backend contract §6.3). After an error it must not be used
/// any more. The errors are those of a request for whole frames.
pub struct LumaSequence<'a>(Sequence<'a>);

/// The luma samples of a picture, where the decoder has written them. The row
/// `y` begins at `y * stride` and has `width` samples.
pub struct Luma<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub width: u32,
    pub height: u32,
    pub full_range: bool,
}

impl<'a> LumaSequence<'a> {
    pub fn new(codec: &str, config: &'a Config, timescale: u32, deadline_ms: Option<u64>) -> R<Self> {
        Ok(LumaSequence(Sequence::new(codec, config, true, timescale, deadline_ms)?))
    }

    /// Decodes the next access unit and passes the luma samples of its frame to
    /// `look`, without a copy of them.
    pub fn next<T>(&mut self, access_unit: &AccessUnitIn, look: impl FnOnce(&Luma) -> T) -> R<T> {
        self.prepare(access_unit, true, false)?.look(look)
    }

    /// Reads the headers of the next access unit. The picture can then be decoded
    /// on any thread, while this one goes on to the next. If later pictures do not
    /// need it, it leaves no trace, so that it can as well be left out (backend
    /// contract §7.7). `is_shared` says whether other threads decode pictures at
    /// the same time.
    pub fn prepare(&mut self, access_unit: &AccessUnitIn, is_needed: bool, is_shared: bool) -> R<LumaTask> {
        let numbers = self.0.refstate.numbers();
        let task = self.0.prepare(access_unit, if is_shared { dpb::PARTS } else { dpb::WHOLE });
        if !is_needed {
            self.0.refstate.set_numbers(numbers);
        }
        task.map(LumaTask)
    }
}

/// A picture of a [`LumaSequence`] whose headers have been read. If it is dropped
/// instead of decoded, the pictures that refer to it fail.
pub struct LumaTask(Task);

impl LumaTask {
    /// Decodes the picture and passes the luma samples of its frame to `look`,
    /// without a copy of them.
    pub fn look<T>(self, look: impl FnOnce(&Luma) -> T) -> R<T> {
        let picture = self.0.run()?;
        let (frame, crop) = (&picture.frame, &picture.crop);
        Ok(look(&Luma {
            data: &picture.samples.planes()?[0][crop.top * crop.src_w + crop.left..],
            stride: crop.src_w,
            width: frame.width,
            height: frame.height,
            full_range: frame.color.full_range,
        }))
    }
}

impl<'a> Sequence<'a> {
    fn new(codec: &str, config: &'a Config, only_luma: bool, timescale: u32, deadline_ms: Option<u64>) -> R<Self> {
        let start = Instant::now();
        check_request(codec, config, false, timescale, deadline_ms)?;
        let (sps_map, pps_map) = parameter_sets(config)?;
        let (caps, refstate) = (capabilities(), dpb::RefState::new());
        Ok(Sequence { config, deadline_ms, start, caps, sps_map, pps_map, refstate, only_luma, pool: None, next_unit: 0, next: 0 })
    }

    /// Decodes access units on this thread and on those that are free among
    /// `helpers`. `sink` gets what `finish` makes of their pictures, in decoding
    /// order and on this thread. `finish` also learns whether a picture is the last
    /// one. The pictures and the error do not depend on the number of threads
    /// (backend contract §8).
    ///
    /// This thread reads the headers in decoding order. They alone decide which
    /// pictures the later ones refer to. The macroblocks are decoded side by
    /// side: what a picture needs of another one, it waits for.
    fn side_by_side<A: Borrow<AccessUnitIn>, T: Send>(
        &mut self,
        helpers: &Helpers,
        mut access_units: Peekable<impl Iterator<Item = R<A>>>,
        finish: impl Fn(Decoded, bool) -> R<T> + Sync,
        mut sink: impl FnMut(T) -> R<()>,
    ) -> R<()> {
        let job = |(task, is_last): (Task, bool)| finish(task.run()?, is_last);
        parallel::in_order(helpers, job, |result| result.and_then(&mut sink), |push, is_shared| {
            while let Some(access_unit) = access_units.next() {
                // No picture refers to the last one.
                let is_last = access_units.peek().is_none();
                let division = if is_shared() && !is_last { dpb::PARTS } else { dpb::WHOLE };
                push((self.prepare(access_unit?.borrow(), division)?, is_last), 0)?;
            }
            Ok(())
        })
    }

    /// Reads the headers of the next access unit, and updates the reference
    /// state. The task can be run at any time and on any thread, but later
    /// pictures may wait for it.
    fn prepare(&mut self, au: &AccessUnitIn, division: dpb::Division) -> R<Task> {
        let nals = split_nals(&au.data, self.config.nal_length_size)?;
        let (first, second) = nals.split_at(fields::second_field(&nals, &mut self.sps_map, &mut self.pps_map)?);
        let mut task = self.prepare_picture(first, au.pts, division)?;
        task.source_index = self.next_unit;
        self.next_unit += 1;
        if task.is_field() {
            if second.is_empty() {
                let message = "the access unit has one field of a picture, and the other one is missing";
                return Err(crate::unsupported("interlaced_not_supported", message));
            }
            let second = self.prepare_picture(second, au.pts, division)?;
            task.check_field(&second)?;
            task.second = Some(Box::new(second));
        }
        Ok(task)
    }

    /// The same for the NAL units of a single frame or field.
    fn prepare_picture(&mut self, nals: &[&[u8]], pts: i64, division: dpb::Division) -> R<Task> {
        let number = self.next;
        if number == 0 {
            check_first_picture(nals, &mut self.sps_map, &mut self.pps_map, &self.caps)?;
        }
        check_deadline(self.start, self.deadline_ms)?;
        let all = nals;
        let nals = slices_of(nals, number == 0, &mut self.sps_map, &mut self.pps_map)?;
        let (sps_map, pps_map, refstate) = (&self.sps_map, &self.pps_map, &mut self.refstate);
        let parameters = |slice: &[u8]| {
            let mut br = BitReader::new(slice);
            let (_first_mb, _slice_type) = (br.ue()?, br.ue()?);
            let pps = pps_map.get(&br.ue()?).ok_or_else(|| invalid_bitstream("slice references a missing PPS"))?;
            let sps = sps_map.get(&pps.sps_id).ok_or_else(|| invalid_bitstream("PPS references a missing SPS"))?;
            R::Ok((sps, pps))
        };

        let mut picture_sps = None;
        let mut start: Option<dpb::PicStart> = None;
        let mut slices: Vec<Slice> = Vec::with_capacity(nals.len());
        for nal in nals {
            let data = rbsp_of_nal(nal)?;
            let (sps, pps) = parameters(&data)?;
            match &picture_sps {
                None => {
                    check_capabilities(&requirements_of(sps), &self.caps)?;
                    picture_sps = Some(sps);
                }
                Some(first) if sps.id != first.id => {
                    return Err(invalid_bitstream("SPS change within a picture is not supported"));
                }
                Some(_) => {}
            }
            if pps.num_slice_groups_minus1 > 0 {
                return Err(crate::unsupported("unsupported_element", "H.264 FMO in PPS (num_slice_groups_minus1 > 0)"));
            }
            let mut br = BitReader::new(&data);
            let header = parse_slice_header(&mut br, sps, pps, nal_type_of(nal)?, nal_ref_idc_of(nal))?;
            let position = br.pos_bits();
            // The slices of a redundant coded picture are a second, often coarser
            // version of a picture, for receivers that lost slices of the first
            // one. All of those are here, so it has no use (§7.4.3).
            let first = slices.first().map(|slice| &slice.header);
            if header.redundant_pic_cnt > 0 && first.is_some() {
                continue;
            }
            if header.is_idr && header.kind != SliceKind::I {
                return Err(invalid_bitstream("non-I slice_type found in IDR access unit"));
            }
            // Picture-level derivations happen once, from the first slice; the
            // other slices of the picture must agree with it (7.4.1.2.4).
            if let Some(f) = first {
                if header.field_pic != f.field_pic || header.bottom_field != f.bottom_field
                    || header.frame_num != f.frame_num
                    || (header.nal_ref_idc == 0) != (f.nal_ref_idc == 0)
                    || header.idr_pic_id != f.idr_pic_id
                    || header.pic_order_cnt_lsb != f.pic_order_cnt_lsb
                    || header.delta_pic_order_cnt_bottom != f.delta_pic_order_cnt_bottom
                    || header.delta_pic_order_cnt != f.delta_pic_order_cnt
                {
                    return Err(invalid_bitstream("slices of one access unit belong to different pictures"));
                }
            } else if header.first_mb_in_slice != 0 || header.redundant_pic_cnt != 0 {
                return Err(invalid_bitstream("first slice of a picture must start at MB 0"));
            }
            let poc = match &start {
                Some(start) => start.poc(),
                None => start.insert(refstate.begin_picture(sps, &header)?).poc(),
            };
            let ref_lists = refstate.build_ref_lists(sps, &header, poc)?;
            slices.push(Slice { data, position, header, end_mb: 0, pps: pps.clone(), ref_lists });
        }

        let missing = || backend_failure("picture without a slice header");
        let (start, sps) = (start.ok_or_else(missing)?, picture_sps.ok_or_else(missing)?.clone());
        let field = slices.first().ok_or_else(missing)?.header.field_pic;
        let mbaff = !field && sps.mb_adaptive_frame_field_flag;
        // A frame that is coded as a whole can have lines of two moments as well. Either the
        // order of its fields says so, or the timing message (D.2.3, table D-1 and note 6).
        let has_field_order = || start.top != start.bottom || sps.pic_struct_at.and_then(|at| pic_struct(all, at)).is_some_and(|s| matches!(s, 3..=6));
        let is_interlaced = field || mbaff || !sps.frame_mbs_only_flag && has_field_order();
        let size = (sps.frame_width() as usize, (sps.frame_height() as usize) >> field as usize);
        // Each slice ends where the next one begins.
        let mut end_mb = size.0 / 16 * (size.1 / 16) / (1 + mbaff as usize);
        for slice in slices.iter_mut().rev() {
            let start_mb = slice.header.first_mb_in_slice as usize;
            if start_mb >= end_mb {
                return Err(invalid_bitstream("slice macroblock range out of bounds"));
            }
            slice.end_mb = std::mem::replace(&mut end_mb, start_mb);
        }
        let pool = match self.pool.take().filter(|pool| pool.size == size) {
            Some(pool) => pool,
            None => Arc::new(dpb::Pool::new(size, self.only_luma)),
        };
        self.pool = Some(pool.clone());
        // Later pictures can refer to it from here on. Its samples do not
        // change any more when it hands them over.
        let header = &slices.first().ok_or_else(missing)?.header;
        let (stored, publisher) = if header.nal_ref_idc != 0 {
            Some(dpb::RefPic::for_picture(number as i32, &start, header, division, &pool)?).unzip()
        } else {
            (None, None)
        };
        refstate.end_picture(&sps, header, &start, stored)?;
        self.next += 1;
        let deadline = (self.start, self.deadline_ms);
        let field_pocs = start.field_pocs();
        Ok(Task { source_index: number, pts, sps, poc: start.poc(), field_pocs, is_interlaced, slices, second: None, publisher, pool, deadline })
    }
}

/// The fields of a request that do not depend on the content of its access
/// units. The timescale only takes part here.
fn check_request(codec: &str, config: &Config, is_empty: bool, timescale: u32, deadline_ms: Option<u64>) -> R<()> {
    if codec != "h264" {
        return Err(crate::unsupported("unsupported_codec", &format!("codec '{}' is not supported", codec)));
    }
    if is_empty {
        return Err(invalid_request("access_units must not be empty"));
    }
    if timescale == 0 {
        return Err(invalid_request("timescale must not be zero"));
    }
    if config.sps.is_empty() || config.pps.is_empty() {
        return Err(invalid_request("config.sps/config.pps must not be empty"));
    }
    if !matches!(config.nal_length_size, 1 | 2 | 4) {
        return Err(invalid_request("nal_length_size must be 1, 2 or 4"));
    }
    if let Some(0) = deadline_ms {
        return Err(timeout("deadline already exceeded"));
    }
    Ok(())
}

/// The parameter sets of the configuration record.
fn parameter_sets(config: &Config) -> R<(HashMap<u32, Sps>, HashMap<u32, Pps>)> {
    let mut sps_map: HashMap<u32, Sps> = HashMap::new();
    let mut pps_map: HashMap<u32, Pps> = HashMap::new();

    for raw in &config.sps {
        if raw.is_empty() {
            return Err(invalid_bitstream("zero-length SPS NAL"));
        }
        let data = rbsp(&raw[1..]);
        let sps = parse_sps(&data)?;
        sps_map.insert(sps.id, sps);
    }
    for raw in &config.pps {
        if raw.is_empty() {
            return Err(invalid_bitstream("zero-length PPS NAL"));
        }
        let data = rbsp(&raw[1..]);
        let pps = parse_pps(&data, &sps_map)?;
        pps_map.insert(pps.id, pps);
    }
    Ok((sps_map, pps_map))
}

/// Check that the backend can decode the first picture of a request. The
/// parameter sets in front of it are added to the maps.
fn check_first_picture(
    nals: &[&[u8]],
    sps_map: &mut HashMap<u32, Sps>,
    pps_map: &mut HashMap<u32, Pps>,
    caps: &Capabilities,
) -> R<()> {
    let mut found: Option<u32> = None; // pps_id
    for nal in nals {
        let nt = nal_type_of(nal)?;
        if nt == 7 || nt == 8 {
            add_inband_params(nal, sps_map, pps_map)?;
            continue;
        }
        if nt == 1 || nt == 5 {
            found = Some(peek_pps_id(nal)?);
            break;
        }
    }
    let pps_id = found.ok_or_else(|| invalid_bitstream("first access unit contains no slice NAL"))?;
    let pps = pps_map.get(&pps_id).ok_or_else(|| invalid_bitstream("slice references a missing PPS"))?;
    let sps = sps_map.get(&pps.sps_id).ok_or_else(|| invalid_bitstream("PPS references a missing SPS"))?;
    check_capabilities(&requirements_of(sps), caps)
}

/// The check of the deadline at an access unit boundary (backend contract §10).
fn check_deadline(start: Instant, deadline_ms: Option<u64>) -> R<()> {
    match deadline_ms {
        Some(ms) if start.elapsed() >= std::time::Duration::from_millis(ms) => Err(timeout("decode deadline exceeded")),
        _ => Ok(()),
    }
}

/// The slices of a picture, after the parameter sets in front of them have been
/// added to the maps.
fn slices_of<'a>(
    nals: &[&'a [u8]],
    is_first: bool,
    sps_map: &mut HashMap<u32, Sps>,
    pps_map: &mut HashMap<u32, Pps>,
) -> R<Vec<&'a [u8]>> {
    // register in-band parameter sets first
    for nal in nals {
        let nt = nal_type_of(nal)?;
        if nt == 7 || nt == 8 {
            add_inband_params(nal, sps_map, pps_map)?;
        }
    }

    // collect slice NALs, verify presence
    let mut slice_nals: Vec<&'a [u8]> = Vec::new();
    let mut any_idr = false;
    let mut any_non_idr = false;
    for nal in nals {
        let nt = nal_type_of(nal)?;
        if nt == 1 || nt == 5 {
            if nt == 5 {
                any_idr = true;
            } else {
                any_non_idr = true;
            }
            slice_nals.push(nal);
        }
    }
    if slice_nals.is_empty() {
        return Err(invalid_bitstream("access unit contains no slice NAL"));
    }
    if any_idr && any_non_idr {
        return Err(invalid_bitstream("access unit mixes IDR and non-IDR slice NAL units"));
    }
    if is_first && any_non_idr {
        // Decoding starts from an empty reference state, so the first
        // access unit has to be an IDR picture (backend contract 7.7).
        return Err(crate::unsupported(
            "non_idr_start_not_supported",
            "the first access unit is not an IDR picture; decoding must start at an IDR access unit",
        ));
    }
    Ok(slice_nals)
}

// ---------------------------------------------------------------------------
// Picture decoding orchestration
// ---------------------------------------------------------------------------

/// A slice whose header has been read.
struct Slice {
    data: Vec<u8>,
    /// Where its macroblocks begin, in bits.
    position: usize,
    header: SliceHeader,
    /// The address behind its last macroblock.
    end_mb: usize,
    pps: Pps,
    ref_lists: [Vec<Option<dpb::RefSlot>>; 2],
}

/// A picture whose headers have been read. What is left are the macroblocks.
struct Task {
    source_index: u32,
    pts: i64,
    sps: Sps,
    poc: i32,
    field_pocs: [i32;2],
    is_interlaced: bool,
    slices: Vec<Slice>,
    /// The other field, if this is one.
    second: Option<Box<Task>>,
    /// None if no picture can refer to this one.
    publisher: Option<dpb::Publisher>,
    pool: Arc<dpb::Pool>,
    /// When the request began, and how long it may take.
    deadline: (Instant, Option<u64>),
}

impl Task {
    /// Decodes the macroblocks. Waits for the parts of other pictures to which
    /// they refer, if those are still being decoded.
    ///
    /// The samples stay where they are. The caller copies the display area,
    /// looks at it, or does without it.
    fn run(mut self) -> R<Decoded> {
        match self.second.take() {
            Some(second) => self.run_fields(*second),
            None => self.run_picture(),
        }
    }

    fn run_picture(self) -> R<Decoded> {
        let Task { source_index, pts, sps, poc, field_pocs, is_interlaced, slices, publisher, pool, deadline, .. } = self;
        // Its headers may have been read long before.
        check_deadline(deadline.0, deadline.1)?;
        let Some(Slice { pps, header: SliceHeader { is_idr, .. }, .. }) = slices.first() else {
            return Err(backend_failure("picture without a slice header"));
        };
        let (random_access, pps) = (*is_idr, pps.clone());
        let field = slices[0].header.field_pic;
        let bottom = slices[0].header.bottom_field;
        let mbaff = sps.mb_adaptive_frame_field_flag && !field;
        let mut dec = Decoder::new(sps, pps, Picture::new(&pool), publisher, poc);

        dec.field_pocs = field_pocs;
        dec.field_mb = field;
        dec.bottom_field = bottom;
        if mbaff { fields::start(&mut dec); }
        for (idx, slice) in slices.into_iter().enumerate() {
            let Slice { data, position, header: sh, end_mb, pps, ref_lists } = slice;
            if idx > 0 {
                dec.scale = transform::LevelScale::new(&resolve_scaling_lists(&dec.sps, &pps));
            }
            dec.pps = pps;
            let first_mb = sh.first_mb_in_slice as usize;
            dec.begin_slice(idx, sh, ref_lists);
            let mut br = BitReader { data: &data, pos: position };
            if mbaff { fields::decode(&mut dec, &mut br, first_mb, end_mb)?; }
            else { decode_slice(&mut dec, &mut br, first_mb, end_mb)?; }
        }
        if mbaff { fields::finish(&mut dec)?; } else { dec.end_picture()?; }

        let Decoder { sps, pic, publisher, .. } = dec;
        let (width, height) = sps.display_size();
        let height = height >> field as u32;
        let mut crop = CropRect::of(&sps, pic.luma_w, width, height);
        crop.top >>= field as usize;
        let samples = match publisher {
            Some(publisher) => publisher.finish(pic),
            None => dpb::Samples::Own(pic),
        };
        let color = sps.color();
        let planes = [(); 3].map(|_| Plane { data: Vec::new(), stride: 0 });
        let sample_aspect = sps.sample_aspect;
        let frame =
            DecodedFrame { source_index, pts, random_access, width, height, planes, alpha: None, places: (2, 2), color, sample_aspect, is_interlaced };
        Ok(Decoded { frame, crop, samples })
    }
}

/// A decoded picture whose samples lie where the decoder has written them.
struct Decoded {
    /// Its frame, with empty planes.
    frame: DecodedFrame,
    /// The display area.
    crop: CropRect,
    samples: dpb::Samples,
}

impl Decoded {
    /// The frame with a copy of the display area.
    fn into_frame(self) -> R<DecodedFrame> {
        let [luma, cb, cr] = self.samples.planes()?;
        let planes = self.crop.copy_planes(luma, cb, cr);
        Ok(DecodedFrame { planes, ..self.frame })
    }
}

/// Store the samples of an I_PCM macroblock: luma, Cb and Cr, row by row.
fn store_pcm(dec: &mut Decoder, mb_addr: usize, samples: &[u8], qp: i32) {
    let (x, y) = dec.mb_xy(mb_addr);
    let (x, y, stride) = (x as usize, y as usize, dec.pic.luma_w);
    let (luma, chroma) = samples.split_at(256);
    for (r, row) in luma.chunks_exact(16).enumerate() {
        let at = (y * 16 + r) * stride + x * 16;
        dec.pic.luma[at..at + 16].copy_from_slice(row);
    }
    let planes = [&mut dec.pic.cb, &mut dec.pic.cr].into_iter().filter(|plane| !plane.is_empty());
    for (plane, samples) in planes.zip(chroma.chunks_exact(64)) {
        for (r, row) in samples.chunks_exact(8).enumerate() {
            let at = (y * 8 + r) * (stride / 2) + x * 8;
            plane[at..at + 8].copy_from_slice(row);
        }
    }
    dec.pic.mbs[mb_addr] = MbInfo {
        present: true,
        slice_id: dec.slice_id,
        kind: MbKind::IPcm,
        qp,
        cbp: 0x2f,
        tc_luma: [16; 16],
        tc_luma_dc: 16,
        tc_chroma: [16; 8],
        tc_chroma_dc: [4; 2],
        ..Default::default()
    };
    dec.prev_mb_qp_delta_nonzero = false;
}

/// QP_Y of the previous macroblock in decoding order within the slice,
/// or the slice QP at the start of a slice (7.4.5: QP_Y,PRED).
pub fn qp_pred(dec: &Decoder, mb_addr: usize) -> i32 {
    if dec.mbaff { return dec.slice_qp; }
    if mb_addr > 0 {
        let prev = &dec.pic.mbs[mb_addr - 1];
        if prev.present && prev.slice_id == dec.slice_id {
            return prev.qp;
        }
    }
    dec.slice_qp
}

/// Decode a P_Skip / B_Skip macroblock: no syntax beyond the skip
/// indication, motion inferred (8.4.1.1 / 8.4.1.2), no residual.
fn decode_skip_mb(dec: &mut Decoder, mb_addr: usize) -> R<()> {
    let qp = qp_pred(dec, mb_addr);
    let is_b = dec.slice_kind == SliceKind::B;
    {
        let m = &mut dec.pic.mbs[mb_addr];
        *m = MbInfo::default();
        m.slice_id = dec.slice_id;
        m.kind = MbKind::Inter;
        m.skip = true;
        m.direct16 = is_b;
        m.qp = qp;
    }
    let mut im = inter::InterMb::new();
    if is_b {
        im.direct16 = true;
    } else {
        im.pskip = true;
    }
    inter::derive_motion(dec, mb_addr, &im)?;
    dec.pic.mbs[mb_addr].present = true;
    dec.prev_mb_qp_delta_nonzero = false;
    inter::predict_mb(dec, mb_addr)
}

fn clamp_i32(v: i32, lo: i32, hi: i32) -> i32 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// Has to follow each macroblock. Behind the last one of a row, the filter goes
/// on to the row above, which nothing uses any more as it was before.
fn end_mb(dec: &mut Decoder, mb_addr: usize) -> R<()> {
    if dec.field_mb {dec.pic.mbs[mb_addr].field_mb=true;}
    if mb_addr + 1 < dec.row_end {
        return Ok(());
    }
    let width = dec.pic.width_mbs as usize;
    let row = dec.row_end / width - 1;
    dec.row_end += width;
    if row > 0 {
        deblock::deblock_row(dec, row - 1)?;
        if let Some(publisher) = &mut dec.publisher {
            publisher.publish(&dec.pic, 16 * row - 3);
        }
    }
    Ok(())
}

const SLICE_END: &str = "a slice does not end where the next one begins";

/// Decode entropy + reconstruct for macroblocks [start_mb, end_mb) of the
/// current slice. Slice boundaries are delimited by the next slice's
/// first_mb_in_slice (or the picture size for the last slice); this is
/// exact for conformant bitstreams produced by standard encoders.
fn decode_slice(dec: &mut Decoder, br: &mut BitReader, start_mb: usize, end_mb: usize) -> R<()> {
    let mut coeffs = transform::Coefficients::new();
    let begin = |dec: &mut Decoder, mb_addr: usize| {
        if std::mem::take(&mut dec.pic.mbs[mb_addr]).present {
            return Err(invalid_bitstream("macroblock decoded twice"));
        }
        Ok(())
    };
    if dec.pps.entropy_coding_mode_flag {
        br.align_to_byte();
        let byte_pos = br.pos_bits() / 8;
        let mut engine = cabac::CabacEngine::new(br.data, byte_pos, dec.slice_qp, dec.slice_kind, dec.cabac_init_idc)?;
        for mb_addr in start_mb..end_mb {
            begin(dec, mb_addr)?;
            // In P and B slices mb_skip_flag precedes every macroblock.
            if dec.slice_kind != SliceKind::I && cabac::decode_skip_flag(dec, &mut engine, mb_addr) {
                decode_skip_mb(dec, mb_addr)?;
            } else {
                cabac::decode_mb_cabac(dec, &mut engine, mb_addr, &mut coeffs)?;
                pred::reconstruct_mb(dec, mb_addr, &mut coeffs)?;
            }
            self::end_mb(dec, mb_addr)?;
            // end_of_slice_flag follows every macroblock, skipped or not.
            if engine.decode_terminate() != (mb_addr + 1 == end_mb) {
                return Err(invalid_bitstream(SLICE_END));
            }
        }
        return Ok(());
    }
    let mut mb_addr = start_mb;
    while mb_addr < end_mb {
        if dec.slice_kind != SliceKind::I {
            // In P and B slices mb_skip_run precedes every coded macroblock.
            let run = br.ue()? as usize;
            if run > end_mb - mb_addr {
                return Err(invalid_bitstream("mb_skip_run exceeds the slice"));
            }
            for _ in 0..run {
                begin(dec, mb_addr)?;
                decode_skip_mb(dec, mb_addr)?;
                self::end_mb(dec, mb_addr)?;
                mb_addr += 1;
            }
            if mb_addr == end_mb {
                break;
            }
            if !more_rbsp_data(br) {
                return Err(invalid_bitstream("slice data ends before its last macroblock"));
            }
        }
        begin(dec, mb_addr)?;
        cavlc::decode_mb_cavlc(dec, br, mb_addr, &mut coeffs)?;
        pred::reconstruct_mb(dec, mb_addr, &mut coeffs)?;
        self::end_mb(dec, mb_addr)?;
        mb_addr += 1;
    }
    if more_rbsp_data(br) {
        return Err(invalid_bitstream(SLICE_END));
    }
    Ok(())
}

/// Display area of a coded picture: where it starts in the coded planes
/// and how large it is, for luma and (4:2:0) chroma.
struct CropRect {
    src_w: usize,
    left: usize,
    top: usize,
    w: usize,
    h: usize,
}

impl CropRect {
    fn of(sps: &Sps, luma_w: usize, disp_w: u32, disp_h: u32) -> Self {
        let (sub_w, sub_h) = if sps.chroma_format_idc == 1 {
            (2u32, 2u32 * (2 - sps.frame_mbs_only_flag as u32))
        } else {
            (1, 1)
        };
        CropRect {
            src_w: luma_w,
            left: (sps.crop_left * sub_w) as usize,
            top: (sps.crop_top * sub_h) as usize,
            w: disp_w as usize,
            h: disp_h as usize,
        }
    }

    fn chroma(&self) -> CropRect {
        CropRect { src_w: self.src_w / 2, left: self.left / 2, top: self.top / 2, w: self.w / 2, h: self.h / 2 }
    }

    /// The display area of `src` as a new, tightly packed plane.
    fn copy(&self, src: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.w * self.h);
        if self.left == 0 && self.src_w == self.w {
            let start = self.top * self.src_w;
            out.extend_from_slice(&src[start..start + self.w * self.h]);
        } else {
            for row in 0..self.h {
                let start = (row + self.top) * self.src_w + self.left;
                out.extend_from_slice(&src[start..start + self.w]);
            }
        }
        out
    }

    fn copy_planes(&self, luma: &[u8], cb: &[u8], cr: &[u8]) -> [Plane; 3] {
        let c = self.chroma();
        [
            Plane { data: self.copy(luma), stride: self.w as u32 },
            Plane { data: c.copy(cb), stride: c.w as u32 },
            Plane { data: c.copy(cr), stride: c.w as u32 },
        ]
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// MSB-first bit writer for the hand-built stream below.
    struct Bits {
        bytes: Vec<u8>,
        used: u32,
    }

    impl Bits {
        fn new() -> Bits {
            Bits { bytes: Vec::new(), used: 0 }
        }
        fn put(&mut self, value: u32, n: u32) {
            for i in (0..n).rev() {
                if self.used % 8 == 0 {
                    self.bytes.push(0);
                }
                let bit = ((value >> i) & 1) as u8;
                let last = self.bytes.len() - 1;
                self.bytes[last] |= bit << (7 - self.used % 8);
                self.used += 1;
            }
        }
        fn ue(&mut self, v: u32) {
            let code = v + 1;
            let len = 32 - code.leading_zeros();
            self.put(0, len - 1);
            self.put(code, len);
        }
        fn align(&mut self) {
            while self.used % 8 != 0 {
                self.put(0, 1);
            }
        }
        fn trailing(&mut self) {
            self.put(1, 1);
            self.align();
        }
    }

    /// NAL unit from a header byte and an RBSP, with emulation prevention.
    fn nal(header: u8, rbsp: &[u8]) -> Vec<u8> {
        let mut out = vec![header];
        let mut zeros = 0;
        for &b in rbsp {
            if zeros >= 2 && b <= 3 {
                out.push(3);
                zeros = 0;
            }
            out.push(b);
            zeros = if b == 0 { zeros + 1 } else { 0 };
        }
        out
    }

    /// Some programs leave start codes within the length of a unit.
    #[test]
    fn what_follows_a_start_code_within_a_unit() {
        let split = |unit: &[u8]| {
            let data = [&(unit.len() as u32).to_be_bytes(), unit].concat();
            split_nals(&data, 4).map(|units| units.into_iter().map(<[u8]>::to_vec).collect::<Vec<_>>()).map_err(|e| e.code)
        };
        // An end of sequence behind a picture, as in a real file, and more of the kind.
        for rest in [&[0, 0, 0, 1, 10][..], &[0, 0, 1, 10], &[0, 0, 1, 10, 0, 0, 0, 1, 11], &[0, 0, 0, 0, 1, 6, 5, 1, 9]] {
            assert_eq!(split(&[&[0x41, 9, 0xC0], rest].concat()), Ok(vec![vec![0x41, 9, 0xC0]]));
        }
        // Something that counts, or nothing.
        for rest in [&[0, 0, 1, 0x41, 7][..], &[0, 0, 0, 1, 0x68, 7], &[0, 0, 1, 10, 0, 0, 1, 0x65, 7], &[0, 0, 1], &[0, 0, 1, 10, 0, 0, 1]] {
            assert_eq!(split(&[&[0x01, 9, 0xC0], rest].concat()), Err("invalid_bitstream".into()));
        }
        // An SEI whose bytes are not masked is as good as one whose bytes are.
        for whole in [&[6, 5, 0, 0, 1, 0x67, 1][..], &[6, 0, 0, 1], &[0x41], &[0x41, 0, 1, 0, 1, 1], &[0x41, 0, 0, 3, 1], &[0x41, 0, 0]] {
            assert_eq!(split(whole), Ok(vec![whole.to_vec()]));
        }
        // Wherever it stands, and whatever is in front of it.
        for before in 0..3u32.pow(7) {
            let front: Vec<u8> = (0..7).map(|i| (before / 3u32.pow(i) % 3) as u8).collect();
            let expected = front.windows(3).position(|bytes| bytes == [0, 0, 1]);
            assert_eq!(start_code(&front), expected, "{front:?}");
        }
    }

    /// Baseline profile, one macroblock (16x16), picture order count type 2.
    fn tiny_sps() -> Vec<u8> {
        narrow_sps(1)
    }

    /// The same with several macroblocks one above the other.
    fn narrow_sps(height_mbs: u32) -> Vec<u8> {
        sized_sps(1, height_mbs, None)
    }

    /// The same with several macroblocks in both directions, and with cropping at the
    /// left, the right, the top and the bottom.
    fn sized_sps(width_mbs: u32, height_mbs: u32, cropping: Option<[u32; 4]>) -> Vec<u8> {
        let mut b = Bits::new();
        b.put(66, 8); // profile_idc
        b.put(0b1100_0000, 8); // constraint_set0_flag, constraint_set1_flag
        b.put(10, 8); // level_idc
        b.ue(0); // seq_parameter_set_id
        b.ue(0); // log2_max_frame_num_minus4
        b.ue(2); // pic_order_cnt_type
        b.ue(1); // max_num_ref_frames
        b.put(0, 1); // gaps_in_frame_num_value_allowed_flag
        b.ue(width_mbs - 1); // pic_width_in_mbs_minus1
        b.ue(height_mbs - 1); // pic_height_in_map_units_minus1
        b.put(1, 1); // frame_mbs_only_flag
        b.put(1, 1); // direct_8x8_inference_flag
        b.put(cropping.is_some() as u32, 1); // frame_cropping_flag
        cropping.iter().flatten().for_each(|&distance| b.ue(distance));
        b.put(0, 1); // vui_parameters_present_flag
        b.trailing();
        nal(0x67, &b.bytes)
    }

    fn tiny_pps() -> Vec<u8> {
        let mut b = Bits::new();
        b.ue(0); // pic_parameter_set_id
        b.ue(0); // seq_parameter_set_id
        b.put(0, 1); // entropy_coding_mode_flag
        b.put(0, 1); // bottom_field_pic_order_in_frame_present_flag
        b.ue(0); // num_slice_groups_minus1
        b.ue(0); // num_ref_idx_l0_default_active_minus1
        b.ue(0); // num_ref_idx_l1_default_active_minus1
        b.put(0, 1); // weighted_pred_flag
        b.put(0, 2); // weighted_bipred_idc
        b.ue(0); // pic_init_qp_minus26 (se: 0)
        b.ue(0); // pic_init_qs_minus26 (se: 0)
        b.ue(0); // chroma_qp_index_offset (se: 0)
        b.put(0, 1); // deblocking_filter_control_present_flag
        b.put(0, 1); // constrained_intra_pred_flag
        b.put(0, 1); // redundant_pic_cnt_present_flag
        b.trailing();
        nal(0x68, &b.bytes)
    }

    /// Sample `i` of the I_PCM macroblock of picture `picture`: never 0,
    /// different from picture to picture.
    fn pcm_sample(picture: usize, i: usize) -> u8 {
        (1 + (picture * 37 + i * 11) % 251) as u8
    }

    /// One access unit: an IDR picture made of a single I_PCM macroblock.
    fn idr_access_unit(picture: usize) -> AccessUnitIn {
        let mut b = Bits::new();
        b.ue(0); // first_mb_in_slice
        b.ue(7); // slice_type: I
        b.ue(0); // pic_parameter_set_id
        b.put(0, 4); // frame_num
        b.ue(picture as u32 % 16); // idr_pic_id
        b.put(0, 1); // no_output_of_prior_pics_flag
        b.put(0, 1); // long_term_reference_flag
        b.ue(0); // slice_qp_delta (se: 0)
        b.ue(25); // mb_type: I_PCM
        b.align(); // pcm_alignment_zero_bit
        for i in 0..384 {
            b.put(pcm_sample(picture, i) as u32, 8);
        }
        b.trailing();
        let slice = nal(0x65, &b.bytes);
        let mut data = (slice.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&slice);
        AccessUnitIn { data, pts: picture as i64 * 100, dts: picture as i64 * 100 }
    }

    fn tiny_request(pictures: usize) -> (Config, Vec<AccessUnitIn>) {
        let config = Config { sps: vec![tiny_sps()], pps: vec![tiny_pps()], nal_length_size: 4 };
        (config, (0..pictures).map(idr_access_unit).collect())
    }

    /// The response in a comparable form: frames as tuples, an error as its three fields.
    type Answer = Result<Vec<(u32, i64, bool, u32, u32, Vec<(Vec<u8>, u32)>)>, (String, String, String)>;

    fn answer(config: &Config, aus: &[AccessUnitIn], workers: usize) -> Answer {
        match decode_with_workers("h264", config, aus, 90000, None, workers) {
            Ok((_, frames)) => Ok(frames
                .into_iter()
                .map(|f| {
                    let planes = f.planes.iter().map(|p| (p.data.clone(), p.stride)).collect();
                    (f.source_index, f.pts, f.random_access, f.width, f.height, planes)
                })
                .collect()),
            Err(e) => Err((e.category, e.code, e.message)),
        }
    }

    /// The frames one after the other, in the same form. Also returns how many
    /// access units had been taken when each one came.
    fn answer_in_turn(config: &Config, aus: &[AccessUnitIn]) -> (Answer, Vec<usize>) {
        let (taken, mut when, mut frames) = (std::cell::Cell::new(0), Vec::new(), Vec::new());
        let units = aus.iter().map(|au| {
            taken.set(taken.get() + 1);
            Ok(AccessUnitIn { data: au.data.clone(), ..*au })
        });
        let error = |e: PErr| (e.category, e.code, e.message);
        let mut request = match Frames::new("h264", config, units, 90000, None) {
            Ok(request) => request,
            Err(e) => return (Err(error(e)), when),
        };
        while let Some(frame) = request.next() {
            when.push(taken.get());
            match frame {
                Ok(f) => {
                    let planes = f.planes.iter().map(|p| (p.data.clone(), p.stride)).collect();
                    frames.push((f.source_index, f.pts, f.random_access, f.width, f.height, planes));
                }
                Err(e) => {
                    assert!(request.next().is_none(), "nothing comes behind an error");
                    return (Err(error(e)), when);
                }
            }
        }
        (Ok(frames), when)
    }

    /// The last frame alone, in the same form.
    fn last_answer(config: &Config, aus: &[&AccessUnitIn], workers: usize) -> Answer {
        let copies = aus.iter().map(|au| Ok(AccessUnitIn { data: au.data.clone(), ..**au }));
        match decode_last_with_workers("h264", config, copies, 90000, None, workers) {
            Ok((_, f)) => {
                let planes = f.planes.iter().map(|p| (p.data.clone(), p.stride)).collect();
                Ok(vec![(f.source_index, f.pts, f.random_access, f.width, f.height, planes)])
            }
            Err(e) => Err((e.category, e.code, e.message)),
        }
    }

    /// An access unit with no slice NAL unit (a lone SEI): refused by the backend.
    fn no_slice_access_unit(picture: usize) -> AccessUnitIn {
        let sei = [0x06u8, 0x05, 0x01, 0x00, 0x80];
        let mut data = (sei.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&sei);
        AccessUnitIn { data, pts: picture as i64 * 100, dts: picture as i64 * 100 }
    }

    fn access_unit(slices: &[Vec<u8>], pts: i64) -> AccessUnitIn {
        let mut data = Vec::new();
        for slice in slices {
            data.extend_from_slice(&(slice.len() as u32).to_be_bytes());
            data.extend_from_slice(slice);
        }
        AccessUnitIn { data, pts, dts: pts }
    }

    /// Whatever the numbers in a parameter set, the answer is a size or an error.
    #[test]
    fn no_size_is_too_large_and_no_cropping_too_wide_to_be_refused() {
        let request = |width, height, cropping| {
            let config = Config { sps: vec![sized_sps(width, height, cropping)], pps: vec![tiny_pps()], nal_length_size: 4 };
            let decoded = decode("h264", &config, &[idr_access_unit(0)], 25, None).map(|_| ());
            let stated = stated(&config).map(|_| ());
            [decoded, stated].map(|result| result.err().map(|error| error.code.to_string()))
        };
        assert_eq!(request(1, 1, Some([1, 2, 3, 4])), [None, None]);
        for (width, height) in [(513, 1), (1, 513), (1 << 28, 1), (1, 1 << 28), (u32::MAX - 1, u32::MAX - 1)] {
            assert_eq!(request(width, height, None), [(); 2].map(|_| Some("dimensions_exceeded".into())), "{width}x{height}");
        }
        let far = u32::MAX - 1;
        for cropping in [[4, 4, 0, 0], [0, 0, 0, 8], [far, 0, 0, 0], [far, far, 0, 0], [0, 0, far, 1], [1 << 31, 1 << 31, 0, 0]] {
            assert_eq!(request(1, 1, Some(cropping)), [(); 2].map(|_| Some("invalid_bitstream".into())), "{cropping:?}");
        }
    }

    /// CAVLC codes an 8x8 block as four blocks of 16 levels. A P macroblock with
    /// one level in each of them, which have small coefficients each, but
    /// together exceed 16 bits.
    #[test]
    fn an_8x8_block_is_checked_as_a_whole_in_cavlc() {
        let mut sps = Bits::new();
        sps.put(100, 8); // profile_idc
        sps.put(0, 8);
        sps.put(10, 8); // level_idc
        sps.ue(0); // seq_parameter_set_id
        sps.ue(1); // chroma_format_idc
        sps.ue(0); // bit_depth_luma_minus8
        sps.ue(0); // bit_depth_chroma_minus8
        sps.put(0, 2); // qpprime_y_zero_transform_bypass_flag, seq_scaling_matrix_present_flag
        sps.ue(0); // log2_max_frame_num_minus4
        sps.ue(2); // pic_order_cnt_type
        sps.ue(1); // max_num_ref_frames
        sps.put(0, 1); // gaps_in_frame_num_value_allowed_flag
        sps.ue(0); // pic_width_in_mbs_minus1
        sps.ue(0); // pic_height_in_map_units_minus1
        sps.put(0b1100, 4); // frame_mbs_only, direct_8x8_inference, no cropping, no VUI
        sps.trailing();
        let mut pps = Bits::new();
        pps.ue(0); // pic_parameter_set_id
        pps.ue(0); // seq_parameter_set_id
        pps.put(0, 2); // CAVLC, bottom_field_pic_order_in_frame_present_flag
        pps.ue(0); // num_slice_groups_minus1
        pps.ue(0); // num_ref_idx_l0_default_active_minus1
        pps.ue(0); // num_ref_idx_l1_default_active_minus1
        pps.put(0, 3); // no weighted prediction
        pps.ue(0); // pic_init_qp_minus26 (se: 0)
        pps.ue(0); // pic_init_qs_minus26 (se: 0)
        pps.ue(0); // chroma_qp_index_offset (se: 0)
        pps.put(0, 3); // deblocking control, constrained_intra_pred, redundant_pic_cnt
        pps.put(0b10, 2); // transform_8x8_mode_flag, no scaling matrix
        pps.ue(0); // second_chroma_qp_index_offset (se: 0)
        pps.trailing();
        let config = Config {
            sps: vec![nal(0x67, &sps.bytes)],
            pps: vec![nal(0x68, &pps.bytes)],
            nal_length_size: 4,
        };
        let with_levels = |levels: [u32; 4]| {
            let mut b = Bits::new();
            b.ue(0); // first_mb_in_slice
            b.ue(5); // slice_type: P
            b.ue(0); // pic_parameter_set_id
            b.put(1, 4); // frame_num
            b.put(0, 3); // no override, no list modification, no adaptive marking
            b.ue(49); // slice_qp_delta (se: 25), so QP is 51
            b.ue(0); // mb_skip_run
            b.ue(0); // mb_type: P_L0_16x16
            b.ue(0); // mvd_l0 (se: 0)
            b.ue(0);
            b.ue(2); // coded_block_pattern: 1, the first 8x8 block of luma
            b.put(1, 1); // transform_size_8x8_flag
            b.ue(0); // mb_qp_delta (se: 0)
            for (part, level) in levels.into_iter().enumerate() {
                b.put(0b000101, 6); // coeff_token: one level, which is not 1 or -1
                b.put(1, 2 * level - 3); // level_prefix
                match part {
                    0 => b.put(0b011, 3), // total_zeros: 1, so the first coefficient is 0
                    _ => b.put(1, 1),     // total_zeros: 0
                }
            }
            b.trailing();
            let aus = [idr_access_unit(0), access_unit(&[nal(0x61, &b.bytes)], 100)];
            answer(&config, &aus, 1)
        };
        assert_eq!(with_levels([2, 2, 2, 2]).unwrap().len(), 2);
        // Coefficients of 12,800, 11,648, 11,648 and 13,440, of which the
        // transform takes 9/4, 3/2, 3/2 and 1 times.
        let (category, code, message) = with_levels([8, 7, 7, 6]).unwrap_err();
        assert_eq!((&category[..], &code[..]), ("corrupt_file", "invalid_bitstream"));
        assert!(message.contains("16 bits"), "{message}");
    }

    /// Only the type, the numbers in front and the parity are looked at, so the slices have nothing else.
    #[test]
    fn the_second_field_begins_with_the_other_parity() {
        let sps = parse_sps(&rbsp_of_nal(&tiny_sps()).unwrap()).unwrap();
        let fields = Sps { frame_mbs_only_flag: false, ..sps.clone() };
        let slice = |first_mb: u32, pps: u32, parity: Option<u32>| {
            let mut b = Bits::new();
            b.ue(first_mb);
            b.ue(7); // slice_type
            b.ue(pps);
            b.put(3, 4); // frame_num
            match parity {
                Some(parity) => b.put(2 | parity, 2),
                None => b.put(0, 1),
            }
            b.trailing();
            nal(0x41, &b.bytes)
        };
        let (top, bottom, frame) = (slice(0, 0, Some(0)), slice(0, 0, Some(1)), slice(0, 0, None));
        let (next, redundant) = (slice(1, 0, Some(0)), slice(0, 0, Some(0)));
        // The second field can have parameters of its own, which are not known before.
        let own = slice(0, 7, Some(1));
        let (pps, sei) = (tiny_pps(), vec![6, 5, 1, 9]);
        let split = |sps: &Sps, nals: &[&[u8]]| {
            let (mut sps_map, mut pps_map) = (HashMap::from([(0, sps.clone())]), HashMap::new());
            fields::second_field(nals, &mut sps_map, &mut pps_map).unwrap()
        };
        assert_eq!(split(&fields, &[&pps, &top, &bottom]), 2);
        assert_eq!(split(&fields, &[&pps, &bottom, &top, &next]), 2);
        assert_eq!(split(&fields, &[&pps, &top, &next, &redundant, &sei, &pps, &own]), 4);
        // Nothing to divide: one field, a frame, a stream without fields, an unknown PPS.
        assert_eq!(split(&fields, &[&pps, &top, &next, &redundant]), 4);
        assert_eq!(split(&fields, &[&pps, &frame, &frame]), 3);
        assert_eq!(split(&sps, &[&pps, &top, &bottom]), 3);
        assert_eq!(split(&fields, &[&top, &bottom]), 2);
        assert_eq!(split(&fields, &[&pps, &sei]), 2);
    }

    /// One macroblock in each field. The samples need no reference, so nothing but the
    /// numbers can tell that two fields are not of the same frame.
    #[test]
    fn both_fields_are_of_one_frame() {
        let mut sps = Bits::new();
        sps.put(77, 8); // profile_idc
        sps.put(0, 8);
        sps.put(21, 8); // level_idc
        (0..2).for_each(|_| sps.ue(0)); // seq_parameter_set_id, log2_max_frame_num_minus4
        sps.ue(2); // pic_order_cnt_type
        sps.ue(1); // max_num_ref_frames
        sps.put(0, 1); // gaps_in_frame_num_value_allowed_flag
        (0..2).for_each(|_| sps.ue(0)); // one macroblock wide, one pair of them high
        sps.put(0b0010, 4); // frame_mbs_only_flag, mb_adaptive_frame_field_flag, direct_8x8_inference_flag, frame_cropping_flag
        sps.put(0, 1); // vui_parameters_present_flag
        sps.trailing();
        let config = Config { sps: vec![nal(0x67, &sps.bytes)], pps: vec![tiny_pps()], nal_length_size: 4 };
        let field = |is_idr: bool, frame_num: u32, bottom: u32, samples: usize| {
            let mut b = Bits::new();
            b.ue(0); // first_mb_in_slice
            b.ue(7); // slice_type: I
            b.ue(0); // pic_parameter_set_id
            b.put(frame_num, 4);
            b.put(2 | bottom, 2); // field_pic_flag, bottom_field_flag
            if is_idr {
                b.ue(0); // idr_pic_id
                b.put(0, 2); // no_output_of_prior_pics_flag, long_term_reference_flag
            } else {
                b.put(0, 1); // adaptive_ref_pic_marking_mode_flag
            }
            b.ue(0); // slice_qp_delta (se: 0)
            b.ue(25); // mb_type: I_PCM
            b.align();
            (0..384).for_each(|i| b.put(pcm_sample(samples, i) as u32, 8));
            b.trailing();
            nal(if is_idr { 0x65 } else { 0x61 }, &b.bytes)
        };
        let pair = |frame_num: u32, bottoms: [u32; 2]| {
            let [first, second] = bottoms;
            answer(&config, &[access_unit(&[field(true, 0, first, 1), field(false, frame_num, second, 2)], 0)], 1)
        };
        for (bottoms, samples) in [([0, 1], [1, 2]), ([1, 0], [2, 1])] {
            let frames = pair(0, bottoms).unwrap();
            let (width, height, (luma, stride)) = (frames[0].3, frames[0].4, &frames[0].5[0]);
            assert_eq!((frames.len(), width, height), (1, 16, 32));
            for y in 0..32 {
                assert_eq!(luma[y * *stride as usize], pcm_sample(samples[y % 2], y / 2 * 16), "row {y}");
            }
        }
        let error = pair(1, [0, 1]).unwrap_err();
        assert!(error.1 == "invalid_bitstream" && error.2.contains("complementary"), "{error:?}");
    }

    /// A stream that can have fields, and one frame of it that is coded as a whole.
    #[test]
    fn a_whole_frame_can_be_interlaced() {
        let decoded = |later: u32, inference: u32, shown: Option<u32>| {
            let mut sps = Bits::new();
            sps.put(77, 8); // profile_idc
            sps.put(0, 8);
            sps.put(21, 8); // level_idc
            (0..2).for_each(|_| sps.ue(0)); // seq_parameter_set_id, log2_max_frame_num_minus4
            sps.ue(1); // pic_order_cnt_type
            sps.put(1, 1); // delta_pic_order_always_zero_flag
            sps.ue(0); // offset_for_non_ref_pic (se: 0)
            sps.ue(later); // offset_for_top_to_bottom_field (se)
            sps.ue(0); // num_ref_frames_in_pic_order_cnt_cycle
            sps.ue(1); // max_num_ref_frames
            sps.put(0, 1); // gaps_in_frame_num_value_allowed_flag
            (0..2).for_each(|_| sps.ue(0)); // one macroblock wide, one pair of them high
            sps.put(inference << 1, 4); // frame_mbs_only_flag, mb_adaptive_frame_field_flag, direct_8x8_inference_flag, frame_cropping_flag
            sps.put(1, 1); // vui_parameters_present_flag
            sps.put(0, 5); // no aspect ratio, overscan, signal type, chroma location or timing
            sps.put(1, 1); // nal_hrd_parameters_present_flag
            sps.ue(0); // cpb_cnt_minus1
            sps.put(0, 8); // bit_rate_scale, cpb_size_scale
            (0..2).for_each(|_| sps.ue(0)); // bit_rate_value_minus1, cpb_size_value_minus1
            sps.put(0, 6); // cbr_flag, initial_cpb_removal_delay_length_minus1
            sps.put(4, 5); // cpb_removal_delay_length_minus1
            sps.put(6, 5); // dpb_output_delay_length_minus1
            sps.put(0, 7); // time_offset_length, vcl_hrd_parameters_present_flag, low_delay_hrd_flag
            sps.put(2, 2); // pic_struct_present_flag, bitstream_restriction_flag
            sps.trailing();
            let config = Config { sps: vec![nal(0x67, &sps.bytes)], pps: vec![tiny_pps()], nal_length_size: 4 };
            // A message of another kind, and the picture timing behind it.
            let mut timing = Bits::new();
            [5, 2, 0xAB, 0xCD, 1, 3].iter().for_each(|&byte| timing.put(byte, 8));
            timing.put(0xFFF, 12); // cpb_removal_delay, dpb_output_delay
            timing.put(shown.unwrap_or(0), 4); // pic_struct
            timing.put(0, 8);
            timing.trailing();
            let mut b = Bits::new();
            b.ue(0); // first_mb_in_slice
            b.ue(7); // slice_type: I
            b.ue(0); // pic_parameter_set_id
            b.put(0, 4); // frame_num
            b.put(0, 1); // field_pic_flag
            b.ue(0); // idr_pic_id
            b.put(0, 2); // no_output_of_prior_pics_flag, long_term_reference_flag
            b.ue(0); // slice_qp_delta (se: 0)
            for _ in 0..2 {
                b.ue(25); // mb_type: I_PCM
                b.align();
                (0..384).for_each(|i| b.put(pcm_sample(1, i) as u32, 8));
            }
            b.trailing();
            let mut nals = vec![nal(0x65, &b.bytes)];
            if shown.is_some() {
                nals.insert(0, nal(6, &timing.bytes));
            }
            decode("h264", &config, &[access_unit(&nals, 0)], 25, None).map(|(_, frames)| frames[0].is_interlaced)
        };
        assert_eq!([0, 1, 2].map(|later| decoded(later, 1, None).unwrap()), [false, true, true]);
        for shown in 0..=8 {
            assert_eq!(decoded(0, 1, Some(shown)).unwrap(), (3..=6).contains(&shown), "{shown}");
        }
        assert_eq!(decoded(0, 0, None).unwrap_err().code, "invalid_bitstream");
    }

    /// The flags of the lists for 8x8 blocks are there only if the picture can have such blocks.
    #[test]
    fn a_picture_without_the_8x8_transform_has_six_scaling_lists() {
        let sps = parse_sps(&rbsp_of_nal(&tiny_sps()).unwrap()).unwrap();
        for (has_8x8, format, lists) in [(0, 1, 6), (0, 3, 6), (1, 1, 8), (1, 3, 12)] {
            let maps = HashMap::from([(0, Sps { chroma_format_idc: format, ..sps.clone() })]);
            let mut b = Bits::new();
            (0..2).for_each(|_| b.ue(0)); // both numbers
            b.put(0, 2); // entropy_coding_mode_flag, bottom_field_pic_order_in_frame_present_flag
            (0..3).for_each(|_| b.ue(0)); // one slice group, one reference in each list
            b.put(0, 3); // no weights
            (0..3).for_each(|_| b.ue(0)); // pic_init_qp, pic_init_qs, chroma_qp_index_offset
            b.put(0, 3); // deblocking control, constrained_intra_pred, redundant_pic_cnt
            b.put(has_8x8, 1); // transform_8x8_mode_flag
            b.put(1, 1); // pic_scaling_matrix_present_flag
            b.put(0, lists); // pic_scaling_list_present_flag
            b.ue(6); // second_chroma_qp_index_offset (se: -3)
            b.trailing();
            let pps = parse_pps(&b.bytes, &maps).unwrap();
            assert_eq!((pps.pic_scaling_matrix_present, pps.second_chroma_qp_index_offset), (true, -3), "{has_8x8} {format}");
        }
    }

    /// A redundant coded picture behind the one it belongs to is not shown and
    /// is no error, and it does not take the place of a picture.
    #[test]
    fn redundant_slices_are_left_out() {
        let mut pps = tiny_pps();
        // redundant_pic_cnt_present_flag is the last bit in front of the trailing
        // bits, which are a byte of their own.
        let [.., last, 0x80] = &mut pps[..] else { panic!("{pps:x?}") };
        *last |= 1;
        let config = Config { sps: vec![tiny_sps()], pps: vec![pps], nal_length_size: 4 };
        let slice = |picture: usize, redundant_pic_cnt: u32| {
            let mut b = Bits::new();
            b.ue(0); // first_mb_in_slice
            b.ue(7); // slice_type: I
            b.ue(0); // pic_parameter_set_id
            b.put(0, 4); // frame_num
            b.ue(0); // idr_pic_id
            b.ue(redundant_pic_cnt);
            b.put(0, 2); // no_output_of_prior_pics_flag, long_term_reference_flag
            b.ue(0); // slice_qp_delta (se: 0)
            b.ue(25); // mb_type: I_PCM
            b.align();
            for i in 0..384 {
                b.put(pcm_sample(picture, i) as u32, 8);
            }
            b.trailing();
            nal(0x65, &b.bytes)
        };
        let alone = answer(&config, &[access_unit(&[slice(3, 0)], 0)], 1);
        assert_eq!(alone.as_ref().unwrap()[0].5[0].0[0], pcm_sample(3, 0));
        assert_eq!(answer(&config, &[access_unit(&[slice(3, 0), slice(4, 1), slice(5, 2)], 0)], 1), alone);
        assert!(answer(&config, &[access_unit(&[slice(4, 1)], 0)], 1).is_err());
    }

    #[test]
    fn parallel_decode_returns_the_frames_of_the_serial_decode() {
        let (config, aus) = tiny_request(13);
        let serial = answer(&config, &aus, 1);
        let frames = serial.as_ref().ok().expect("the hand-built stream decodes");
        assert_eq!(frames.len(), 13);
        for (picture, f) in frames.iter().enumerate() {
            // The stream really carries what the test thinks it carries.
            assert_eq!((f.0, f.1, f.2, f.3, f.4), (picture as u32, picture as i64 * 100, true, 16, 16));
            let luma = &f.5[0];
            for y in 0..16 {
                for x in 0..16 {
                    assert_eq!(luma.0[y * luma.1 as usize + x], pcm_sample(picture, y * 16 + x));
                }
            }
        }
        for workers in [2, 3, 4, 7, 13, 64] {
            assert!(answer(&config, &aus, workers) == serial, "workers = {}", workers);
        }
    }

    #[test]
    fn parallel_decode_reports_the_error_of_the_serial_decode() {
        for damaged in [vec![7usize], vec![3, 9], vec![12], vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]] {
            let (config, mut aus) = tiny_request(13);
            for &i in &damaged {
                aus[i] = no_slice_access_unit(i);
            }
            let serial = answer(&config, &aus, 1);
            assert_eq!(
                serial.as_ref().err().map(|e| (e.0.as_str(), e.1.as_str())),
                Some(("corrupt_file", "invalid_bitstream"))
            );
            for workers in [2, 3, 4, 13] {
                assert!(answer(&config, &aus, workers) == serial, "damaged = {:?}, workers = {}", damaged, workers);
            }
        }
        // A request that does not start at an IDR picture, followed by IDR pictures.
        let (config, mut aus) = tiny_request(6);
        aus[0].data[4] = 0x41; // nal_unit_type 1
        let serial = answer(&config, &aus, 1);
        assert_eq!(serial.as_ref().err().map(|e| e.1.as_str()), Some("non_idr_start_not_supported"));
        for workers in [2, 5] {
            assert!(answer(&config, &aus, workers) == serial, "workers = {}", workers);
        }
    }

    /// What the one macroblock of a hand-built P picture is.
    #[derive(Clone, Copy, PartialEq)]
    enum Mb {
        /// I_PCM with the samples of `pcm_sample`.
        Pcm,
        /// P_Skip: the samples of the reference picture.
        Skip,
    }

    /// One access unit: a P picture of a single macroblock. `reference`
    /// is nal_ref_idc != 0. `cut` keeps only that many bytes of the slice
    /// NAL unit.
    fn p_access_unit(picture: usize, reference: bool, frame_num: u32, mb: Mb, pps_id: u32, cut: Option<usize>) -> AccessUnitIn {
        let mut b = Bits::new();
        b.ue(0); // first_mb_in_slice
        b.ue(5); // slice_type: P
        b.ue(pps_id); // pic_parameter_set_id
        b.put(frame_num % 16, 4); // frame_num
        b.put(0, 1); // num_ref_idx_active_override_flag
        b.put(0, 1); // ref_pic_list_modification_flag_l0
        if reference {
            b.put(0, 1); // adaptive_ref_pic_marking_mode_flag
        }
        b.ue(0); // slice_qp_delta (se: 0)
        match mb {
            Mb::Pcm => {
                b.ue(0); // mb_skip_run
                b.ue(30); // mb_type: I_PCM in a P slice
                b.align(); // pcm_alignment_zero_bit
                for i in 0..384 {
                    b.put(pcm_sample(picture, i) as u32, 8);
                }
            }
            Mb::Skip => b.ue(1), // mb_skip_run
        }
        b.trailing();
        let mut slice = nal(if reference { 0x61 } else { 0x01 }, &b.bytes);
        if let Some(n) = cut {
            slice.truncate(n);
        }
        let mut data = (slice.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&slice);
        AccessUnitIn { data, pts: picture as i64 * 100, dts: picture as i64 * 100 }
    }

    /// The plan of picture `i` of `mixed_request`: (IDR, used for
    /// reference, macroblock). After each IDR picture come, in turn, a
    /// PCM picture that is not used for reference, a skipped reference
    /// picture, a skipped picture that is not used for reference and a
    /// PCM reference picture.
    fn mixed_plan(i: usize, idr_every: usize) -> (bool, bool, Mb) {
        let k = i % idr_every;
        if k == 0 {
            return (true, true, Mb::Pcm);
        }
        match k % 4 {
            1 => (false, false, Mb::Pcm),
            2 => (false, true, Mb::Skip),
            3 => (false, false, Mb::Skip),
            _ => (false, true, Mb::Pcm),
        }
    }

    /// A request in which every other picture is not used for reference.
    fn mixed_request(pictures: usize, idr_every: usize) -> (Config, Vec<AccessUnitIn>) {
        let config = Config { sps: vec![tiny_sps()], pps: vec![tiny_pps()], nal_length_size: 4 };
        let mut aus = Vec::new();
        let mut refs_since_idr = 0u32;
        for i in 0..pictures {
            let (idr, reference, mb) = mixed_plan(i, idr_every);
            if idr {
                aus.push(idr_access_unit(i));
                refs_since_idr = 1;
            } else {
                aus.push(p_access_unit(i, reference, refs_since_idr, mb, 0, None));
                refs_since_idr += reference as u32;
            }
        }
        (config, aus)
    }

    #[test]
    fn pictures_not_used_for_reference_decode_alongside_later_ones_to_the_serial_frames() {
        for idr_every in [1000usize, 11] {
            let (config, aus) = mixed_request(41, idr_every);
            let serial = answer(&config, &aus, 1);
            let frames = serial.as_ref().ok().expect("the hand-built stream decodes");
            assert_eq!(frames.len(), 41);
            // The stream really carries what the test thinks it carries:
            // a PCM picture shows its own samples, a skipped picture those
            // of the latest reference picture, never those of a picture
            // that is not used for reference.
            let mut latest_reference = 0;
            for (i, f) in frames.iter().enumerate() {
                let (idr, reference, mb) = mixed_plan(i, idr_every);
                let shown = if mb == Mb::Pcm { i } else { latest_reference };
                assert_eq!((f.0, f.1, f.2, f.3, f.4), (i as u32, i as i64 * 100, idr, 16, 16));
                let luma = &f.5[0];
                for y in 0..16 {
                    for x in 0..16 {
                        assert_eq!(luma.0[y * luma.1 as usize + x], pcm_sample(shown, y * 16 + x), "picture {}", i);
                    }
                }
                if reference && mb == Mb::Pcm {
                    latest_reference = i;
                }
            }
            // The thread timing differs from run to run.
            for round in 0..25 {
                for workers in [2, 3, 4, 8, 16] {
                    assert!(
                        answer(&config, &aus, workers) == serial,
                        "idr_every = {}, workers = {}, round = {}",
                        idr_every,
                        workers,
                        round
                    );
                }
            }
        }
    }

    #[test]
    fn a_picture_that_is_not_needed_leaves_no_trace() {
        let (config, aus) = tiny_request(1);
        let mut b = Bits::new();
        [0, 5, 0].into_iter().for_each(|v| b.ue(v)); // first_mb_in_slice, slice_type: P, pic_parameter_set_id
        b.put(1, 4); // frame_num
        b.put(0, 2); // no override, no modification
        b.ue(0); // slice_qp_delta
        b.ue(1); // mb_skip_run
        b.trailing();
        let skipped = access_unit(&[nal(0x01, &b.bytes)], 100);
        let mut sequence = LumaSequence::new("h264", &config, 90000, None).ok().expect("a sequence");
        for is_needed in [false, true] {
            assert!(sequence.next(&aus[0], |_| ()).is_ok());
            assert_eq!(sequence.0.refstate.numbers(), (0, 0));
            let picture = sequence.prepare(&skipped, is_needed, false);
            assert!(picture.and_then(|picture| picture.look(|luma| luma.data[0])).is_ok_and(|v| v == pcm_sample(0, 0)));
            assert_eq!(sequence.0.refstate.numbers(), if is_needed { (1, 0) } else { (0, 0) });
        }
    }

    #[test]
    fn no_picture_begins_behind_the_deadline() {
        let (config, aus) = tiny_request(2);
        let mut sequence = LumaSequence::new("h264", &config, 90000, Some(400)).ok().expect("a sequence");
        assert!(sequence.next(&aus[0], |_| ()).is_ok());
        let picture = sequence.prepare(&aus[1], true, false).ok().expect("in time");
        std::thread::sleep(std::time::Duration::from_millis(450));
        let error = picture.look(|_| ()).expect_err("the headers were read in time, but not the picture");
        assert_eq!((error.category.as_str(), error.code.as_str()), ("aborted", "timeout"));
    }

    /// Two macroblocks one above the other, each a slice with its own picture
    /// parameter set. The filter treats each like a picture that uses the
    /// parameter set of that slice alone (§8.7.2.2).
    #[test]
    fn each_slice_is_filtered_with_the_chroma_offset_of_its_own_parameter_set() {
        let pps = |id: u32, offset: u32| {
            let mut b = Bits::new();
            [id, 0].into_iter().for_each(|v| b.ue(v)); // pic_parameter_set_id, seq_parameter_set_id
            b.put(0, 2); // CAVLC, bottom_field_pic_order_in_frame_present_flag
            (0..3).for_each(|_| b.ue(0)); // num_slice_groups_minus1, default numbers of references
            b.put(0, 3); // weighted prediction
            [0, 0, offset].into_iter().for_each(|v| b.ue(v)); // initial QPs, chroma_qp_index_offset
            b.put(0b100, 3); // deblocking control, constrained_intra_pred, redundant_pic_cnt
            b.trailing();
            nal(0x68, &b.bytes)
        };
        // Offsets of 0 and of 12: with the largest offsets of the filter, only
        // the second one changes the chroma samples of an I_PCM macroblock.
        let config = Config { sps: vec![narrow_sps(2)], pps: vec![pps(0, 0), pps(1, 23)], nal_length_size: 4 };
        let slice = |mb: u32, pps: u32| {
            let mut b = Bits::new();
            [mb, 7, pps].into_iter().for_each(|v| b.ue(v)); // first_mb_in_slice, slice_type: I, pic_parameter_set_id
            b.put(0, 4); // frame_num
            b.ue(0); // idr_pic_id
            b.put(0, 2); // no_output_of_prior_pics_flag, long_term_reference_flag
            // slice_qp_delta, no filtering across the edges of the slice, both offsets 6
            [0, 2, 11, 11].into_iter().for_each(|v| b.ue(v));
            b.ue(25); // mb_type: I_PCM
            b.align();
            (0..384u32).for_each(|i| b.put(100 + (i / 4 + i / 32) % 2 * 2, 8));
            b.trailing();
            nal(0x65, &b.bytes)
        };
        let chroma = |upper: u32, lower: u32| {
            let frames = answer(&config, &[access_unit(&[slice(0, upper), slice(1, lower)], 0)], 1);
            frames.ok().map(|frames| [1, 2].map(|c| frames[0].5[c].0.clone())).expect("the hand-built stream decodes")
        };
        let same = [chroma(0, 0), chroma(1, 1)];
        for (upper, lower) in [(0, 1), (1, 0)] {
            let mixed = chroma(upper as u32, lower as u32);
            for (c, plane) in mixed.iter().enumerate() {
                assert_ne!(same[0][c][..64], same[1][c][..64]);
                assert_ne!(same[0][c][64..], same[1][c][64..]);
                assert!(plane[..64] == same[upper][c][..64], "the upper slice of {upper} {lower}");
                assert!(plane[64..] == same[lower][c][64..], "the lower slice of {upper} {lower}");
            }
        }
    }

    /// Pictures of 16 x 288 samples, each displaced against the one in front of
    /// it by another number of rows. A picture therefore needs rows of the other
    /// one that are far below its own, or far above them.
    #[test]
    fn a_picture_waits_for_the_rows_that_it_needs_of_another_one() {
        const MBS: usize = 18;
        let displacements = [0i32, 3, -5, 60, -70, 130, -200, 287, -287, 1000, 16, -16, 90, 1];
        let config = Config { sps: vec![narrow_sps(MBS as u32)], pps: vec![tiny_pps()], nal_length_size: 4 };
        let mut b = Bits::new();
        [0, 7, 0].into_iter().for_each(|v| b.ue(v)); // first_mb_in_slice, slice_type: I, pic_parameter_set_id
        b.put(0, 4); // frame_num
        b.ue(0); // idr_pic_id
        b.put(0, 2); // no_output_of_prior_pics_flag, long_term_reference_flag
        b.ue(0); // slice_qp_delta
        for mb in 0..MBS {
            b.ue(25); // mb_type: I_PCM
            b.align();
            (0..384).for_each(|i| b.put(pcm_sample(mb, i) as u32, 8));
        }
        b.trailing();
        let mut aus = vec![access_unit(&[nal(0x65, &b.bytes)], 0)];
        for (i, &rows) in displacements.iter().enumerate() {
            let mut b = Bits::new();
            [0, 5, 0].into_iter().for_each(|v| b.ue(v)); // first_mb_in_slice, slice_type: P, pic_parameter_set_id
            b.put((i as u32 + 1) % 16, 4); // frame_num
            b.put(0, 3); // no override, no modification, sliding window
            b.ue(0); // slice_qp_delta
            for mb in 0..MBS {
                b.ue(0); // mb_skip_run
                b.ue(0); // mb_type: P_L0_16x16
                b.ue(0); // mvd_l0, horizontal
                // The vector of the first macroblock goes on through the others.
                let mvd = if mb == 0 { 4 * rows } else { 0 };
                b.ue(if mvd > 0 { 2 * mvd as u32 - 1 } else { 2 * mvd.unsigned_abs() }); // mvd_l0, vertical
                b.ue(0); // coded_block_pattern: 0
            }
            b.trailing();
            aus.push(access_unit(&[nal(0x61, &b.bytes)], 100 * (i as i64 + 1)));
        }

        // The whole-sample displacement of luma is one of half samples in chroma.
        // The luma samples alone show whether the right rows were there.
        let mut expected: Vec<u8> =
            (0..MBS).flat_map(|mb| (0..256).map(move |i| pcm_sample(mb, i))).collect();
        let serial = answer(&config, &aus, 1);
        let frames = serial.as_ref().ok().expect("the hand-built stream decodes");
        for (i, frame) in frames.iter().enumerate() {
            if i > 0 {
                let row = |y: i32| (y + displacements[i - 1]).clamp(0, 16 * MBS as i32 - 1) as usize * 16;
                expected = (0..16 * MBS as i32).flat_map(|y| expected[row(y)..][..16].to_vec()).collect();
            }
            assert!(frame.5[0].0 == expected, "picture {i}");
        }
        let units: Vec<&AccessUnitIn> = aus.iter().collect();
        for _ in 0..20 {
            for workers in [2, 3, 4, 16] {
                assert!(answer(&config, &aus, workers) == serial, "{workers} threads");
                let last = last_answer(&config, &units, workers).map(|frames| frames[0].5.clone());
                assert!(last.ok().as_ref() == frames.last().map(|frame| &frame.5), "{workers} threads");
            }
        }
    }

    #[test]
    fn the_last_frame_alone_is_that_of_the_whole_response() {
        for idr_every in [1000usize, 11] {
            let (config, aus) = mixed_request(41, idr_every);
            let whole = answer(&config, &aus, 1).ok().expect("the hand-built stream decodes");
            for last in 0..aus.len() {
                let idr = last - last % idr_every;
                // From the start, from the nearest IDR picture, and from there
                // without the pictures that nothing refers to.
                let all: Vec<usize> = (0..=last).collect();
                let near = all[idr..].to_vec();
                let needed: Vec<usize> =
                    near.iter().copied().filter(|&i| i == last || mixed_plan(i, idr_every).1).collect();
                for request in [all, near, needed] {
                    let units: Vec<&AccessUnitIn> = request.iter().map(|&i| &aus[i]).collect();
                    let mut expected = whole[last].clone();
                    expected.0 = request.len() as u32 - 1;
                    for workers in [1, 3] {
                        let answer = last_answer(&config, &units, workers);
                        assert!(answer == Ok(vec![expected.clone()]), "{request:?} with {workers} threads");
                    }
                }
            }
        }
    }

    #[test]
    fn frames_in_turn_are_those_of_the_whole_response() {
        for idr_every in [1000usize, 11] {
            let (config, mut aus) = mixed_request(41, idr_every);
            // Presented in another order than decoded.
            for (i, au) in aus.iter_mut().enumerate() {
                au.pts += [0, 250, -100, 0][i % 4];
            }
            let whole = answer(&config, &aus, 1).ok().expect("the hand-built stream decodes");
            let (frames, when) = answer_in_turn(&config, &aus);
            let mut frames = frames.ok().unwrap();
            assert!(frames.iter().map(|f| f.0).eq(0..41));
            // An access unit is taken when its frame is asked for.
            assert!(when.into_iter().eq(1..=41));
            frames.sort_by_key(|f| (f.1, f.0));
            assert!(frames == whole);
            assert!(!whole.iter().map(|f| f.0).is_sorted());
        }
    }

    #[test]
    fn a_request_in_turn_ends_at_the_first_error() {
        let (config, mut aus) = mixed_request(12, 1000);
        aus[6] = no_slice_access_unit(6);
        // How many items come: the frames in front of the error, and itself. A
        // request without access units is refused as a whole.
        for (start, end, items) in [(0, 0, 0), (0, 12, 7), (1, 3, 1), (6, 7, 1)] {
            let expected = answer(&config, &aus[start..end], 1);
            let (result, when) = answer_in_turn(&config, &aus[start..end]);
            assert!(expected.is_err() && result == expected, "{start}..{end}");
            assert_eq!(when.len(), items);
        }
    }

    #[test]
    fn a_request_for_the_last_frame_fails_like_one_for_all_frames() {
        let (config, mut aus) = mixed_request(12, 1000);
        aus[4] = p_access_unit(4, true, 2, Mb::Pcm, 0, Some(100));
        aus[6] = no_slice_access_unit(6);
        aus[9] = idr_access_unit(9);
        for (start, end) in [(0, 0), (0, 4), (0, 5), (0, 7), (0, 12), (1, 3), (5, 7), (6, 7), (9, 10), (9, 12)] {
            let all = answer(&config, &aus[start..end], 1);
            let expected = all.map(|frames| frames.into_iter().last().into_iter().collect());
            let units: Vec<&AccessUnitIn> = aus[start..end].iter().collect();
            for workers in [1, 3] {
                assert!(last_answer(&config, &units, workers) == expected, "{start}..{end} with {workers} threads");
            }
        }

        // The fields of the request, and an access unit that cannot be read.
        type Fields = (&'static str, usize, u32, Option<u64>);
        let good: Fields = ("h264", 4, 90000, None);
        let same = |fields: Fields| {
            let (codec, nal_length_size, timescale, deadline) = fields;
            let request = || (Config { nal_length_size, ..tiny_request(1).0 }, tiny_request(3).1);
            let (config, aus) = request();
            let whole = decode_with_workers(codec, &config, &aus, timescale, deadline, 1).err();
            let last = decode_last(codec, &config, request().1.into_iter().map(Ok), timescale, deadline).err();
            let [whole, last] = [whole, last].map(|e| e.map(|e| (e.category, e.code, e.message)));
            assert_eq!(whole, last);
            whole.map(|e| e.1)
        };
        assert_eq!(same(good), None);
        assert!(same(("hevc", good.1, good.2, None)).is_some());
        assert!(same((good.0, 3, good.2, None)).is_some());
        assert!(same((good.0, good.1, 0, None)).is_some());
        assert!(same((good.0, good.1, good.2, Some(0))).is_some());
        let unreadable = tiny_request(3).1.into_iter().map(|au| if au.pts == 100 { Err(timeout("read")) } else { Ok(au) });
        let e = decode_last("h264", &tiny_request(1).0, unreadable, 90000, None).err().unwrap();
        assert_eq!((e.code.as_str(), e.message.as_str()), ("timeout", "read"));
    }

    #[test]
    fn decode_alongside_later_pictures_reports_the_error_of_the_serial_decode() {
        // How picture `i` is damaged.
        #[derive(Clone, Copy, Debug)]
        enum Damage {
            /// The slice data ends early; the slice header is whole.
            Cut,
            /// The slice header names a picture parameter set that does not exist.
            MissingPps,
            /// No slice NAL unit at all.
            NoSlice,
        }
        use Damage::*;
        // 5, 9, 13, 17 are PCM pictures that are not used for reference;
        // 8, 12, 16 are PCM reference pictures; 7 is a skipped picture
        // that is not used for reference.
        let cases: Vec<Vec<(usize, Damage)>> = vec![
            vec![(5, Cut)],
            vec![(9, MissingPps)],
            vec![(7, MissingPps)],
            vec![(13, NoSlice)],
            vec![(8, Cut)],
            vec![(5, Cut), (6, NoSlice)],
            vec![(5, Cut), (8, Cut)],
            vec![(9, Cut), (10, MissingPps), (12, Cut)],
            vec![(8, Cut), (9, Cut)],
            vec![(12, MissingPps), (5, Cut)],
            vec![(17, Cut), (16, Cut), (13, Cut), (9, Cut), (5, Cut)],
            vec![(39, Cut)],
            vec![(38, Cut)],
        ];
        let mut codes = std::collections::BTreeSet::new();
        for case in &cases {
            for idr_every in [1000usize, 20] {
                let (config, mut aus) = mixed_request(41, idr_every);
                let mut refs_before = vec![0u32; 41];
                let mut n = 0;
                for i in 0..41 {
                    let (idr, reference, _) = mixed_plan(i, idr_every);
                    if idr {
                        n = 0;
                    }
                    refs_before[i] = n;
                    n += reference as u32;
                }
                for &(i, damage) in case {
                    let (idr, reference, mb) = mixed_plan(i, idr_every);
                    if idr {
                        continue;
                    }
                    aus[i] = match damage {
                        Cut => p_access_unit(i, reference, refs_before[i], Mb::Pcm, 0, Some(100)),
                        MissingPps => p_access_unit(i, reference, refs_before[i], mb, 5, None),
                        NoSlice => no_slice_access_unit(i),
                    };
                }
                let serial = answer(&config, &aus, 1);
                let e = serial.as_ref().err().unwrap_or_else(|| panic!("case {:?} decodes", case));
                codes.insert(e.2.clone());
                for round in 0..10 {
                    for workers in [2, 3, 4, 8] {
                        assert!(
                            answer(&config, &aus, workers) == serial,
                            "case = {:?}, idr_every = {}, workers = {}, round = {}",
                            case,
                            idr_every,
                            workers,
                            round
                        );
                    }
                }
            }
        }
        // The cases really fail in different ways.
        assert!(codes.len() >= 3, "{:?}", codes);
    }
}
