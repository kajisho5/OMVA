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
use std::time::Instant;

use crate::{PErr, R};

#[path = "h264_tables.rs"]
pub mod tables;
#[path = "h264_pred.rs"]
pub mod pred;
#[path = "h264_cavlc.rs"]
pub mod cavlc;
#[path = "h264_cabac.rs"]
pub mod cabac;
#[path = "h264_deblock.rs"]
pub mod deblock;

// ---------------------------------------------------------------------------
// Local error helper (root crate does not provide `invalid_arg`).
// ---------------------------------------------------------------------------

fn invalid_request(msg: &str) -> PErr {
    PErr {
        code: "invalid_request".to_string(),
        category: "invalid_argument".to_string(),
        message: msg.to_string(),
    }
}

fn invalid_bitstream(msg: &str) -> PErr {
    crate::corrupt("invalid_bitstream", msg)
}

fn truncated(msg: &str) -> PErr {
    crate::corrupt("truncated", msg)
}

fn timeout(msg: &str) -> PErr {
    PErr {
        code: "timeout".to_string(),
        category: "aborted".to_string(),
        message: msg.to_string(),
    }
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
    pub random_access_only: bool,
    /// When true, this backend only ever decodes IDR access units made
    /// entirely of I slices. P/B slices (and any non-IDR NAL) are rejected
    /// regardless of profile.
    pub intra_only: bool,
}

