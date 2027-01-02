// h264_dpb.rs — reference picture state of the H.264 decoder:
// frame_num continuity (ITU-T H.264 7.4.3), picture order count (8.2.1),
// reference picture list construction (8.2.4) and reference picture
// marking (8.2.5).
//
// The state belongs to one decode request. It starts empty, an IDR
// picture resets it, and nothing is ever synthesised: a picture that a
// slice names but the state does not hold is an invalid bitstream.

use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use super::mc::Plane;
use super::{Layout, Pixel, MbInfo, Mmco, Picture, RefListMod, SliceHeader, SliceKind, Sps};
use crate::{corrupt, io_err, PErr, R};

#[path = "h264_dpb_fields.rs"]
pub(crate) mod fields;
pub use fields::Vertical;

fn bad(msg: &str) -> PErr {
    corrupt("invalid_bitstream", msg)
}

/// The samples of some rows of a picture, and the macroblocks that begin there.
/// Later B slices read their motion for direct prediction (8.4.1.2).
#[derive(Default)]
pub struct Part {
    pub luma: Vec<Pixel>,
    pub cb: Vec<Pixel>,
    pub cr: Vec<Pixel>,
    pub mbs: Vec<MbInfo>,
}

/// So many rows of luma samples a part has behind those that begin in it. Inter
/// prediction reads blocks of up to 21 rows of luma samples, or 9 of chroma
/// samples. Therefore a block is complete in the part in which it begins.
const BEHIND: usize = 20;

/// How a reference picture is divided into parts: one begins every 2^n rows of
/// luma samples.
#[derive(Clone, Copy)]
pub struct Division(u32);

/// One part, for pictures that are decoded one after the other. It takes over
/// the memory of the picture.
pub const WHOLE: Division = Division(31);
/// Parts that later pictures can use while the rest is being decoded. They are
/// copies.
pub const PARTS: Division = Division(6);

/// A picture that later ones refer to. It covers the whole coded (macroblock
/// aligned) picture, after the deblocking filter. Its parts are there as soon as
/// they are decoded, and do not change any more.
pub struct RefPic {
    /// Unique within one decode request.
    pub id: i32,
    /// The field count, or Min(TopFieldOrderCnt, BottomFieldOrderCnt) for a frame.
    pub poc: i32,
    pub bottom_field: bool,
    field_pic: bool,
    pair_id: OnceLock<i32>,
    counts: [i32; 2],
    view: Option<Box<fields::View>>,
    pub luma_w: usize,
    pub luma_h: usize,
    division: Division,
    /// None if the decoding ended with an error in front of this part.
    parts: Vec<OnceLock<Option<Part>>>,
    pool: Arc<Pool>,
}

impl RefPic {
    /// The picture, and the only one who can give it its parts.
    pub fn new(id: i32, poc: i32, division: Division, pool: &Arc<Pool>) -> (Arc<RefPic>, Publisher) {
        Self::create(id, poc, [poc; 2], None, division, pool)
    }

    fn create(id: i32, poc: i32, counts: [i32; 2], parity: Option<bool>, division: Division, pool: &Arc<Pool>) -> (Arc<Self>, Publisher) {
        let (luma_w, luma_h) = pool.size;
        let count = ((luma_h - 1) >> division.0) + 1;
        let parts = (0..count).map(|_| OnceLock::new()).collect();
        let pic = Arc::new(RefPic {
            id, poc, counts, field_pic: parity.is_some(), bottom_field: parity.unwrap_or(false),
            pair_id: OnceLock::new(), view: None, luma_w, luma_h, division, parts, pool: pool.clone(),
        });
        (pic.clone(), Publisher { pic, next: 0 })
    }

    /// The part in which a row of luma samples begins, and the number of its
    /// first row. Waits until it has been decoded.
    #[inline(always)]
    pub fn part(&self, row: usize) -> R<(&Part, usize)> {
        if let Some(view) = &self.view {
            return view.part(self);
        }
        let number = row >> self.division.0;
        match self.parts[number].wait() {
            Some(part) => Ok((part, number << self.division.0)),
            None => Err(io_err("backend_failure", "a picture that this one refers to could not be decoded")),
        }
    }

