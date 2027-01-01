//! H.264 encoder. Specification: docs/encode-spec.md.
//!
//! It keeps the same state as the decoder (`Decoder`), and takes the prediction,
//! the inverse transform, the deblocking filter and the reference pictures from
//! it. So what later pictures are predicted from is what every decoder gets.
//! What belongs to the encoder alone is here: the parameter sets, the choice of
//! modes and motion, the forward transform and the quantisation. The syntax of
//! the macroblocks is in h264_cabac_write.rs, the choice of the levels in
//! h264_cabac_choose.rs, the order of the pictures in h264_encode_order.rs and
//! h264_encode_scene.rs, the search for motion in h264_encode_motion.rs, and the transform of
//! 8x8 in h264_encode_large.rs.
//!
//! All decisions are made with integers, and of equal costs the first one wins,
//! so that every system writes the same bytes.

use std::collections::VecDeque;
use std::sync::Arc;

use super::cabac::choose::choose;
use super::cabac::write::{self, Levels, Writer};
use super::dpb::{self, Pool, Publisher, RefPic, RefSlot, RefState};
use super::inter::{self, InterMb, Predictor};
use super::pred::{self, ModesBeside, Near};
use super::transform::{Block, Coefficients, LevelScale, Quantiser};
use super::{luma4_pos, mc, tables, BitReader, ColorInfo, Config, Decoder, MbInfo, MbKind, Picture, Pps, SliceHeader, SliceKind, Sps};
use crate::digest::Digest;
use crate::parallel::{self, Helpers};
use crate::{unsupported, PErr, R};

#[path = "h264_encode_large.rs"]
mod large;
#[path = "h264_encode_motion.rs"]
mod motion;
#[path = "h264_encode_order.rs"]
mod order;
#[path = "h264_encode_path.rs"]
mod path;
#[path = "h264_encode_scene.rs"]
mod scene;

use motion::{Direct, Moved};
use order::{Buffer, Held, Role};
use path::{Path, Small};
use scene::Watch;

// ---- Bits of headers ----

/// Writes the payload of a NAL unit bit by bit.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    /// How many bits of the last byte are free.
    free: u32,
}

impl Bits {
    /// The lowest `n` bits of a value, the highest one first.
    fn put(&mut self, value: u32, n: u32) {
        for bit in (0..n).rev() {
            if self.free == 0 {
                self.bytes.push(0);
                self.free = 8;
            }
            self.free -= 1;
            if let Some(last) = self.bytes.last_mut() {
                *last |= (value >> bit & 1) as u8 * (1 << self.free);
            }
        }
    }

    fn flag(&mut self, value: bool) {
        self.put(value as u32, 1);
    }

    /// ue(v), for values below 2^32 - 1 (§9.1)
    fn ue(&mut self, value: u32) {
        let code = value as u64 + 1;
        let length = 64 - code.leading_zeros();
        self.put(0, length - 1);
        self.put(1, 1);
        self.put(value.wrapping_add(1) & !(1u32.wrapping_shl(length - 1)), length - 1);
    }

    /// se(v) (§9.1.1)
    fn se(&mut self, value: i32) {
        self.ue(if value > 0 { 2 * value as u32 - 1 } else { 2 * value.unsigned_abs() });
    }

    /// rbsp_trailing_bits
    fn finish(mut self) -> Vec<u8> {
        self.put(1, 1);
        self.bytes
    }

    /// The bits, filled up with cabac_alignment_one_bit.
    fn aligned(mut self) -> Vec<u8> {
        while self.free > 0 {
            self.put(1, 1);
        }
        self.bytes
    }
}

/// A NAL unit: its header byte, and the payload with bytes in between that keep
/// a start code from appearing in it (§7.4.1).
fn nal_unit(header: u8, payload: &[u8]) -> Vec<u8> {
    let mut unit = Vec::with_capacity(payload.len() + payload.len() / 64 + 4);
    unit.push(header);
    let mut zeros = 0;
    for &byte in payload {
        if zeros == 2 && byte <= 3 {
            unit.push(3);
            zeros = 0;
        }
        unit.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    unit
}

// ---- Settings ----

/// What is asked of the encoder. `Settings::new` checks it.
#[derive(Clone)]
pub struct Request {
    /// The size of the pictures in samples.
    pub width: u32,
    pub height: u32,
    /// Pictures per second, as a fraction. If the pictures do not all last
    /// equally long, how many there are at most.
    pub rate: (u32, u32),
    pub is_rate_constant: bool,
    /// The quantisation parameter of the pictures that begin a group, from 0 (finest) to
    /// 51. Key frames get a finer one, and those within a group a coarser one.
    pub qp: u8,
    /// So much time after a key frame the next one begins at the latest, in the units in which
    /// the pictures state how long they last.
    pub key_interval: u32,
    /// What the samples mean. The encoder hands it on and changes nothing.
    pub color: ColorInfo,
    /// The width and the height of a sample, if they are known.
    pub sample_aspect: Option<(u16, u16)>,
}

/// Settings that the encoder can carry out. Its parameter sets depend on nothing
/// but the size, the rate and the meaning of the samples, so that sections
/// encoded separately can be joined.
#[derive(Clone)]
pub struct Settings {
    request: Request,
    level: &'static Level,
}

/// A row of Table A-1.
struct Level {
    level_idc: u8,
    /// Macroblocks per second, macroblocks per picture, and macroblocks that the
    /// reference pictures can have.
    rate: u64,
    size: u64,
    buffer: u64,
    /// How far a motion vector can point up or down, in samples.
    reach: i32,
}

const LEVELS: [Level; 19] = {
    const fn level(level_idc: u8, rate: u64, size: u64, buffer: u64, reach: i32) -> Level {
        Level { level_idc, rate, size, buffer, reach }
    }
    [
        level(10, 1_485, 99, 396, 64),
        level(11, 3_000, 396, 900, 128),
        level(12, 6_000, 396, 2_376, 128),
        level(13, 11_880, 396, 2_376, 128),
        level(20, 11_880, 396, 2_376, 128),
        level(21, 19_800, 792, 4_752, 256),
        level(22, 20_250, 1_620, 8_100, 256),
        level(30, 40_500, 1_620, 8_100, 256),
        level(31, 108_000, 3_600, 18_000, 512),
        level(32, 216_000, 5_120, 20_480, 512),
        level(40, 245_760, 8_192, 32_768, 512),
        level(41, 245_760, 8_192, 32_768, 512),
        level(42, 522_240, 8_704, 34_816, 512),
        level(50, 589_824, 22_080, 110_400, 512),
        level(51, 983_040, 36_864, 184_320, 512),
        level(52, 2_073_600, 36_864, 184_320, 512),
        level(60, 4_177_920, 139_264, 696_320, 8_192),
        level(61, 8_355_840, 139_264, 696_320, 8_192),
        level(62, 16_711_680, 139_264, 696_320, 8_192),
    ]
};

fn invalid(message: String) -> PErr {
    PErr::new("invalid_argument", "invalid_request", message)
}

impl Settings {
    /// Refuses what the encoder cannot carry out, before any work is done.
    pub fn new(request: Request) -> R<Settings> {
        let Request { width, height, rate: (pictures, seconds), qp, key_interval, .. } = request;
        let most = super::capabilities().max_width.min(super::capabilities().max_height);
        if !(2..=most).contains(&width) || !(2..=most).contains(&height) {
            let message = format!("a picture of {width}x{height} samples is outside 2x2 to {most}x{most}");
            return Err(unsupported("dimensions_exceeded", &message));
        }
        if width % 2 != 0 || height % 2 != 0 {
            // Two samples in a row, and two rows, share their colour.
            return Err(invalid(format!("the width and the height must be even, not {width}x{height}")));
        }
        if pictures == 0 || seconds == 0 {
            return Err(invalid(format!("{pictures}/{seconds} is no number of pictures per second")));
        }
        if qp > 51 {
            return Err(invalid(format!("the quantisation parameter {qp} is outside 0 to 51")));
        }
        if key_interval == 0 {
            return Err(invalid("key frames that are no time apart are not possible".into()));
        }
        let [across, down] = [width, height].map(|size| size.div_ceil(16) as u64);
        let size = across * down;
        let fits = |level: &&Level| {
            size <= level.size
                && size * pictures as u64 <= level.rate * seconds as u64
                && across.max(down).pow(2) <= 8 * level.size
                && size <= level.buffer
        };
        let Some(level) = LEVELS.iter().find(fits) else {
            let message = format!("no level of H.264 allows {width}x{height} at {pictures}/{seconds} pictures per second");
            return Err(unsupported("dimensions_exceeded", &message));
        };
        Ok(Settings { request, level })
    }

    /// How many pictures a decoder keeps for later ones: as many as the level allows, but no
    /// more than the longest groups need (Table A-1, MaxDpbMbs).
    fn held(&self) -> usize {
        let [across, down] = [self.request.width, self.request.height].map(|size| size.div_ceil(16) as u64);
        (self.level.buffer / (across * down)).min(5) as usize
    }

    /// The sequence parameter set, and the picture parameter sets (§7.3.2.1, §7.3.2.2): the
    /// second one is for B pictures that weight two pictures by their distances in time.
    pub fn config(&self) -> Config {
        let Request { width, height, rate, color, sample_aspect, .. } = &self.request;
        let mut sps = Bits::default();
        sps.put(100, 8); // High profile
        sps.put(0, 8); // no constraint_set flag
        sps.put(self.level.level_idc as u32, 8);
        sps.ue(0); // seq_parameter_set_id
        sps.ue(1); // chroma_format_idc: 4:2:0
        sps.ue(0); // bit_depth_luma_minus8
        sps.ue(0); // bit_depth_chroma_minus8
        sps.flag(false); // qpprime_y_zero_transform_bypass_flag
        sps.flag(false); // seq_scaling_matrix_present_flag
        sps.ue(0); // log2_max_frame_num_minus4
        sps.ue(0); // pic_order_cnt_type
        sps.ue(4); // log2_max_pic_order_cnt_lsb_minus4
        sps.ue(self.held() as u32); // max_num_ref_frames
        sps.flag(false); // gaps_in_frame_num_value_allowed_flag
        sps.ue(width.div_ceil(16) - 1);
        sps.ue(height.div_ceil(16) - 1);
        sps.flag(true); // frame_mbs_only_flag
        sps.flag(true); // direct_8x8_inference_flag
        let [right, bottom] = [width, height].map(|size| (size.next_multiple_of(16) - size) / 2);
        sps.flag(right + bottom > 0);
        if right + bottom > 0 {
            [0, right, 0, bottom].into_iter().for_each(|offset| sps.ue(offset));
        }
        sps.flag(true); // vui_parameters_present_flag
        sps.flag(sample_aspect.is_some());
        if let Some((width, height)) = sample_aspect {
            sps.put(255, 8); // Extended_SAR
            sps.put(*width as u32, 16);
            sps.put(*height as u32, 16);
        }
        sps.flag(false); // overscan_info_present_flag
        let ColorInfo { colour_primaries, transfer_characteristics, matrix_coefficients, full_range, chroma_location } = *color;
        let meaning = [colour_primaries, transfer_characteristics, matrix_coefficients];
        let is_described = meaning.iter().any(Option::is_some);
        sps.flag(is_described || full_range);
        if is_described || full_range {
            sps.put(5, 3); // video_format: unspecified
            sps.flag(full_range);
            sps.flag(is_described);
            if is_described {
                meaning.into_iter().for_each(|code| sps.put(code.unwrap_or(2) as u32, 8)); // 2: unspecified
            }
        }
        sps.flag(chroma_location.is_some());
        if let Some(place) = chroma_location {
            sps.ue(place as u32); // chroma_sample_loc_type_top_field
            sps.ue(place as u32); // chroma_sample_loc_type_bottom_field
        }
        // The times are those of the file. A rate that does not fit is left out.
        let ticks = rate.0.checked_mul(2);
        sps.flag(ticks.is_some());
        if let Some(ticks) = ticks {
            sps.put(rate.1, 32); // num_units_in_tick
            sps.put(ticks, 32); // time_scale
            sps.flag(self.request.is_rate_constant); // fixed_frame_rate_flag
        }
        sps.flag(false); // nal_hrd_parameters_present_flag
        sps.flag(false); // vcl_hrd_parameters_present_flag
        sps.flag(false); // pic_struct_present_flag
        sps.flag(true); // bitstream_restriction_flag
        sps.flag(true); // motion_vectors_over_pic_boundaries_flag
        sps.ue(0); // max_bytes_per_pic_denom: no limit
        sps.ue(0); // max_bits_per_mb_denom: no limit
        sps.ue(15); // log2_max_mv_length_horizontal
        sps.ue(15); // log2_max_mv_length_vertical
        sps.ue(order::halves(self.held()) as u32); // max_num_reorder_frames
        sps.ue(self.held() as u32); // max_dec_frame_buffering

        Config { sps: vec![nal_unit(0x67, &sps.finish())], pps: [false, true].map(Self::picture_set).to_vec(), nal_length_size: 4 }
    }

    fn picture_set(is_weighted: bool) -> Vec<u8> {
        let mut pps = Bits::default();
        pps.ue(is_weighted as u32); // pic_parameter_set_id
        pps.ue(0); // seq_parameter_set_id
        pps.flag(true); // entropy_coding_mode_flag: CABAC
        pps.flag(false); // bottom_field_pic_order_in_frame_present_flag
        pps.ue(0); // num_slice_groups_minus1
        pps.ue(0); // num_ref_idx_l0_default_active_minus1
        pps.ue(0); // num_ref_idx_l1_default_active_minus1
        pps.flag(false); // weighted_pred_flag
        pps.put(if is_weighted { 2 } else { 0 }, 2); // weighted_bipred_idc
        pps.se(0); // pic_init_qp_minus26
        pps.se(0); // pic_init_qs_minus26
        pps.se(0); // chroma_qp_index_offset
        pps.flag(false); // deblocking_filter_control_present_flag
        pps.flag(false); // constrained_intra_pred_flag
        pps.flag(false); // redundant_pic_cnt_present_flag
        pps.flag(true); // transform_8x8_mode_flag
        pps.flag(false); // pic_scaling_matrix_present_flag
        pps.se(0); // second_chroma_qp_index_offset
        nal_unit(0x68, &pps.finish())
    }
}

// ---- Pictures ----

/// The three planes of a picture, row by row without gaps: luma, and Cb and Cr
/// with half its width and height.
#[derive(Clone, Copy)]
pub struct Planes<'a>(pub [&'a [u8]; 3]);

