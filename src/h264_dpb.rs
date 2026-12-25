// h264_dpb.rs — reference picture state of the H.264 decoder (frames only):
// frame_num continuity (ITU-T H.264 7.4.3), picture order count (8.2.1),
// reference picture list construction (8.2.4) and reference picture
// marking (8.2.5).
//
// The state belongs to one decode request. It starts empty, an IDR
// picture resets it, and nothing is ever synthesised: a picture that a
// slice names but the state does not hold is an invalid bitstream.

use std::sync::Arc;

use crate::h264::{MbInfo, Mmco, RefListMod, SliceHeader, SliceKind, Sps};
use crate::{corrupt, io_err, PErr, R};

fn bad(msg: &str) -> PErr {
    corrupt("invalid_bitstream", msg)
}

/// A decoded (deblocked) picture held as a reference. Planes cover the
/// whole coded (macroblock-aligned) picture.
pub struct RefPic {
    /// Unique within one decode request.
    pub id: i32,
    /// PicOrderCnt of the frame: Min(TopFieldOrderCnt, BottomFieldOrderCnt).
    pub poc: i32,
    pub luma_w: usize,
    pub luma_h: usize,
    pub luma: Vec<u8>,
    pub cb: Vec<u8>,
    pub cr: Vec<u8>,
    /// Per-macroblock data of the picture as decoded; later B slices read
    /// its motion for direct prediction (8.4.1.2).
    pub mbs: Vec<MbInfo>,
}

/// One entry of a reference picture list.
#[derive(Clone)]
pub struct RefSlot {
    pub pic: Arc<RefPic>,
    pub long_term: bool,
    /// PicNum for a short-term entry, LongTermPicNum for a long-term one.
    pub num: i64,
}

#[derive(Clone)]
struct Entry {
    pic: Arc<RefPic>,
    frame_num: u32,
    long_term: bool,
    long_term_frame_idx: u32,
}

/// Values derived when a picture starts and needed again when it ends.
pub struct PicStart {
    pub top: i32,
    pub bottom: i32,
    poc_msb: i64,
    frame_num_offset: i64,
}

impl PicStart {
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
    prev_poc_msb: i64,
    prev_poc_lsb: i64,
    /// Every stored reference picture, so that its buffers can be taken
    /// back once no entry and no reference list holds it any more.
    held: Vec<Arc<RefPic>>,
    /// Sample planes (luma, Cb, Cr) and macroblock arrays of pictures
    /// that are no longer referenced, kept for reuse. Their contents are
    /// stale; every user overwrites them completely.
    spare_planes: Vec<[Vec<u8>; 3]>,
    spare_mbs: Vec<Vec<MbInfo>>,
    /// The pictures of the request have no chroma samples (backend contract §6.3).
    pub only_luma: bool,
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
    pub fn new(only_luma: bool) -> Self {
        RefState {
            entries: Vec::new(),
            max_long_term_frame_idx: None,
            prev_frame_num: 0,
            prev_frame_num_offset: 0,
            prev_ref_frame_num: 0,
            prev_poc_msb: 0,
            prev_poc_lsb: 0,
            held: Vec::new(),
            spare_planes: Vec::new(),
            spare_mbs: Vec::new(),
            only_luma,
        }
    }

    /// Take back the buffers of stored pictures that nothing refers to
    /// any more. Called between pictures, when no reference list is alive.
    pub fn reclaim(&mut self) {
        let mut i = 0;
        while i < self.held.len() {
            if Arc::strong_count(&self.held[i]) == 1 {
                let rc = self.held.swap_remove(i);
                if let Ok(pic) = Arc::try_unwrap(rc) {
                    self.spare_planes.push([pic.luma, pic.cb, pic.cr]);
                    self.spare_mbs.push(pic.mbs);
                }
            } else {
                i += 1;
            }
        }
    }

    /// The reference state without the spare buffers: what a picture
    /// that is decoded on another thread starts from, and what `restore`
    /// puts back.
    pub fn snapshot(&self) -> RefState {
        RefState {
            entries: self.entries.clone(),
            max_long_term_frame_idx: self.max_long_term_frame_idx,
            prev_frame_num: self.prev_frame_num,
            prev_frame_num_offset: self.prev_frame_num_offset,
            prev_ref_frame_num: self.prev_ref_frame_num,
            prev_poc_msb: self.prev_poc_msb,
            prev_poc_lsb: self.prev_poc_lsb,
            held: Vec::new(),
            spare_planes: Vec::new(),
            spare_mbs: Vec::new(),
            only_luma: self.only_luma,
        }
    }

    /// Go back to `snap`, a snapshot of this state; spare buffers stay.
    pub fn restore(&mut self, snap: RefState) {
        self.entries = snap.entries;
        self.max_long_term_frame_idx = snap.max_long_term_frame_idx;
        self.prev_frame_num = snap.prev_frame_num;
        self.prev_frame_num_offset = snap.prev_frame_num_offset;
        self.prev_ref_frame_num = snap.prev_ref_frame_num;
        self.prev_poc_msb = snap.prev_poc_msb;
        self.prev_poc_lsb = snap.prev_poc_lsb;
    }

    /// Move one set of spare buffers, if there is one, to `to`.
    pub fn lend_spares(&mut self, to: &mut RefState) {
        if let Some(p) = self.spare_planes.pop() {
            to.spare_planes.push(p);
        }
        if let Some(m) = self.spare_mbs.pop() {
            to.spare_mbs.push(m);
        }
    }

    /// Take the spare buffers of `from`, a state that is no longer used.
    pub fn take_spares(&mut self, from: RefState) {
        self.spare_planes.extend(from.spare_planes);
        self.spare_mbs.extend(from.spare_mbs);
    }