    /// The rows of Y (0), Cb (1) or Cr (2) in the part in which a row of these
    /// samples begins.
    #[inline(always)]
    pub fn plane(&self, component: usize, row: usize) -> R<Plane<'_>> {
        let (sx, sy) = if component == 0 { (1, 1) } else { self.pool.layout.steps() };
        let (part, first) = self.part(row * sy)?;
        let samples = [&part.luma, &part.cb, &part.cr][component];
        Ok(Plane { samples, first_row: first / sy, width: self.luma_w / sx, height: self.luma_h / sy })
    }

    /// The macroblock in a column and a row.
    pub fn mb(&self, x: usize, y: usize) -> R<&MbInfo> {
        if let Some(view) = &self.view {
            return view.mb(x, y);
        }
        let (part, first) = self.part(16 * y)?;
        Ok(&part.mbs[(y - first / 16) * (self.luma_w / 16) + x])
    }

    /// The rows of luma samples of a part.
    fn rows(&self, number: usize) -> Range<usize> {
        let begin = number << self.division.0;
        begin..((number + 1 << self.division.0) + BEHIND).min(self.luma_h)
    }
}

impl Drop for RefPic {
    fn drop(&mut self) {
        let is_whole = self.parts.len() == 1;
        for part in self.parts.iter_mut().filter_map(OnceLock::take).flatten() {
            self.pool.give(is_whole, part);
        }
    }
}

/// Gives a reference picture its parts while it is decoded. The parts that are
/// missing at the end count as damaged, so that nobody waits for them.
pub struct Publisher {
    pic: Arc<RefPic>,
    next: usize,
}

impl Publisher {
    fn give(&mut self, part: Option<Part>) {
        // Nobody else sets it.
        let _ = self.pic.parts[self.next].set(part);
        self.next += 1;
    }

    /// Says that the first `rows` rows of luma samples of the picture, and the
    /// corresponding rows of chroma samples, do not change any more.
    pub fn publish(&mut self, from: &Picture, rows: usize) {
        while self.pic.parts.len() > 1 && self.next < self.pic.parts.len() {
            let luma = self.pic.rows(self.next);
            if luma.end > rows {
                break;
            }
            let copy = |to: &mut Vec<Pixel>, samples: &[Pixel], rows: Range<usize>, width: usize| {
                to.clear();
                to.extend_from_slice(&samples[rows.start * width..rows.end * width]);
            };
            let mut part = self.pic.pool.take(false).unwrap_or_default();
            if from.has_chroma() {
                let (sx, sy) = self.pic.pool.layout.steps();
                let rows = luma.start / sy..luma.end / sy;
                copy(&mut part.cb, &from.cb, rows.clone(), from.luma_w / sx);
                copy(&mut part.cr, &from.cr, rows, from.luma_w / sx);
            }
            let width = from.width_mbs as usize;
            let end = (self.next + 1 << self.pic.division.0) / 16;
            part.mbs.clear();
            part.mbs.extend_from_slice(&from.mbs[luma.start / 16 * width..end.min(from.height_mbs as usize) * width]);
            copy(&mut part.luma, &from.luma, luma, from.luma_w);
            self.give(Some(part));
        }
    }

    /// Says that the picture is complete, and returns it.
    pub fn finish(mut self, mut picture: Picture) -> Samples {
        if self.pic.parts.len() > 1 {
            self.publish(&picture, picture.luma_h);
            return Samples::Own(picture);
        }
        self.give(Some(picture.take()));
        Samples::Shared(self.pic.clone())
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        while self.next < self.pic.parts.len() {
            self.give(None);
        }
    }
}

/// The samples of a complete picture.
pub enum Samples {
    Own(Picture),
    /// Those of a reference picture that has a single part.
    Shared(Arc<RefPic>),
}

impl Samples {
    /// Luma, Cb and Cr of the whole coded picture.
    pub fn planes(&self) -> R<[&[Pixel]; 3]> {
        Ok(match self {
            Samples::Own(Picture { luma, cb, cr, .. }) => [luma, cb, cr],
            Samples::Shared(pic) => {
                let Part { luma, cb, cr, .. } = pic.part(0)?.0;
                [luma, cb, cr]
            }
        })
    }
}