/// An encoded picture.
pub struct Encoded {
    /// Its place among the pictures as they were handed over and are shown, from 0.
    pub number: u32,
    /// The access unit, whose NAL units follow their length in 4 bytes.
    pub data: Vec<u8>,
    pub is_key: bool,
    /// The quantisation parameter of the picture.
    pub qp: u8,
    /// Of the picture that a decoder shows.
    pub digest: String,
    /// The sum of the squared differences between its luma samples and those of the
    /// picture that was handed over.
    pub squared_error: u64,
    /// These luma samples, as a decoder shows them.
    pub luma: Vec<u8>,
}

/// The digest of the display area of a picture.
pub fn digest(planes: Planes) -> String {
    let mut digest = Digest::new();
    planes.0.iter().for_each(|plane| digest.update(plane));
    digest.finish()
}

/// Of the display area of a picture, and of the padded one, whose rows are longer.
fn squared_error(shown: &[u8], width: usize, source: &Padded) -> u64 {
    // The sum of a row fits 32 bits: it has 8192 samples at most.
    let rows = shown.chunks_exact(width).zip(source.planes[0].chunks_exact(source.width));
    rows.map(|(a, b)| a.iter().zip(b).map(|(&a, &b)| a.abs_diff(b) as u32).fold(0u32, |sum, d| sum.wrapping_add(d * d)) as u64).sum()
}

/// A picture whose size is a multiple of 16. Outside the display area, the last
/// column and the last row are repeated.
struct Padded {
    planes: [Vec<u8>; 3],
    /// The width of the luma plane.
    width: usize,
}

impl Padded {
    /// From a picture of `width` samples a row, for one of the size `to`.
    fn new(mut planes: [Vec<u8>; 3], width: usize, to: (usize, usize)) -> Padded {
        for (c, plane) in planes.iter_mut().enumerate() {
            let half = usize::from(c > 0);
            let (width, stride, all) = (width >> half, to.0 >> half, (to.0 >> half) * (to.1 >> half));
            if width < stride {
                let mut padded = Vec::with_capacity(all);
                for row in plane.chunks_exact(width) {
                    padded.extend_from_slice(row);
                    padded.resize(padded.len() + stride - width, row[width - 1]);
                }
                *plane = padded;
            }
            while plane.len() < all {
                plane.extend_from_within(plane.len() - stride..);
            }
        }
        Padded { planes, width: to.0 }
    }

    /// The square of W samples that begins at `at`.
    fn block<const W: usize>(&self, component: usize, at: usize) -> mc::Block<W> {
        let stride = self.width >> usize::from(component > 0);
        read(&self.planes[component], at, stride)
    }
}

#[inline(always)]
fn read<const W: usize>(plane: &[u8], at: usize, stride: usize) -> mc::Block<W> {
    let rows = &plane[at..at + (W - 1) * stride + W];
    let mut block = [[0; W]; W];
    for (y, row) in block.iter_mut().enumerate() {
        row.copy_from_slice(&rows[y * stride..y * stride + W]);
    }
    block
}

fn write_block<const W: usize>(plane: &mut [u8], at: usize, stride: usize, block: &mc::Block<W>) {
    for (y, row) in block.iter().enumerate() {
        plane[at + y * stride..][..W].copy_from_slice(row);
    }
}

// ---- Transform and quantisation ----

/// The factors of the quantisation, by QP % 6 and by the class of the position
/// (as in LEVEL_SCALE_4X4): 2^15 by the step. They follow from the factors V of
/// the decoder (§8.5.9). A row of the forward transform times the same row of the
/// inverse one is 4 for the even rows and 5 for the odd ones, and the decoder
/// divides by 64 in the end. So a level of 1 stands for a coefficient of
/// V · 16 / 64, V · 25 / 64 or V · 20 / 64.
const FACTORS: [[i64; 3]; 6] = {
    let mut factors = [[0; 3]; 6];
    let mut qm = 0;
    while qm < 6 {
        let [even, odd, mixed] = tables::LEVEL_SCALE_4X4[qm];
        factors[qm] = [
            ((1 << 18) / even as i64 + 1) / 2,
            ((1 << 22) / (25 * odd as i64) + 1) / 2,
            ((1 << 20) / (5 * mixed as i64) + 1) / 2,
        ];
        qm += 1;
    }
    factors
};

/// The class of a position in a block, by its row and column.
const CLASS: [[usize; 4]; 4] = [[0, 2, 0, 2], [2, 1, 2, 1], [0, 2, 0, 2], [2, 1, 2, 1]];

/// The greatest magnitude of a coefficient whose level is 0, by the rounding, by QP and by
/// the class.
const LIMITS: [[[u16; 3]; 52]; 3] = {
    let mut limits = [[[0; 3]; 52]; 3];
    let mut i = 0;
    while i < 3 * 52 * 3 {
        let (kind, qp, class) = (i / (52 * 3), i / 3 % 52, i % 3);
        let one = 1 << shift(qp as i32);
        limits[kind][qp][class] = ((one - one / PARTS[kind] - 1) / FACTORS[qp % 6][class]) as u16;
        i += 1;
    }
    limits
};

/// What is added before the fraction is cut off: half of a step, or less, where fewer bits
/// for small levels are worth the error.
#[derive(Clone, Copy)]
enum Rounding {
    /// A third, for what belongs to intra macroblocks.
    Intra,
    /// A sixth, for inter macroblocks.
    Inter,
    /// Half. Then `choose` says which levels are worth their bits.
    Nearest,
}

const PARTS: [i64; 3] = [3, 6, 2];

impl Rounding {
    fn of(is_inter: bool) -> Rounding {
        if is_inter { Rounding::Inter } else { Rounding::Intra }
    }
}

/// What 1 / 256 of a bit may cost, in 1 / 65536 of a squared step. The usual price is
/// 0.85 · 2^((QP - 12) / 3) for a bit, and a step is 0.625 · 2^(QP / 6), so that it is
/// 0.136 squared steps for every QP, which is 35 here. What intra macroblocks and chroma
/// lose is taken over by the pictures that are predicted from them, so there bits cost less.
mod price {
    pub const INTER: u64 = 35;
    pub const INTRA: u64 = 20;
    pub const CHROMA: u64 = 26;
}

const fn shift(qp: i32) -> u32 {
    15 + qp as u32 / 6
}

/// Quantises the coefficients of one component.
#[derive(Clone, Copy)]
struct Quantise {
    factors: [i64; 3],
    limits: [u16; 3],
    shift: u32,
    round: i64,
}

impl Quantise {
    fn new(qp: i32, rounding: Rounding) -> Quantise {
        let (shift, kind) = (shift(qp), rounding as usize);
        Quantise { factors: FACTORS[qp as usize % 6], limits: LIMITS[kind][qp as usize], shift, round: (1 << shift) / PARTS[kind] }
    }

    #[inline(always)]
    fn level(&self, value: i32, class: usize, more: u32) -> i32 {
        let size = (value.unsigned_abs() as i64 * self.factors[class] + (self.round << more)) >> (self.shift + more);
        if value < 0 { -size as i32 } else { size as i32 }
    }

    /// The coefficients of one of 16 blocks in the order of the scan, in 1 / 256 of a step.
    /// Without the first one, if there are only 15.
    #[inline(always)]
    fn values<const N: usize>(&self, coefficients: &Transformed, number: usize) -> [i32; N] {
        std::array::from_fn(|i| {
            let at = tables::ZIGZAG_4X4[16 - N + i];
            self.value(coefficients.0[at % 4][16 * (at / 4) + number] as i32, CLASS[at / 4][at % 4])
        })
    }

    /// The same for a block alone.
    #[inline(always)]
    fn single(&self, block: &[[i32; 4]; 4]) -> [i32; 16] {
        tables::ZIGZAG_4X4.map(|at| self.value(block[at / 4][at % 4], CLASS[at / 4][at % 4]))
    }

    /// The product is less than 2^31, because a coefficient is 9180 at most, and a factor
    /// 13107.
    #[inline(always)]
    fn value(&self, coefficient: i32, class: usize) -> i32 {
        coefficient.wrapping_mul(self.factors[class] as i32) >> (self.shift - 8)
    }

    /// The levels of one of 16 blocks in the order of the scan, from the position `first` on.
    #[inline(always)]
    fn one_of(&self, coefficients: &Transformed, number: usize, first: usize) -> [i32; 16] {
        let mut levels = [0; 16];
        for (scan, level) in levels.iter_mut().enumerate().skip(first) {
            let (y, x) = (tables::ZIGZAG_4X4[scan] / 4, tables::ZIGZAG_4X4[scan] % 4);
            *level = self.level(coefficients.0[x][16 * y + number] as i32, CLASS[y][x], 0);
        }
        levels
    }

    /// Which of 16 blocks have a level, from the position `first` on, which is 0 or 1.
    #[inline(never)]
    fn with_levels(&self, coefficients: &Transformed, first: usize) -> [bool; 16] {
        let mut found = [0u16; 16];
        for (x, column) in coefficients.0.iter().enumerate() {
            // The positions in the rows 0 and 2 have the same limit, and so do the others.
            let [even, odd] = [self.limits[CLASS[0][x]], self.limits[CLASS[1][x]]];
            let kept = if x < first { 0 } else { -1 };
            for i in 0..16 {
                let [a, b, c, d] = [column[i] & kept, column[16 + i], column[32 + i], column[48 + i]];
                let excess = a.unsigned_abs().max(c.unsigned_abs()).saturating_sub(even);
                found[i] |= excess | b.unsigned_abs().max(d.unsigned_abs()).saturating_sub(odd);
            }
        }
        found.map(|found| found != 0)
    }

    /// The levels of the DC coefficients of the 16 luma blocks, which lie as in
    /// the picture.
    fn luma_dc(&self, dc: [[i32; 4]; 4]) -> [i32; 16] {
        let sums = hadamard(dc);
        std::array::from_fn(|scan| {
            let at = tables::ZIGZAG_4X4[scan];
            self.level((sums[at / 4][at % 4] + 1) >> 1, 0, 1)
        })
    }

    fn chroma_dc(&self, [a, b, c, d]: [i32; 4]) -> [i32; 4] {
        [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d].map(|sum| self.level(sum, 0, 1))
    }
}

/// Source minus prediction of a 4x4 block.
#[inline(always)]
fn difference<const W: usize>(source: &mc::Block<W>, other: &mc::Block<W>, x: usize, y: usize) -> [[i32; 4]; 4] {
    let mut out = [[0; 4]; 4];
    for (j, row) in out.iter_mut().enumerate() {
        for (i, out) in row.iter_mut().enumerate() {
            *out = source[y + j][x + i] as i32 - other[y + j][x + i] as i32;
        }
    }
    out
}

/// One pass over the four columns of a block, whose result lies in the rows. So
/// two passes leave the block as it lay. The compiler makes one instruction for
/// four columns out of it, which it does not for `map` over the rows.
#[inline(always)]
fn pass(m: [[i32; 4]; 4], butterfly: impl Fn(i32, i32, i32, i32) -> [i32; 4]) -> [[i32; 4]; 4] {
    let mut out = [[0; 4]; 4];
    for x in 0..4 {
        out[x] = butterfly(m[0][x], m[1][x], m[2][x], m[3][x]);
    }
    out
}

/// The forward transform that belongs to §8.5.12.
#[inline(always)]
fn forward(block: [[i32; 4]; 4]) -> [[i32; 4]; 4] {
    let butterfly = |a, b, c, d| {
        let (sum0, sum1, difference0, difference1) = (a + d, b + c, a - d, b - c);
        [sum0 + sum1, 2 * difference0 + difference1, sum0 - sum1, difference0 - 2 * difference1]
    };
    pass(pass(block, butterfly), butterfly)
}

#[inline(always)]
fn hadamard(block: [[i32; 4]; 4]) -> [[i32; 4]; 4] {
    let butterfly = |a, b, c, d| {
        let (sum0, sum1, difference0, difference1) = (a + b, c + d, a - b, c - d);
        [sum0 + sum1, sum0 - sum1, difference0 - difference1, difference0 + difference1]
    };
    pass(pass(block, butterfly), butterfly)
}

/// 16 blocks of 4x4 samples: for each column of a block, and in it for each row, the
/// sample of every block. So one instruction works on many blocks.
struct Blocks([u8; 256]);

impl Blocks {
    /// The blocks of a macroblock, row by row.
    // Not inlined, like `left_over`, because the compiler finds the instructions for
    // many samples only in a small function.
    #[inline(never)]
    fn of(samples: &mc::Block<16>) -> Blocks {
        let mut rows = [0; 256];
        for (number, row) in rows.chunks_exact_mut(16).enumerate() {
            row.copy_from_slice(&samples[number % 4 * 4 + number / 4]);
        }
        let (even, odd): ([u8; 128], _) = in_turn(&rows);
        let ((first, third), (second, fourth)) = (in_turn(&even), in_turn::<128, 64>(&odd));
        let mut blocks = [0; 256];
        for (to, from) in blocks.chunks_exact_mut(64).zip([first, second, third, fourth]) {
            to.copy_from_slice(&from);
        }
        Blocks(blocks)
    }

    #[inline(always)]
    fn minus(&self, other: &Blocks) -> [[i16; 64]; 4] {
        let mut differences = [[0i16; 64]; 4];
        for (column, differences) in differences.iter_mut().enumerate() {
            let samples = 64 * column..64 * (column + 1);
            for (to, (a, b)) in differences.iter_mut().zip(self.0[samples.clone()].iter().zip(&other.0[samples])) {
                *to = *a as i16 - *b as i16;
            }
        }
        differences
    }

