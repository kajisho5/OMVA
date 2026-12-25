//! H.264 encoder. Specification: docs/encode-spec.md.
//!
//! It keeps the same state as the decoder (`Decoder`), and takes the prediction,
//! the inverse transform, the deblocking filter and the reference pictures from
//! it. So what later pictures are predicted from is what every decoder gets.
//! What belongs to the encoder alone is here: the parameter sets, the choice of
//! modes and motion, the forward transform and the quantisation. The syntax of
//! the macroblocks is in h264_cabac_write.rs.
//!
//! All decisions are made with integers, and of equal costs the first one wins,
//! so that every system writes the same bytes.

use std::sync::Arc;

use super::cabac::write::{self, Levels, Writer};
use super::dpb::{self, Pool, Publisher, RefPic, RefSlot};
use super::inter::{self, InterMb, Predictor};
use super::pred::{self, ModesBeside, Near};
use super::transform::{Block, Coefficients, LevelScale, Quantiser};
use super::{luma4_pos, mc, tables, BitReader, ColorInfo, Config, Decoder, MbInfo, MbKind, Picture, Pps, SliceHeader, Sps};
use crate::digest::Digest;
use crate::parallel::{self, Helpers};
use crate::{unsupported, PErr, R};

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
    /// The quantisation parameter of the pictures between key frames, from 0
    /// (finest) to 51. Key frames get a finer one.
    pub qp: u8,
    /// A key frame at least every so many pictures.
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
            return Err(invalid("a key frame every 0 pictures is not possible".into()));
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

    /// The sequence and the picture parameter set (§7.3.2.1, §7.3.2.2).
    pub fn config(&self) -> Config {
        let Request { width, height, rate, color, sample_aspect, .. } = &self.request;
        let mut sps = Bits::default();
        sps.put(77, 8); // Main profile
        sps.put(0b0100_0000, 8); // constraint_set1_flag
        sps.put(self.level.level_idc as u32, 8);
        sps.ue(0); // seq_parameter_set_id
        sps.ue(0); // log2_max_frame_num_minus4
        sps.ue(2); // pic_order_cnt_type: pictures are shown in the order of decoding
        sps.ue(1); // max_num_ref_frames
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
        sps.ue(0); // max_num_reorder_frames
        sps.ue(1); // max_dec_frame_buffering

        let mut pps = Bits::default();
        pps.ue(0); // pic_parameter_set_id
        pps.ue(0); // seq_parameter_set_id
        pps.flag(true); // entropy_coding_mode_flag: CABAC
        pps.flag(false); // bottom_field_pic_order_in_frame_present_flag
        pps.ue(0); // num_slice_groups_minus1
        pps.ue(0); // num_ref_idx_l0_default_active_minus1
        pps.ue(0); // num_ref_idx_l1_default_active_minus1
        pps.flag(false); // weighted_pred_flag
        pps.put(0, 2); // weighted_bipred_idc
        pps.se(0); // pic_init_qp_minus26
        pps.se(0); // pic_init_qs_minus26
        pps.se(0); // chroma_qp_index_offset
        pps.flag(false); // deblocking_filter_control_present_flag
        pps.flag(false); // constrained_intra_pred_flag
        pps.flag(false); // redundant_pic_cnt_present_flag
        Config {
            sps: vec![nal_unit(0x67, &sps.finish())],
            pps: vec![nal_unit(0x68, &pps.finish())],
            nal_length_size: 4,
        }
    }
}

// ---- Pictures ----

/// The three planes of a picture, row by row without gaps: luma, and Cb and Cr
/// with half its width and height.
#[derive(Clone, Copy)]
pub struct Planes<'a>(pub [&'a [u8]; 3]);

/// An encoded picture.
pub struct Encoded {
    /// The access unit, whose NAL units follow their length in 4 bytes.
    pub data: Vec<u8>,
    pub is_key: bool,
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

/// Quantises the coefficients of one component.
#[derive(Clone, Copy)]
struct Quantise {
    factors: [i64; 3],
    shift: u32,
    /// What is added before the fraction is cut off: a third for intra, a sixth
    /// for inter macroblocks. Fewer bits for small levels are worth the error.
    round: i64,
}

impl Quantise {
    fn new(qp: i32, is_inter: bool) -> Quantise {
        let shift = 15 + qp as u32 / 6;
        Quantise { factors: FACTORS[qp as usize % 6], shift, round: (1 << shift) / if is_inter { 6 } else { 3 } }
    }

    #[inline(always)]
    fn level(&self, value: i32, class: usize, more: u32) -> i32 {
        let size = (value.unsigned_abs() as i64 * self.factors[class] + (self.round << more)) >> (self.shift + more);
        if value < 0 { -size as i32 } else { size as i32 }
    }