/// Memory of pictures of one size that are not needed any more. Its content is
/// stale. Whoever takes it overwrites it completely.
pub struct Pool {
    /// Width and height of the luma samples.
    pub size: (usize, usize),
    /// The pictures have no chroma samples (backend contract §6.3).
    pub only_luma: bool,
    pub(super) layout: Layout,
    /// Parts of divided pictures, and whole pictures.
    spare: Mutex<[Vec<Part>; 2]>,
}

impl Pool {
    pub fn new(size: (usize, usize), only_luma: bool) -> Pool {
        Self::with_layout(size, only_luma, Layout::default())
    }

    pub(super) fn with_layout(size: (usize, usize), only_luma: bool, layout: Layout) -> Pool {
        Pool { size, only_luma, layout, spare: Mutex::default() }
    }

    pub fn take(&self, is_whole: bool) -> Option<Part> {
        self.spare.lock().unwrap_or_else(PoisonError::into_inner)[is_whole as usize].pop()
    }

    pub fn give(&self, is_whole: bool, part: Part) {
        self.spare.lock().unwrap_or_else(PoisonError::into_inner)[is_whole as usize].push(part);
    }
}

#[derive(Clone)]
pub struct RefSlot {
    pub pic: Arc<RefPic>,
    pub long_term: bool,
    /// PicNum for a short-term entry, LongTermPicNum for a long-term one.
    pub num: i64,
}

#[derive(Clone)]
struct Entry {
    group: i32,
    pic: Arc<RefPic>,
    frame_num: u32,
    long_term: bool,
    long_term_frame_idx: u32,
}

impl Entry {
    fn number(&self, sh: &SliceHeader, frame: i64) -> i64 {
        if sh.field_pic { frame * 2 + i64::from(sh.bottom_field == self.pic.bottom_field) } else { frame }
    }
}

/// Values derived when a picture starts and needed again when it ends.
pub struct PicStart {
    pub top: i32,
    pub bottom: i32,
    poc_msb: i64,
    frame_num_offset: i64,
}

impl PicStart {
    pub fn field_pocs(&self) -> [i32; 2] {
        [self.top, self.bottom]
    }

    /// PicOrderCnt used while the picture itself is being decoded.
    pub fn poc(&self) -> i32 {
        self.top.min(self.bottom)
    }
}

pub struct RefState {
    entries: Vec<Entry>,
    /// None = "no long-term frame indices" (8.2.5).
    max_long_term_frame_idx: Option<u32>,
    prev_frame_num: u32,
    prev_frame_num_offset: i64,
    prev_ref_frame_num: u32,
    /// A reference field in the immediately preceding access unit, still unpaired.
    unpaired: Option<(bool, i32)>,
    prev_poc_msb: i64,
    prev_poc_lsb: i64,
}

fn max_frame_num(sps: &Sps) -> i64 {
    1i64 << (sps.log2_max_frame_num_minus4 + 4)
}

fn to_i32(v: i64) -> R<i32> {
    if v < i32::MIN as i64 || v > i32::MAX as i64 {
        return Err(bad("picture order count out of range"));
    }
    Ok(v as i32)
}

fn has_mmco5(sh: &SliceHeader) -> bool {
    sh.nal_ref_idc != 0 && sh.mmcos.iter().any(|m| matches!(m, Mmco::ClearAll))
}

impl RefState {
    pub fn new() -> Self {
        RefState {
            entries: Vec::new(),
            max_long_term_frame_idx: None,
            prev_frame_num: 0,
            prev_frame_num_offset: 0,
            prev_ref_frame_num: 0,
            unpaired: None,
            prev_poc_msb: 0,
            prev_poc_lsb: 0,
        }
    }

    /// What a picture that is not used for reference leaves behind: its frame_num
    /// and the offset of it.
    pub fn numbers(&self) -> (u32, i64) {
        (self.prev_frame_num, self.prev_frame_num_offset)
    }

    pub fn set_numbers(&mut self, numbers: (u32, i64)) {
        (self.prev_frame_num, self.prev_frame_num_offset) = numbers;
    }