    /// The same block 16 times.
    fn repeated(block: &mc::Block<4>) -> Blocks {
        let mut blocks = [0; 256];
        for (number, samples) in blocks.chunks_exact_mut(16).enumerate() {
            samples.fill(block[number % 4][number / 4]);
        }
        Blocks(blocks)
    }
}

/// The samples with even numbers, and those with odd ones.
#[inline(always)]
fn in_turn<const N: usize, const HALF: usize>(samples: &[u8; N]) -> ([u8; HALF], [u8; HALF]) {
    // The compiler bundles numbers of 16 bits, but not steps of two samples.
    let mut pairs = [0; HALF];
    for (pair, samples) in pairs.iter_mut().zip(samples.as_chunks().0) {
        *pair = u16::from_le_bytes(*samples);
    }
    (pairs.map(|pair| pair as u8), pairs.map(|pair| (pair >> 8) as u8))
}

/// The forward transform of 16 blocks: for each column of a block, and in it for each
/// row, the coefficient of every block. Their magnitudes are 36 * 255 = 9180 at most.
struct Transformed([[i16; 64]; 4]);

impl Transformed {
    #[inline(never)]
    fn of(source: &Blocks, other: &Blocks) -> Transformed {
        let [a, b, c, d] = &source.minus(other);
        let mut columns = [[0; 64]; 4];
        for i in 0..64 {
            [columns[0][i], columns[1][i], columns[2][i], columns[3][i]] = forward_pass([a[i], b[i], c[i], d[i]]);
        }
        let mut out = [[0; 64]; 4];
        for (column, out) in columns.iter().zip(&mut out) {
            for i in 0..16 {
                let samples = [column[i], column[16 + i], column[32 + i], column[48 + i]];
                [out[i], out[16 + i], out[32 + i], out[48 + i]] = forward_pass(samples);
            }
        }
        Transformed(out)
    }
}

/// A block of a macroblock, whose first sample is in column x and row y.
#[inline(always)]
fn part<const W: usize>(block: &mc::Block<16>, x: usize, y: usize) -> mc::Block<W> {
    std::array::from_fn(|j| std::array::from_fn(|i| block[y + j][x + i]))
}

/// Puts a small block into a macroblock, whose blocks of this size are counted row by
/// row.
#[inline(always)]
fn put_block<const W: usize>(to: &mut mc::Block<16>, number: usize, block: &mc::Block<W>) {
    let (x, y) = (number % (16 / W) * W, number / (16 / W) * W);
    for (to, row) in to[y..].iter_mut().zip(block) {
        to[x..x + W].copy_from_slice(row);
    }
}

/// How much is left to encode of each block, as the sum of the magnitudes after a
/// Hadamard transform. It follows the number of bits better than the sum of the
/// differences themselves. It is halved, and 16320 at most.
#[inline(never)]
fn left_over(source: &Blocks, other: &Blocks) -> [u16; 16] {
    let [a, b, c, d] = &source.minus(other);
    let mut columns = [[0; 64]; 4];
    for i in 0..64 {
        [columns[0][i], columns[1][i], columns[2][i], columns[3][i]] = hadamard_pass([a[i], b[i], c[i], d[i]]);
    }
    let mut sums = [0u16; 16];
    for column in &columns {
        for i in 0..16 {
            sums[i] = sums[i].wrapping_add(magnitudes([column[i], column[16 + i], column[32 + i], column[48 + i]]));
        }
    }
    sums
}

/// One pass of the forward transform over four numbers. 16 bits are enough for twelve
/// times a difference of two samples, and a pass needs six times.
#[inline(always)]
fn forward_pass([a, b, c, d]: [i16; 4]) -> [i16; 4] {
    let (sum0, difference0) = (a.wrapping_add(d), a.wrapping_sub(d));
    let (sum1, difference1) = (b.wrapping_add(c), b.wrapping_sub(c));
    [
        sum0.wrapping_add(sum1),
        difference0.wrapping_add(difference0).wrapping_add(difference1),
        sum0.wrapping_sub(sum1),
        difference0.wrapping_sub(difference1).wrapping_sub(difference1),
    ]
}

/// One pass of the Hadamard transform over four differences of two samples.
#[inline(always)]
fn hadamard_pass([a, b, c, d]: [i16; 4]) -> [i16; 4] {
    let (sum0, difference0) = (a.wrapping_add(b), a.wrapping_sub(b));
    let (sum1, difference1) = (c.wrapping_add(d), c.wrapping_sub(d));
    [sum0.wrapping_add(sum1), sum0.wrapping_sub(sum1), difference0.wrapping_sub(difference1), difference0.wrapping_add(difference1)]
}

/// Half the sum of the magnitudes that a second pass gives. |x + y| + |x - y| is twice
/// the larger one of |x| and |y|, so the last step of this pass is not needed.
#[inline(always)]
fn magnitudes([a, b, c, d]: [i16; 4]) -> u16 {
    let sum = a.wrapping_add(b).unsigned_abs().max(c.wrapping_add(d).unsigned_abs());
    sum.wrapping_add(a.wrapping_sub(b).unsigned_abs().max(c.wrapping_sub(d).unsigned_abs()))
}

/// What [`left_over`] says of the blocks of 4x4, for each quadrant of the macroblock.
fn by_quadrant(sums: [u16; 16]) -> [u32; 4] {
    std::array::from_fn(|q| [0, 1, 4, 5].iter().map(|b| sums[q / 2 * 8 + q % 2 * 2 + b] as u32).sum())
}

/// The sum of the absolute differences. Written like this, it is one instruction.
#[inline(always)]
fn distance(a: &[u8; 8], b: &[u8; 8]) -> u32 {
    let mut sum = 0;
    for i in 0..8 {
        sum += a[i].abs_diff(b[i]) as u32;
    }
    sum
}

/// The same for each quadrant of a macroblock.
#[inline(always)]
fn distances(source: &mc::Block<16>, other: &mc::Block<16>) -> [u32; 4] {
    let mut sums = [0; 4];
    for (y, (a, b)) in source.iter().zip(other).enumerate() {
        let ((a, _), (b, _)) = (a.as_chunks(), b.as_chunks());
        sums[y / 8 * 2] += distance(&a[0], &b[0]);
        sums[y / 8 * 2 + 1] += distance(&a[1], &b[1]);
    }
    sums
}

// ---- Encoder ----

/// What a macroblock may need at most (§A.3.1). One that needs more is written
/// as I_PCM.
const MOST_BITS: u64 = 3200;

pub struct Encoder {
    settings: Settings,
    config: Config,
    sps: Sps,
    /// Without weights and with them.
    pps: [Pps; 2],
    pool: Arc<Pool>,
    /// The pictures that later ones can refer to, and the same as the decoder has it.
    buffer: Buffer,
    state: RefState,
    /// The number that the next key frame gets.
    idr_pic_id: u32,
    /// How many pictures have been prepared, and which of them the last key frame was.
    pictures: u32,
    key: u32,
    /// How many reference pictures there were since the last key frame.
    references: u32,
    /// Small copies of the pictures, in the order in which they are shown, and the number of
    /// the first one.
    small: VecDeque<Arc<Small>>,
    first_small: u32,
    watch: Watch,
    /// How long the pictures from the last key frame on are shown.
    since_key: u64,
}