    /// The levels of a transformed block in the order of the scan, from the
    /// position `first` on.
    #[inline(always)]
    fn block(&self, block: &[[i32; 4]; 4], first: usize) -> [i32; 16] {
        let mut levels = [0; 16];
        for (scan, level) in levels.iter_mut().enumerate().skip(first) {
            let (y, x) = (tables::ZIGZAG_4X4[scan] / 4, tables::ZIGZAG_4X4[scan] % 4);
            *level = self.level(block[y][x], [[0, 2], [2, 1]][y % 2][x % 2], 0);
        }
        levels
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

/// How much is left to encode, as the sum of the magnitudes after a Hadamard
/// transform of each 4x4 block. It follows the number of bits better than the
/// sum of the differences themselves.
#[inline(always)]
fn left_over<const W: usize>(source: &mc::Block<W>, other: &mc::Block<W>) -> u32 {
    let mut sum = 0;
    for y in (0..W).step_by(4) {
        for x in (0..W).step_by(4) {
            let block = hadamard(difference(source, other, x, y));
            sum += block.as_flattened().iter().map(|v| v.unsigned_abs()).sum::<u32>();
        }
    }
    sum / 2
}

/// The sum of the absolute differences, for each quadrant of a macroblock.
#[inline(always)]
fn distances(source: &mc::Block<16>, other: &mc::Block<16>) -> [u32; 4] {
    let mut sums = [0; 4];
    for (y, (a, b)) in source.iter().zip(other).enumerate() {
        for half in 0..2 {
            let mut sum = 0u16;
            for x in 8 * half..8 * half + 8 {
                sum += a[x].abs_diff(b[x]) as u16;
            }
            sums[y / 8 * 2 + half] += sum as u32;
        }
    }
    sums
}

// ---- Encoder ----

/// What a macroblock may need at most (§A.3.1). One that needs more is written
/// as I_PCM.
const MOST_BITS: u64 = 3200;

/// How many steps the search for motion goes at most.
const STEPS: usize = 24;

pub struct Encoder {
    settings: Settings,
    config: Config,
    sps: Sps,
    pps: Pps,
    pool: Arc<Pool>,
    /// The picture before, which the next one is predicted from.
    reference: Option<Arc<RefPic>>,
    /// The number that the next key frame gets.
    idr_pic_id: u32,
    /// How many pictures there were, and how many since the last key frame.
    pictures: u32,
    since_key: u32,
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
        let pps = super::parse_pps(&super::rbsp_of_nal(&config.pps[0])?, &[(0, sps.clone())].into())?;
        let size = (sps.frame_width() as usize, sps.frame_height() as usize);
        Ok(Encoder {
            settings: settings.clone(),
            config,
            sps,
            pps,
            pool: Arc::new(Pool::new(size, false)),
            reference: None,
            idr_pic_id: section % 2,
            pictures: 0,
            since_key: 0,
        })
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Makes a key frame of the next picture, even if the interval has not ended.
    pub fn restart(&mut self) {
        self.reference = None;
    }

    /// Encodes the next picture.
    pub fn encode(&mut self, picture: Planes) -> R<Encoded> {
        self.prepare(picture.0.map(<[u8]>::to_vec), dpb::WHOLE)?.run()
    }

    /// Encodes pictures on all processors. `feed` hands them one after the other to
    /// the function that it gets, each with something that belongs to it. `finish`
    /// gets both where the picture was encoded, and `sink` what comes out of it, in
    /// the order of the pictures and on this thread.
    ///
    /// The bytes and the first error do not depend on the number of processors.
    pub fn side_by_side<W: Send, T: Send>(
        &mut self,
        feed: impl FnOnce(&mut dyn FnMut(NewPicture, W) -> R<()>) -> R<()>,
        finish: impl Fn(Encoded, W) -> R<T> + Sync,
        sink: impl FnMut(T) -> R<()>,
    ) -> R<()> {
        let request = &self.settings.request;
        let threads = threads(request.width as usize * request.height as usize, parallel::processors());
        self.with_helpers(&Helpers::new(threads - 1), feed, finish, sink)
    }

    fn with_helpers<W: Send, T: Send>(
        &mut self,
        helpers: &Helpers,
        feed: impl FnOnce(&mut dyn FnMut(NewPicture, W) -> R<()>) -> R<()>,
        finish: impl Fn(Encoded, W) -> R<T> + Sync,
        mut sink: impl FnMut(T) -> R<()>,
    ) -> R<()> {
        // What a picture needs of the one before, it waits for. That one has always
        // been begun, because the queue is in order.
        let job = |(task, with): (Task, W)| finish(task.run()?, with);
        parallel::in_order(helpers, job, |result| result.and_then(&mut sink), |push, is_shared| {
            feed(&mut |picture, with| {
                if picture.is_key {
                    self.restart();
                }
                let division = if is_shared() { dpb::PARTS } else { dpb::WHOLE };
                push((self.prepare(picture.planes, division)?, with), 0)
            })
        })
    }

    /// Decides all that later pictures depend on, but the samples. The task can be run
    /// at any time and on any thread. Later pictures wait for what they need of it.
    fn prepare(&mut self, planes: [Vec<u8>; 3], division: dpb::Division) -> R<Task> {
        let request = &self.settings.request;
        let (width, height) = (request.width as usize, request.height as usize);
        let sizes = [width * height, width * height / 4, width * height / 4];
        if planes.each_ref().map(Vec::len) != sizes {
            return Err(invalid(format!("the planes of a picture of {width}x{height} have {sizes:?} samples")));
        }

        let is_key = self.reference.is_none() || self.since_key == request.key_interval;
        // Every later picture depends on a key frame, so it is worth more bits.
        let qp = if is_key { (request.qp as i32 - 3).max(0) } else { request.qp as i32 };
        if is_key {
            (self.since_key, self.reference) = (0, None);
        }
        let (nal_type, nal_ref_idc) = if is_key { (5, 3) } else { (1, 2) };
        let mut header = Bits::default();
        header.ue(0); // first_mb_in_slice
        header.ue(if is_key { 7 } else { 5 }); // slice_type: all slices are I, or P
        header.ue(0); // pic_parameter_set_id
        header.put(self.since_key % 16, 4); // frame_num
        if is_key {
            header.ue(self.idr_pic_id);
            self.idr_pic_id = if self.idr_pic_id == 2 { 3 } else { 2 };
        } else {
            header.flag(false); // num_ref_idx_active_override_flag
            header.flag(false); // ref_pic_list_modification_flag_l0
        }
        if is_key {
            header.flag(false); // no_output_of_prior_pics_flag
            header.flag(false); // long_term_reference_flag
        } else {
            header.flag(false); // adaptive_ref_pic_marking_mode_flag
            header.ue(0); // cabac_init_idc
        }
        header.se(qp - 26); // slice_qp_delta
        let header = header.aligned();
        let parsed = {
            let mut reader = BitReader::new(&header);
            super::parse_slice_header(&mut reader, &self.sps, &self.pps, nal_type, nal_ref_idc)?
        };

        let poc = 2 * self.since_key as i32;
        let (stored, publisher) = RefPic::new(self.pictures as i32, poc, division, &self.pool);
        let reference = self.reference.replace(stored);
        self.pictures += 1;
        self.since_key += 1;
        Ok(Task {
            planes,
            size: (request.width, request.height),
            is_key,
            qp,
            header,
            parsed,
            first_byte: (nal_ref_idc << 5 | nal_type) as u8,
            reach: self.settings.level.reach,
            poc,
            reference,
            publisher,
            sps: self.sps.clone(),
            pps: self.pps.clone(),
            pool: self.pool.clone(),
        })
    }
}

/// How many threads encode pictures with so many luma samples side by side. Each of
/// them holds a picture, and two more pictures wait. Together they take about
/// [`HELD`] bytes at most, however many processors there are.
fn threads(samples: usize, processors: usize) -> usize {
    (HELD / (samples * BYTES_PER_SAMPLE)).saturating_sub(2).clamp(1, processors)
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
    /// Whether it has to be a key frame, even if the interval has not ended.
    pub is_key: bool,
}

/// A picture whose header is written.
struct Task {
    planes: [Vec<u8>; 3],
    size: (u32, u32),
    is_key: bool,
    qp: i32,
    header: Vec<u8>,
    /// The same as the decoder reads it.
    parsed: SliceHeader,
    /// Of the NAL unit.
    first_byte: u8,
    reach: i32,
    poc: i32,
    reference: Option<Arc<RefPic>>,
    publisher: Publisher,
    sps: Sps,
    pps: Pps,
    pool: Arc<Pool>,
}

impl Task {
    fn run(self) -> R<Encoded> {
        let Task { size: (width, height), qp, reference, .. } = self;
        let source = Padded::new(self.planes, width as usize, self.pool.size);
        let slot = |pic: &Arc<RefPic>| Some(RefSlot { pic: pic.clone(), long_term: false, num: 0 });
        let lists = [reference.iter().map(slot).collect(), Vec::new()];
        let mut dec = Decoder::new(self.sps, self.pps, Picture::new(&self.pool), Some(self.publisher), self.poc);
        let kind = self.parsed.kind;
        dec.begin_slice(0, self.parsed, lists);
        let mut slice = Slice {
            writer: Writer::new(self.header, qp, kind, 0)?,
            source: &source,
            reference: reference.as_deref(),
            reach: self.reach,
            qp,
            // √(0.85 · 2^((QP - 12) / 3)), the price of a bit beside a sum of
            // magnitudes, in sixteenths.
            price: (16.0 * 0.921954 * crate::math::exp2((qp - 12) as f64 / 6.0) + 0.5) as u32,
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
        Ok(Encoded { data, is_key: self.is_key, digest, squared_error, luma: luma.data })
    }
}

/// A slice that is being encoded.
struct Slice<'a> {
    writer: Writer,
    source: &'a Padded,
    reference: Option<&'a RefPic>,
    reach: i32,
    qp: i32,
    /// What a bit costs, in sixteenths of the units of `left_over`.
    price: u32,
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

/// The motion of a macroblock, and what it costs.
struct Moved {
    inter: InterMb,
    /// The vector of each partition.
    vectors: [[i16; 2]; 4],
    cost: u32,
}

fn put<const N: usize>(block: &mut Block<N>, levels: &[i32]) {
    for (scan, &level) in levels.iter().enumerate().filter(|(_, &level)| level != 0) {
        block.put(scan, level);
    }
}

/// How many bits a motion vector difference takes, about: those of se(v).
#[inline(always)]
fn vector_bits(mv: [i16; 2], predicted: [i16; 2]) -> u32 {
    let bits = |a: i16, b: i16| 2 * (32 - (2 * (a as i32 - b as i32).unsigned_abs()).max(1).leading_zeros()) - 1;
    bits(mv[0], predicted[0]) + bits(mv[1], predicted[1])
}

/// The quadrants of each partition, by the shape of the macroblock.
const QUADRANTS: [&[&[usize]]; 4] = [&[&[0, 1, 2, 3]], &[&[0, 1], &[2, 3]], &[&[0, 2], &[1, 3]], &[&[0], &[1], &[2], &[3]]];

/// How many bits the shape of an inter macroblock takes, about.
const SHAPE_BITS: [u32; 4] = [1, 3, 3, 6];

impl Slice<'_> {
    fn bits(&self, count: u32) -> u32 {
        (self.price * count + 8) >> 4
    }

    fn macroblock(&mut self, dec: &mut Decoder, addr: usize) -> R<()> {
        let (x, y) = dec.mb_xy(addr);
        let (x, y, stride) = (x as usize * 16, y as usize * 16, dec.pic.luma_w);
        let at = Place { addr, x, y, luma: y * stride + x, chroma: y / 2 * (stride / 2) + x / 2, stride };
        let source: mc::Block<16> = self.source.block(0, at.luma);
        let is_p = self.reference.is_some();

        if is_p {
            super::decode_skip_mb(dec, addr)?;
            if self.is_nothing_left(dec, at, &source) {
                write::skip_flag(dec, &mut self.writer, addr, true);
                return Ok(());
            }
            dec.pic.mbs[addr] = MbInfo::default();
        }
        let moved = self.reference.map(|reference| self.search(dec, reference, at, &source)).transpose()?;
        let to_beat = moved.as_ref().map_or(u32::MAX, |moved| moved.cost);

        // Intra_16x16
        let near = Near::of(dec, addr);
        let mut best16 = (u32::MAX, 0);
        for mode in (0..4).filter(|&mode| near.allows_16x16(mode) == Some(true)) {
            pred::predict_16x16(mode, near, &mut dec.pic.luma, at.luma, stride)?;
            let cost = left_over(&source, &read(&dec.pic.luma, at.luma, stride)) + self.bits(if is_p { 9 } else { 4 });
            if cost < best16.0 {
                best16 = (cost, mode);
            }
        }
        // Intra_4x4 is tried only if intra prediction is not hopeless.
        let mut levels = Levels::NONE;
        let mut rem_modes = [None; 16];
        let limit = to_beat.min(best16.0);
        let modes = if best16.0 / 2 < to_beat {
            self.intra4(dec, at, near, &source, limit, &mut levels, &mut rem_modes)?
        } else {
            None
        };

        let mut mb = MbInfo { slice_id: dec.slice_id, qp: self.qp, ..Default::default() };
        let inter = if let Some(modes) = modes {
            (mb.kind, mb.intra4_modes) = (MbKind::INxN, modes);
            None
        } else {
            levels = Levels::NONE;
            moved.filter(|moved| moved.cost <= best16.0)
        };
        let is_i16 = inter.is_none() && modes.is_none();
        if let Some(Moved { inter, vectors, .. }) = &inter {
            mb.kind = MbKind::Inter;
            dec.pic.mbs[addr] = mb.clone();
            inter::derive_motion(dec, addr, inter)?;
            inter::predict_mb(dec, addr)?;
            let MbInfo { mv, ref_idx, ref_id, direct, .. } = dec.pic.mbs[addr].clone();
            // The first and the last 4x4 block belong to the first and the last partition.
            let last = QUADRANTS[inter.shape as usize].len() - 1;
            debug_assert_eq!([mv[0][0], mv[0][15]], [vectors[0], vectors[last]]);
            mb = MbInfo { mv, ref_idx, ref_id, direct, ..mb };
        } else {
            if is_i16 {
                (mb.kind, mb.intra16_mode) = (MbKind::I16, best16.1);
                pred::predict_16x16(best16.1, near, &mut dec.pic.luma, at.luma, stride)?;
            }
            mb.chroma_mode = self.choose_chroma(dec, at, near);
        }
        let quantiser = dec.quantiser(inter.is_some(), self.qp);
        if modes.is_none() {
            self.luma_levels(dec, at, &source, is_i16, &mut levels);
        }
        self.chroma_levels(dec, at, quantiser, &mut levels);
        mb.cbp = levels.pattern(is_i16);
        // The luma samples of Intra_4x4 are there already.
        if !self.place(&dec.scale, quantiser, &levels, is_i16, modes.is_none()) {
            return self.pcm(dec, at, is_p, &source);
        }

        let mark = self.writer.mark();
        let before = self.writer.bits();
        if is_p {
            write::skip_flag(dec, &mut self.writer, addr, false);
        }
        let motion = inter.as_ref().map(|moved| &moved.inter);
        let mb = write::macroblock(dec, &mut self.writer, addr, mb, motion, &rem_modes, &levels, 0)?;
        if self.writer.bits() - before > MOST_BITS {
            self.writer.go_back(mark);
            self.coefficients = Coefficients::new();
            return self.pcm(dec, at, is_p, &source);
        }
        if modes.is_none() {
            self.coefficients.add_luma(false, &mut dec.pic.luma, at.luma, stride);
        }
        self.coefficients.add_chroma(0, &mut dec.pic.cb, at.chroma, stride / 2);
        self.coefficients.add_chroma(1, &mut dec.pic.cr, at.chroma, stride / 2);
        self.coefficients.clear();
        dec.pic.mbs[addr] = MbInfo { present: true, ..mb };
        Ok(())
    }

    /// Writes the macroblock as it is.
    fn pcm(&mut self, dec: &mut Decoder, at: Place, is_p: bool, luma: &mc::Block<16>) -> R<()> {
        let chroma: [mc::Block<8>; 2] = [1, 2].map(|c| self.source.block(c, at.chroma));
        let samples = [luma.as_flattened(), chroma[0].as_flattened(), chroma[1].as_flattened()].concat();
        if is_p {
            write::skip_flag(dec, &mut self.writer, at.addr, false);
        }
        write::pcm(dec, &mut self.writer, at.addr, &samples);
        super::store_pcm(dec, at.addr, &samples, self.qp);
        Ok(())
    }

    // ---- Levels ----

    /// The levels of the luma residual, from the prediction in the picture.
    fn luma_levels(&self, dec: &Decoder, at: Place, source: &mc::Block<16>, is_i16: bool, levels: &mut Levels) {
        let quantise = Quantise::new(self.qp, !is_i16);
        let predicted = read(&dec.pic.luma, at.luma, at.stride);
        let mut dc = [[0; 4]; 4];
        for (block, levels) in levels.luma.iter_mut().enumerate() {
            let (x, y) = luma4_pos(block);
            let transformed = forward(difference(source, &predicted, 4 * x, 4 * y));
            dc[y][x] = transformed[0][0];
            *levels = quantise.block(&transformed, is_i16 as usize);
        }
        if is_i16 {
            levels.luma_dc = quantise.luma_dc(dc);
        }
    }

    fn chroma_levels(&self, dec: &Decoder, at: Place, quantiser: Quantiser, levels: &mut Levels) {
        for (c, plane) in [&dec.pic.cb, &dec.pic.cr].into_iter().enumerate() {
            let quantise = Quantise::new(quantiser.qp[1 + c], quantiser.inter);
            let source: mc::Block<8> = self.source.block(1 + c, at.chroma);
            let predicted = read(plane, at.chroma, at.stride / 2);
            let mut dc = [0; 4];
            for b in 0..4 {
                let transformed = forward(difference(&source, &predicted, b % 2 * 4, b / 2 * 4));
                dc[b] = transformed[0][0];
                levels.chroma[c][b] = quantise.block(&transformed, 1);
            }
            levels.chroma_dc[c] = quantise.chroma_dc(dc);
        }
    }

    /// Whether the prediction in the picture is so good that no level is left.
    fn is_nothing_left(&self, dec: &Decoder, at: Place, source: &mc::Block<16>) -> bool {
        let mut levels = Levels::NONE;
        self.chroma_levels(dec, at, dec.quantiser(true, self.qp), &mut levels);
        if levels.pattern(false) != 0 {
            return false;
        }
        let quantise = Quantise::new(self.qp, true);
        let predicted = read(&dec.pic.luma, at.luma, at.stride);
        (0..16).all(|block| {
            let (x, y) = luma4_pos(block);
            quantise.block(&forward(difference(source, &predicted, 4 * x, 4 * y)), 0) == [0; 16]
        })
    }

    /// Scales the levels as the decoder does. False if a coefficient does not fit
    /// the 16 bits that the standard allows, which is the only reason for which
    /// the decoder refuses levels.
    fn place(&mut self, scale: &LevelScale, q: Quantiser, levels: &Levels, is_i16: bool, luma: bool) -> bool {
        let to = &mut self.coefficients;
        let mut fits = true;
        if is_i16 && levels.luma_dc != [0; 16] {
            fits &= to.luma_dc(scale, q, |block| Ok(put(block, &levels.luma_dc))).is_ok();
        }
        for (n, levels) in levels.luma.iter().enumerate().filter(|(_, levels)| luma && **levels != [0; 16]) {
            let mut block = to.luma4(n, scale, q);
            put(&mut block, levels);
            fits &= block.finish().is_ok();
            to.use_luma(n, levels[1..] != [0; 15]);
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

    /// Chooses the mode of each 4x4 block, and reconstructs the blocks one after
    /// the other, because each is predicted from the ones before. Nothing if this
    /// costs `limit` or more.
    fn intra4(
        &mut self,
        dec: &mut Decoder,
        at: Place,
        near: Near,
        source: &mc::Block<16>,
        limit: u32,
        levels: &mut Levels,
        rem_modes: &mut [Option<u8>; 16],
    ) -> R<Option<[u8; 16]>> {
        let quantise = Quantise::new(self.qp, false);
        let quantiser = dec.quantiser(false, self.qp);
        let beside = ModesBeside::of(dec, at.addr);
        let (one_bit, four_bits) = (self.bits(1), self.bits(4));
        let mut cost = self.bits(if self.reference.is_some() { 6 } else { 1 });
        let (luma, scale, stride) = (&mut dec.pic.luma, &dec.scale, at.stride);
        let mut fits = true;
        let modes = beside.each_block(false, |block, predicted| {
            if cost >= limit || !fits {
                return Ok(2);
            }
            let (x, y) = luma4_pos(block);
            let near = near.block((x, y), 4, pred::is_decoded_before(x, y, block));
            let to = at.luma + 4 * (y * stride + x);
            let wanted: mc::Block<4> = std::array::from_fn(|j| std::array::from_fn(|i| source[4 * y + j][4 * x + i]));
            let mut best = (u32::MAX, 0);
            for mode in (0..9).filter(|&mode| near.allows_square(mode) == Some(true)) {
                pred::predict_4x4(mode, near, luma, to, stride)?;
                let cost = left_over(&wanted, &read(luma, to, stride))
                    + if mode == predicted { one_bit } else { four_bits };
                if cost < best.0 {
                    best = (cost, mode);
                }
            }
            let mode = best.1;
            cost += best.0;
            rem_modes[block] = (mode != predicted).then(|| mode - (mode > predicted) as u8);
            pred::predict_4x4(mode, near, luma, to, stride)?;
            let transformed = forward(difference(&wanted, &read(luma, to, stride), 0, 0));
            let found = quantise.block(&transformed, 0);
            levels.luma[block] = found;
            if found != [0; 16] {
                let mut scaled = self.coefficients.luma4(block, scale, quantiser);
                put(&mut scaled, &found);
                fits = scaled.finish().is_ok();
                self.coefficients.use_luma(block, found[1..] != [0; 15]);
                self.coefficients.add_luma4(block, luma, to, stride);
            }
            Ok(mode)
        })?;
        self.coefficients.clear();
        Ok((cost < limit && fits).then_some(modes))
    }

    /// Chooses the chroma mode, and leaves its prediction in the picture.
    fn choose_chroma(&self, dec: &mut Decoder, at: Place, near: Near) -> u8 {
        let stride = at.stride / 2;
        let mut best = (u32::MAX, 0);
        let source: [mc::Block<8>; 2] = [1, 2].map(|c| self.source.block(c, at.chroma));
        let mut last = 0;
        for mode in (0..4).filter(|&mode| near.allows_chroma(mode) == Some(true)) {
            let mut cost = self.bits([1, 3, 3, 3][mode as usize]);
            for (plane, source) in [&mut dec.pic.cb, &mut dec.pic.cr].into_iter().zip(&source) {
                pred::predict_chroma(mode, near, plane, at.chroma, stride);
                cost += left_over(source, &read(plane, at.chroma, stride));
            }
            if cost < best.0 {
                best = (cost, mode);
            }
            last = mode;
        }
        if last != best.1 {
            for plane in [&mut dec.pic.cb, &mut dec.pic.cr] {
                pred::predict_chroma(best.1, near, plane, at.chroma, stride);
            }
        }
        best.1
    }

    // ---- Motion ----

    /// Looks for the motion of a macroblock.
    fn search(&self, dec: &Decoder, reference: &RefPic, at: Place, source: &mc::Block<16>) -> R<Moved> {
        let (x, y, height) = (at.x as i32, at.y as i32, reference.luma_h);
        let plane = |mv: [i16; 2]| reference.plane(0, mc::first_luma_row(y, mv, height));
        let predicted = Predictor::new().predict(dec, at.addr, 0, 0);

        // A block may lie outside the picture, but further out nothing changes. A
        // vector may reach 2048 samples to the side (§A.3), and as far up and down
        // as the level allows. Quarters of a sample come on top.
        let limits = [
            ((-x - 24).max(3 - 2048), (reference.luma_w as i32 - x + 8).min(2048 - 4)),
            ((-y - 24).max(3 - self.reach), (height as i32 - y + 8).min(self.reach - 4)),
        ];
        let within = |mv: [i32; 2]| std::array::from_fn(|k| mv[k].clamp(limits[k].0, limits[k].1));
        // The best place for each partition of each shape, in whole samples.
        let mut best = [[(u32::MAX, [0i32; 2]); 4]; 4];
        let mut look = |place: [i32; 2]| -> R<bool> {
            let mv = place.map(|v| (4 * v) as i16);
            let found = distances(source, &mc::luma::<16, 21>(plane(mv)?, x, y, mv));
            let vector = self.bits(vector_bits(mv, predicted));
            let mut is_better = false;
            for (shape, best) in best.iter_mut().enumerate() {
                for (quadrants, best) in QUADRANTS[shape].iter().zip(best) {
                    let cost = quadrants.iter().map(|&q| found[q]).sum::<u32>() + vector;
                    if cost < best.0 {
                        *best = (cost, place);
                        is_better |= shape == 0;
                    }
                }
            }
            Ok(is_better)
        };
        let whole = |mv: [i16; 2]| within(mv.map(|v| (v as i32 + 2) >> 2));
        let mut centre = whole(predicted);
        look(centre)?;
        let beside = |dx, dy| dec.neighbour(at.addr, dx, dy).map(|other| dec.pic.mbs[other].mv[0][15]);
        let before = reference.mb(at.x / 16, at.y / 16)?.mv[0][0];
        let candidates = [Some([0; 2]), beside(-1, 0), beside(0, -1), beside(1, -1), Some(before)];
        for place in candidates.into_iter().flatten().map(whole) {
            if place != centre && look(place)? {
                centre = place;
            }
        }
        // A hexagon goes on to its best corner, and a square ends the search.
        const HEXAGON: [[i32; 2]; 6] = [[-2, 0], [2, 0], [-1, -2], [1, -2], [-1, 2], [1, 2]];
        const SQUARE: [[i32; 2]; 8] = [[-1, 0], [1, 0], [0, -1], [0, 1], [-1, -1], [1, -1], [-1, 1], [1, 1]];
        for _ in 0..STEPS {
            let from = centre;
            for step in HEXAGON {
                let place = within([from[0] + step[0], from[1] + step[1]]);
                if look(place)? {
                    centre = place;
                }
            }
            if centre == from {
                break;
            }
        }
        for step in SQUARE {
            look(within([centre[0] + step[0], centre[1] + step[1]]))?;
        }

        // The best shape besides the undivided macroblock is refined as well, if
        // it looks better than that one.
        let costs: [u32; 4] = std::array::from_fn(|shape| {
            let partitions = QUADRANTS[shape].len();
            best[shape][..partitions].iter().map(|best| best.0).sum::<u32>() + self.bits(SHAPE_BITS[shape])
        });
        let undivided = self.refine(dec, reference, at, source, 0, &best[0], limits)?;
        let Some(shape) = (1..4).min_by_key(|&shape| costs[shape]).filter(|&shape| costs[shape] < costs[0]) else {
            return Ok(undivided);
        };
        let divided = self.refine(dec, reference, at, source, shape, &best[shape], limits)?;
        Ok(if divided.cost < undivided.cost { divided } else { undivided })
    }

    /// Refines the motion of each partition to quarters of a sample.
    fn refine(
        &self,
        dec: &Decoder,
        reference: &RefPic,
        at: Place,
        source: &mc::Block<16>,
        shape: usize,
        best: &[(u32, [i32; 2]); 4],
        limits: [(i32, i32); 2],
    ) -> R<Moved> {
        let mut inter = InterMb::from_p_type(shape as u32);
        let mut vectors = [[0; 2]; 4];
        let mut predictor = Predictor::new();
        let mut total = self.bits(SHAPE_BITS[shape]);
        let height = reference.luma_h;
        let quarters: [mc::Block<8>; 4] =
            std::array::from_fn(|q| std::array::from_fn(|j| std::array::from_fn(|i| source[q / 2 * 8 + j][q % 2 * 8 + i])));
        for (partition, quadrants) in QUADRANTS[shape].iter().enumerate() {
            let predicted = predictor.predict(dec, at.addr, shape as u8, partition);
            let cost_of = |mv: [i16; 2]| -> R<u32> {
                let mut cost = self.bits(vector_bits(mv, predicted));
                if shape == 0 {
                    let plane = reference.plane(0, mc::first_luma_row(at.y as i32, mv, height))?;
                    return Ok(cost + left_over(source, &mc::luma::<16, 21>(plane, at.x as i32, at.y as i32, mv)));
                }
                for &q in quadrants.iter() {
                    let (x, y) = ((at.x + q % 2 * 8) as i32, (at.y + q / 2 * 8) as i32);
                    let plane = reference.plane(0, mc::first_luma_row(y, mv, height))?;
                    cost += left_over(&quarters[q], &mc::luma::<8, 13>(plane, x, y, mv));
                }
                Ok(cost)
            };
            let mut centre = best[partition].1.map(|v| (4 * v) as i16);
            let mut cost = cost_of(centre)?;
            for step in [2, 1] {
                let from = centre;
                for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
                    let mv = [from[0] + dx * step, from[1] + dy * step];
                    let is_allowed = |k: usize| (4 * limits[k].0 - 3..=4 * limits[k].1 + 3).contains(&(mv[k] as i32));
                    if !is_allowed(0) || !is_allowed(1) {
                        continue;
                    }
                    let other = cost_of(mv)?;
                    if other < cost {
                        (cost, centre) = (other, mv);
                    }
                }
            }
            total += cost;
            predictor.choose(shape as u8, partition, centre);
            vectors[partition] = centre;
            inter.mvd[0][partition][0] = std::array::from_fn(|k| centre[k] - predicted[k]);
        }
        Ok(Moved { inter, vectors, cost: total })
    }
}

#[cfg(test)]
mod tests {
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
        assert_eq!([small, hd, uhd, largest].map(|samples| threads(samples, 4)), [4, 4, 4, 1]);
        assert_eq!([small, hd, uhd, largest].map(|samples| threads(samples, 256)), [256, 49, 10, 1]);
        assert_eq!([small, largest].map(|samples| threads(samples, 1)), [1, 1]);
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

    fn planes(picture: &[Vec<u8>; 3]) -> Planes<'_> {
        Planes([&picture[0], &picture[1], &picture[2]])
    }

    /// Encodes the pictures and reads them back with the decoder, which has to
    /// show what the encoder states. The largest error of a sample comes back
    /// with the access units.
    fn round_trip(request: Request, pictures: &[[Vec<u8>; 3]]) -> (Vec<Encoded>, u8) {
        let mut encoder = Encoder::new(&Settings::new(request).ok().unwrap(), 0).ok().unwrap();
        let units: Vec<Encoded> = pictures.iter().map(|picture| encoder.encode(planes(picture)).ok().unwrap()).collect();
        let sources: Vec<_> = (0..).zip(&units).map(|(at, unit)| Ok(AccessUnitIn { data: unit.data.clone(), pts: at, dts: at })).collect();
        let frames = Frames::new("h264", encoder.config(), sources.into_iter(), 30, None).ok().unwrap();
        let (mut count, mut error) = (0, 0);
        for (frame, (unit, picture)) in frames.zip(units.iter().zip(pictures)) {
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
        let (units, _) = round_trip(request(208, 112, 24, 5), &moving(208, 112, 8));
        let mut digest = Digest::new();
        units.iter().for_each(|unit| digest.update(&unit.data));
        assert_eq!((units.iter().map(|unit| unit.data.len()).sum::<usize>(), digest.finish().as_str()), (4889, "6c3572f0b8f4bc1b909ca12261c248f1"));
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
        let pictures = moving(16, 16, 40);
        let (units, _) = round_trip(request(16, 16, 40, 100), &pictures);
        for (n, header) in headers(&units, request(16, 16, 40, 100)).iter().enumerate() {
            assert_eq!((header.frame_num, header.is_idr), (n as u32 % 16, n == 0));
        }
    }

    /// The headers of the slices, as the decoder reads them.
    fn headers(units: &[Encoded], asked: Request) -> Vec<SliceHeader> {
        let encoder = Encoder::new(&Settings::new(asked).ok().unwrap(), 0).ok().unwrap();
        let header = |unit: &Encoded| {
            let rbsp = crate::h264::rbsp_of_nal(&unit.data[4..]).ok().unwrap();
            let (nal_type, nal_ref_idc) = (unit.data[4] as u32 & 31, unit.data[4] as u32 >> 5);
            let mut reader = BitReader::new(&rbsp);
            crate::h264::parse_slice_header(&mut reader, &encoder.sps, &encoder.pps, nal_type, nal_ref_idc).ok().unwrap()
        };
        units.iter().map(header).collect()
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
        let sizes: Vec<_> = units.iter().map(|unit| unit.data.len()).collect();
        // A quarter of the picture comes in at its borders each time.
        assert!(sizes[1..].iter().all(|&size| 5 * size < 2 * sizes[0]), "{sizes:?}");

        let (units, _) = round_trip(request(96, 80, 26, 60), &vec![pictures[0].clone(); 4]);
        assert!(units[3].data.len() < 20, "{}", units[3].data.len());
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
                let mut encoder = Encoder::new(&settings, n).ok().unwrap();
                units.extend(section.iter().map(|picture| encoder.encode(planes(picture)).ok().unwrap()));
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
        let mut encoder = Encoder::new(&settings, 0).ok().unwrap();
        let alone: Vec<_> = (0..).zip(&pictures).map(|(number, picture)| {
            if key_frames.contains(&number) {
                encoder.restart();
            }
            encoder.encode(planes(picture)).ok().unwrap()
        }).collect();
        let keys: Vec<_> = (0..).zip(&alone).filter(|(_, picture)| picture.is_key).map(|(number, _)| number).collect();
        assert_eq!(keys, [0, 4, 5]);
        for workers in [1, 2, 3, 8] {
            // The one behind `wrong` has another size. Before it, everything comes out.
            for wrong in [None, Some(0), Some(7)] {
                let mut encoder = Encoder::new(&settings, 0).ok().unwrap();
                let mut seen = 0;
                let end = encoder.with_helpers(
                    &Helpers::new(workers - 1),
                    |push| {
                        (0..).zip(&pictures).try_for_each(|(number, picture)| {
                            let mut planes = picture.clone();
                            planes[2].truncate(if wrong == Some(number) { 5 } else { usize::MAX });
                            push(NewPicture { planes, is_key: key_frames.contains(&number) }, number)
                        })
                    },
                    |encoded, number| Ok((encoded, number)),
                    |(encoded, number)| {
                        assert_eq!(number, seen);
                        let Encoded { data, is_key, digest, squared_error, luma } = &alone[seen];
                        assert!(encoded.data == *data && encoded.luma == *luma && encoded.digest == *digest, "{workers}, {number}");
                        assert_eq!((encoded.is_key, encoded.squared_error), (*is_key, *squared_error));
                        seen += 1;
                        Ok(())
                    },
                );
                assert_eq!((seen, end.is_err()), (wrong.unwrap_or(pictures.len()), wrong.is_some()));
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
        assert_eq!(config.sps[0][..4], [0x67, 77, 0x40, 42]);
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
        assert!(encoder.encode(Planes([&[0; 64 * 64], &[0; 1024], &[0; 1023]])).is_err());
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
    /// sixths in an inter macroblock.
    #[test]
    fn where_levels_begin() {
        for qp in 0..52 {
            let step = tables::LEVEL_SCALE_4X4[qp as usize % 6][0] as f64 * f64::from(1 << (qp / 6)) / 4.0;
            for (is_inter, part) in [(false, 2.0 / 3.0), (true, 5.0 / 6.0)] {
                let quantise = Quantise::new(qp, is_inter);
                let begin = (step * part).ceil() as i32;
                assert_eq!(quantise.level(begin - 2, 0, 0), 0, "QP {qp}");
                assert_eq!((quantise.level(begin + 1, 0, 0) > 0, quantise.level(-begin - 1, 0, 0) < 0), (true, true));
            }
        }
    }

    /// Without rounding, quantising and scaling back changes a coefficient by at
    /// most one step, for every QP and class.
    #[test]
    fn factors_undo_the_scaling() {
        for qp in 0..52 {
            let mut quantise = Quantise::new(qp, false);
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