    /// Sample planes of exactly the given lengths from an earlier
    /// picture, if any are spare. Spare planes of another size (the
    /// picture size changed) are dropped.
    pub fn take_planes(&mut self, luma_len: usize, chroma_len: usize) -> Option<[Vec<u8>; 3]> {
        while let Some(p) = self.spare_planes.pop() {
            if p[0].len() == luma_len && p[1].len() == chroma_len && p[2].len() == chroma_len {
                return Some(p);
            }
        }
        None
    }

    /// A macroblock array of exactly `len` entries from an earlier
    /// picture, if one is spare.
    pub fn take_mbs(&mut self, len: usize) -> Option<Vec<MbInfo>> {
        while let Some(m) = self.spare_mbs.pop() {
            if m.len() == len {
                return Some(m);
            }
        }
        None
    }

    /// Hand back the sample planes of a picture that is not stored.
    pub fn give_planes(&mut self, planes: [Vec<u8>; 3]) {
        self.spare_planes.push(planes);
    }

    /// Hand back the macroblock array of a picture that is not stored.
    pub fn give_mbs(&mut self, mbs: Vec<MbInfo>) {
        self.spare_mbs.push(mbs);
    }

    /// Start a picture: reset on IDR, check frame_num continuity and
    /// derive the picture order count. `sh` is the first slice header.
    pub fn begin_picture(&mut self, sps: &Sps, sh: &SliceHeader) -> R<PicStart> {
        let max_fn = max_frame_num(sps);
        let frame_num = sh.frame_num as i64;

        if sh.is_idr {
            self.entries.clear();
            self.max_long_term_frame_idx = None;
        } else {
            let prev_ref = self.prev_ref_frame_num as i64;
            if frame_num != (prev_ref + 1) % max_fn {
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

        // FrameNumOffset (POC types 1 and 2).
        let frame_num_offset = if sh.is_idr {
            0
        } else if self.prev_frame_num as i64 > frame_num {
            self.prev_frame_num_offset + max_fn
        } else {
            self.prev_frame_num_offset
        };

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
                (top, top + sh.delta_pic_order_cnt_bottom as i64)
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
                (top, bottom)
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
            if e.long_term {
                longs.push(RefSlot {
                    pic: e.pic.clone(),
                    long_term: true,
                    num: e.long_term_frame_idx as i64,
                });
            } else {
                shorts.push(RefSlot {
                    pic: e.pic.clone(),
                    long_term: false,
                    num: Self::frame_num_wrap(e, cur, max_fn),
                });
            }
        }
        longs.sort_by_key(|s| s.num);

        let mut init: [Vec<RefSlot>; 2] = [Vec::new(), Vec::new()];
        if sh.kind == SliceKind::P {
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
            let same = init[0].len() == init[1].len()
                && init[0].iter().zip(init[1].iter()).all(|(a, b)| a.pic.id == b.pic.id);
            if init[1].len() > 1 && same {
                init[1].swap(0, 1);
            }
        }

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

    fn remove_long_with_idx(&mut self, idx: u32) {
        self.entries.retain(|e| !(e.long_term && e.long_term_frame_idx == idx));
    }

    fn check_long_idx(&self, idx: u32) -> R<()> {
        match self.max_long_term_frame_idx {
            Some(max) if idx <= max => Ok(()),
            _ => Err(bad("long_term_frame_idx exceeds MaxLongTermFrameIdx")),
        }
    }

    fn short_pos_by_pic_num(&self, pic_num: i64, cur: i64, max_fn: i64) -> R<usize> {
        self.entries
            .iter()
            .position(|e| !e.long_term && Self::frame_num_wrap(e, cur, max_fn) == pic_num)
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

        if sh.nal_ref_idc != 0 {
            let pic = pic.ok_or_else(|| {
                io_err("backend_failure", "reference picture was not stored")
            })?;
            self.held.push(pic.clone());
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
                if self.entries.len() >= max_refs {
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
                    self.entries.remove(oldest);
                }
            } else {
                // Adaptive memory control (8.2.5.4).
                for op in &sh.mmcos {
                    match *op {
                        Mmco::UnmarkShort(d) => {
                            let pos = self.short_pos_by_pic_num(cur - (d as i64 + 1), cur, max_fn)?;
                            self.entries.remove(pos);
                        }
                        Mmco::UnmarkLong(num) => {
                            let pos = self
                                .entries
                                .iter()
                                .position(|e| e.long_term && e.long_term_frame_idx == num)
                                .ok_or_else(|| bad("memory management control operation names a picture that is not a long-term reference"))?;
                            self.entries.remove(pos);
                        }
                        Mmco::ShortToLong(d, idx) => {
                            self.check_long_idx(idx)?;
                            let pos = self.short_pos_by_pic_num(cur - (d as i64 + 1), cur, max_fn)?;
                            let id = self.entries[pos].pic.id;
                            self.remove_long_with_idx(idx);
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
                            self.remove_long_with_idx(idx);
                            cur_long = Some(idx);
                        }
                    }
                }
            }

            self.entries.push(Entry {
                pic,
                // After operation 5 the picture is inferred to have had
                // frame_num 0 (7.4.3).
                frame_num: if had_mmco5 { 0 } else { sh.frame_num },
                long_term: cur_long.is_some(),
                long_term_frame_idx: cur_long.unwrap_or(0),
            });
            if self.entries.len() > max_refs {
                return Err(bad("more reference frames are marked than max_num_ref_frames allows"));
            }
        }

        if sh.nal_ref_idc != 0 {
            if had_mmco5 {
                self.prev_ref_frame_num = 0;
                self.prev_poc_msb = 0;
                // TopFieldOrderCnt after the operation-5 rebase.
                self.prev_poc_lsb = (start.top - start.top.min(start.bottom)) as i64;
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