impl Encoder {
    /// An encoder for the pictures of a section. `section` counts the sections
    /// that will follow each other in one stream; it is 0 for a whole movie.
    ///
    /// Two key frames in a row must have different numbers (§7.4.3). The first
    /// one of a section is 0 or 1, in turn from section to section, and the ones
    /// after it are 2 and 3 in turn. So wherever a section ends, the first key
    /// frame of the next one has another number than the last picture.
    pub fn new(settings: &Settings, section: u32) -> R<Encoder> {
        let config = settings.config();
        // Read as every decoder reads them.
        let sps = super::parse_sps(&super::rbsp_of_nal(&config.sps[0])?)?;
        let sets = [(0, sps.clone())].into();
        let pps = |number: usize| super::parse_pps(&super::rbsp_of_nal(&config.pps[number])?, &sets);
        let pps = [pps(0)?, pps(1)?];
        let size = (sps.frame_width() as usize, sps.frame_height() as usize);
        Ok(Encoder {
            settings: settings.clone(),
            config,
            sps,
            pps,
            pool: Arc::new(Pool::new(size, false)),
            buffer: Buffer::new(settings.held()),
            state: RefState::new(),
            idr_pic_id: section % 2,
            pictures: 0,
            key: 0,
            references: 0,
            small: VecDeque::new(),
            first_small: 0,
            watch: Watch::default(),
            since_key: 0,
        })
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Encodes pictures on all processors. `feed` hands them one after the other to
    /// the function that it gets, in the order in which they are shown, and each with
    /// something that belongs to it. `finish` gets both where the picture was encoded, and
    /// `sink` what comes out of it, in decoding order and on this thread.
    ///
    /// The bytes and the first error do not depend on the number of processors. After an
    /// error, up to 18 pictures that were handed over before it can be missing.
    pub fn side_by_side<W: Send, T: Send>(
        &mut self,
        feed: impl FnOnce(&mut dyn FnMut(NewPicture, W) -> R<()>) -> R<()>,
        finish: impl Fn(Encoded, W) -> R<T> + Sync,
        sink: impl FnMut(T) -> R<()>,
    ) -> R<()> {
        let request = &self.settings.request;
        let group = (1 << order::halves(self.settings.held())) + scene::AHEAD;
        let threads = threads(request.width as usize * request.height as usize, group, parallel::processors());
        self.with_helpers(&Helpers::new(threads - 1), feed, finish, sink)
    }

    fn with_helpers<W: Send, T: Send>(
        &mut self,
        helpers: &Helpers,
        feed: impl FnOnce(&mut dyn FnMut(NewPicture, W) -> R<()>) -> R<()>,
        finish: impl Fn(Encoded, W) -> R<T> + Sync,
        mut sink: impl FnMut(T) -> R<()>,
    ) -> R<()> {
        // What a picture needs of others, it waits for. They have always been begun,
        // because the queue is in decoding order.
        let job = |(task, with): (Task, W)| finish(task.run()?, with);
        parallel::in_order(helpers, job, |result| result.and_then(&mut sink), |push, is_shared| {
            let division = || if is_shared() { dpb::PARTS } else { dpb::WHOLE };
            let most = 1 << order::halves(self.settings.held());
            // The pictures that wait, without the key frames.
            let mut waiting = Vec::with_capacity(most + scene::AHEAD);
            feed(&mut |picture, with| {
                self.check(&picture)?;
                let number = self.pictures + waiting.len() as u32;
                let width = self.settings.request.width as usize;
                let small = Arc::new(Small::new(&picture.planes[0], width));
                self.watch.next(&small);
                self.small.push_back(small);
                // The picture in front of this one, if it begins a scene.
                if let Some(cut) = waiting.pop_if(|_| self.watch.is_cut()) {
                    self.groups(&mut waiting, 0, most, &division, push)?;
                    self.since_key = cut.0.duration as u64;
                    self.key_frame(cut, &division, push)?;
                }
                let is_key = number == 0 || self.since_key >= self.settings.request.key_interval as u64;
                self.since_key = picture.duration as u64 + if is_key { 0 } else { self.since_key };
                if is_key || picture.is_apart {
                    self.groups(&mut waiting, 0, most, &division, push)?;
                }
                if is_key {
                    return self.key_frame((picture, with), &division, push);
                }
                waiting.push((picture, with));
                let is_end = waiting.len() > scene::AHEAD && self.watch.is_end();
                if is_end || waiting.len() == most + scene::AHEAD {
                    self.groups(&mut waiting, scene::AHEAD, most, &division, push)?;
                }
                Ok(())
            })?;
            self.groups(&mut waiting, 0, most, &division, push)
        })
    }

    fn key_frame<W>(
        &mut self,
        (picture, with): (NewPicture, W),
        division: &impl Fn() -> dpb::Division,
        push: &mut dyn FnMut((Task, W), usize) -> R<()>,
    ) -> R<()> {
        let task = self.prepare(picture.planes, self.pictures, Role::KEY, division())?;
        self.pictures += 1;
        push((task, with), 0)
    }

    /// Prepares pictures that follow each other and are no key frames, in groups of up to `most`
    /// and in decoding order. The last `stay` of them keep waiting.
    fn groups<W>(
        &mut self,
        waiting: &mut Vec<(NewPicture, W)>,
        stay: usize,
        most: usize,
        division: &impl Fn() -> dpb::Division,
        push: &mut dyn FnMut((Task, W), usize) -> R<()>,
    ) -> R<()> {
        while waiting.len() > stay {
            let count = most.min(waiting.len() - stay);
            let mut pictures: Vec<_> = waiting.drain(..count).map(Some).collect();
            for (place, role) in order::group(count) {
                if let Some((picture, with)) = pictures[place - 1].take() {
                    let number = self.pictures + place as u32 - 1;
                    push((self.prepare(picture.planes, number, role, division())?, with), 0)?;
                }
            }
            self.pictures += count as u32;
        }
        Ok(())
    }

    fn check(&self, picture: &NewPicture) -> R<()> {
        let Request { width, height, .. } = self.settings.request;
        let luma = width as usize * height as usize;
        let sizes = [luma, luma / 4, luma / 4];
        if picture.planes.each_ref().map(Vec::len) != sizes {
            return Err(invalid(format!("the planes of a picture of {width}x{height} have {sizes:?} samples")));
        }
        Ok(())
    }

    /// Decides all that later pictures depend on, but the samples. The task can be run
    /// at any time and on any thread. Later pictures wait for what they need of it.
    fn prepare(&mut self, planes: [Vec<u8>; 3], number: u32, role: Role, division: dpb::Division) -> R<Task> {
        let request = &self.settings.request;
        let is_key = role.kind == SliceKind::I;
        if is_key {
            self.buffer.clear();
            (self.key, self.references) = (number, 0);
        }
        let qp = role.qp(request.qp);
        let poc = 2 * (number - self.key) as i32;
        let new = Held { count: self.references, number };
        let lists = self.buffer.lists(number, role);
        // No later picture needs a copy of one that was shown before all that are held.
        let oldest = self.buffer.oldest().unwrap_or(number);
        self.small.drain(..(oldest - self.first_small) as usize);
        self.first_small = oldest;
        let (first_small, last) = lists.iter().flatten().fold((number, number), |(first, last), held| (first.min(held.number), last.max(held.number)));
        let small: Vec<_> = self.small.range((first_small - oldest) as usize..=(last - oldest) as usize).cloned().collect();
        // Weights help in a cross-fade. Elsewhere the plain mean has less noise.
        let is_weighted = match lists.each_ref().map(|list| list.first()) {
            [Some(front), Some(behind)] => {
                let others = [front, behind].map(|held| 2 * (held.number - self.key) as i32);
                let copy = |number: u32| &*small[(number - first_small) as usize];
                let weights = inter::weights_by_distance(poc, others);
                weights.is_some_and(|(.., weight, _)| copy(number).is_weighted_mean([copy(front.number), copy(behind.number)], weight))
            }
            _ => false,
        };
        let pps = &self.pps[is_weighted as usize];
        let (nal_type, nal_ref_idc) = if is_key { (5, 3) } else { (1, if role.is_reference { 2 } else { 0 }) };
        let mut header = Bits::default();
        header.ue(0); // first_mb_in_slice
        // slice_type: all slices of the picture are of this kind
        header.ue(match role.kind {
            SliceKind::P => 5,
            SliceKind::B => 6,
            SliceKind::I => 7,
        });
        header.ue(is_weighted as u32); // pic_parameter_set_id
        header.put(new.count % 16, 4); // frame_num
        if is_key {
            header.ue(self.idr_pic_id);
            self.idr_pic_id = if self.idr_pic_id == 2 { 3 } else { 2 };
        }
        header.put(poc as u32 % 256, 8); // pic_order_cnt_lsb
        if role.kind == SliceKind::B {
            header.flag(true); // direct_spatial_mv_pred_flag
        }
        if !is_key {
            let used = if role.kind == SliceKind::B { &lists[..] } else { &lists[..1] };
            let is_changed = used.iter().any(|list| list.len() != 1);
            header.flag(is_changed); // num_ref_idx_active_override_flag
            if is_changed {
                used.iter().for_each(|list| header.ue(list.len() as u32 - 1)); // num_ref_idx_lX_active_minus1
            }
            if role.kind == SliceKind::B {
                // The usual order is the one of `lists`.
                header.flag(false); // ref_pic_list_modification_flag_l0
                header.flag(false); // ref_pic_list_modification_flag_l1
            } else {
                self.list_in_order(&mut header, new.count, &lists[0]);
            }
        }
        if is_key {
            header.flag(false); // no_output_of_prior_pics_flag
            header.flag(false); // long_term_reference_flag
        }
        if role.is_reference {
            let leaves = self.buffer.keep(new);
            if !is_key {
                header.flag(leaves.is_some()); // adaptive_ref_pic_marking_mode_flag
            }
            if let Some(held) = leaves {
                header.ue(1); // memory_management_control_operation: a picture is not needed any more
                header.ue(new.count - held.count - 1); // difference_of_pic_nums_minus1
                header.ue(0);
            }
        }
        if !is_key {
            header.ue(0); // cabac_init_idc
        }
        header.se(qp - 26); // slice_qp_delta
        let header = header.aligned();
        let parsed = {
            let mut reader = BitReader::new(&header);
            super::parse_slice_header(&mut reader, &self.sps, pps, nal_type, nal_ref_idc)?
        };

        // The decoder finds the reference pictures by the header.
        let start = self.state.begin_picture(&self.sps, &parsed)?;
        let slots = self.state.build_ref_lists(&self.sps, &parsed, start.poc())?;
        let found = slots.each_ref().map(|list| list.iter().map(|slot| slot.as_ref().map(|slot| slot.pic.id as u32)).collect::<Vec<_>>());
        let wanted = lists.map(|list| list.iter().map(|held| Some(held.number)).collect::<Vec<_>>());
        if start.poc() != poc || found != wanted {
            let message = format!("picture {number} would refer to other pictures than it was meant to");
            return Err(PErr::new("verification_failed", "internal_error", message));
        }
        let (stored, publisher) = role.is_reference.then(|| RefPic::new(number as i32, poc, division, &self.pool)).unzip();
        self.state.end_picture(&self.sps, &parsed, &start, stored)?;
        self.references += role.is_reference as u32;
        Ok(Task {
            planes,
            size: (request.width, request.height),
            number,
            is_key,
            qp,
            header,
            parsed,
            first_byte: (nal_ref_idc << 5 | nal_type) as u8,
            reach: self.settings.level.reach,
            poc,
            lists: slots,
            publisher,
            sps: self.sps.clone(),
            pps: pps.clone(),
            pool: self.pool.clone(),
            small,
            first_small,
        })
    }

    /// Says how the list of a P picture differs from the usual one (§7.3.3.1). `count` is the
    /// number of reference pictures before this one.
    fn list_in_order(&self, header: &mut Bits, count: u32, list: &[Held]) {
        let is_usual = self.buffer.is_usual(list);
        header.flag(!is_usual); // ref_pic_list_modification_flag_l0
        if is_usual {
            return;
        }
        let mut last = count;
        for held in list {
            // modification_of_pic_nums_idc: a lower number than the last one, or a higher one
            header.ue(u32::from(held.count > last));
            header.ue(held.count.abs_diff(last) - 1); // abs_diff_pic_num_minus1
            last = held.count;
        }
        header.ue(3);
    }
}

/// How many threads encode pictures with so many luma samples side by side. Each of
/// them holds a picture, and two more pictures wait. The pictures of a group are handed
/// over before the first of them is encoded. Together they take about [`HELD`] bytes at
/// most, however many processors there are, unless this is not enough for one thread.
fn threads(samples: usize, group: usize, processors: usize) -> usize {
    let handed_over = group * samples * 3 / 2;
    (HELD.saturating_sub(handed_over) / (samples * BYTES_PER_SAMPLE)).saturating_sub(2).clamp(1, processors)
}

/// The memory for the pictures that are encoded side by side.
const HELD: usize = 1 << 30;
/// What a picture takes for each luma sample while it is encoded: the picture that
/// was handed over, the one that a decoder shows, the parts of it that later
/// pictures refer to, and the choices for each macroblock (measured).
const BYTES_PER_SAMPLE: usize = 10;

/// A picture to encode.
pub struct NewPicture {
    /// Y, Cb and Cr of the display area, without padding.
    pub planes: [Vec<u8>; 3],
    /// How long it is shown.
    pub duration: u32,
    /// Whether it has to come after all pictures in front of it in decoding order as well.
    pub is_apart: bool,
}

/// A group is no longer than this.
pub const LONGEST_GROUP: usize = 1 << order::MOST_HALVES;

/// A picture whose header is written.
struct Task {
    planes: [Vec<u8>; 3],
    size: (u32, u32),
    /// Its place among the pictures as they are shown.
    number: u32,
    is_key: bool,
    qp: i32,
    header: Vec<u8>,
    /// The same as the decoder reads it.
    parsed: SliceHeader,
    /// Of the NAL unit.
    first_byte: u8,
    reach: i32,
    poc: i32,
    /// The pictures that it refers to: those in front of it, and those behind it.
    lists: [Vec<Option<RefSlot>>; 2],
    /// `None` if no other picture refers to it.
    publisher: Option<Publisher>,
    sps: Sps,
    pps: Pps,
    pool: Arc<Pool>,
    /// Small copies of all pictures from the first one of these to the last one, and the number
    /// of the first one.
    small: Vec<Arc<Small>>,
    first_small: u32,
}

impl Task {
    fn run(self) -> R<Encoded> {
        let Task { size: (width, height), qp, .. } = self;
        let source = Padded::new(self.planes, width as usize, self.pool.size);
        let references = self.lists.each_ref().map(|list| list.iter().flatten().map(|slot| slot.pic.clone()).collect::<Vec<_>>());
        let place = |number: u32| (number - self.first_small) as usize;
        let path = |other: &Arc<RefPic>| Path::new(&self.small, place(self.number), place(other.id as u32));
        let paths = references.each_ref().map(|list| list.iter().map(path).collect());
        let mut dec = Decoder::new(self.sps, self.pps, Picture::new(&self.pool), self.publisher, self.poc);
        let kind = self.parsed.kind;
        dec.begin_slice(0, self.parsed, self.lists);
        let mut slice = Slice {
            writer: Writer::new(self.header, qp, kind, 0)?,
            source: &source,
            references: references.each_ref().map(Vec::as_slice),
            paths,
            number: self.number as i32,
            poc: self.poc,
            is_weighted: dec.pps.weighted_bipred_idc == 2,
            reach: self.reach,
            qp,
            // √(0.85 · 2^((QP - 12) / 3)), the price of a bit beside a sum of
            // magnitudes, in sixteenths.
            price: (16.0 * 0.921954 * crate::math::exp2((qp - 12) as f64 / 6.0) + 0.5) as u32,
            worth: (256.0 * 0.85 * crate::math::exp2((qp - 12) as f64 / 3.0) + 0.5) as u64,
            coefficients: Coefficients::new(),
        };
        let count = dec.pic.mbs.len();
        for mb_addr in 0..count {
            dec.pic.mbs[mb_addr] = MbInfo::default();
            slice.macroblock(&mut dec, mb_addr)?;
            super::end_mb(&mut dec, mb_addr)?;
            slice.writer.terminate(mb_addr + 1 == count);
        }
        dec.end_picture()?;

        let unit = nal_unit(self.first_byte, &slice.writer.finish());
        let mut data = (unit.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&unit);
        let Decoder { sps, pic, publisher, .. } = dec;
        let crop = super::CropRect::of(&sps, pic.luma_w, width, height);
        let shown = crop.copy_planes(&pic.luma, &pic.cb, &pic.cr);
        let digest = digest(Planes([&shown[0].data, &shown[1].data, &shown[2].data]));
        let squared_error = squared_error(&shown[0].data, width as usize, &source);
        if let Some(publisher) = publisher {
            publisher.finish(pic);
        }
        let [luma, ..] = shown;
        Ok(Encoded { number: self.number, data, is_key: self.is_key, qp: qp as u8, digest, squared_error, luma: luma.data })
    }
}

/// A slice that is being encoded.
struct Slice<'a> {
    writer: Writer,
    source: &'a Padded,
    /// The pictures in front of this one, and those behind it, by their number in the list.
    references: [&'a [Arc<RefPic>]; 2],
    /// For each of them, where things are in it.
    paths: [Vec<Path>; 2],
    /// The place of the picture among those that are shown. The `id` of a reference picture
    /// is the same of that one.
    number: i32,
    poc: i32,
    /// Whether two pictures are weighted by their distances in time.
    is_weighted: bool,
    reach: i32,
    qp: i32,
    /// What a bit costs, in sixteenths of the units of `left_over`.
    price: u32,
    /// How much a bit may add to the sum of the squared errors, in 1 / 256.
    worth: u64,
    coefficients: Coefficients,
}

/// Where a macroblock lies.
#[derive(Clone, Copy)]
struct Place {
    addr: usize,
    /// Its first sample, in luma samples.
    x: usize,
    y: usize,
    /// The index of that sample in the luma plane, and in the chroma planes.
    luma: usize,
    chroma: usize,
    /// The width of the luma plane.
    stride: usize,
}

fn put<const N: usize>(block: &mut Block<N>, levels: &[i32]) {
    for (scan, &level) in levels.iter().enumerate().filter(|(_, &level)| level != 0) {
        block.put(scan, level);
    }
}

/// Scales the 16 or 64 levels of a luma block, whose first block of 4x4 is `block`. False
/// if a coefficient does not fit.
fn luma_block(to: &mut Coefficients, block: usize, levels: &[i32], scale: &LevelScale, q: Quantiser) -> bool {
    if levels.iter().all(|&level| level == 0) {
        return true;
    }
    let result = if levels.len() == 64 {
        let mut scaled = to.luma8(block / 4, scale, q);
        put(&mut scaled, levels);
        scaled.finish()
    } else {
        let mut scaled = to.luma4(block, scale, q);
        put(&mut scaled, levels);
        scaled.finish()
    };
    to.use_luma(block, levels[1..].iter().any(|&level| level != 0));
    result.is_ok()
}

/// What the prediction from blocks of 4x4 or of 8x8 samples makes of an intra macroblock.
struct Squares {
    by8: bool,
    cost: u32,
    /// By the number of the 4x4 block, and by the order in which they are written.
    modes: [u8; 16],
    rem_modes: [Option<u8>; 16],
    levels: [[i32; 16]; 16],
}

/// The samples of a macroblock.
struct Samples {
    luma: mc::Block<16>,
    chroma: [mc::Block<8>; 2],
}

impl Samples {
    fn of(pic: &Picture, at: Place) -> Samples {
        let chroma = [&pic.cb, &pic.cr].map(|plane| read(plane, at.chroma, at.stride / 2));
        Samples { luma: read(&pic.luma, at.luma, at.stride), chroma }
    }

    fn put(&self, pic: &mut Picture, at: Place) {
        write_block(&mut pic.luma, at.luma, at.stride, &self.luma);
        write_block(&mut pic.cb, at.chroma, at.stride / 2, &self.chroma[0]);
        write_block(&mut pic.cr, at.chroma, at.stride / 2, &self.chroma[1]);
    }

    /// The sum of the squared differences.
    fn squares(&self, other: &Samples) -> u64 {
        fn sum(a: &[u8], b: &[u8]) -> u32 {
            a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as u32).fold(0, |sum, d| sum.wrapping_add(d.wrapping_mul(d)))
        }
        let chroma = sum(self.chroma.as_flattened().as_flattened(), other.chroma.as_flattened().as_flattened());
        (sum(self.luma.as_flattened(), other.luma.as_flattened()) + chroma) as u64
    }
}

/// What a macroblock becomes if it is skipped.
struct Skipped {
    mb: MbInfo,
    samples: Samples,
}

/// A macroblock that is encoded.
struct Source {
    samples: Samples,
    /// Its luma samples once more.
    blocks: Blocks,
    /// Cb above Cr, both twice beside each other.
    chroma: Blocks,
}