    /// Start a picture: reset on IDR, check frame_num continuity and
    /// derive the picture order count. `sh` is the first slice header.
    pub fn begin_picture(&mut self, sps: &Sps, sh: &SliceHeader) -> R<PicStart> {
        if sps.log2_max_frame_num_minus4 > 12 || sps.log2_max_pic_order_cnt_lsb_minus4 > 12 {
            return Err(bad("frame number or picture order count exceeds 16 bits"));
        }
        if sps.max_num_ref_frames > 16 {
            return Err(bad("max_num_ref_frames exceeds the decoded picture buffer limit"));
        }
        let max_fn = max_frame_num(sps);
        let frame_num = sh.frame_num as i64;

        if sh.is_idr {
            self.entries.clear();
            self.max_long_term_frame_idx = None;
            self.unpaired = None;
        } else {
            let prev_ref = self.prev_ref_frame_num as i64;
            let second = sh.field_pic && sh.nal_ref_idc != 0 && frame_num == prev_ref
                && self.unpaired.is_some_and(|(bottom, _)| bottom != sh.bottom_field);
            if frame_num != (prev_ref + 1) % max_fn && !second {
                if frame_num == prev_ref {
                    return Err(bad(
                        "frame_num repeats that of the previous reference picture",
                    ));
                }
                if sps.gaps_in_frame_num_value_allowed_flag {
                    return Err(io_err(
                        "backend_failure",
                        "gaps in frame_num (gaps_in_frame_num_value_allowed_flag = 1) are not supported",
                    ));
                }
                return Err(bad("frame_num is not continuous"));
            }
        }

        if !sps.frame_mbs_only_flag { self.select_structure(sh.field_pic)?; }

        // FrameNumOffset (POC types 1 and 2).
        let frame_num_offset = if sh.is_idr {
            0
        } else if self.prev_frame_num as i64 > frame_num {
            self.prev_frame_num_offset + max_fn
        } else {
            self.prev_frame_num_offset
        };

        to_i32(frame_num_offset)?;
        let mut poc_msb = 0i64;
        let (top, bottom): (i64, i64) = match sps.pic_order_cnt_type {
            0 => {
                let max_lsb = 1i64 << (sps.log2_max_pic_order_cnt_lsb_minus4 + 4);
                let (prev_msb, prev_lsb) = if sh.is_idr {
                    (0, 0)
                } else {
                    (self.prev_poc_msb, self.prev_poc_lsb)
                };
                let lsb = sh.pic_order_cnt_lsb as i64;
                poc_msb = if lsb < prev_lsb && prev_lsb - lsb >= max_lsb / 2 {
                    prev_msb + max_lsb
                } else if lsb > prev_lsb && lsb - prev_lsb > max_lsb / 2 {
                    prev_msb - max_lsb
                } else {
                    prev_msb
                };
                let top = poc_msb + lsb;
                (top, if sh.field_pic { top } else { top + sh.delta_pic_order_cnt_bottom as i64 })
            }
            1 => {
                let n = sps.num_ref_frames_in_pic_order_cnt_cycle as i64;
                if sps.offset_for_ref_frame.len() as i64 != n {
                    return Err(bad("SPS offset_for_ref_frame count mismatch"));
                }
                let mut abs_frame_num = if n != 0 { frame_num_offset + frame_num } else { 0 };
                if sh.nal_ref_idc == 0 && abs_frame_num > 0 {
                    abs_frame_num -= 1;
                }
                let mut expected = 0i64;
                if abs_frame_num > 0 {
                    let cycle_cnt = (abs_frame_num - 1) / n;
                    let in_cycle = ((abs_frame_num - 1) % n) as usize;
                    let per_cycle: i64 = sps.offset_for_ref_frame.iter().map(|&v| v as i64).sum();
                    expected = cycle_cnt * per_cycle;
                    for &v in &sps.offset_for_ref_frame[..=in_cycle] {
                        expected += v as i64;
                    }
                }
                if sh.nal_ref_idc == 0 {
                    expected += sps.offset_for_non_ref_pic as i64;
                }
                let top = expected + sh.delta_pic_order_cnt[0] as i64;
                let bottom =
                    top + sps.offset_for_top_to_bottom_field as i64 + sh.delta_pic_order_cnt[1] as i64;
                if sh.field_pic {
                    let count = if sh.bottom_field { top + i64::from(sps.offset_for_top_to_bottom_field) } else { top };
                    (count, count)
                } else {
                    (top, bottom)
                }
            }
            2 => {
                let temp = if sh.is_idr {
                    0
                } else if sh.nal_ref_idc == 0 {
                    2 * (frame_num_offset + frame_num) - 1
                } else {
                    2 * (frame_num_offset + frame_num)
                };
                (temp, temp)
            }
            _ => return Err(bad("pic_order_cnt_type out of range")),
        };

        to_i32(poc_msb)?;
        if sh.field_pic && sh.is_idr && top != 0 {
            return Err(bad("IDR field has nonzero picture order count"));
        }
        Ok(PicStart {
            top: to_i32(top)?,
            bottom: to_i32(bottom)?,
            poc_msb,
            frame_num_offset,
        })
    }

