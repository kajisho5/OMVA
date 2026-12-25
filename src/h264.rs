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

use std::collections::HashMap;
use std::iter::Peekable;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::{PErr, R};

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
#[path = "h264_inter.rs"]
pub mod inter;
#[path = "h264_mc.rs"]
pub mod mc;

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

pub struct ColorInfo {
    pub colour_primaries: Option<u8>,
    pub transfer_characteristics: Option<u8>,
    pub matrix_coefficients: Option<u8>,
    pub full_range: bool,
}

pub struct DecodedFrame {
    pub source_index: u32,
    pub pts: i64,
    pub random_access: bool,
    pub width: u32,
    pub height: u32,
    pub planes: [Plane; 3],
    pub color: ColorInfo,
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
        // Progressive frame coding of the Baseline, Main and High toolsets:
        // I, P and B slices. Interlaced coding and slice groups (FMO) are
        // refused; see decode_picture().
        profiles: vec![66, 77, 100],
        chroma_formats: vec![1],
        bit_depths: vec![8],
        max_width: 8192,
        max_height: 8192,
        interlaced: false,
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
        out.push(&data[pos..end]);
        pos = end;
    }
    Ok(out)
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
}

impl Sps {
    pub fn frame_width(&self) -> u32 {
        (self.pic_width_in_mbs_minus1 + 1) * 16
    }
    pub fn frame_height(&self) -> u32 {
        (2 - self.frame_mbs_only_flag as u32) * (self.pic_height_in_map_units_minus1 + 1) * 16
    }
    pub fn display_size(&self) -> (u32, u32) {
        let w = self.frame_width();
        let h = self.frame_height();
        if !self.frame_cropping_flag {
            return (w, h);
        }
        // only chroma_format_idc == 1 (4:2:0) is supported by this backend.
        let (sub_w, sub_h) = if self.chroma_format_idc == 1 {
            (2u32, 2u32 * (2 - self.frame_mbs_only_flag as u32))
        } else {
            (1, 1)
        };
        let cw = w.saturating_sub((self.crop_left + self.crop_right) * sub_w);
        let ch = h.saturating_sub((self.crop_top + self.crop_bottom) * sub_h);
        (cw, ch)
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

fn parse_sps(data: &[u8]) -> R<Sps> {
    let mut br = BitReader::new(data);
    let profile_idc = br.bits(8)?;
    let _constraint_flags = br.bits(8)?;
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
    let pic_order_cnt_type = br.ue()?;
    let mut log2_max_pic_order_cnt_lsb_minus4 = 0u32;
    let mut delta_pic_order_always_zero_flag = false;
    let mut offset_for_non_ref_pic = 0i32;
    let mut offset_for_top_to_bottom_field = 0i32;
    let mut num_ref_frames_in_pic_order_cnt_cycle = 0u32;
    let mut offset_for_ref_frame = Vec::new();

    if pic_order_cnt_type == 0 {
        log2_max_pic_order_cnt_lsb_minus4 = br.ue()?;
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

    let vui_present = br.bit()? == 1;
    if vui_present {
        let aspect_ratio_info_present = br.bit()? == 1;
        if aspect_ratio_info_present {
            let aspect_ratio_idc = br.bits(8)?;
            if aspect_ratio_idc == 255 {
                let _sar_width = br.bits(16)?;
                let _sar_height = br.bits(16)?;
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
            let _num_units_in_tick = br.bits(32)?;
            let _time_scale = br.bits(32)?;
            let _fixed_frame_rate_flag = br.bit()?;
        }
        let nal_hrd_present = br.bit()? == 1;
        if nal_hrd_present {
            parse_hrd_parameters(&mut br)?;
        }
        let vcl_hrd_present = br.bit()? == 1;
        if vcl_hrd_present {
            parse_hrd_parameters(&mut br)?;
        }
        if nal_hrd_present || vcl_hrd_present {
            let _low_delay_hrd_flag = br.bit()?;
        }
        let _pic_struct_present_flag = br.bit()?;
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

    Ok(Sps {
        id,
        profile_idc,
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
    })
}

fn parse_hrd_parameters(br: &mut BitReader) -> R<()> {
    let cpb_cnt_minus1 = br.ue()?;
    let _bit_rate_scale = br.bits(4)?;
    let _cpb_size_scale = br.bits(4)?;
    for _ in 0..=cpb_cnt_minus1 {
        let _bit_rate_value_minus1 = br.ue()?;
        let _cpb_size_value_minus1 = br.ue()?;
        let _cbr_flag = br.bit()?;
    }
    let _initial_cpb_removal_delay_length_minus1 = br.bits(5)?;
    let _cpb_removal_delay_length_minus1 = br.bits(5)?;
    let _dpb_output_delay_length_minus1 = br.bits(5)?;
    let _time_offset_length = br.bits(5)?;
    Ok(())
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

fn parse_pps(data: &[u8], sps_map: &HashMap<u32, Sps>) -> R<Pps> {
    let mut br = BitReader::new(data);
    let id = br.ue()?;
    let sps_id = br.ue()?;
    let entropy_coding_mode_flag = br.bit()? == 1;
    let bottom_field_pic_order_in_frame_present_flag = br.bit()? == 1;
    let num_slice_groups_minus1 = br.ue()?;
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
            let n_8x8 = if chroma_format_idc != 3 { 2 } else { 6 };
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

    if !sps.frame_mbs_only_flag {
        let field_pic_flag = br.bit()? == 1;
        if field_pic_flag {
            let _bottom_field_flag = br.bit()?;
        }
    }

    let is_idr = nal_type == 5;
    let idr_pic_id = if is_idr { Some(br.ue()?) } else { None };

    let mut pic_order_cnt_lsb = 0u32;
    let mut delta_pic_order_cnt_bottom = 0i32;
    let mut delta_pic_order_cnt = [0i32; 2];
    if sps.pic_order_cnt_type == 0 {
        let poc_bits = sps.log2_max_pic_order_cnt_lsb_minus4 + 4;
        pic_order_cnt_lsb = br.bits(poc_bits)?;
        if pps.bottom_field_pic_order_in_frame_present_flag && sps.frame_mbs_only_flag {
            delta_pic_order_cnt_bottom = br.se()?;
        }
    } else if sps.pic_order_cnt_type == 1 && !sps.delta_pic_order_always_zero_flag {
        delta_pic_order_cnt[0] = br.se()?;
        if pps.bottom_field_pic_order_in_frame_present_flag && sps.frame_mbs_only_flag {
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
            // Frame pictures allow at most 16 entries per list (7.4.3).
            if minus1[l] > 15 {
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
}

impl Picture {
    /// Working picture for one access unit. It takes the sample planes of an
    /// earlier picture that is no longer needed, when there are any. Reused
    /// planes hold stale samples: every macroblock of the picture is
    /// reconstructed before anything reads them (decode_picture refuses a
    /// picture with a macroblock missing). The macroblock array is reused
    /// the same way, with `present` cleared; each macroblock is reset when
    /// it is decoded.
    fn new(sps: &Sps, refstate: &mut dpb::RefState) -> Self {
        let width_mbs = sps.pic_width_in_mbs_minus1 + 1;
        let height_mbs = (2 - sps.frame_mbs_only_flag as u32) * (sps.pic_height_in_map_units_minus1 + 1);
        let luma_w = (width_mbs * 16) as usize;
        let luma_h = (height_mbs * 16) as usize;
        let chroma_w = luma_w / 2;
        let chroma_h = luma_h / 2;
        let luma_len = luma_w * luma_h;
        let chroma_len = if refstate.only_luma { 0 } else { chroma_w * chroma_h };
        let spare = refstate.take_planes(luma_len, chroma_len);
        let [luma, cb, cr] =
            spare.unwrap_or_else(|| [vec![0u8; luma_len], vec![0u8; chroma_len], vec![0u8; chroma_len]]);
        let mb_count = (width_mbs * height_mbs) as usize;
        let mbs = match refstate.take_mbs(mb_count) {
            Some(mut mbs) => {
                for m in mbs.iter_mut() {
                    m.present = false;
                }
                mbs
            }
            None => vec![MbInfo::default(); mb_count],
        };
        Picture { width_mbs, height_mbs, luma_w, luma_h, luma, cb, cr, mbs }
    }

    /// False in a request for the luma samples alone.
    pub fn has_chroma(&self) -> bool {
        !self.cb.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Decoder (per-picture working state)
// ---------------------------------------------------------------------------

pub struct Decoder {
    pub sps_map: HashMap<u32, Sps>,
    pub pps_map: HashMap<u32, Pps>,
    pub pic: Picture,
    pub sps: Sps,
    pub pps: Pps,
    pub scale: transform::LevelScale,
    pub slice_qp: i32,
    pub deblock_idc: u32,
    pub alpha_c0_offset: i32,
    pub beta_offset: i32,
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
    /// Deblocking parameters per slice, indexed by slice_id.
    pub slice_deblock: Vec<SliceDeblock>,
    /// Last macroblock address passed to `mb_xy` and its position.
    pub xy_cache: std::cell::Cell<(usize, u32, u32)>,
}

/// Deblocking controls of one slice (7.4.3).
#[derive(Clone, Copy)]
pub struct SliceDeblock {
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
        profile_idc: sps.profile_idc,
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
) -> Result<(String, Vec<DecodedFrame>), PErr> {
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    decode_with_workers(codec, config, access_units, timescale, deadline_ms, workers)
}

/// Decode the access units like [`decode`], but return only the frame of the
/// last one (`last_only`, backend contract §6.1). They are taken one after the
/// other, as by [`Frames`].
pub fn decode_last(
    codec: &str,
    config: &Config,
    access_units: impl IntoIterator<Item = R<AccessUnitIn>>,
    timescale: u32,
    deadline_ms: Option<u64>,
) -> R<(String, DecodedFrame)> {
    let mut frames = Frames::new(codec, config, access_units.into_iter(), timescale, deadline_ms)?;
    while let Some(access_unit) = frames.access_units.next() {
        let picture = frames.sequence.decode(&access_unit?)?;
        if frames.access_units.peek().is_none() {
            return Ok((frames.backend_id().to_string(), picture.into_frame(&mut frames.sequence.refstate)));
        }
        picture.release(&mut frames.sequence.refstate);
    }
    Err(backend_failure("the request has no last access unit"))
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
        let frame = access_unit.and_then(|access_unit| self.sequence.frame(&access_unit));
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
    /// The number of the next access unit.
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
        let picture = self.0.decode(access_unit)?;
        let (frame, crop) = (&picture.frame, &picture.crop);
        let seen = look(&Luma {
            data: &picture.planes()[0][crop.top * crop.src_w + crop.left..],
            stride: crop.src_w,
            width: frame.width,
            height: frame.height,
            full_range: frame.color.full_range,
        });
        picture.release(&mut self.0.refstate);
        Ok(seen)
    }
}

impl<'a> Sequence<'a> {
    fn new(codec: &str, config: &'a Config, only_luma: bool, timescale: u32, deadline_ms: Option<u64>) -> R<Self> {
        let start = Instant::now();
        check_request(codec, config, false, timescale, deadline_ms)?;
        let (sps_map, pps_map) = parameter_sets(config)?;
        let (caps, refstate) = (capabilities(), dpb::RefState::new(only_luma));
        Ok(Sequence { config, deadline_ms, start, caps, sps_map, pps_map, refstate, next: 0 })
    }

    /// The frame of the next access unit.
    fn frame(&mut self, access_unit: &AccessUnitIn) -> R<DecodedFrame> {
        let picture = self.decode(access_unit)?;
        Ok(picture.into_frame(&mut self.refstate))
    }

    fn decode(&mut self, au: &AccessUnitIn) -> R<Decoded> {
        let (config, sps_map, pps_map) = (self.config, &mut self.sps_map, &mut self.pps_map);
        let number = self.next;
        if number == 0 {
            check_first_picture(config, au, sps_map, pps_map, &self.caps)?;
        }
        check_deadline(self.start, self.deadline_ms)?;
        let (slice_nals, _) = slices_of(au, number == 0, config, sps_map, pps_map)?;
        let picture = decode_picture(sps_map, pps_map, &slice_nals, &self.caps, number, au.pts, &mut self.refstate)?;
        self.next += 1;
        Ok(picture)
    }
}

/// `decode` with an explicit number of worker threads. The response does
/// not depend on `workers` (backend contract §8): 1 decodes the request
/// serially, more than 1 decodes the IDR-bounded parts of the request
/// side by side (see `plan_chunks`).
pub fn decode_with_workers(
    codec: &str,
    config: &Config,
    access_units: &[AccessUnitIn],
    timescale: u32,
    deadline_ms: Option<u64>,
    workers: usize,
) -> Result<(String, Vec<DecodedFrame>), PErr> {
    let start = Instant::now();
    check_request(codec, config, access_units.is_empty(), timescale, deadline_ms)?;
    let (mut sps_map, mut pps_map) = parameter_sets(config)?;
    let caps = capabilities();
    check_first_picture(config, &access_units[0], &mut sps_map, &mut pps_map, &caps)?;

    let mut frames = match plan_chunks(config, access_units, &sps_map, &pps_map, workers) {
        Some(chunks) => decode_chunks(config, access_units, &caps, &chunks, start, deadline_ms, workers)?,
        None => {
            let never = AtomicUsize::new(usize::MAX);
            decode_range(
                config,
                access_units,
                0..access_units.len(),
                &caps,
                &mut sps_map,
                &mut pps_map,
                start,
                deadline_ms,
                (&never, 0),
                workers.saturating_sub(1),
            )?
        }
    };

    frames.sort_by(|a, b| (a.pts, a.source_index).cmp(&(b.pts, b.source_index)));

    Ok((caps.backend_id.to_string(), frames))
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
    config: &Config,
    first_au: &AccessUnitIn,
    sps_map: &mut HashMap<u32, Sps>,
    pps_map: &mut HashMap<u32, Pps>,
    caps: &Capabilities,
) -> R<()> {
    let nals = split_nals(&first_au.data, config.nal_length_size)?;
    let mut found: Option<u32> = None; // pps_id
    for nal in &nals {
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

/// The slices of an access unit, after its parameter sets have been added to
/// the maps. The second value says whether there were any.
fn slices_of<'a>(
    au: &'a AccessUnitIn,
    is_first: bool,
    config: &Config,
    sps_map: &mut HashMap<u32, Sps>,
    pps_map: &mut HashMap<u32, Pps>,
) -> R<(Vec<&'a [u8]>, bool)> {
    let nals = split_nals(&au.data, config.nal_length_size)?;

    // register in-band parameter sets first
    let mut changed = false;
    for nal in &nals {
        let nt = nal_type_of(nal)?;
        if nt == 7 || nt == 8 {
            add_inband_params(nal, sps_map, pps_map)?;
            changed = true;
        }
    }

    // collect slice NALs, verify presence
    let mut slice_nals: Vec<&'a [u8]> = Vec::new();
    let mut any_idr = false;
    let mut any_non_idr = false;
    for nal in &nals {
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
    Ok((slice_nals, changed))
}

// ---------------------------------------------------------------------------
// Access unit loop, serial and in IDR-bounded chunks
// ---------------------------------------------------------------------------

/// Decode the access units `range` in order, starting from an empty
/// reference state. `sps_map` / `pps_map` hold the parameter sets known
/// before the first access unit of the range. `stop` is (index of the
/// first chunk known to have failed, index of this chunk): once an
/// earlier chunk has failed, the frames of this one are not needed and
/// the range is abandoned.
///
/// With `helpers` > 0, that many more threads take work off this one
/// (backend contract §8): pictures that are not used for reference are
/// decoded there while this thread goes on to the next access unit, and
/// the display area of each reference picture is copied into its frame
/// there. The frames and the error are those of `helpers` = 0.
fn decode_range<'a>(
    config: &Config,
    access_units: &'a [AccessUnitIn],
    range: std::ops::Range<usize>,
    caps: &Capabilities,
    sps_map: &mut HashMap<u32, Sps>,
    pps_map: &mut HashMap<u32, Pps>,
    start: Instant,
    deadline_ms: Option<u64>,
    stop: (&AtomicUsize, usize),
    helpers: usize,
) -> R<Vec<DecodedFrame>> {
    let ctx = RangeCtx { config, access_units, caps, start, deadline_ms, stop };
    if helpers == 0 || range.len() < 2 {
        return decode_range_on(&ctx, range, sps_map, pps_map, None);
    }
    let (job_tx, job_rx) = std::sync::mpsc::sync_channel::<Job<'a>>(helpers * 2);
    let job_rx = Mutex::new(job_rx);
    let (done_tx, done_rx) = std::sync::mpsc::channel::<Done>();
    std::thread::scope(|scope| {
        let mut spawned = 0usize;
        for _ in 0..helpers {
            let done_tx = done_tx.clone();
            let (job_rx, ctx) = (&job_rx, &ctx);
            let work = move || loop {
                // The lock is held while waiting: one helper waits for the
                // next job, the others wait for the lock.
                let job = match job_rx.lock() {
                    Ok(rx) => rx.recv(),
                    Err(_) => return,
                };
                let Ok(job) = job else { return };
                let done = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_job(ctx, job))) {
                    Ok(done) => done,
                    Err(payload) => Done::Panicked(payload),
                };
                if done_tx.send(done).is_err() {
                    return;
                }
            };
            // The stack size of a main thread, as for the chunk workers.
            if std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(scope, work).is_ok() {
                spawned += 1;
            }
        }
        drop(done_tx);
        if spawned == 0 {
            drop(job_tx);
            return decode_range_on(&ctx, range, sps_map, pps_map, None);
        }
        let side = Side { jobs: job_tx, done: done_rx, outstanding: 0, first_err: None };
        decode_range_on(&ctx, range, sps_map, pps_map, Some(side))
    })
}

/// What every access unit of a range is decoded with.
struct RangeCtx<'a, 'b> {
    config: &'b Config,
    access_units: &'a [AccessUnitIn],
    caps: &'b Capabilities,
    start: Instant,
    deadline_ms: Option<u64>,
    stop: (&'b AtomicUsize, usize),
}

impl RangeCtx<'_, '_> {
    /// The checks of an access unit boundary (backend contract §10).
    fn check_boundary(&self) -> R<()> {
        if self.stop.0.load(Ordering::Relaxed) < self.stop.1 {
            return Err(backend_failure("abandoned after an earlier part of the request failed"));
        }
        check_deadline(self.start, self.deadline_ms)
    }
}

/// Work handed to a helper thread. `slot` is the position of the frame
/// in the range.
enum Job<'a> {
    /// Decode a picture that is not used for reference, from the
    /// reference state and the parameter sets of its access unit.
    Decode {
        slot: usize,
        au_index: u32,
        pts: i64,
        slice_nals: Vec<&'a [u8]>,
        params: Arc<(HashMap<u32, Sps>, HashMap<u32, Pps>)>,
        state: dpb::RefState,
    },
    /// Fill the planes of the frame of a stored reference picture.
    Copy { slot: usize, late: LateCopy },
}

enum Done {
    /// `state` comes back for its spare buffers.
    Decoded { slot: usize, result: R<DecodedFrame>, state: dpb::RefState },
    Copied { slot: usize, planes: [Plane; 3] },
    Panicked(Box<dyn std::any::Any + Send>),
}

fn run_job(ctx: &RangeCtx, job: Job) -> Done {
    match job {
        Job::Decode { slot, au_index, pts, slice_nals, params, mut state } => {
            // The boundary was checked when the access unit was reached;
            // this is the check at the actual start of its decoding.
            let result = ctx.check_boundary().and_then(|_| {
                decode_picture(&params.0, &params.1, &slice_nals, ctx.caps, au_index, pts, &mut state)
                    .map(|picture| picture.into_frame(&mut state))
            });
            Done::Decoded { slot, result, state }
        }
        Job::Copy { slot, late } => {
            let pic = &late.pic;
            Done::Copied { slot, planes: late.crop.copy_planes(&pic.luma, &pic.cb, &pic.cr) }
        }
    }
}

/// The helper threads of one range, seen from the thread that walks the
/// access units.
struct Side<'a> {
    jobs: std::sync::mpsc::SyncSender<Job<'a>>,
    done: std::sync::mpsc::Receiver<Done>,
    /// Jobs sent whose result has not been taken yet.
    outstanding: usize,
    /// The failed job with the lowest slot.
    first_err: Option<(usize, PErr)>,
}

impl<'a> Side<'a> {
    fn send(&mut self, job: Job<'a>) -> R<()> {
        self.jobs.send(job).map_err(|_| backend_failure("decoding threads stopped early"))?;
        self.outstanding += 1;
        Ok(())
    }

    fn take(&mut self, done: Done, frames: &mut [Option<DecodedFrame>], refstate: &mut dpb::RefState) {
        self.outstanding -= 1;
        match done {
            Done::Decoded { slot, result, state } => {
                refstate.take_spares(state);
                match result {
                    Ok(frame) => frames[slot] = Some(frame),
                    Err(e) => {
                        if self.first_err.as_ref().map_or(true, |(s, _)| slot < *s) {
                            self.first_err = Some((slot, e));
                        }
                    }
                }
            }
            Done::Copied { slot, planes } => {
                if let Some(frame) = frames[slot].as_mut() {
                    frame.planes = planes;
                }
            }
            Done::Panicked(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Take the results that are ready, without waiting.
    fn poll(&mut self, frames: &mut [Option<DecodedFrame>], refstate: &mut dpb::RefState) {
        while let Ok(done) = self.done.try_recv() {
            self.take(done, frames, refstate);
        }
    }

    /// Wait for every job that was sent and return the failed one with
    /// the lowest slot, if any.
    fn finish(mut self, frames: &mut [Option<DecodedFrame>], refstate: &mut dpb::RefState) -> R<Option<(usize, PErr)>> {
        while self.outstanding > 0 {
            match self.done.recv() {
                Ok(done) => self.take(done, frames, refstate),
                Err(_) => return Err(backend_failure("decoding threads stopped early")),
            }
        }
        Ok(self.first_err.take())
    }
}

fn decode_range_on<'a>(
    ctx: &RangeCtx<'a, '_>,
    range: std::ops::Range<usize>,
    sps_map: &mut HashMap<u32, Sps>,
    pps_map: &mut HashMap<u32, Pps>,
    mut side: Option<Side<'a>>,
) -> R<Vec<DecodedFrame>> {
    let base = range.start;
    let mut frames: Vec<Option<DecodedFrame>> = Vec::new();
    frames.resize_with(range.len(), || None);
    // Reference state of this request: empty at the start, reset by IDR.
    let mut refstate = dpb::RefState::new(false);
    // The parameter sets as a job gets them; None after they changed.
    let mut shared_params: Option<Arc<(HashMap<u32, Sps>, HashMap<u32, Pps>)>> = None;

    // The first access unit, in decoding order, that failed on this thread.
    let mut failed: Option<(usize, PErr)> = None;
    for au_index in range {
        if let Some(side) = side.as_mut() {
            side.poll(&mut frames, &mut refstate);
            if side.first_err.is_some() {
                // An earlier access unit failed on a helper; nothing after
                // it is needed.
                break;
            }
        }
        let res = decode_access_unit(
            ctx,
            au_index,
            base,
            sps_map,
            pps_map,
            &mut refstate,
            &mut frames,
            &mut side,
            &mut shared_params,
        );
        if let Err(e) = res {
            failed = Some((au_index - base, e));
            break;
        }
    }

    // The error of the request is that of the access unit that fails
    // first in decoding order, wherever it was decoded.
    if let Some(side) = side {
        if let Some((slot, e)) = side.finish(&mut frames, &mut refstate)? {
            if failed.as_ref().map_or(true, |(s, _)| slot < *s) {
                return Err(e);
            }
        }
    }
    if let Some((_, e)) = failed {
        return Err(e);
    }
    let mut out = Vec::with_capacity(frames.len());
    for frame in frames {
        out.push(frame.ok_or_else(|| backend_failure("an access unit was not decoded"))?);
    }
    Ok(out)
}

/// One step of the access unit loop: decode the access unit here, or
/// advance the reference state past it and hand its picture to a helper.
fn decode_access_unit<'a>(
    ctx: &RangeCtx<'a, '_>,
    au_index: usize,
    base: usize,
    sps_map: &mut HashMap<u32, Sps>,
    pps_map: &mut HashMap<u32, Pps>,
    refstate: &mut dpb::RefState,
    frames: &mut [Option<DecodedFrame>],
    side: &mut Option<Side<'a>>,
    shared_params: &mut Option<Arc<(HashMap<u32, Sps>, HashMap<u32, Pps>)>>,
) -> R<()> {
    let au = &ctx.access_units[au_index];
    let slot = au_index - base;
    ctx.check_boundary()?;
    let (slice_nals, changed) = slices_of(au, au_index == 0, ctx.config, sps_map, pps_map)?;
    if changed {
        *shared_params = None;
    }

    let Some(side) = side.as_mut() else {
        let picture = decode_picture(sps_map, pps_map, &slice_nals, ctx.caps, au_index as u32, au.pts, refstate)?;
        frames[slot] = Some(picture.into_frame(refstate));
        return Ok(());
    };

    if nal_ref_idc_of(slice_nals[0]) == 0 {
        // Not used for reference: later access units need only what its
        // first slice header leaves in the reference state.
        let mut state = refstate.snapshot();
        let before = refstate.snapshot();
        if advance_past_non_ref(sps_map, pps_map, slice_nals[0], refstate).is_ok() {
            refstate.reclaim();
            refstate.lend_spares(&mut state);
            let params = shared_params.get_or_insert_with(|| Arc::new((sps_map.clone(), pps_map.clone()))).clone();
            return side.send(Job::Decode { slot, au_index: au_index as u32, pts: au.pts, slice_nals, params, state });
        }
        // The headers alone do not get past this access unit. Decode it
        // here from the state it started with, as the serial loop does;
        // that gives its error.
        refstate.restore(before);
    }

    // The frame gets its planes from a stored picture on a helper.
    let picture = decode_picture(sps_map, pps_map, &slice_nals, ctx.caps, au_index as u32, au.pts, refstate)?;
    match picture {
        Decoded { frame, crop, samples: SamplesOf::Stored(pic) } => {
            frames[slot] = Some(frame);
            side.send(Job::Copy { slot, late: LateCopy { pic, crop } })
        }
        loose => {
            frames[slot] = Some(loose.into_frame(refstate));
            Ok(())
        }
    }
}

/// A run of access units that starts at an IDR access unit, with the
/// parameter sets known before its first access unit.
struct Chunk {
    range: std::ops::Range<usize>,
    params: Arc<(HashMap<u32, Sps>, HashMap<u32, Pps>)>,
}

/// Split the request at its IDR access units (every slice NAL unit of
/// the access unit is of type 5). An IDR picture empties the reference
/// state and its picture order and frame_num derivations use nothing
/// from earlier pictures (8.2.1, 8.2.5.1), so the only thing a chunk
/// needs from the access units before it is the parameter sets they
/// carried; those are collected here, in order.
///
/// Returns None when the request is to be decoded serially: one worker,
/// fewer than two chunks, or an access unit that cannot be split or
/// whose parameter sets do not parse. In that last case the serial loop
/// meets the same problem at the same place and reports it, after
/// whatever error comes before it.
fn plan_chunks(
    config: &Config,
    access_units: &[AccessUnitIn],
    sps_map: &HashMap<u32, Sps>,
    pps_map: &HashMap<u32, Pps>,
    workers: usize,
) -> Option<Vec<Chunk>> {
    if workers < 2 || access_units.len() < 2 {
        return None;
    }
    let mut sps_map = sps_map.clone();
    let mut pps_map = pps_map.clone();
    let mut params = Arc::new((sps_map.clone(), pps_map.clone()));
    let mut changed = false;
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut chunk_start = 0usize;

    for (au_index, au) in access_units.iter().enumerate() {
        let nals = split_nals(&au.data, config.nal_length_size).ok()?;
        let mut any_idr = false;
        let mut any_non_idr = false;
        for nal in &nals {
            match nal_type_of(nal).ok()? {
                5 => any_idr = true,
                1 => any_non_idr = true,
                _ => {}
            }
        }
        if au_index > 0 && any_idr && !any_non_idr {
            chunks.push(Chunk { range: chunk_start..au_index, params: params.clone() });
            chunk_start = au_index;
            if changed {
                params = Arc::new((sps_map.clone(), pps_map.clone()));
                changed = false;
            }
        }
        for nal in &nals {
            let nt = nal_type_of(nal).ok()?;
            if nt == 7 || nt == 8 {
                add_inband_params(nal, &mut sps_map, &mut pps_map).ok()?;
                changed = true;
            }
        }
    }
    chunks.push(Chunk { range: chunk_start..access_units.len(), params });
    if chunks.len() < 2 {
        return None;
    }
    Some(chunks)
}

/// Decode the chunks on up to `workers` threads and join their frames in
/// request order. The first error in request order is the error of the
/// request, as in the serial loop: a chunk after a failed one is not
/// needed, a chunk before it still runs to its end.
fn decode_chunks(
    config: &Config,
    access_units: &[AccessUnitIn],
    caps: &Capabilities,
    chunks: &[Chunk],
    start: Instant,
    deadline_ms: Option<u64>,
    workers: usize,
) -> R<Vec<DecodedFrame>> {
    let next = AtomicUsize::new(0);
    let first_failed = AtomicUsize::new(usize::MAX);
    let n_workers = workers.min(chunks.len());
    // Threads that the chunks leave unused help inside each chunk.
    let helpers = (workers / n_workers).saturating_sub(1);

    let run = || -> Vec<(usize, R<Vec<DecodedFrame>>)> {
        let mut done = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= chunks.len() || first_failed.load(Ordering::Relaxed) < i {
                break;
            }
            let chunk = &chunks[i];
            let mut sps_map = chunk.params.0.clone();
            let mut pps_map = chunk.params.1.clone();
            let res = decode_range(
                config,
                access_units,
                chunk.range.clone(),
                caps,
                &mut sps_map,
                &mut pps_map,
                start,
                deadline_ms,
                (&first_failed, i),
                helpers,
            );
            if res.is_err() {
                first_failed.fetch_min(i, Ordering::Relaxed);
            }
            done.push((i, res));
        }
        done
    };

    let mut results: Vec<Option<R<Vec<DecodedFrame>>>> = Vec::new();
    results.resize_with(chunks.len(), || None);
    let mut spawn_failed = false;
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 1..n_workers {
            // The same stack size as a main thread usually has, so that a
            // worker can decode whatever the serial loop can.
            match std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(scope, &run) {
                Ok(h) => handles.push(h),
                Err(_) => spawn_failed = true,
            }
        }
        // The calling thread works too; with no helper it decodes every chunk.
        for (i, res) in run() {
            results[i] = Some(res);
        }
        for h in handles {
            match h.join() {
                Ok(list) => {
                    for (i, res) in list {
                        results[i] = Some(res);
                    }
                }
                Err(payload) => std::panic::resume_unwind(payload),
            }
        }
    });
    let _ = spawn_failed; // chunks a missing helper would have taken were decoded by the others

    let mut frames = Vec::with_capacity(access_units.len());
    for res in results {
        match res {
            Some(Ok(list)) => frames.extend(list),
            Some(Err(e)) => return Err(e),
            // Only chunks after a failed one are left undecoded, and the
            // failed one has already returned above.
            None => return Err(backend_failure("a part of the request was not decoded")),
        }
    }
    Ok(frames)
}

// ---------------------------------------------------------------------------
// Picture decoding orchestration
// ---------------------------------------------------------------------------

/// Whether a slice belongs to a redundant coded picture. This is a second,
/// often coarser version of a picture, for receivers that lost slices of the
/// first one. All slices of the first one are here, so it has no use (§7.4.3).
/// A header that cannot be read is left to the caller, which reports it.
fn is_redundant(nal: &[u8], slice: &[u8], sps_map: &HashMap<u32, Sps>, pps_map: &HashMap<u32, Pps>) -> bool {
    let read = || {
        let mut br = BitReader::new(slice);
        let (_first_mb, _slice_type) = (br.ue()?, br.ue()?);
        let pps = pps_map.get(&br.ue()?).filter(|pps| pps.redundant_pic_cnt_present_flag);
        let Some((pps, sps)) = pps.and_then(|pps| Some((pps, sps_map.get(&pps.sps_id)?))) else {
            return Ok(false);
        };
        let header = parse_slice_header(&mut BitReader::new(slice), sps, pps, nal_type_of(nal)?, nal_ref_idc_of(nal))?;
        R::Ok(header.redundant_pic_cnt > 0)
    };
    read().unwrap_or(false)
}

/// Decode the picture of one access unit and update the reference state.
///
/// The samples stay where they are. The caller copies the display area, looks
/// at it, or does without it.
fn decode_picture(
    sps_map: &HashMap<u32, Sps>,
    pps_map: &HashMap<u32, Pps>,
    slice_nals: &[&[u8]],
    caps: &Capabilities,
    au_index: u32,
    pts: i64,
    refstate: &mut dpb::RefState,
) -> R<Decoded> {
    // Resolve the SPS/PPS of the first slice to size the picture.
    let mut slices = vec![rbsp_of_nal(slice_nals[0])?];
    let first_pps_id = {
        let mut br = BitReader::new(&slices[0]);
        let _fmb = br.ue()?;
        let _st = br.ue()?;
        br.ue()?
    };
    let first_pps = pps_map
        .get(&first_pps_id)
        .ok_or_else(|| invalid_bitstream("slice references a missing PPS"))?
        .clone();
    let picture_sps = sps_map
        .get(&first_pps.sps_id)
        .ok_or_else(|| invalid_bitstream("PPS references a missing SPS"))?
        .clone();

    let reqs = requirements_of(&picture_sps);
    check_capabilities(&reqs, caps)?;

    if first_pps.num_slice_groups_minus1 > 0 {
        return Err(backend_failure("FMO (num_slice_groups_minus1 > 0) is not supported"));
    }

    // Buffers of reference pictures that the previous picture's marking
    // released are free now: no reference list is alive between pictures.
    refstate.reclaim();
    let pic = Picture::new(&picture_sps, refstate);
    let scale = transform::LevelScale::new(&resolve_scaling_lists(&picture_sps, &first_pps));

    let mut dec = Decoder {
        sps_map: sps_map.clone(),
        pps_map: pps_map.clone(),
        pic,
        sps: picture_sps.clone(),
        pps: first_pps.clone(),
        scale,
        slice_qp: 0,
        deblock_idc: 0,
        alpha_c0_offset: 0,
        beta_offset: 0,
        slice_id: 0,
        prev_mb_qp_delta_nonzero: false,
        slice_kind: SliceKind::I,
        ref_lists: [Vec::new(), Vec::new()],
        num_ref_idx_active: [0, 0],
        direct_spatial: false,
        weight_mode: 0,
        pwt: None,
        cabac_init_idc: 0,
        cur_poc: 0,
        slice_deblock: Vec::with_capacity(slice_nals.len()),
        xy_cache: std::cell::Cell::new((usize::MAX, 0, 0)),
    };

    let pic_size_in_mbs = (dec.pic.width_mbs * dec.pic.height_mbs) as usize;

    // Precompute each slice's first_mb for end-of-slice bounding.
    let mut nals = vec![slice_nals[0]];
    let mut first_mbs: Vec<u32> = vec![BitReader::new(&slices[0]).ue()?];
    for nal in &slice_nals[1..] {
        let slice = rbsp_of_nal(nal)?;
        if is_redundant(nal, &slice, sps_map, pps_map) {
            continue;
        }
        first_mbs.push(BitReader::new(&slice).ue()?);
        slices.push(slice);
        nals.push(nal);
    }

    let mut first_slice = true;
    let mut first_sh: Option<SliceHeader> = None;
    let mut pic_start: Option<dpb::PicStart> = None;

    for (idx, nal) in nals.iter().enumerate() {
        let nal_type = nal_type_of(nal)?;
        let nal_ref_idc = nal_ref_idc_of(nal);
        let mut br = BitReader::new(&slices[idx]);

        // Resolve this slice's PPS/SPS.
        // We need pps_id first; parse_slice_header needs sps+pps already,
        // so peek pps_id the same way as above.
        let pps_id = {
            let mut probe = BitReader::new(&slices[idx]);
            let _fmb = probe.ue()?;
            let _st = probe.ue()?;
            probe.ue()?
        };
        let pps = pps_map
            .get(&pps_id)
            .ok_or_else(|| invalid_bitstream("slice references a missing PPS"))?
            .clone();
        if pps.num_slice_groups_minus1 > 0 {
            return Err(backend_failure("FMO (num_slice_groups_minus1 > 0) is not supported"));
        }
        let sps = sps_map
            .get(&pps.sps_id)
            .ok_or_else(|| invalid_bitstream("PPS references a missing SPS"))?
            .clone();

        if first_slice {
            if sps.id != picture_sps.id {
                let reqs2 = requirements_of(&sps);
                check_capabilities(&reqs2, caps)?;
            }
        } else if sps.id != dec.sps.id {
            return Err(invalid_bitstream("SPS change within a picture is not supported"));
        }

        let sh = parse_slice_header(&mut br, &sps, &pps, nal_type, nal_ref_idc)?;

        if sh.is_idr && sh.kind != SliceKind::I {
            return Err(invalid_bitstream("non-I slice_type found in IDR access unit"));
        }
        if first_slice && (sh.first_mb_in_slice != 0 || sh.redundant_pic_cnt != 0) {
            return Err(invalid_bitstream("first slice of a picture must start at MB 0"));
        }

        // Picture-level derivations happen once, from the first slice; the
        // other slices of the picture must agree with it (7.4.1.2.4).
        match (&first_sh, &pic_start) {
            (Some(f), Some(_)) => {
                if sh.frame_num != f.frame_num
                    || (sh.nal_ref_idc == 0) != (f.nal_ref_idc == 0)
                    || sh.idr_pic_id != f.idr_pic_id
                    || sh.pic_order_cnt_lsb != f.pic_order_cnt_lsb
                    || sh.delta_pic_order_cnt_bottom != f.delta_pic_order_cnt_bottom
                    || sh.delta_pic_order_cnt != f.delta_pic_order_cnt
                {
                    return Err(invalid_bitstream("slices of one access unit belong to different pictures"));
                }
            }
            _ => {
                let start = refstate.begin_picture(&sps, &sh)?;
                dec.cur_poc = start.poc();
                pic_start = Some(start);
            }
        }

        dec.sps = sps;
        dec.pps = pps.clone();
        dec.scale = transform::LevelScale::new(&resolve_scaling_lists(&dec.sps, &dec.pps));
        dec.slice_qp = clamp_i32(26 + dec.pps.pic_init_qp_minus26 + sh.slice_qp_delta, 0, 51);
        dec.deblock_idc = sh.disable_deblocking_filter_idc;
        dec.alpha_c0_offset = sh.slice_alpha_c0_offset_div2 * 2;
        dec.beta_offset = sh.slice_beta_offset_div2 * 2;
        dec.slice_id = idx as u32;
        dec.prev_mb_qp_delta_nonzero = false;
        dec.slice_kind = sh.kind;
        dec.num_ref_idx_active = sh.num_ref_idx_active;
        dec.direct_spatial = sh.direct_spatial_mv_pred;
        dec.weight_mode = match sh.kind {
            SliceKind::P if dec.pps.weighted_pred_flag => 1,
            SliceKind::B if dec.pps.weighted_bipred_idc == 1 => 1,
            SliceKind::B if dec.pps.weighted_bipred_idc == 2 => 2,
            _ => 0,
        };
        dec.pwt = sh.pwt.clone();
        dec.cabac_init_idc = sh.cabac_init_idc;
        dec.ref_lists = refstate.build_ref_lists(&dec.sps, &sh, dec.cur_poc)?;
        dec.slice_deblock.push(SliceDeblock {
            idc: sh.disable_deblocking_filter_idc,
            alpha_c0_offset: sh.slice_alpha_c0_offset_div2 * 2,
            beta_offset: sh.slice_beta_offset_div2 * 2,
        });

        let end_mb = if idx + 1 < first_mbs.len() {
            first_mbs[idx + 1] as usize
        } else {
            pic_size_in_mbs
        };
        let start_mb = sh.first_mb_in_slice as usize;
        if start_mb >= end_mb || end_mb > pic_size_in_mbs {
            return Err(invalid_bitstream("slice macroblock range out of bounds"));
        }

        decode_slice(&mut dec, &mut br, start_mb, end_mb)?;

        if first_slice {
            first_sh = Some(sh);
        }
        first_slice = false;
    }

    for mb in &dec.pic.mbs {
        if !mb.present {
            return Err(invalid_bitstream("picture has undecoded macroblocks"));
        }
    }

    deblock::deblock_picture(&mut dec)?;

    let (disp_w, disp_h) = dec.sps.display_size();
    let first_sh = first_sh.ok_or_else(|| backend_failure("picture without a slice header"))?;
    let pic_start = pic_start.ok_or_else(|| backend_failure("picture without picture order state"))?;
    let crop = CropRect::of(&dec.sps, dec.pic.luma_w, disp_w, disp_h);
    let pic = std::mem::replace(
        &mut dec.pic,
        Picture { width_mbs: 0, height_mbs: 0, luma_w: 0, luma_h: 0, luma: Vec::new(), cb: Vec::new(), cr: Vec::new(), mbs: Vec::new() },
    );

    // Store the deblocked picture as a reference when it is one, then
    // apply reference picture marking (8.2.5). A stored picture does not
    // change any more, and keeps its planes until nothing refers to it.
    let samples = if first_sh.nal_ref_idc != 0 {
        SamplesOf::Stored(Arc::new(dpb::RefPic {
            id: au_index as i32,
            poc: dpb::RefState::stored_poc(&pic_start, &first_sh),
            luma_w: pic.luma_w,
            luma_h: pic.luma_h,
            luma: pic.luma,
            cb: pic.cb,
            cr: pic.cr,
            mbs: pic.mbs,
        }))
    } else {
        refstate.give_mbs(pic.mbs);
        SamplesOf::Loose([pic.luma, pic.cb, pic.cr])
    };
    let frame = DecodedFrame {
        source_index: au_index,
        pts,
        random_access: first_sh.is_idr,
        width: disp_w,
        height: disp_h,
        planes: no_planes(),
        color: ColorInfo {
            colour_primaries: dec.sps.colour_primaries,
            transfer_characteristics: dec.sps.transfer_characteristics,
            matrix_coefficients: dec.sps.matrix_coefficients,
            full_range: dec.sps.full_range,
        },
    };
    let stored = match &samples {
        SamplesOf::Stored(pic) => Some(pic.clone()),
        SamplesOf::Loose(_) => None,
    };
    refstate.end_picture(&dec.sps, &first_sh, &pic_start, stored)?;

    Ok(Decoded { frame, crop, samples })
}

/// A decoded picture whose samples lie where the decoder has written them.
struct Decoded {
    /// Its frame, with empty planes.
    frame: DecodedFrame,
    /// The display area.
    crop: CropRect,
    samples: SamplesOf,
}

enum SamplesOf {
    /// A stored reference picture.
    Stored(Arc<dpb::RefPic>),
    /// The planes of any other picture.
    Loose([Vec<u8>; 3]),
}

fn no_planes() -> [Plane; 3] {
    [(); 3].map(|_| Plane { data: Vec::new(), stride: 0 })
}

impl Decoded {
    fn planes(&self) -> [&[u8]; 3] {
        match &self.samples {
            SamplesOf::Stored(pic) => [&pic.luma, &pic.cb, &pic.cr],
            SamplesOf::Loose([luma, cb, cr]) => [luma, cb, cr],
        }
    }

    /// The frame with a copy of the display area.
    fn into_frame(self, refstate: &mut dpb::RefState) -> DecodedFrame {
        let [luma, cb, cr] = self.planes();
        let planes = self.crop.copy_planes(luma, cb, cr);
        DecodedFrame { planes, ..self.release(refstate) }
    }

    /// Hands the planes back if no other picture can refer to this one. Returns
    /// the frame without planes.
    fn release(self, refstate: &mut dpb::RefState) -> DecodedFrame {
        if let SamplesOf::Loose(planes) = self.samples {
            refstate.give_planes(planes);
        }
        self.frame
    }
}

/// The display area of a stored reference picture, still to be copied
/// into the planes of its frame.
struct LateCopy {
    pic: Arc<dpb::RefPic>,
    crop: CropRect,
}

/// What a picture that is not used for reference leaves in the reference
/// state: frame_num and picture order count bookkeeping, all of it from
/// the first slice header (8.2.1, 8.2.5.1). The calls and their order are
/// those of `decode_picture`, without the slice data.
fn advance_past_non_ref(
    sps_map: &HashMap<u32, Sps>,
    pps_map: &HashMap<u32, Pps>,
    first_slice_nal: &[u8],
    refstate: &mut dpb::RefState,
) -> R<()> {
    let nal_type = nal_type_of(first_slice_nal)?;
    let data = rbsp_of_nal(first_slice_nal)?;
    let pps_id = peek_pps_id(first_slice_nal)?;
    let pps = pps_map.get(&pps_id).ok_or_else(|| invalid_bitstream("slice references a missing PPS"))?;
    let sps = sps_map.get(&pps.sps_id).ok_or_else(|| invalid_bitstream("PPS references a missing SPS"))?;
    let mut br = BitReader::new(&data);
    let sh = parse_slice_header(&mut br, sps, pps, nal_type, nal_ref_idc_of(first_slice_nal))?;
    let start = refstate.begin_picture(sps, &sh)?;
    refstate.end_picture(sps, &sh, &start, None)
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

    /// Baseline profile, one macroblock (16x16), picture order count type 2.
    fn tiny_sps() -> Vec<u8> {
        let mut b = Bits::new();
        b.put(66, 8); // profile_idc
        b.put(0b1100_0000, 8); // constraint_set0_flag, constraint_set1_flag
        b.put(10, 8); // level_idc
        b.ue(0); // seq_parameter_set_id
        b.ue(0); // log2_max_frame_num_minus4
        b.ue(2); // pic_order_cnt_type
        b.ue(1); // max_num_ref_frames
        b.put(0, 1); // gaps_in_frame_num_value_allowed_flag
        b.ue(0); // pic_width_in_mbs_minus1
        b.ue(0); // pic_height_in_map_units_minus1
        b.put(1, 1); // frame_mbs_only_flag
        b.put(1, 1); // direct_8x8_inference_flag
        b.put(0, 1); // frame_cropping_flag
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
    fn last_answer(config: &Config, aus: &[&AccessUnitIn]) -> Answer {
        let copies = aus.iter().map(|au| Ok(AccessUnitIn { data: au.data.clone(), ..**au }));
        match decode_last("h264", config, copies, 90000, None) {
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
    fn request_with_several_idr_pictures_is_split_at_each_of_them() {
        let (config, aus) = tiny_request(9);
        let mut sps_map = HashMap::new();
        let mut pps_map = HashMap::new();
        for s in &config.sps {
            add_inband_params(s, &mut sps_map, &mut pps_map).ok().unwrap();
        }
        for p in &config.pps {
            add_inband_params(p, &mut sps_map, &mut pps_map).ok().unwrap();
        }
        assert!(plan_chunks(&config, &aus, &sps_map, &pps_map, 1).is_none());
        assert!(plan_chunks(&config, &aus[..1], &sps_map, &pps_map, 4).is_none());
        let chunks = plan_chunks(&config, &aus, &sps_map, &pps_map, 4).unwrap();
        let ranges: Vec<_> = chunks.iter().map(|c| c.range.clone()).collect();
        assert_eq!(ranges, (0..9).map(|i| i..i + 1).collect::<Vec<_>>());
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
                    assert!(last_answer(&config, &units) == Ok(vec![expected]), "{request:?}");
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
            assert!(last_answer(&config, &units) == expected, "{start}..{end}");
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