pub fn capabilities() -> Capabilities {
    Capabilities {
        backend_id: "omva-cpu-h264",
        kind: "cpu",
        codec: "h264",
        // The profile_idc values listed here are the SPS acceptance range
        // only; they do not imply support for the inter-prediction toolset.
        // What is actually decoded is I slices inside IDR access units
        // (see intra_only). P/B slices are always rejected.
        profiles: vec![66, 77, 100],
        chroma_formats: vec![1],
        bit_depths: vec![8],
        max_width: 8192,
        max_height: 8192,
        interlaced: false,
        random_access_only: true,
        intra_only: true,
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

    pub fn bits(&mut self, n: u32) -> R<u32> {
        if n > 32 {
            return Err(invalid_bitstream("bit read width too large"));
        }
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

pub struct SliceHeader {
    pub first_mb_in_slice: u32,
    pub slice_type: u32,
    pub slice_type_mod5: u32,
    pub pps_id: u32,
    pub frame_num: u32,
    pub idr_pic_id: Option<u32>,
    pub slice_qp_delta: i32,
    pub slice_qs_delta: Option<i32>,
    pub disable_deblocking_filter_idc: u32,
    pub slice_alpha_c0_offset_div2: i32,
    pub slice_beta_offset_div2: i32,
    pub redundant_pic_cnt: u32,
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
    let slice_type_mod5 = slice_type % 5;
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

    let idr_pic_id = if nal_type == 5 { Some(br.ue()?) } else { None };

    if sps.pic_order_cnt_type == 0 {
        let poc_bits = sps.log2_max_pic_order_cnt_lsb_minus4 + 4;
        let _pic_order_cnt_lsb = br.bits(poc_bits)?;
        if pps.bottom_field_pic_order_in_frame_present_flag && sps.frame_mbs_only_flag {
            let _delta_pic_order_cnt_bottom = br.se()?;
        }
    } else if sps.pic_order_cnt_type == 1 && !sps.delta_pic_order_always_zero_flag {
        let _delta0 = br.se()?;
        if pps.bottom_field_pic_order_in_frame_present_flag && sps.frame_mbs_only_flag {
            let _delta1 = br.se()?;
        }
    }

    let redundant_pic_cnt = if pps.redundant_pic_cnt_present_flag {
        br.ue()?
    } else {
        0
    };

    // SI/SP specific fields — not applicable to IDR I-slices but parsed
    // for bitstream correctness/sync if ever encountered.
    let mut slice_qs_delta = None;
    if slice_type_mod5 == 3 || slice_type_mod5 == 4 {
        if slice_type_mod5 == 4 {
            let _sp_for_switch_flag = br.bit()?;
        }
        slice_qs_delta = Some(br.se()?);
    }

    // dec_ref_pic_marking (§7.3.3.3) — only present when nal_ref_idc != 0.
    if nal_ref_idc != 0 {
        if nal_type == 5 {
            let _no_output_of_prior_pics_flag = br.bit()?;
            let _long_term_reference_flag = br.bit()?;
        } else {
            let adaptive_ref_pic_marking_mode_flag = br.bit()? == 1;
            if adaptive_ref_pic_marking_mode_flag {
                loop {
                    let memory_management_control_operation = br.ue()?;
                    if memory_management_control_operation == 0 {
                        break;
                    }
                    match memory_management_control_operation {
                        1 | 3 => {
                            let _difference_of_pic_nums_minus1 = br.ue()?;
                            if memory_management_control_operation == 3 {
                                let _long_term_frame_idx = br.ue()?;
                            }
                        }
                        2 => {
                            let _long_term_pic_num = br.ue()?;
                        }
                        4 => {
                            let _max_long_term_frame_idx_plus1 = br.ue()?;
                        }
                        5 | 6 => {
                            if memory_management_control_operation == 6 {
                                let _long_term_frame_idx = br.ue()?;
                            }
                        }
                        _ => {}
                    }
                }
            }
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
        pps_id,
        frame_num,
        idr_pic_id,
        slice_qp_delta,
        slice_qs_delta,
        disable_deblocking_filter_idc,
        slice_alpha_c0_offset_div2,
        slice_beta_offset_div2,
        redundant_pic_cnt,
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
}

#[derive(Clone)]
pub struct MbInfo {
    pub present: bool,
    pub slice_id: u32,
    pub kind: MbKind,
    pub qp: i32,
    pub qp_cb: i32,
    pub qp_cr: i32,
    pub cbp: u32,
    pub use_8x8: bool,
    pub intra4_modes: [u8; 16],
    pub intra8_modes: [u8; 4],
    pub intra16_mode: u8,
    pub chroma_mode: u8,
    pub tc_luma: [u8; 16],
    pub tc_luma_dc: u8,
    pub tc_chroma: [u8; 8],
    pub tc_chroma_dc: [u8; 2],
    pub coded_luma: [bool; 16],
    pub coded_luma8: [bool; 4],
    pub coded_chroma: [bool; 8],
    pub coded_chroma_dc: [bool; 2],
}

impl Default for MbInfo {
    fn default() -> Self {
        MbInfo {
            present: false,
            slice_id: 0,
            kind: MbKind::INxN,
            qp: 0,
            qp_cb: 0,
            qp_cr: 0,
            cbp: 0,
            use_8x8: false,
            intra4_modes: [0; 16],
            intra8_modes: [0; 4],
            intra16_mode: 0,
            chroma_mode: 0,
            tc_luma: [0; 16],
            tc_luma_dc: 0,
            tc_chroma: [0; 8],
            tc_chroma_dc: [0; 2],
            coded_luma: [false; 16],
            coded_luma8: [false; 4],
            coded_chroma: [false; 8],
            coded_chroma_dc: [false; 2],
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
    fn new(sps: &Sps) -> Self {
        let width_mbs = sps.pic_width_in_mbs_minus1 + 1;
        let height_mbs = (2 - sps.frame_mbs_only_flag as u32) * (sps.pic_height_in_map_units_minus1 + 1);
        let luma_w = (width_mbs * 16) as usize;
        let luma_h = (height_mbs * 16) as usize;
        let chroma_w = luma_w / 2;
        let chroma_h = luma_h / 2;
        Picture {
            width_mbs,
            height_mbs,
            luma_w,
            luma_h,
            luma: vec![0u8; luma_w * luma_h],
            cb: vec![0u8; chroma_w * chroma_h],
            cr: vec![0u8; chroma_w * chroma_h],
            mbs: vec![MbInfo::default(); (width_mbs * height_mbs) as usize],
        }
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
    pub scaling: ScalingLists,
    pub slice_qp: i32,
    pub deblock_idc: u32,
    pub alpha_c0_offset: i32,
    pub beta_offset: i32,
    pub slice_id: u32,
    pub prev_mb_qp_delta_nonzero: bool,
}

/// Map a luma 4x4 block index (bitstream order, ITU-T H.264 Table 6-13)
/// to its (x, y) position in 4x4-block units inside the macroblock.
pub fn luma4_pos(idx: usize) -> (usize, usize) {
    let q = idx / 4;
    let s = idx % 4;
    ((q % 2) * 2 + (s % 2), (q / 2) * 2 + (s / 2))
}

impl Decoder {
    pub fn mb_xy(&self, addr: usize) -> (u32, u32) {
        let w = self.pic.width_mbs as usize;
        ((addr % w) as u32, (addr / w) as u32)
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
    let start = Instant::now();

    // --- 1. request validation -------------------------------------------------
    if codec != "h264" {
        return Err(crate::unsupported("unsupported_codec", &format!("codec '{}' is not supported", codec)));
    }
    if access_units.is_empty() {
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

    // --- 2. parse config SPS/PPS -------------------------------------------------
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

    let caps = capabilities();

    // --- 3. determine capability requirements from the first AU's first picture --
    {
        let first_au = &access_units[0];
        let nals = split_nals(&first_au.data, config.nal_length_size)?;
        let mut probe_sps_map = sps_map.clone();
        let mut probe_pps_map = pps_map.clone();
        let mut found: Option<u32> = None; // pps_id
        for nal in &nals {
            let nt = nal_type_of(nal)?;
            if nt == 7 || nt == 8 {
                add_inband_params(nal, &mut probe_sps_map, &mut probe_pps_map)?;
                continue;
            }
            if nt == 1 || nt == 5 {
                found = Some(peek_pps_id(nal)?);
                break;
            }
        }
        let pps_id = found.ok_or_else(|| invalid_bitstream("first access unit contains no slice NAL"))?;
        let pps = probe_pps_map
            .get(&pps_id)
            .ok_or_else(|| invalid_bitstream("slice references a missing PPS"))?;
        let sps = probe_sps_map
            .get(&pps.sps_id)
            .ok_or_else(|| invalid_bitstream("PPS references a missing SPS"))?;
        let reqs = requirements_of(sps);
        check_capabilities(&reqs, &caps)?;
        // make the newly observed in-band params visible going forward
        sps_map = probe_sps_map;
        pps_map = probe_pps_map;
    }

    // --- 4/5. decode each AU -------------------------------------------------
    let mut frames = Vec::new();

    for (au_index, au) in access_units.iter().enumerate() {
        if let Some(ms) = deadline_ms {
            if start.elapsed() >= std::time::Duration::from_millis(ms) {
                return Err(timeout("decode deadline exceeded"));
            }
        }

        let nals = split_nals(&au.data, config.nal_length_size)?;

        // register in-band parameter sets first
        for nal in &nals {
            let nt = nal_type_of(nal)?;
            if nt == 7 || nt == 8 {
                add_inband_params(nal, &mut sps_map, &mut pps_map)?;
            }
        }

        // collect slice NALs, verify IDR-only, verify presence
        let mut slice_nals: Vec<&[u8]> = Vec::new();
        for nal in &nals {
            let nt = nal_type_of(nal)?;
            if nt == 1 || nt == 5 {
                if nt != 5 {
                    return Err(crate::unsupported(
                        "inter_frame_not_supported",
                        "non-IDR slice NAL found; this backend is random-access only",
                    ));
                }
                slice_nals.push(nal);
            }
        }
        if slice_nals.is_empty() {
            return Err(invalid_bitstream("access unit contains no slice NAL"));
        }

        let frame = decode_picture(&mut sps_map, &mut pps_map, &slice_nals, &caps, au_index as u32, au.pts)?;
        frames.push(frame);
    }

    let _ = timescale; // timescale only participates in request validation here

    frames.sort_by(|a, b| (a.pts, a.source_index).cmp(&(b.pts, b.source_index)));

    Ok((caps.backend_id.to_string(), frames))
}

// ---------------------------------------------------------------------------
// Picture decoding orchestration
// ---------------------------------------------------------------------------

fn decode_picture(
    sps_map: &mut HashMap<u32, Sps>,
    pps_map: &mut HashMap<u32, Pps>,
    slice_nals: &[&[u8]],
    caps: &Capabilities,
    au_index: u32,
    pts: i64,
) -> R<DecodedFrame> {
    // Resolve the SPS/PPS of the first slice to size the picture.
    let first_rbsp = rbsp_of_nal(slice_nals[0])?;
    let first_pps_id = {
        let mut br = BitReader::new(&first_rbsp);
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

    let pic = Picture::new(&picture_sps);
    let scaling = resolve_scaling_lists(&picture_sps, &first_pps);

    let mut dec = Decoder {
        sps_map: sps_map.clone(),
        pps_map: pps_map.clone(),
        pic,
        sps: picture_sps.clone(),
        pps: first_pps.clone(),
        scaling,
        slice_qp: 0,
        deblock_idc: 0,
        alpha_c0_offset: 0,
        beta_offset: 0,
        slice_id: 0,
        prev_mb_qp_delta_nonzero: false,
    };

    let pic_size_in_mbs = (dec.pic.width_mbs * dec.pic.height_mbs) as usize;

    // Precompute each slice's first_mb for end-of-slice bounding.
    let mut first_mbs: Vec<u32> = Vec::with_capacity(slice_nals.len());
    for nal in slice_nals {
        let data = rbsp_of_nal(nal)?;
        let mut br = BitReader::new(&data);
        first_mbs.push(br.ue()?);
    }

    let mut first_slice = true;

    for (idx, nal) in slice_nals.iter().enumerate() {
        let nal_type = nal_type_of(nal)?;
        let nal_ref_idc = nal_ref_idc_of(nal);
        let data = rbsp_of_nal(nal)?;
        let mut br = BitReader::new(&data);

        let pps = pps_map
            .get(&0)
            .cloned()
            .map(|_| ())
            .map(|_| ())
            .map(|_| ()); // no-op (keeps clippy quiet about unused binding patterns)
        let _ = pps;

        // Resolve this slice's PPS/SPS.
        // We need pps_id first; parse_slice_header needs sps+pps already,
        // so peek pps_id the same way as above.
        let pps_id = {
            let mut probe = BitReader::new(&data);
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

        if sh.slice_type_mod5 != 2 {
            // only I slices (type%5==2) are valid within an IDR picture for this backend
            return Err(invalid_bitstream("non-I slice_type found in IDR access unit"));
        }
        if first_slice && sh.first_mb_in_slice != 0 {
            return Err(invalid_bitstream("first slice of a picture must start at MB 0"));
        }

        dec.sps = sps;
        dec.pps = pps.clone();
        dec.scaling = resolve_scaling_lists(&dec.sps, &dec.pps);
        dec.slice_qp = clamp_i32(26 + dec.pps.pic_init_qp_minus26 + sh.slice_qp_delta, 0, 51);
        dec.deblock_idc = sh.disable_deblocking_filter_idc;
        dec.alpha_c0_offset = sh.slice_alpha_c0_offset_div2 * 2;
        dec.beta_offset = sh.slice_beta_offset_div2 * 2;
        dec.slice_id = idx as u32;
        dec.prev_mb_qp_delta_nonzero = false;

        let end_mb = if idx + 1 < first_mbs.len() {
            first_mbs[idx + 1] as usize
        } else {
            pic_size_in_mbs
        };
        let start_mb = sh.first_mb_in_slice as usize;
        if start_mb >= pic_size_in_mbs || end_mb > pic_size_in_mbs || start_mb > end_mb {
            return Err(invalid_bitstream("slice macroblock range out of bounds"));
        }

        decode_slice(&mut dec, &mut br, start_mb, end_mb)?;

        first_slice = false;
    }

    for mb in &dec.pic.mbs {
        if !mb.present {
            return Err(invalid_bitstream("picture has undecoded macroblocks"));
        }
    }

    deblock::deblock_picture(&mut dec)?;

    let (disp_w, disp_h) = dec.sps.display_size();
    let frame = crop_to_frame(&dec, disp_w, disp_h, au_index, pts);

    Ok(frame)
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

/// Decode entropy + reconstruct for macroblocks [start_mb, end_mb) of the
/// current slice. Slice boundaries are delimited by the next slice's
/// first_mb_in_slice (or the picture size for the last slice); this is
/// exact for conformant bitstreams produced by standard encoders.
fn decode_slice(dec: &mut Decoder, br: &mut BitReader, start_mb: usize, end_mb: usize) -> R<()> {
    if dec.pps.entropy_coding_mode_flag {
        br.align_to_byte();
        let byte_pos = br.pos_bits() / 8;
        let data = unsafe {
            // SAFETY: br borrows `dec`'s slice rbsp buffer indirectly via the
            // caller; here we only need the raw bytes, which `br` already owns
            // a reference to through its lifetime; reconstruct a byte slice view.
            std::slice::from_raw_parts(br_data_ptr(br), br_data_len(br))
        };
        let mut engine = cabac::CabacEngine::new(data, byte_pos, dec.slice_qp)?;
        let mut mb_addr = start_mb;
        while mb_addr < end_mb {
            if !dec.pic.mbs[mb_addr].present {
                let (coeffs, pcm_reinit) = cabac::decode_mb_cabac(dec, &mut engine, mb_addr)?;
                pred::reconstruct_mb(dec, mb_addr, &coeffs)?;
                if let Some((bytes, pos)) = pcm_reinit {
                    engine.reinit_after_pcm(bytes, pos)?;
                }
            }
            mb_addr += 1;
        }
    } else {
        let mut mb_addr = start_mb;
        while mb_addr < end_mb {
            if !dec.pic.mbs[mb_addr].present {
                let coeffs = cavlc::decode_mb_cavlc(dec, br, mb_addr)?;
                pred::reconstruct_mb(dec, mb_addr, &coeffs)?;
            }
            mb_addr += 1;
        }
    }
    Ok(())
}

// Small helpers exposing BitReader internals to construct a byte view for
// handing off to the CABAC engine at a byte-aligned position.
fn br_data_ptr(br: &BitReader) -> *const u8 {
    br.data.as_ptr()
}
fn br_data_len(br: &BitReader) -> usize {
    br.data.len()
}

fn crop_to_frame(dec: &Decoder, disp_w: u32, disp_h: u32, au_index: u32, pts: i64) -> DecodedFrame {
    let (sub_w, sub_h) = if dec.sps.chroma_format_idc == 1 {
        (2u32, 2u32 * (2 - dec.sps.frame_mbs_only_flag as u32))
    } else {
        (1, 1)
    };
    let crop_left_px = dec.sps.crop_left * sub_w;
    let crop_top_px = dec.sps.crop_top * sub_h;

    let luma_w = dec.pic.luma_w;
    let mut y_plane = vec![0u8; (disp_w * disp_h) as usize];
    for row in 0..disp_h as usize {
        let src_row = row + crop_top_px as usize;
        let src_start = src_row * luma_w + crop_left_px as usize;
        let dst_start = row * disp_w as usize;
        y_plane[dst_start..dst_start + disp_w as usize]
            .copy_from_slice(&dec.pic.luma[src_start..src_start + disp_w as usize]);
    }

    let (cw, ch) = (disp_w / 2, disp_h / 2);
    let chroma_w = luma_w / 2;
    let chroma_crop_left = crop_left_px / 2;
    let chroma_crop_top = crop_top_px / 2;
    let mut cb_plane = vec![0u8; (cw * ch) as usize];
    let mut cr_plane = vec![0u8; (cw * ch) as usize];
    for row in 0..ch as usize {
        let src_row = row + chroma_crop_top as usize;
        let src_start = src_row * chroma_w + chroma_crop_left as usize;
        let dst_start = row * cw as usize;
        cb_plane[dst_start..dst_start + cw as usize]
            .copy_from_slice(&dec.pic.cb[src_start..src_start + cw as usize]);
        cr_plane[dst_start..dst_start + cw as usize]
            .copy_from_slice(&dec.pic.cr[src_start..src_start + cw as usize]);
    }

    DecodedFrame {
        source_index: au_index,
        pts,
        random_access: true,
        width: disp_w,
        height: disp_h,
        planes: [
            Plane { data: y_plane, stride: disp_w },
            Plane { data: cb_plane, stride: cw },
            Plane { data: cr_plane, stride: cw },
        ],
        color: ColorInfo {
            colour_primaries: dec.sps.colour_primaries,
            transfer_characteristics: dec.sps.transfer_characteristics,
            matrix_coefficients: dec.sps.matrix_coefficients,
            full_range: dec.sps.full_range,
        },
    }
}