    /// PicOrderCnt the current picture carries once it is stored: a
    /// memory_management_control_operation 5 rebases it to 0 (8.2.1).
    pub fn stored_poc(start: &PicStart, sh: &SliceHeader) -> i32 {
        if has_mmco5(sh) {
            0
        } else {
            start.poc()
        }
    }

    fn frame_num_wrap(e: &Entry, cur_frame_num: i64, max_fn: i64) -> i64 {
        let f = e.frame_num as i64;
        if f > cur_frame_num {
            f - max_fn
        } else {
            f
        }
    }

    /// Build the reference picture lists of one slice (8.2.4): initial
    /// order, then the slice's modification operations. Entries the
    /// reference state cannot fill stay `None`.
    pub fn build_ref_lists(
        &self,
        sps: &Sps,
        sh: &SliceHeader,
        cur_poc: i32,
    ) -> R<[Vec<Option<RefSlot>>; 2]> {
        let mut out: [Vec<Option<RefSlot>>; 2] = [Vec::new(), Vec::new()];
        let nlists = match sh.kind {
            SliceKind::I => return Ok(out),
            SliceKind::P => 1,
            SliceKind::B => 2,
        };
        let max_fn = max_frame_num(sps);
        let cur = sh.frame_num as i64;

        let mut shorts: Vec<RefSlot> = Vec::new();
        let mut longs: Vec<RefSlot> = Vec::new();
        for e in &self.entries {
            if e.pic.field_pic != sh.field_pic { continue; }
            if e.long_term {
                longs.push(RefSlot {
                    pic: e.pic.clone(),
                    long_term: true,
                    num: e.number(sh, i64::from(e.long_term_frame_idx)),
                });
            } else {
                shorts.push(RefSlot {
                    pic: e.pic.clone(),
                    long_term: false,
                    num: e.number(sh, Self::frame_num_wrap(e, cur, max_fn)),
                });
            }
        }
        longs.sort_by_key(|s| s.num);

        let mut init: [Vec<RefSlot>; 2] = [Vec::new(), Vec::new()];
        if sh.field_pic {
            init = Self::field_lists(sh, cur_poc, &shorts, &longs);
        } else if sh.kind == SliceKind::P {
            shorts.sort_by_key(|s| std::cmp::Reverse(s.num));
            init[0].extend(shorts.iter().cloned());
            init[0].extend(longs.iter().cloned());
        } else {
            let mut before: Vec<RefSlot> =
                shorts.iter().filter(|s| s.pic.poc < cur_poc).cloned().collect();
            let mut after: Vec<RefSlot> =
                shorts.iter().filter(|s| s.pic.poc >= cur_poc).cloned().collect();
            before.sort_by_key(|s| std::cmp::Reverse(s.pic.poc));
            after.sort_by_key(|s| s.pic.poc);
            init[0].extend(before.iter().cloned());
            init[0].extend(after.iter().cloned());
            init[0].extend(longs.iter().cloned());
            init[1].extend(after.iter().cloned());
            init[1].extend(before.iter().cloned());
            init[1].extend(longs.iter().cloned());
        }
        if sh.kind == SliceKind::B {
            let same = init[0].len() == init[1].len()
                && init[0].iter().zip(init[1].iter()).all(|(a, b)| a.pic.id == b.pic.id);
            if init[1].len() > 1 && same {
                init[1].swap(0, 1);
            }
        }

        let (cur, max_fn) = if sh.field_pic { (cur * 2 + 1, max_fn * 2) } else { (cur, max_fn) };
        for l in 0..nlists {
            let n = sh.num_ref_idx_active[l] as usize;
            let mut list: Vec<Option<RefSlot>> = init[l].iter().cloned().map(Some).collect();
            list.truncate(n);
            list.resize(n, None);

            if !sh.ref_list_mods[l].is_empty() {
                // 8.2.4.3: the list is one entry longer while it is modified.
                list.push(None);
                let mut pred = cur; // picNumLXPred starts at CurrPicNum
                let mut ref_idx = 0usize;
                for op in &sh.ref_list_mods[l] {
                    let slot = match *op {
                        RefListMod::Sub(d) | RefListMod::Add(d) => {
                            let d = d as i64 + 1;
                            if d > max_fn {
                                return Err(bad("abs_diff_pic_num_minus1 out of range"));
                            }
                            let no_wrap = if matches!(op, RefListMod::Sub(_)) {
                                if pred - d < 0 {
                                    pred - d + max_fn
                                } else {
                                    pred - d
                                }
                            } else if pred + d >= max_fn {
                                pred + d - max_fn
                            } else {
                                pred + d
                            };
                            pred = no_wrap;
                            let pic_num = if no_wrap > cur { no_wrap - max_fn } else { no_wrap };
                            shorts.iter().find(|s| s.num == pic_num).cloned()
                        }
                        RefListMod::LongTerm(num) => {
                            longs.iter().find(|s| s.num == num as i64).cloned()
                        }
                    };
                    let slot = slot.ok_or_else(|| {
                        bad("reference list modification names a picture that is not a reference")
                    })?;
                    if ref_idx >= n {
                        return Err(bad("too many reference list modification operations"));
                    }
                    for c in ((ref_idx + 1)..=n).rev() {
                        list[c] = list[c - 1].take();
                    }
                    list[ref_idx] = Some(slot.clone());
                    ref_idx += 1;
                    let mut n_idx = ref_idx;
                    for c in ref_idx..=n {
                        let is_dup = match &list[c] {
                            Some(s) => s.long_term == slot.long_term && s.num == slot.num,
                            None => false,
                        };
                        if !is_dup {
                            let v = list[c].take();
                            list[n_idx] = v;
                            n_idx += 1;
                        }
                    }
                    for item in list.iter_mut().take(n + 1).skip(n_idx) {
                        *item = None;
                    }
                }
                list.truncate(n);
            }
            out[l] = list;
        }
        Ok(out)
    }