impl Source {
    fn of(picture: &Padded, at: Place) -> Source {
        let samples = Samples { luma: picture.block(0, at.luma), chroma: [1, 2].map(|c| picture.block(c, at.chroma)) };
        let mut chroma = [[0; 16]; 16];
        for number in 0..4 {
            put_block::<8>(&mut chroma, number, &samples.chroma[number / 2]);
        }
        Source { blocks: Blocks::of(&samples.luma), samples, chroma: Blocks::of(&chroma) }
    }
}

impl Slice<'_> {
    fn bits(&self, count: u32) -> u32 {
        (self.price * count + 8) >> 4
    }

    fn is_b(&self) -> bool {
        !self.references[1].is_empty()
    }

    /// How many bits it takes to say that a macroblock is Intra_16x16, and that it is
    /// Intra_4x4, about.
    fn intra_bits(&self) -> [u32; 2] {
        match self.references {
            [[], _] => [4, 1],
            [_, []] => [9, 6],
            _ => [14, 11],
        }
    }

    fn macroblock(&mut self, dec: &mut Decoder, addr: usize) -> R<()> {
        let (x, y) = dec.mb_xy(addr);
        let (x, y, stride) = (x as usize * 16, y as usize * 16, dec.pic.luma_w);
        let at = Place { addr, x, y, luma: y * stride + x, chroma: y / 2 * (stride / 2) + x / 2, stride };
        let source = Source::of(self.source, at);
        let is_inter = !self.references[0].is_empty();
        let mut skipped = None;
        let mut direct_left = None;

        if is_inter {
            super::decode_skip_mb(dec, addr)?;
            if self.is_nothing_left(dec, at, &source) {
                write::skip_flag(dec, &mut self.writer, addr, true);
                return Ok(());
            }
            let skip = Skipped { mb: std::mem::take(&mut dec.pic.mbs[addr]), samples: Samples::of(&dec.pic, at) };
            if self.is_b() {
                direct_left = Some(by_quadrant(left_over(&source.blocks, &Blocks::of(&skip.samples.luma))));
            }
            skipped = Some(skip);
        }
        let direct = skipped.as_ref().zip(direct_left).map(|(skip, left)| Direct { motion: &skip.mb, left });
        let moved = if is_inter { Some(self.search(dec, at, &source, direct.as_ref())?) } else { None };
        let to_beat = moved.as_ref().map_or(u32::MAX, |moved| moved.cost);

        // Intra_16x16
        let near = Near::of(dec, addr);
        let mut best16 = (u32::MAX, 0);
        for mode in (0..4).filter(|&mode| near.allows_16x16(mode) == Some(true)) {
            pred::predict_16x16(mode, near, &mut dec.pic.luma, at.luma, stride)?;
            let left = left_over(&source.blocks, &Blocks::of(&read(&dec.pic.luma, at.luma, stride)));
            let cost = by_quadrant(left).iter().sum::<u32>() + self.bits(self.intra_bits()[0]);
            if cost < best16.0 {
                best16 = (cost, mode);
            }
        }
        // Smaller blocks are tried only if intra prediction is not hopeless.
        let mut squares = None;
        if best16.0 / 2 < to_beat {
            let limit = to_beat.min(best16.0);
            squares = self.intra_squares(dec, at, near, &source, limit, false)?;
            let kept: mc::Block<16> = read(&dec.pic.luma, at.luma, stride);
            let limit = squares.as_ref().map_or(limit, |squares| squares.cost);
            // Beside an inter macroblock, blocks of 8x8 win where those of 4x4 do.
            let large = if is_inter && squares.is_none() { None } else { self.intra_squares(dec, at, near, &source, limit, true)? };
            if large.is_some() {
                squares = large;
            } else if squares.is_some() {
                write_block(&mut dec.pic.luma, at.luma, stride, &kept);
            }
        }

        let mut mb = MbInfo { slice_id: dec.slice_id, qp: self.qp, ..Default::default() };
        let mut levels = Levels::NONE;
        let mut rem_modes = [None; 16];
        let is_square = squares.is_some();
        let inter = moved.filter(|moved| !is_square && moved.cost <= best16.0);
        if let Some(squares) = squares {
            (mb.kind, mb.intra4_modes, mb.use_8x8) = (MbKind::INxN, squares.modes, squares.by8);
            (levels.luma, rem_modes) = (squares.levels, squares.rem_modes);
        }
        let is_i16 = inter.is_none() && !is_square;
        if let Some(Moved { inter, vectors, .. }) = &inter {
            (mb.kind, mb.direct16) = (MbKind::Inter, inter.direct16);
            dec.pic.mbs[addr] = mb.clone();
            inter::derive_motion(dec, addr, inter)?;
            inter::predict_mb(dec, addr)?;
            let MbInfo { mv, ref_idx, ref_id, direct, .. } = dec.pic.mbs[addr].clone();
            // The first block of each quadrant. `None` stands for the direct prediction.
            let found = |list: usize, q: usize| (ref_idx[list][q], mv[list][q / 2 * 8 + q % 2 * 2]);
            debug_assert!((0..8).all(|n| vectors[n / 4][n % 4].is_none_or(|wanted| wanted == found(n / 4, n % 4))));
            mb = MbInfo { mv, ref_idx, ref_id, direct, ..mb };
        } else {
            if is_i16 {
                (mb.kind, mb.intra16_mode) = (MbKind::I16, best16.1);
                pred::predict_16x16(best16.1, near, &mut dec.pic.luma, at.luma, stride)?;
            }
            mb.chroma_mode = self.choose_chroma(dec, at, near, &source);
        }
        let quantiser = dec.quantiser(inter.is_some(), self.qp);
        if is_i16 {
            self.i16_levels(dec, at, &source, &mut levels);
        } else if !is_square {
            mb.use_8x8 = self.inter_levels(dec, at, &source, &mut levels);
        }
        self.chroma_levels(dec, at, &source, quantiser, &mut levels);
        mb.cbp = levels.pattern(is_i16);
        // The luma samples of Intra_4x4 and Intra_8x8 are there already.
        if !self.place(&dec.scale, quantiser, &levels, is_i16, !is_square, mb.use_8x8) {
            return self.pcm(dec, at, is_inter, &source.samples);
        }

        let mark = self.writer.mark();
        let before = self.writer.bits();
        if is_inter {
            write::skip_flag(dec, &mut self.writer, addr, false);
        }
        let motion = inter.as_ref().map(|moved| &moved.inter);
        let mb = write::macroblock(dec, &mut self.writer, addr, mb, motion, &rem_modes, &levels, 0)?;
        let bits = self.writer.bits() - before;
        if bits > MOST_BITS {
            self.writer.go_back(mark);
            self.coefficients = Coefficients::new();
            return self.pcm(dec, at, is_inter, &source.samples);
        }
        if !is_square {
            self.coefficients.add_luma(mb.use_8x8, &mut dec.pic.luma, at.luma, stride);
        }
        self.coefficients.add_chroma(0, &mut dec.pic.cb, at.chroma, stride / 2);
        self.coefficients.add_chroma(1, &mut dec.pic.cr, at.chroma, stride / 2);
        self.coefficients.clear();
        if let Some(skip) = skipped {
            // Now that both are known, perhaps the bits are not worth what they bring.
            let lost = [&skip.samples, &Samples::of(&dec.pic, at)].map(|samples| 256 * source.samples.squares(samples));
            if lost[0] <= lost[1] + self.worth * bits {
                self.writer.go_back(mark);
                skip.samples.put(&mut dec.pic, at);
                dec.pic.mbs[addr] = skip.mb;
                // As `decode_skip_mb` leaves it.
                dec.prev_mb_qp_delta_nonzero = false;
                write::skip_flag(dec, &mut self.writer, addr, true);
                return Ok(());
            }
        }
        dec.pic.mbs[addr] = MbInfo { present: true, ..mb };
        Ok(())
    }

    /// Writes the macroblock as it is.
    fn pcm(&mut self, dec: &mut Decoder, at: Place, is_inter: bool, Samples { luma, chroma }: &Samples) -> R<()> {
        let samples = [luma.as_flattened(), chroma[0].as_flattened(), chroma[1].as_flattened()].concat();
        if is_inter {
            write::skip_flag(dec, &mut self.writer, at.addr, false);
        }
        write::pcm(dec, &mut self.writer, at.addr, &samples);
        super::store_pcm(dec, at.addr, &samples, self.qp);
        Ok(())
    }

    // ---- Levels ----

    /// The luma levels of an Intra_16x16 macroblock, from the prediction in the picture.
    fn i16_levels(&self, dec: &Decoder, at: Place, source: &Source, levels: &mut Levels) {
        let quantise = Quantise::new(self.qp, Rounding::Intra);
        let transformed = Transformed::of(&source.blocks, &Blocks::of(&read(&dec.pic.luma, at.luma, at.stride)));
        let has_levels = quantise.with_levels(&transformed, 1);
        for (block, levels) in levels.luma.iter_mut().enumerate() {
            let (x, y) = luma4_pos(block);
            *levels = if has_levels[4 * y + x] { quantise.one_of(&transformed, 4 * y + x, 1) } else { [0; 16] };
        }
        let dc = std::array::from_fn(|y| std::array::from_fn(|x| transformed.0[0][4 * y + x] as i32));
        levels.luma_dc = quantise.luma_dc(dc);
    }

    /// The luma levels of an inter macroblock, with the transform that costs less. Returns
    /// whether it is the one of 8x8, which needs a level.
    fn inter_levels(&self, dec: &Decoder, at: Place, source: &Source, levels: &mut Levels) -> bool {
        let predicted: mc::Block<16> = read(&dec.pic.luma, at.luma, at.stride);
        let quantise = Quantise::new(self.qp, Rounding::Nearest);
        let transformed = Transformed::of(&source.blocks, &Blocks::of(&predicted));
        let contexts = self.writer.contexts();
        let mut beside = write::luma_grid(dec, at.addr, true);
        let mut costs = [0, 0];
        for (block, levels) in levels.luma.iter_mut().enumerate() {
            let (x, y) = luma4_pos(block);
            let values = quantise.values(&transformed, 4 * y + x);
            let found = choose::<2, 16>(contexts, &values, Some(beside.increment(x, y)), price::INTER);
            *levels = found.levels;
            beside.set(x, y, found.levels != [0; 16]);
            costs[0] += found.cost;
        }
        // Where small blocks need no level, large ones hardly ever bring anything.
        if levels.luma == [[0; 16]; 16] {
            return false;
        }
        let mut large = [[0; 16]; 16];
        for (q, levels) in large.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let [source, predicted] = [&source.samples.luma, &predicted].map(|block| part(block, q % 2 * 8, q / 2 * 8));
            let values = large::values(&large::minus(&source, &predicted), self.qp);
            let found = choose::<5, 64>(contexts, &values, None, price::INTER);
            levels.as_flattened_mut().copy_from_slice(&found.levels);
            costs[1] += found.cost;
        }
        if costs[1] >= costs[0] {
            return false;
        }
        levels.luma = large;
        large != [[0; 16]; 16]
    }

    fn chroma_levels(&self, dec: &Decoder, at: Place, source: &Source, quantiser: Quantiser, levels: &mut Levels) {
        let mut predicted = [[0; 16]; 16];
        for (c, plane) in [&dec.pic.cb, &dec.pic.cr].into_iter().enumerate() {
            put_block::<8>(&mut predicted, 2 * c, &read(plane, at.chroma, at.stride / 2));
        }
        let transformed = Transformed::of(&source.chroma, &Blocks::of(&predicted));
        for c in 0..2 {
            let quantise = Quantise::new(quantiser.qp[1 + c], Rounding::Nearest);
            let has_levels = quantise.with_levels(&transformed, 1);
            let mut beside = write::chroma_grid(dec, at.addr, quantiser.inter, c);
            let numbers = [0, 1, 4, 5].map(|number| 8 * c + number);
            for (block, (levels, number)) in levels.chroma[c].iter_mut().zip(numbers).enumerate() {
                let (x, y) = (block % 2, block / 2);
                *levels = [0; 16];
                if has_levels[number] {
                    let values = quantise.values(&transformed, number);
                    let found = choose::<4, 15>(self.writer.contexts(), &values, Some(beside.increment(x, y)), price::CHROMA);
                    levels[1..].copy_from_slice(&found.levels);
                }
                beside.set(x, y, *levels != [0; 16]);
            }
            let quantise = Quantise::new(quantiser.qp[1 + c], Rounding::of(quantiser.inter));
            levels.chroma_dc[c] = quantise.chroma_dc(numbers.map(|number| transformed.0[0][number] as i32));
        }
    }

    /// Whether the prediction in the picture is so good that no level is left.
    fn is_nothing_left(&self, dec: &Decoder, at: Place, source: &Source) -> bool {
        let predicted = Blocks::of(&read(&dec.pic.luma, at.luma, at.stride));
        let transformed = Transformed::of(&source.blocks, &predicted);
        if Quantise::new(self.qp, Rounding::Inter).with_levels(&transformed, 0) != [false; 16] {
            return false;
        }
        let mut levels = Levels::NONE;
        self.chroma_levels(dec, at, source, dec.quantiser(true, self.qp), &mut levels);
        levels.pattern(false) == 0
    }

    /// Scales the levels as the decoder does. False if a coefficient does not fit
    /// the 16 bits that the standard allows, which is the only reason for which
    /// the decoder refuses levels.
    fn place(&mut self, scale: &LevelScale, q: Quantiser, levels: &Levels, is_i16: bool, luma: bool, by8: bool) -> bool {
        let to = &mut self.coefficients;
        let mut fits = true;
        if is_i16 && levels.luma_dc != [0; 16] {
            fits &= to.luma_dc(scale, q, |block| Ok(put(block, &levels.luma_dc))).is_ok();
        }
        if luma && by8 {
            for (n, levels) in levels.luma.as_chunks::<4>().0.iter().enumerate() {
                fits &= luma_block(to, 4 * n, levels.as_flattened(), scale, q);
            }
        } else if luma {
            for (n, levels) in levels.luma.iter().enumerate() {
                fits &= luma_block(to, n, levels, scale, q);
            }
        }
        for c in 0..2 {
            if levels.chroma_dc[c] != [0; 4] {
                fits &= to.chroma_dc(c, scale, q, |block| Ok(put(block, &levels.chroma_dc[c]))).is_ok();
            }
            for (b, levels) in levels.chroma[c].iter().enumerate().filter(|(_, levels)| **levels != [0; 16]) {
                let mut block = to.chroma(c, b, scale, q);
                put(&mut block, levels);
                fits &= block.finish().is_ok();
                to.use_chroma(c, b);
            }
        }
        if !fits {
            *to = Coefficients::new();
        }
        fits
    }

    // ---- Intra ----

    /// Chooses the mode of each block of 4x4 or 8x8 samples, and reconstructs the blocks one
    /// after the other, because each is predicted from the ones before. Nothing if this
    /// costs `limit` or more.
    fn intra_squares(&mut self, dec: &mut Decoder, at: Place, near: Near, source: &Source, limit: u32, by8: bool) -> R<Option<Squares>> {
        let source = &source.samples.luma;
        let quantise = Quantise::new(self.qp, Rounding::Nearest);
        let quantiser = dec.quantiser(false, self.qp);
        let beside = ModesBeside::of(dec, at.addr);
        let mut counts = write::luma_grid(dec, at.addr, false);
        let contexts = self.writer.contexts();
        let (one_bit, four_bits) = (self.bits(1), self.bits(4));
        let mut cost = self.bits(self.intra_bits()[1]);
        let (luma, scale, stride) = (&mut dec.pic.luma, &dec.scale, at.stride);
        let (mut levels, mut rem_modes) = ([[0; 16]; 16], [None; 16]);
        let mut fits = true;
        let predict: fn(u8, Near, &mut [u8], usize, usize) -> R<()> = if by8 { pred::predict_8x8 } else { pred::predict_4x4 };
        let blocks = if by8 { 4 } else { 1 };
        let modes = beside.each_block(by8, |block, predicted| {
            if cost >= limit || !fits {
                return Ok(2);
            }
            let (x, y) = luma4_pos(block);
            let near = if by8 { near.block((x / 2, y / 2), 2, x == 0) } else { near.block((x, y), 4, pred::is_decoded_before(x, y, block)) };
            let to = at.luma + 4 * (y * stride + x);
            let allowed = || (0..9).filter(|&mode| near.allows_square(mode) == Some(true));
            let large: mc::Block<8> = if by8 { part(source, 4 * x, 4 * y) } else { [[0; 8]; 8] };
            let small: mc::Block<4> = part(source, 4 * x, 4 * y);
            let (mut left, mut tried) = ([0; 9], [[0; 16]; 16]);
            for mode in allowed() {
                predict(mode, near, luma, to, stride)?;
                if by8 {
                    left[mode as usize] = large::left_over(&large::minus(&large, &read(luma, to, stride)));
                } else {
                    put_block::<4>(&mut tried, mode as usize, &read(luma, to, stride));
                }
            }
            if !by8 {
                let all = left_over(&Blocks::repeated(&small), &Blocks::of(&tried));
                left = std::array::from_fn(|mode| all[mode] as u32);
            }
            let mut best = (u32::MAX, 0);
            for mode in allowed() {
                let cost = left[mode as usize] + if mode == predicted { one_bit } else { four_bits };
                if cost < best.0 {
                    best = (cost, mode);
                }
            }
            let mode = best.1;
            cost += best.0;
            rem_modes[block / blocks] = (mode != predicted).then(|| mode - (mode > predicted) as u8);
            predict(mode, near, luma, to, stride)?;
            let levels = levels[block..block + blocks].as_flattened_mut();
            if by8 {
                let values = large::values(&large::minus(&large, &read(luma, to, stride)), self.qp);
                levels.copy_from_slice(&choose::<5, 64>(contexts, &values, None, price::INTRA).levels);
            } else {
                let values = quantise.single(&forward(difference(&small, &read(luma, to, stride), 0, 0)));
                levels.copy_from_slice(&choose::<2, 16>(contexts, &values, Some(counts.increment(x, y)), price::INTRA).levels);
                counts.set(x, y, levels.iter().any(|&level| level != 0));
            }
            fits = luma_block(&mut self.coefficients, block, levels, scale, quantiser);
            if by8 {
                self.coefficients.add_luma8(block / 4, luma, to, stride);
            } else {
                self.coefficients.add_luma4(block, luma, to, stride);
            }
            Ok(mode)
        })?;
        self.coefficients.clear();
        Ok((cost < limit && fits).then_some(Squares { by8, cost, modes, rem_modes, levels }))
    }

    /// Chooses the chroma mode, and leaves its prediction in the picture.
    fn choose_chroma(&self, dec: &mut Decoder, at: Place, near: Near, source: &Source) -> u8 {
        let stride = at.stride / 2;
        let mut best = (u32::MAX, 0);
        let mut last = 0;
        // Two modes beside each other.
        for pair in [0, 2] {
            let mut tried = [[0; 16]; 16];
            let allowed = || (pair..pair + 2).filter(|&mode| near.allows_chroma(mode) == Some(true));
            for mode in allowed() {
                for (c, plane) in [&mut dec.pic.cb, &mut dec.pic.cr].into_iter().enumerate() {
                    pred::predict_chroma(mode, near, plane, at.chroma, stride);
                    put_block::<8>(&mut tried, 2 * c + (mode - pair) as usize, &read(plane, at.chroma, stride));
                }
                last = mode;
            }
            let left = by_quadrant(left_over(&source.chroma, &Blocks::of(&tried)));
            for mode in allowed() {
                let beside = (mode - pair) as usize;
                let cost = self.bits([1, 3, 3, 3][mode as usize]) + left[beside] + left[2 + beside];
                if cost < best.0 {
                    best = (cost, mode);
                }
            }
        }
        if last != best.1 {
            for plane in [&mut dec.pic.cb, &mut dec.pic.cr] {
                pred::predict_chroma(best.1, near, plane, at.chroma, stride);
            }
        }
        best.1
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Four numbers whose magnitude is `limit` at most.
    fn numbers(limit: i16) -> [i16; 4] {
        let numbers: [i16; 4] = kani::any();
        kani::assume(numbers.iter().all(|number| (-limit..=limit).contains(number)));
        numbers
    }

    /// The second pass gets six times a difference of two samples.
    #[kani::proof]
    fn a_forward_pass_is_exact() {
        let numbers = numbers(6 * 255);
        let [a, b, c, d] = numbers.map(i32::from);
        let expected = [a + b + c + d, 2 * a + b - c - 2 * d, a - b - c + d, a - 2 * b + 2 * c - d];
        assert_eq!(forward_pass(numbers).map(i32::from), expected);
        // Six times the greatest magnitude at most.
        let greatest = numbers.map(|number| number.unsigned_abs() as u32).into_iter().max().unwrap_or(0);
        assert!(expected.iter().all(|value| value.unsigned_abs() <= 6 * greatest));
    }

    #[kani::proof]
    fn a_hadamard_pass_is_exact() {
        let numbers = numbers(255);
        let [a, b, c, d] = numbers.map(i32::from);
        let expected = [a + b + c + d, a + b - c - d, a - b - c + d, a - b + c - d];
        assert_eq!(hadamard_pass(numbers).map(i32::from), expected);
        assert!(expected.iter().all(|value| value.abs() <= 4 * 255));
    }

    /// The second pass gets four times a difference of two samples. So its first step
    /// gives eight times one.
    #[kani::proof]
    fn a_larger_one_replaces_two_results() {
        let [a, b, c, d] = numbers(4 * 255);
        let steps = [[a, b], [c, d]].map(|[a, b]| [a.wrapping_add(b) as i32, a.wrapping_sub(b) as i32]);
        assert_eq!(steps, [[a, b], [c, d]].map(|[a, b]| [a as i32 + b as i32, a as i32 - b as i32]));
        let [x, y, ..] = numbers(8 * 255);
        let larger = x.unsigned_abs().max(y.unsigned_abs()) as i32;
        assert_eq!((x as i32 + y as i32).abs() + (x as i32 - y as i32).abs(), 2 * larger);
        // `magnitudes` adds two of them, and `left_over` four such sums.
        assert!(4 * 2 * larger <= 16320);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::h264::{AccessUnitIn, Frames, SliceHeader};

    /// Random numbers that are the same in every run.
    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: u32) -> u32 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 32) * limit as u64 >> 32) as u32
        }
    }

    #[test]
    fn large_pictures_are_encoded_on_fewer_threads() {
        let [small, hd, uhd, largest] = [320 * 180, 1920 * 1080, 3840 * 2160, 8192 * 4320];
        assert_eq!([small, hd, uhd, largest].map(|samples| threads(samples, 16, 4)), [4, 4, 4, 1]);
        assert_eq!([small, hd, uhd, largest].map(|samples| threads(samples, 16, 256)), [256, 47, 8, 1]);
        assert_eq!([small, largest].map(|samples| threads(samples, 16, 1)), [1, 1]);
    }

    fn request(width: u32, height: u32, qp: u8, key_interval: u32) -> Request {
        let (rate, sample_aspect) = ((30, 1), None);
        Request { width, height, rate, is_rate_constant: true, qp, key_interval, color: ColorInfo::default(), sample_aspect }
    }

    /// The planes of a picture whose samples `sample` states by component and place.
    fn picture(width: u32, height: u32, mut sample: impl FnMut(usize, i32, i32) -> u8) -> [Vec<u8>; 3] {
        [0, 1, 2].map(|c| {
            let half = u32::from(c > 0);
            let places = (0..height >> half).flat_map(|y| (0..width >> half).map(move |x| (x as i32, y as i32)));
            places.map(|(x, y)| sample(c, x, y)).collect()
        })
    }

    /// The access units in decoding order. `is_key` and `is_apart` get the number of a picture.
    /// A key frame comes because the picture in front of it lasts long enough.
    fn encode(settings: &Settings, section: u32, pictures: &[[Vec<u8>; 3]], is_key: impl Fn(usize) -> bool, is_apart: impl Fn(usize) -> bool) -> Vec<Encoded> {
        let mut units = Vec::new();
        let mut encoder = Encoder::new(settings, section).ok().unwrap();
        let new = |(n, planes): (usize, &[Vec<u8>; 3])| NewPicture { planes: planes.clone(), duration: if is_key(n + 1) { settings.request.key_interval } else { 1 }, is_apart: is_apart(n) };
        let end = encoder.with_helpers(
            &Helpers::new(0),
            |push| pictures.iter().enumerate().try_for_each(|picture| push(new(picture), ())),
            |unit, ()| Ok(unit),
            |unit| {
                units.push(unit);
                Ok(())
            },
        );
        end.unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
        units
    }

    /// Encodes the pictures and reads them back with the decoder, which has to
    /// show what the encoder states. The largest error of a sample comes back
    /// with the access units.
    fn round_trip(request: Request, pictures: &[[Vec<u8>; 3]]) -> (Vec<Encoded>, u8) {
        let settings = Settings::new(request).ok().unwrap();
        let units = encode(&settings, 0, pictures, |_| false, |_| false);
        let sources: Vec<_> = (0..).zip(&units).map(|(at, unit)| Ok(AccessUnitIn { data: unit.data.clone(), pts: unit.number as i64, dts: at })).collect();
        let config = settings.config();
        let frames = Frames::new("h264", &config, sources.into_iter(), 30, None).ok().unwrap();
        let (mut count, mut error) = (0, 0);
        for (frame, unit) in frames.zip(&units) {
            let picture = &pictures[unit.number as usize];
            let frame = frame.unwrap_or_else(|e| panic!("picture {count}: {}: {}", e.code, e.message));
            assert_eq!(frame.random_access, unit.is_key, "picture {count}");
            let shown = [&frame.planes[0].data[..], &frame.planes[1].data, &frame.planes[2].data];
            assert!(digest(Planes(shown)) == unit.digest, "picture {count} is another one");
            assert!(shown[0] == unit.luma, "picture {count} states other samples");
            let errors = shown[0].iter().zip(&picture[0]).map(|(a, b)| a.abs_diff(*b) as u64);
            assert_eq!(errors.map(|error| error * error).sum::<u64>(), unit.squared_error, "picture {count}");
            for (shown, wanted) in shown.iter().zip(picture) {
                error = shown.iter().zip(wanted).map(|(a, b)| a.abs_diff(*b)).fold(error, u8::max);
            }
            count += 1;
        }
        assert_eq!(count, pictures.len());
        (units, error)
    }

    /// Something that moves by quarters of a sample, on a background that stays.
    fn moving(width: u32, height: u32, count: i32) -> Vec<[Vec<u8>; 3]> {
        let at = |t: i32| {
            picture(width, height, |c, x, y| {
                let scale = 1 + i32::from(c > 0);
                let (x, y) = (x * scale, y * scale);
                let (u, v) = (4 * x - 13 * t, 4 * y + 6 * t);
                let is_inside = (40..200).contains(&u) && (24..140).contains(&v);
                match (is_inside, c) {
                    (true, 0) => (128 + ((u * v / 16) % 90) + (u % 32)) as u8,
                    (true, _) => (90 + 20 * c as i32 + v / 8) as u8,
                    (false, 0) => (40 + x + 2 * y).clamp(0, 255) as u8,
                    (false, _) => (128 + x / 8 - y / 8) as u8,
                }
            })
        };
        (0..count).map(at).collect()
    }

    /// Every QP, on noise, which needs the largest levels, and on flat pictures.
    #[test]
    fn a_decoder_shows_the_reconstruction() {
        let mut random = Random(1);
        for qp in 0..=51 {
            let noise = |random: &mut Random| picture(32, 32, |_, _, _| [0, 255, random.below(256) as u8][random.below(3) as usize]);
            let mut pictures: Vec<_> = (0..3).map(|_| noise(&mut random)).collect();
            pictures.push(picture(32, 32, |c, _, _| [200, 90, 160][c]));
            pictures.push(pictures[3].clone());
            let (units, error) = round_trip(request(32, 32, qp, 2), &pictures);
            assert_eq!(units.iter().map(|unit| unit.is_key).collect::<Vec<_>>(), [true, false, true, false, true]);
            assert!(units.iter().map(|unit| unit.number).eq(0..5));
            // The finest QP has a step of 5/8.
            assert!(qp > 0 || error <= 2, "{error}");
            // No macroblock needs more than one that is not compressed.
            assert!(units.iter().all(|unit| unit.data.len() < 4 * 400 + 40));
        }
    }

    /// The same bytes on every system. If the encoder is to make other decisions,
    /// the digest has to change.
    #[test]
    fn the_bytes_do_not_depend_on_the_system() {
        let made = |request: Request, pictures: &[[Vec<u8>; 3]]| {
            let (units, _) = round_trip(request, pictures);
            let mut digest = Digest::new();
            units.iter().for_each(|unit| digest.update(&unit.data));
            (units.iter().map(|unit| unit.data.len()).sum::<usize>(), digest.finish())
        };
        assert_eq!(made(request(208, 112, 24, 5), &moving(208, 112, 8)), (4108, "6a37d4ed6b6bdd88f61b3326c02681fb".into()));
        // While something moves, the picture comes out of a grey one.
        let mut pictures = moving(208, 112, 20);
        for (share, picture) in (0..).map(|n: i32| n.clamp(3, 14) - 3).zip(&mut pictures) {
            picture.iter_mut().flatten().for_each(|sample| *sample = ((*sample as i32 * share + 90 * (11 - share)) / 11) as u8);
        }
        assert_eq!(made(request(208, 112, 24, 50), &pictures), (3006, "62471af615ae927c85929072d2816c4e".into()));
    }

    #[test]
    fn sizes_that_are_no_multiple_of_a_macroblock() {
        for (width, height) in [(2, 2), (16, 16), (18, 34), (46, 30), (64, 2), (50, 64)] {
            let (units, error) = round_trip(request(width, height, 6, 4), &moving(width, height, 6));
            assert!(error <= 4, "{width}x{height}: {error}");
            assert_eq!(units.iter().filter(|unit| unit.is_key).count(), 2);
        }

        let padded = Padded::new([vec![1, 2, 3, 4], vec![5], vec![6]], 2, (16, 16));
        let luma: mc::Block<16> = padded.block(0, 0);
        assert_eq!((luma[0][..3].to_vec(), luma[1][..3].to_vec()), (vec![1, 2, 2], vec![3, 4, 4]));
        assert_eq!(luma[2..], [luma[1]; 14]);
        assert_eq!(padded.block::<8>(2, 0), [[6; 8]; 8]);
    }

    /// The numbers that the headers of a long sequence state.
    #[test]
    fn headers_count_on() {
        let pictures = moving(16, 16, 150);
        let (units, _) = round_trip(request(16, 16, 40, 200), &pictures);
        let mut references = 0;
        for (header, unit) in headers(&units, request(16, 16, 40, 200)).iter().zip(&units) {
            assert_eq!((header.frame_num, header.is_idr), (references % 16, unit.number == 0));
            assert_eq!(header.pic_order_cnt_lsb, 2 * unit.number % 256);
            references += u32::from(header.nal_ref_idc > 0);
        }
        // Whole groups of 16, in which every other picture is a reference, and one of 5.
        assert_eq!(references, 1 + 9 * 8 + 3);
    }

    /// One that has to come apart does so, and nothing in front of it refers to it.
    #[test]
    fn groups_end_where_they_have_to() {
        let pictures = moving(48, 48, 13);
        let settings = Settings::new(request(48, 48, 30, 100)).ok().unwrap();
        let order = |is_key: fn(usize) -> bool, is_apart: fn(usize) -> bool| -> Vec<u32> {
            encode(&settings, 0, &pictures, is_key, is_apart).iter().map(|unit| unit.number).collect()
        };
        assert_eq!(order(|_| false, |_| false), [0, 12, 6, 3, 1, 2, 4, 5, 9, 7, 8, 10, 11]);
        assert_eq!(order(|_| false, |n| n == 12), [0, 11, 5, 2, 1, 3, 4, 8, 6, 7, 9, 10, 12]);
        assert_eq!(order(|n| n == 5, |n| n == 9), [0, 4, 2, 1, 3, 5, 8, 6, 7, 12, 10, 9, 11]);
        assert_eq!(order(|_| true, |_| true), (0..13).collect::<Vec<_>>());
    }

    /// Two scenes of large shapes, and how much of the second one each picture shows, of 18.
    fn two_scenes(shares: impl Iterator<Item = u32>) -> Vec<[Vec<u8>; 3]> {
        let scene = |second: u32, c: usize, x: i32, y: i32| {
            let scale = 1 + u32::from(c > 0);
            let (x, y) = (x as u32 * scale, y as u32 * scale);
            20 + ((x / 24 * (37 + 20 * second) + y / 24 * (59 + 30 * second)) * (1 + second) + 40 * c as u32) % 200
        };
        shares.map(|share| picture(192, 128, |c, x, y| ((scene(0, c, x, y) * (18 - share) + scene(1, c, x, y) * share + 9) / 18) as u8)).collect()
    }

    /// The first picture of a new scene is a key frame, and the interval counts from there.
    #[test]
    fn a_scene_begins_with_a_key_frame() {
        let pictures = two_scenes((0..30).map(|n| if n < 11 { 0 } else { 18 }));
        let (units, _) = round_trip(request(192, 128, 28, 15), &pictures);
        let mut keys: Vec<u32> = units.iter().filter(|unit| unit.is_key).map(|unit| unit.number).collect();
        keys.sort_unstable();
        assert_eq!(keys, [0, 11, 26]);
        // All that is shown before a key frame comes before it.
        for (at, key) in units.iter().enumerate().filter(|(_, unit)| unit.is_key) {
            assert!(units[..at].iter().all(|unit| unit.number < key.number));
        }
    }

    /// The ends of a cross-fade are ends of groups, and only the pictures within it are
    /// predicted with weights.
    #[test]
    fn a_cross_fade_is_predicted_with_weights() {
        let pictures = two_scenes((0..32u32).map(|n| 2 * (n.clamp(6, 15) - 6)));
        let asked = || request(192, 128, 28, 100);
        let (units, _) = round_trip(asked(), &pictures);
        let weighted = |unit: &Encoded| {
            let rbsp = crate::h264::rbsp_of_nal(&unit.data[4..]).ok().unwrap();
            let mut reader = BitReader::new(&rbsp);
            [(); 3].map(|_| reader.ue().ok().unwrap())[2] == 1
        };
        let mut with: Vec<u32> = units.iter().filter(|unit| weighted(unit)).map(|unit| unit.number).collect();
        with.sort_unstable();
        assert!(!with.is_empty() && with.iter().all(|number| (7..15).contains(number)), "{with:?}");
        let kinds: BTreeMap<u32, SliceKind> = units.iter().map(|unit| unit.number).zip(headers(&units, asked()).iter().map(|header| header.kind)).collect();
        assert!([6, 15].iter().all(|end| matches!(kinds[end], SliceKind::P)));
    }

    /// The smallest buffer has room for one picture. Then every picture is predicted from
    /// the one in front of it, and nothing has to be reordered.
    #[test]
    fn a_small_buffer_makes_short_groups() {
        for (size, rate, held) in [((176, 144), (1, 1), 4), ((352, 288), (7, 1), 2), ((720, 576), (25, 1), 5), ((1920, 1080), (30, 1), 4), ((2048, 1088), (60, 1), 4), ((3840, 2160), (30, 1), 5), ((4096, 2304), (25, 1), 5)] {
            let settings = Settings::new(Request { rate, ..request(size.0, size.1, 26, 60) }).ok().unwrap();
            assert_eq!(settings.held(), held, "{size:?}");
            let config = settings.config();
            let sps = crate::h264::parse_sps(&crate::h264::rbsp_of_nal(&config.sps[0]).ok().unwrap()).ok().unwrap();
            assert_eq!(sps.max_num_ref_frames as usize, held);
        }
        let mut settings = Settings::new(request(48, 48, 30, 100)).ok().unwrap();
        settings.level = Box::leak(Box::new(Level { buffer: 9, ..LEVELS[0] }));
        assert_eq!(settings.held(), 1);
        let units = encode(&settings, 0, &moving(48, 48, 5), |_| false, |_| false);
        assert!(units.iter().map(|unit| unit.number).eq(0..5));
    }

    /// The headers of the slices, as the decoder reads them.
    fn headers(units: &[Encoded], asked: Request) -> Vec<SliceHeader> {
        let encoder = Encoder::new(&Settings::new(asked).ok().unwrap(), 0).ok().unwrap();
        let header = |unit: &Encoded| {
            let rbsp = crate::h264::rbsp_of_nal(&unit.data[4..]).ok().unwrap();
            let (nal_type, nal_ref_idc) = (unit.data[4] as u32 & 31, unit.data[4] as u32 >> 5);
            // first_mb_in_slice and slice_type stand in front of pic_parameter_set_id.
            let mut reader = BitReader::new(&rbsp);
            let [.., set] = [(); 3].map(|_| reader.ue().ok().unwrap());
            let mut reader = BitReader::new(&rbsp);
            crate::h264::parse_slice_header(&mut reader, &encoder.sps, &encoder.pps[set as usize], nal_type, nal_ref_idc).ok().unwrap()
        };
        units.iter().map(header).collect()
    }

    /// A fine pattern that repeats itself, like cloth, looks wrong everywhere but at a few
    /// places. Steps from one place to a better one beside it do not lead there.
    #[test]
    fn a_fine_pattern_is_found_again() {
        let mut random = Random(11);
        let thread: Vec<u8> = (0..23 * 3).map(|_| 60 + random.below(120) as u8).collect();
        let at = |t: i32| picture(160, 96, |c, x, y| if c > 0 { 128 } else { thread[(y % 3 * 23 + (x + 9 * t) % 23) as usize] });
        let pictures: Vec<_> = (0..2).map(at).collect();
        let (units, _) = round_trip(request(160, 96, 26, 60), &pictures);
        // Without a look at everything close by, 2213 bytes.
        assert!(units[1].data.len() < 800, "{}", units[1].data.len());
    }

    /// Something that flies through the picture after a while. The small copies that lead to
    /// it have to be those of the right pictures.
    #[test]
    fn something_fast_is_found_after_a_still() {
        let mut random = Random(3);
        let rough: Vec<u8> = (0..32 * 32).map(|_| random.below(200) as u8).collect();
        let at = |t: i32| {
            let left = if t < 30 { 0 } else { 21 * (t - 30) };
            picture(320, 64, |c, x, y| match (x - left, y - 16) {
                (x @ 0..32, y @ 0..32) if c == 0 => (rough[(y / 4 * 32 + x / 4) as usize] / 2).saturating_add(rough[(y * 32 + x) as usize] / 8),
                _ => 128,
            })
        };
        let pictures: Vec<_> = (0..44).map(at).collect();
        let (units, _) = round_trip(request(320, 64, 26, 17), &pictures);
        let fast: usize = units.iter().filter(|unit| unit.number > 34).map(|unit| unit.data.len()).sum();
        // Without the copies, 1258 bytes.
        assert!(fast < 500, "{fast}");
    }

    /// Weak grain that changes from picture to picture, in luma and in chroma: many
    /// macroblocks have levels that turn out not to be worth their bits, and are skipped
    /// after all. Then everything has to be as if they had never been encoded.
    #[test]
    fn what_is_not_worth_its_bits_is_skipped() {
        let mut random = Random(17);
        let mut at = |_| picture(96, 80, |c, x, y| (110 + 20 * c as i32 + (x + 2 * y) / 8 + random.below(15) as i32) as u8);
        let pictures: Vec<_> = (0..7).map(&mut at).collect();
        for qp in [26, 28, 30] {
            let (units, _) = round_trip(request(96, 80, qp, 60), &pictures);
            let rest: usize = units[1..].iter().map(|unit| unit.data.len()).sum();
            assert!(8 * rest < 6 * units[0].data.len(), "QP {qp}: {rest} beside {}", units[0].data.len());
        }
    }

    /// What moves is found again, and what stays costs next to nothing.
    #[test]
    fn motion_is_found() {
        let mut random = Random(7);
        // Hills, 16 samples apart, with a rough surface.
        let hills: Vec<i32> = (0..16 * 16).map(|_| 30 + random.below(160) as i32).collect();
        let rough: Vec<i32> = (0..200 * 200).map(|_| random.below(30) as i32).collect();
        let field = |x: i32, y: i32| {
            let hill = |i: i32, j: i32| hills[((y / 16 + j) * 16 + x / 16 + i) as usize];
            let (u, v) = (x % 16, y % 16);
            let row = |j: i32| hill(0, j) * (16 - u) + hill(1, j) * u;
            ((row(0) * (16 - v) + row(1) * v) / 256 + rough[(y * 200 + x) as usize]) as u8
        };
        let at = |t: i32| picture(96, 80, |c, x, y| if c > 0 { 128 } else { field(x + 40 + 11 * t, y + 60 - 7 * t) });
        let pictures: Vec<_> = (0..6).map(at).collect();
        let (units, _) = round_trip(request(96, 80, 26, 60), &pictures);
        let sizes: Vec<_> = units.iter().map(|unit| (unit.number, unit.data.len())).collect();
        // Between the first and the last picture, which come first, nothing is new. Of the
        // last one, 55 samples in a row and 35 rows are.
        assert!(sizes[2..].iter().all(|&(_, size)| 4 * size < sizes[0].1), "{sizes:?}");
        assert!(sizes[1].1 < sizes[0].1, "{sizes:?}");

        let (units, _) = round_trip(request(96, 80, 26, 60), &vec![pictures[0].clone(); 4]);
        assert!(units[1..].iter().all(|unit| unit.data.len() < 24), "{:?}", units.iter().map(|unit| unit.data.len()).collect::<Vec<_>>());
    }

    /// Sections that are encoded separately can follow each other: the parameter
    /// sets do not depend on the pictures, and the first picture is a key frame.
    #[test]
    fn sections_fit_together() {
        let pictures = moving(48, 48, 12);
        // Sections that end with a key frame and that do not, down to one picture.
        for (length, key_interval) in [(3, 100), (3, 2), (5, 2), (4, 1), (3, 1), (1, 1), (1, 100)] {
            let settings = Settings::new(request(48, 48, 30, key_interval)).ok().unwrap();
            let mut units = Vec::new();
            for (n, section) in (0..).zip(pictures.chunks(length)) {
                units.extend(encode(&settings, n, section, |_| false, |_| false));
            }
            let sources = units.iter().map(|unit| Ok(AccessUnitIn { data: unit.data.clone(), pts: 0, dts: 0 }));
            let config = settings.config();
            let frames = Frames::new("h264", &config, sources, 30, None).ok().unwrap();
            for (frame, unit) in frames.zip(&units) {
                let [y, cb, cr] = frame.ok().unwrap().planes.map(|plane| plane.data);
                assert!(digest(Planes([&y, &cb, &cr])) == unit.digest);
            }
            // Key frames in a row have to have different numbers.
            for pair in headers(&units, request(48, 48, 30, key_interval)).windows(2) {
                let numbers = [pair[0].idr_pic_id, pair[1].idr_pic_id];
                assert!(numbers[0] != numbers[1] || numbers == [None; 2], "{length}, {key_interval}: {numbers:?}");
            }
        }
    }

    /// Nothing depends on how many threads take part. The pictures are large enough to
    /// be divided into several parts.
    #[test]
    fn threads_change_nothing() {
        let (width, height) = (208, 232);
        let pictures = moving(width, height, 14);
        let settings = Settings::new(request(width, height, 28, 9)).ok().unwrap();
        let key_frames = [4, 5];
        let alone = encode(&settings, 0, &pictures, |number| key_frames.contains(&number), |_| false);
        let keys: Vec<_> = alone.iter().filter(|picture| picture.is_key).map(|picture| picture.number).collect();
        assert_eq!(keys, [0, 4, 5]);
        for workers in [1, 2, 3, 8] {
            // This one has another size. The key frames before it come out, and all that is in
            // front of them.
            for (wrong, complete) in [(None, 14), (Some(0), 0), (Some(3), 1), (Some(8), 6)] {
                let mut encoder = Encoder::new(&settings, 0).ok().unwrap();
                let mut seen = 0;
                let end = encoder.with_helpers(
                    &Helpers::new(workers - 1),
                    |push| {
                        (0..).zip(&pictures).try_for_each(|(number, picture)| {
                            let mut planes = picture.clone();
                            planes[2].truncate(if wrong == Some(number) { 5 } else { usize::MAX });
                            push(NewPicture { planes, duration: if key_frames.contains(&(number + 1)) { 60 } else { 1 }, is_apart: false }, number)
                        })
                    },
                    |encoded, number| Ok((encoded, number)),
                    |(encoded, number)| {
                        let Encoded { number: own, data, is_key, qp, digest, squared_error, luma } = &alone[seen];
                        assert!(encoded.data == *data && encoded.luma == *luma && encoded.digest == *digest, "{workers}, {number}");
                        assert_eq!((encoded.is_key, encoded.qp, encoded.squared_error), (*is_key, *qp, *squared_error));
                        assert_eq!((encoded.number, *own as usize), (*own, number));
                        seen += 1;
                        Ok(())
                    },
                );
                assert_eq!((seen, end.is_err()), (complete, wrong.is_some()));
            }
        }
    }

    #[test]
    fn parameter_sets_state_the_settings() {
        let color = ColorInfo {
            colour_primaries: Some(1),
            transfer_characteristics: None,
            matrix_coefficients: Some(1),
            full_range: true,
            chroma_location: Some(2),
        };
        let asked = Request { rate: (60_000, 1001), color, sample_aspect: Some((4, 3)), ..request(1920, 1080, 20, 60) };
        let config = Settings::new(asked).ok().unwrap().config();
        let sps = crate::h264::parse_sps(&crate::h264::rbsp_of_nal(&config.sps[0]).ok().unwrap()).ok().unwrap();
        assert_eq!((sps.frame_width(), sps.frame_height()), (1920, 1088));
        assert_eq!(config.sps[0][..4], [0x67, 100, 0, 42]);
        assert_eq!(sps.chroma_format_idc, 1);
        assert_eq!((sps.colour_primaries, sps.transfer_characteristics), (Some(1), Some(2)));
        assert_eq!((sps.matrix_coefficients, sps.full_range), (Some(1), true));
        assert_eq!((sps.chroma_loc_top, sps.chroma_loc_bottom, sps.sample_aspect), (Some(2), Some(2), Some((4, 3))));
    }

    /// The smallest level that holds the size and the rate. The first four are
    /// what the names of the levels are known for.
    #[test]
    fn levels() {
        let level = |width, height, rate| {
            let settings = Settings::new(Request { rate, ..request(width, height, 26, 60) });
            settings.map(|settings| settings.level.level_idc).map_err(|e| e.code)
        };
        assert_eq!(level(720, 480, (30_000, 1001)), Ok(30));
        assert_eq!(level(1280, 720, (30, 1)), Ok(31));
        assert_eq!(level(1920, 1080, (30, 1)), Ok(40));
        assert_eq!(level(1920, 1080, (60, 1)), Ok(42));
        assert_eq!(level(3840, 2160, (60, 1)), Ok(52));
        assert_eq!(level(16, 16, (1, 1)), Ok(10));
        // Long and narrow: the width decides (§A.3.1).
        assert_eq!(level(8192, 16, (1, 1)), Ok(51));
        assert_eq!(level(8192, 8192, (30, 1)), Err("dimensions_exceeded".into()));
    }

    #[test]
    fn what_cannot_be_done_is_refused_at_once() {
        let code = |request| Settings::new(request).err().map(|e| e.code);
        let fine = || request(64, 64, 26, 60);
        assert_eq!(code(fine()), None);
        for request in [
            Request { width: 63, ..fine() },
            Request { height: 65, ..fine() },
            Request { rate: (0, 1), ..fine() },
            Request { rate: (30, 0), ..fine() },
            Request { qp: 52, ..fine() },
            Request { key_interval: 0, ..fine() },
        ] {
            assert_eq!(code(request).as_deref(), Some("invalid_request"));
        }
        for request in [Request { width: 0, ..fine() }, Request { width: 8194, ..fine() }] {
            assert_eq!(code(request).as_deref(), Some("dimensions_exceeded"));
        }
        let mut encoder = Encoder::new(&Settings::new(fine()).ok().unwrap(), 0).ok().unwrap();
        let planes = [vec![0; 64 * 64], vec![0; 1024], vec![0; 1023]];
        let wrong = NewPicture { planes, duration: 1, is_apart: false };
        assert!(encoder.side_by_side(|push| push(wrong, ()), |_, ()| Ok(()), |()| Ok(())).is_err());
    }

    /// Whatever the payload is, no start code appears in the unit, and the reader
    /// gets the payload back.
    #[test]
    fn units_hide_start_codes() {
        let mut random = Random(5);
        for length in 0..400 {
            let payload: Vec<u8> = (0..length).map(|_| random.below(5) as u8).collect();
            let unit = nal_unit(0x65, &payload);
            assert!(unit.windows(3).all(|bytes| bytes[0] != 0 || bytes[1] != 0 || bytes[2] > 2));
            assert_eq!(crate::h264::rbsp_of_nal(&unit).ok(), Some(payload));
        }
    }

    #[test]
    fn numbers_are_read_back() {
        let values = [0, 1, 2, 3, 6, 7, 254, 255, 65_534, 65_535, u32::MAX - 1];
        let mut bits = Bits::default();
        values.into_iter().for_each(|value| bits.ue(value));
        [0, 1, -1, 26, -26].into_iter().for_each(|value| bits.se(value));
        let bytes = bits.finish();
        let mut reader = BitReader::new(&bytes);
        assert_eq!(values.map(|_| reader.ue().ok().unwrap()), values);
        assert_eq!([(); 5].map(|_| reader.se().ok().unwrap()), [0, 1, -1, 26, -26]);
    }

    /// Two thirds of a step are enough for a level in an intra macroblock, five
    /// sixths in an inter macroblock, and half of one where the levels are chosen later.
    #[test]
    fn where_levels_begin() {
        for qp in 0..52 {
            let step = tables::LEVEL_SCALE_4X4[qp as usize % 6][0] as f64 * f64::from(1 << (qp / 6)) / 4.0;
            for (rounding, part) in [(Rounding::Intra, 2.0 / 3.0), (Rounding::Inter, 5.0 / 6.0), (Rounding::Nearest, 0.5)] {
                let quantise = Quantise::new(qp, rounding);
                let begin = (step * part).ceil() as i32;
                assert_eq!(quantise.level(begin - 2, 0, 0), 0, "QP {qp}");
                assert_eq!((quantise.level(begin + 1, 0, 0) > 0, quantise.level(-begin - 1, 0, 0) < 0), (true, true));
            }
        }
    }

    /// A macroblock is left out only if nothing would be encoded of it, not even a change
    /// of its mean.
    #[test]
    fn a_change_of_brightness_is_encoded() {
        let settings = Settings::new(request(64, 64, 20, 30)).unwrap_or_else(|e| panic!("{}", e.message));
        let looks = [(100, 128), (106, 128), (106, 134), (106, 134)];
        let pictures = looks.map(|(grey, tint)| [vec![grey; 64 * 64], vec![tint; 32 * 32], vec![128; 32 * 32]]);
        // Each one is predicted from the one before.
        let units = encode(&settings, 0, &pictures, |_| false, |_| true);
        let sizes: Vec<_> = units.iter().map(|unit| unit.data.len()).collect();
        for (unit, (grey, _)) in units.iter().zip(looks) {
            assert!(unit.luma.iter().all(|sample| sample.abs_diff(grey) <= 1), "{grey}: {}", unit.luma[0]);
        }
        // Nothing is left of the last picture.
        assert!(sizes[1].min(sizes[2]) > sizes[3], "{sizes:?}");
    }

    /// Every magnitude that a coefficient can have.
    #[test]
    fn the_limits_are_where_the_levels_begin() {
        for (qp, rounding) in (0..52).flat_map(|qp| [Rounding::Intra, Rounding::Inter, Rounding::Nearest].map(|rounding| (qp, rounding))) {
            let quantise = Quantise::new(qp, rounding);
            for class in 0..3 {
                for value in 0..=9180 {
                    let is_none = value <= quantise.limits[class] as i32;
                    assert_eq!([value, -value].map(|value| quantise.level(value, class, 0) == 0), [is_none; 2], "QP {qp}, {class}, {value}");
                }
            }
        }
    }

    /// 16 blocks at once give what each of them gives alone, also at the greatest
    /// differences that there are.
    #[test]
    fn many_blocks_are_calculated_as_single_ones() {
        let mut random = Random(9);
        for number in 0..2000 {
            let mut samples = || match number % 3 {
                0 => [0, 255][random.below(2) as usize],
                1 => 100 + random.below(12) as u8,
                _ => random.below(256) as u8,
            };
            let [a, b]: [mc::Block<16>; 2] = std::array::from_fn(|_| std::array::from_fn(|_| std::array::from_fn(|_| samples())));
            let (source, other) = (Blocks::of(&a), Blocks::of(&b));
            let (left, transformed) = (left_over(&source, &other), Transformed::of(&source, &other));
            let (qp, first) = (random.below(52) as i32, random.below(2) as usize);
            let quantise = Quantise::new(qp, [Rounding::Intra, Rounding::Inter, Rounding::Nearest][number % 3]);
            let has_levels = quantise.with_levels(&transformed, first);
            for block in 0..16 {
                let alone = difference(&a, &b, block % 4 * 4, block / 4 * 4);
                let sum: u32 = hadamard(alone).as_flattened().iter().map(|value| value.unsigned_abs()).sum();
                assert_eq!(left[block] as u32, sum / 2, "{number}, {block}");
                let alone = forward(alone);
                let levels: [i32; 16] = std::array::from_fn(|scan| {
                    let (y, x) = (tables::ZIGZAG_4X4[scan] / 4, tables::ZIGZAG_4X4[scan] % 4);
                    if scan < first { 0 } else { quantise.level(alone[y][x], CLASS[y][x], 0) }
                });
                assert_eq!(quantise.one_of(&transformed, block, first), levels, "{number}, {block}");
                let values: [i32; 16] = quantise.values(&transformed, block);
                assert_eq!(values, quantise.single(&alone));
                assert_eq!(quantise.values::<15>(&transformed, block), values[1..]);
                if number % 3 == 2 {
                    // Nothing that the factors keep from being exact: the nearest level.
                    assert!(levels.iter().zip(values).skip(first).all(|(level, value)| (256 * level - value).abs() <= 129));
                }
                assert_eq!(has_levels[block], levels != [0; 16], "{number}, {block}");
                let single: mc::Block<4> = std::array::from_fn(|j| std::array::from_fn(|i| a[block / 4 * 4 + j][block % 4 * 4 + i]));
                assert_eq!(left_over(&Blocks::repeated(&single), &other)[block], left[block]);
            }
            let sums = by_quadrant(left);
            assert_eq!(sums.iter().sum::<u32>(), left.iter().map(|&left| left as u32).sum());
            assert_eq!(sums[1], [2, 3, 6, 7].map(|block| left[block] as u32).iter().sum());
        }
    }

    /// Without rounding, quantising and scaling back changes a coefficient by at
    /// most one step, for every QP and class.
    #[test]
    fn factors_undo_the_scaling() {
        for qp in 0..52 {
            let mut quantise = Quantise::new(qp, Rounding::Intra);
            quantise.round = 0;
            for class in 0..3 {
                let factor = tables::LEVEL_SCALE_4X4[qp as usize % 6][class] as f64 * f64::from(1 << (qp / 6));
                let step = factor * [16.0, 25.0, 20.0][class] / 64.0;
                for value in [1, 77, 1000, 9180] {
                    let level = quantise.level(value, class, 0) as f64;
                    let left = value as f64 - level * step;
                    let slack = value as f64 / 2000.0;
                    assert!(left >= -slack && left < step + slack, "QP {qp}, class {class}, {value}: {left} of {step}");
                }
            }
        }
    }
}