    fn remove_long_with_idx(&mut self, idx: u32, keep: Option<i32>) {
        self.entries.retain(|e| !e.long_term || e.long_term_frame_idx != idx || Some(e.group) == keep);
    }

    fn check_long_idx(&self, idx: u32) -> R<()> {
        match self.max_long_term_frame_idx {
            Some(max) if idx <= max => Ok(()),
            _ => Err(bad("long_term_frame_idx exceeds MaxLongTermFrameIdx")),
        }
    }

    fn short_pos_by_pic_num(&self, sh: &SliceHeader, d: u32, max_fn: i64) -> R<usize> {
        let cur = i64::from(sh.frame_num);
        let pic_num = (if sh.field_pic { 2 * cur + 1 } else { cur }) - (i64::from(d) + 1);
        self.entries
            .iter()
            .position(|e| e.pic.field_pic == sh.field_pic && !e.long_term
                && e.number(sh, Self::frame_num_wrap(e, cur, max_fn)) == pic_num)
            .ok_or_else(|| bad("memory management control operation names a picture that is not a short-term reference"))
    }

    /// Finish a picture: apply reference picture marking (8.2.5) and
    /// remember what the next picture's derivations need. `pic` is the
    /// stored picture when nal_ref_idc != 0.
    pub fn end_picture(
        &mut self,
        sps: &Sps,
        sh: &SliceHeader,
        start: &PicStart,
        pic: Option<Arc<RefPic>>,
    ) -> R<()> {
        let max_fn = max_frame_num(sps);
        let cur = sh.frame_num as i64;
        let mut had_mmco5 = false;
        let pair = self.unpaired.take().filter(|_| sh.field_pic && sh.frame_num == self.prev_ref_frame_num
            && !sh.is_idr && !has_mmco5(sh)).map(|(_, group)| group);

        if sh.nal_ref_idc != 0 {
            let pic = pic.ok_or_else(|| {
                io_err("backend_failure", "reference picture was not stored")
            })?;
            let max_refs = sps.max_num_ref_frames.max(1) as usize;
            let mut cur_long: Option<u32> = None;

            if sh.is_idr {
                if sh.long_term_reference_flag {
                    cur_long = Some(0);
                    self.max_long_term_frame_idx = Some(0);
                } else {
                    self.max_long_term_frame_idx = None;
                }
            } else if !sh.adaptive_marking {
                // Sliding window (8.2.5.3).
                if pair.is_none() && self.group_count(sh.field_pic) >= max_refs {
                    let oldest = self
                        .entries
                        .iter()
                        .enumerate()
                        .filter(|(_, e)| !e.long_term)
                        .min_by_key(|(_, e)| Self::frame_num_wrap(e, cur, max_fn))
                        .map(|(i, _)| i)
                        .ok_or_else(|| {
                            bad("sliding window marking found no short-term reference picture to remove")
                        })?;
                    let group = self.entries[oldest].group;
                    self.entries.retain(|e| e.group != group);
                }
            } else {
                // Adaptive memory control (8.2.5.4).
                for op in &sh.mmcos {
                    match *op {
                        Mmco::UnmarkShort(d) => {
                            let pos = self.short_pos_by_pic_num(sh, d, max_fn)?;
                            self.entries.remove(pos);
                        }
                        Mmco::UnmarkLong(num) => {
                            let pos = self
                                .entries
                                .iter()
                                .position(|e| e.pic.field_pic == sh.field_pic && e.long_term
                                    && e.number(sh, i64::from(e.long_term_frame_idx)) == i64::from(num))
                                .ok_or_else(|| bad("memory management control operation names a picture that is not a long-term reference"))?;
                            self.entries.remove(pos);
                        }
                        Mmco::ShortToLong(d, idx) => {
                            self.check_long_idx(idx)?;
                            let pos = self.short_pos_by_pic_num(sh, d, max_fn)?;
                            let id = self.entries[pos].pic.id;
                            self.remove_long_with_idx(idx, Some(self.entries[pos].group));
                            let e = self
                                .entries
                                .iter_mut()
                                .find(|e| e.pic.id == id)
                                .ok_or_else(|| io_err("backend_failure", "reference state lost a picture"))?;
                            e.long_term = true;
                            e.long_term_frame_idx = idx;
                        }
                        Mmco::MaxLongTermIdx(plus1) => {
                            self.max_long_term_frame_idx = if plus1 == 0 { None } else { Some(plus1 - 1) };
                            let max = self.max_long_term_frame_idx;
                            self.entries.retain(|e| match max {
                                None => !e.long_term,
                                Some(m) => !(e.long_term && e.long_term_frame_idx > m),
                            });
                        }
                        Mmco::ClearAll => {
                            self.entries.clear();
                            self.max_long_term_frame_idx = None;
                            had_mmco5 = true;
                        }
                        Mmco::CurrentToLong(idx) => {
                            self.check_long_idx(idx)?;
                            self.remove_long_with_idx(idx, pair);
                            cur_long = Some(idx);
                        }
                    }
                }
            }

            let group = pair.unwrap_or(pic.id);
            if sh.field_pic {
                if pair.is_none() {
                    self.unpaired = Some((sh.bottom_field, group));
                }
                // Both fields still marked after all MMCOs must have the
                // same marking and, if long-term, the same index (§7.4.3.3).
                for e in &self.entries {
                    if self.entries.iter().any(|f| f.group == e.group
                        && (e.long_term != f.long_term || e.long_term_frame_idx != f.long_term_frame_idx))
                        || (e.group == group && e.long_term.then_some(e.long_term_frame_idx) != cur_long)
                    {
                        return Err(bad("inconsistent marking of complementary reference fields"));
                    }
                }
            }
            self.entries.push(Entry {
                group, pic,
                // After operation 5 the picture is inferred to have had
                // frame_num 0 (7.4.3).
                frame_num: if had_mmco5 { 0 } else { sh.frame_num },
                long_term: cur_long.is_some(),
                long_term_frame_idx: cur_long.unwrap_or(0),
            });
            if self.group_count(sh.field_pic) > max_refs {
                return Err(bad("more reference frames are marked than max_num_ref_frames allows"));
            }
        }

        if sh.nal_ref_idc != 0 {
            if had_mmco5 {
                self.prev_ref_frame_num = 0;
                self.prev_poc_msb = 0;
                // TopFieldOrderCnt after the operation-5 rebase.
                self.prev_poc_lsb = i64::from(start.top) - i64::from(start.poc());
            } else {
                self.prev_ref_frame_num = sh.frame_num;
                self.prev_poc_msb = start.poc_msb;
                self.prev_poc_lsb = sh.pic_order_cnt_lsb as i64;
            }
        }
        if had_mmco5 {
            self.prev_frame_num = 0;
            self.prev_frame_num_offset = 0;
        } else {
            self.prev_frame_num = sh.frame_num;
            self.prev_frame_num_offset = start.frame_num_offset;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 16;

    /// A picture whose samples and macroblocks can be told from each other.
    fn picture(pool: &Arc<Pool>) -> Picture {
        let mut picture = Picture::new(pool);
        let planes = [&mut picture.luma, &mut picture.cb, &mut picture.cr];
        for (component, plane) in planes.into_iter().enumerate() {
            plane.iter_mut().enumerate().for_each(|(i, v)| *v = (i * 7 + i / 251 + 100 * component) as Pixel);
        }
        picture.mbs.iter_mut().enumerate().for_each(|(i, mb)| mb.qp = i as i32);
        picture
    }

    #[test]
    fn a_part_is_there_as_soon_as_its_rows_do_not_change_any_more() {
        for (height, only_luma) in [(16, false), (64, false), (80, true), (288, false), (320, true)] {
            for division in [WHOLE, PARTS] {
                let pool = Arc::new(Pool::new((WIDTH, height), only_luma));
                let picture = picture(&pool);
                let original = [picture.luma.clone(), picture.cb.clone(), picture.cr.clone()];
                let (pic, mut publisher) = RefPic::new(1, 0, division, &pool);
                for rows in 0..height {
                    publisher.publish(&picture, rows);
                    for (number, part) in pic.parts.iter().enumerate() {
                        let end = if pic.parts.len() > 1 { pic.rows(number).end } else { height };
                        assert_eq!(part.get().is_some(), end <= rows, "part {number} after {rows} of {height} rows");
                    }
                }
                let samples = publisher.finish(picture);
                assert!(samples.planes().is_ok_and(|planes| planes == [0, 1, 2].map(|c| &original[c][..])));

                // Every block that inter prediction reads is complete in the
                // part in which it begins.
                for (component, original) in original.iter().enumerate().filter(|(_, plane)| !plane.is_empty()) {
                    let (width, height, rows) = if component == 0 { (WIDTH, height, 21) } else { (WIDTH / 2, height / 2, 9) };
                    for row in 0..height {
                        let plane = pic.plane(component, row).ok().unwrap();
                        assert_eq!((plane.width, plane.height), (width, height));
                        let end = (row + rows).min(height);
                        let got = &plane.samples[(row - plane.first_row) * width..(end - plane.first_row) * width];
                        assert!(got == &original[row * width..end * width], "row {row} of component {component}");
                    }
                }
                let mbs: Vec<i32> = (0..height / 16).map(|y| pic.mb(0, y).ok().unwrap().qp).collect();
                assert!(mbs.into_iter().eq(0..height as i32 / 16));
            }
        }
    }

    #[test]
    fn nobody_waits_for_a_picture_that_is_given_up() {
        let pool = Arc::new(Pool::new((WIDTH, 288), false));
        let (pic, mut publisher) = RefPic::new(1, 0, PARTS, &pool);
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| (pic.part(10).is_ok(), pic.part(200).is_ok()));
            publisher.publish(&picture(&pool), 100);
            drop(publisher);
            assert_eq!(waiting.join().ok(), Some((true, false)));
        });
    }

    #[test]
    fn the_memory_of_a_picture_is_used_again() {
        for (division, spare) in [(WHOLE, [0, 1]), (PARTS, [5, 1])] {
            let pool = Arc::new(Pool::new((WIDTH, 288), false));
            for _ in 0..3 {
                let (pic, publisher) = RefPic::new(1, 0, division, &pool);
                drop(publisher.finish(picture(&pool)));
                drop(pic);
                assert_eq!(pool.spare.lock().unwrap().each_ref().map(Vec::len), spare);
            }
        }
    }
}
