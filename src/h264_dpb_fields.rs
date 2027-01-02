// Field and frame views of stored reference pictures (H.264 §§8.2.4–5).
use super::*;
use crate::h264::MbKind;

enum Source {
    Frame(Arc<RefPic>),
    Fields([Arc<RefPic>; 2]),
}

/// Preparation builds lists before workers have published the samples. Only
/// the first prediction using the view may wait for its source pictures.
pub(super) struct View {
    source: Source,
    samples: OnceLock<R<Part>>,
}

impl View {
    fn convert(&self, pic: &RefPic) -> R<Part> {
        let mut result = Part::default();
        for (k, dst) in [&mut result.luma, &mut result.cb, &mut result.cr].into_iter().enumerate() {
            let (sx, sy) = if k == 0 { (1, 1) } else { pic.pool.layout.steps() };
            let w = pic.luma_w / sx;
            let h = pic.luma_h / sy;
            if k != 0 && pic.pool.only_luma {
                continue;
            }
            for y in 0..h {
                let (src, row) = match &self.source {
                    Source::Frame(frame) => (frame, y * 2 + usize::from(pic.bottom_field)),
                    Source::Fields(pair) => (&pair[y % 2], y / 2),
                };
                let plane = src.plane(k, row)?;
                let begin = (row - plane.first_row) * w;
                let samples = plane.samples.get(begin..begin + w)
                    .ok_or_else(|| bad("incomplete plane in interlaced reference picture"))?;
                dst.extend_from_slice(samples);
            }
        }
        Ok(result)
    }

    pub(super) fn part(&self, pic: &RefPic) -> R<(&Part, usize)> {
        self.samples.get_or_init(|| self.convert(pic)).as_ref()
            .map(|part| (part, 0)).map_err(Clone::clone)
    }

    /// If both possible source macroblocks are intra, direct prediction
    /// only needs to know that there is no co-located motion (§8.4.1.2.1).
    pub(super) fn mb(&self, x: usize, y: usize) -> R<&MbInfo> {
        let (a, b) = match &self.source {
            Source::Frame(frame) => (frame.mb(x, 2 * y)?, frame.mb(x, 2 * y + 1)?),
            Source::Fields(pair) => (pair[0].mb(x, y / 2)?, pair[1].mb(x, y / 2)?),
        };
        if a.kind == MbKind::Inter || b.kind == MbKind::Inter {
            return Err(crate::unsupported("interlaced_not_supported",
                "direct prediction requires conversion of co-located motion between a frame and a field"));
        }
        Ok(a)
    }
}

impl RefPic {
    /// The stored field counts may differ even if both fields are coded as
    /// one frame. Operation 5 rebases both against the same PicOrderCnt.
    pub fn for_picture(
        id: i32, start: &PicStart, sh: &SliceHeader, division: Division, pool: &Arc<Pool>,
    ) -> R<(Arc<Self>, Publisher)> {
        let offset = if has_mmco5(sh) { i64::from(start.poc()) } else { 0 };
        let counts = [to_i32(i64::from(start.top) - offset)?, to_i32(i64::from(start.bottom) - offset)?];
        // Reserve two further identities for references derived from this
        // picture. Motion comparisons must distinguish top from bottom.
        let id = id.checked_mul(3).filter(|&v| (0..=i32::MAX - 2).contains(&v))
            .ok_or_else(|| bad("too many pictures for reference identities"))?;
        Ok(Self::create(id, RefState::stored_poc(start, sh), counts,
            sh.field_pic.then_some(sh.bottom_field), division, pool))
    }

    fn view(id: i32, counts: [i32; 2], bottom: Option<bool>, h: usize, source: Source) -> Arc<Self> {
        let pool = match &source {
            Source::Frame(pic) => pic.pool.clone(),
            Source::Fields(pair) => pair[0].pool.clone(),
        };
        Arc::new(Self {
            id, poc: counts[0].min(counts[1]), counts, pair_id: OnceLock::new(),
            field_pic: bottom.is_some(), bottom_field: bottom.unwrap_or(false),
            luma_w: pool.size.0, luma_h: h, division: WHOLE, parts: Vec::new(), pool,
            view: Some(Box::new(View { source, samples: OnceLock::new() })),
        })
    }

    fn field(self: &Arc<Self>, bottom: bool) -> R<Arc<Self>> {
        if self.field_pic || !self.luma_h.is_multiple_of(32) {
            return Err(bad("field view requires a full reference frame with an even number of macroblock rows"));
        }
        let index = usize::from(bottom);
        if let Some(View { source: Source::Fields(pair), .. }) = self.view.as_deref() {
            return Ok(pair[index].clone());
        }
        let id = self.id.checked_add(index as i32 + 1).ok_or_else(|| bad("field identity out of range"))?;
        Ok(Self::view(id, [self.counts[index]; 2], Some(bottom), self.luma_h / 2, Source::Frame(self.clone())))
    }

    fn join(group: i32, a: &Arc<Self>, b: &Arc<Self>) -> R<Arc<Self>> {
        if a.bottom_field == b.bottom_field || a.luma_w != b.luma_w || a.luma_h != b.luma_h
            || a.pool.only_luma != b.pool.only_luma
        {
            return Err(bad("incompatible fields in reference pair"));
        }
        if let (Some(View { source: Source::Frame(f), .. }), Some(View { source: Source::Frame(g), .. }))
            = (a.view.as_deref(), b.view.as_deref())
        {
            if Arc::ptr_eq(f, g) {
                return Ok(f.clone());
            }
        }
        let (top, bottom) = if a.bottom_field { (b, a) } else { (a, b) };
        let id = group.checked_add(1).ok_or_else(|| bad("field pair identity out of range"))?;
        for field in [top, bottom] {
            if *field.pair_id.get_or_init(|| id) != id {
                return Err(bad("reference field belongs to two different pairs"));
            }
        }
        Ok(Self::view(id, [top.poc, bottom.poc], None, top.luma_h * 2,
            Source::Fields([top.clone(), bottom.clone()])))
    }
}

/// Structure of the co-located macroblock relative to the current one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Vertical {
    Same,
    FrameToField,
    FieldToFrame,
}

impl RefPic {
    /// Tables 8-6 to 8-8. MBAFF macroblock pairs are kept in raster order,
    /// with the top member on an even row. Block numbers are also raster,
    /// so yCol / 4 is the block row and yM / 4 is its mapped row.
    pub fn colocated(&self, x: usize, y: usize, block: usize, bottom: bool, poc: i32)
        -> R<(&MbInfo, usize, Vertical)>
    {
        let row = block / 4;
        let near = || usize::from(self.counts[0].abs_diff(poc) >= self.counts[1].abs_diff(poc));
        let (mb, mapped, scale) = match self.view.as_deref().map(|v| &v.source) {
            Some(Source::Frame(frame)) => {
                let top = frame.mb(x, y * 2)?;
                if top.field_mb {
                    (frame.mb(x, y * 2 + usize::from(bottom))?, row, Vertical::Same)
                } else {
                    (frame.mb(x, y * 2 + row / 2)?, (row * 2) % 4, Vertical::FrameToField)
                }
            }
            Some(Source::Fields(pair)) => {
                (pair[near()].mb(x, y / 2)?, 2 * (y % 2) + row / 2, Vertical::FieldToFrame)
            }
            None => {
                let mb = self.mb(x, y)?;
                if !self.field_pic && mb.field_mb {
                    (self.mb(x, y / 2 * 2 + near())?, 2 * (y % 2) + row / 2, Vertical::FieldToFrame)
                } else {
                    (mb, row, Vertical::Same)
                }
            }
        };
        Ok((mb, mapped * 4 + block % 4, scale))
    }

    /// MapColToList0 (§8.4.1.2.3). A frame reference may contain the
    /// identified field, or a field reference may be half of that frame.
    pub fn maps_reference(&self, id: i32, scale: Vertical, bottom: bool) -> bool {
        match scale {
            Vertical::Same => self.id == id,
            Vertical::FrameToField => {
                if self.bottom_field != bottom { return false; }
                match self.view.as_deref().map(|v| &v.source) {
                    Some(Source::Frame(frame)) => frame.id == id,
                    _ => self.pair_id.get() == Some(&id),
                }
            }
            Vertical::FieldToFrame => match self.view.as_deref().map(|v| &v.source) {
                Some(Source::Fields(pair)) => pair.iter().any(|p| p.id == id),
                _ => id.checked_sub(self.id).is_some_and(|v| v == 1 || v == 2),
            },
        }
    }
}

impl RefSlot {
    /// MBAFF selects one of the two fields of a frame reference (§8.4.2.1).
    pub fn field(&self, bottom: bool) -> R<Self> {
        Ok(Self { pic: self.pic.field(bottom)?, long_term: self.long_term, num: self.num })
    }
}

impl RefState {
    /// Field MMCOs can change the marking of either half. Conversely a
    /// frame list can only use entries with both halves still marked.
    pub(super) fn select_structure(&mut self, fields: bool) -> R<()> {
        if fields {
            let mut split = Vec::new();
            for e in &self.entries {
                if e.pic.field_pic {
                    split.push(e.clone());
                } else {
                    for bottom in [false, true] {
                        split.push(Entry { pic: e.pic.field(bottom)?, ..e.clone() });
                    }
                }
            }
            self.entries = split;
        } else if self.entries.iter().any(|e| e.pic.field_pic) {
            let mut frames = Vec::new();
            for e in &self.entries {
                if frames.iter().any(|f: &Entry| f.group == e.group) { continue; }
                let mut frame = e.clone();
                if let Some(other) = self.entries.iter().find(|f| f.group == e.group && f.pic.id != e.pic.id) {
                    frame.pic = RefPic::join(e.group, &e.pic, &other.pic)?;
                }
                frames.push(frame);
            }
            self.entries = frames;
        }
        Ok(())
    }

    pub(super) fn group_count(&self, fields: bool) -> usize {
        if !fields { return self.entries.len(); }
        self.entries.iter().enumerate().filter(|(i, e)|
            !self.entries[..*i].iter().any(|f| e.group == f.group)).count()
    }

    /// §8.2.4.2.4 orders frames and pairs by their lesser field count.
    /// §8.2.4.2.5 then alternates parity, skipping missing fields.
    pub(super) fn field_lists(sh: &SliceHeader, poc: i32, shorts: &[RefSlot], longs: &[RefSlot]) -> [Vec<RefSlot>; 2] {
        let mut short = shorts.to_vec();
        let mut lists = [Vec::new(), Vec::new()];
        if sh.kind == SliceKind::P {
            short.sort_by_key(|s| std::cmp::Reverse(s.num >> 1));
            alternate(&mut lists[0], &short, sh.bottom_field);
            alternate(&mut lists[0], longs, sh.bottom_field);
        } else {
            for (list, dst) in lists.iter_mut().enumerate() {
                short.sort_by_cached_key(|s| {
                    let order = shorts.iter().filter(|f| f.num >> 1 == s.num >> 1)
                        .fold(s.pic.poc, |p, f| p.min(f.pic.poc));
                    let future = order > poc;
                    (future != (list == 1), if future { i64::from(order) } else { -i64::from(order) })
                });
                alternate(dst, &short, sh.bottom_field);
                alternate(dst, longs, sh.bottom_field);
            }
        }
        lists
    }
}

fn alternate(out: &mut Vec<RefSlot>, refs: &[RefSlot], bottom: bool) {
    let mut same = refs.iter().filter(|r| r.pic.bottom_field == bottom);
    let mut opposite = refs.iter().filter(|r| r.pic.bottom_field != bottom);
    for _ in 0..refs.len().div_ceil(2) {
        out.extend(same.next().cloned());
        out.extend(opposite.next().cloned());
    }
    out.extend(same.cloned());
    out.extend(opposite.cloned());
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sps() -> Sps {
        // Main, 16x32 interlaced, 4-bit frame_num and POC, four references.
        crate::h264::parse_sps(&[77, 0, 30, 0xf2, 0xb2, 0x40]).unwrap()
    }

    pub(crate) fn header(frame_num: u32, bottom: Option<bool>, lsb: u32) -> SliceHeader {
        SliceHeader {
            field_pic: bottom.is_some(), bottom_field: bottom.unwrap_or(false),
            first_mb_in_slice: 0, slice_type: 0, slice_type_mod5: 0, kind: SliceKind::P, pps_id: 0,
            frame_num, nal_ref_idc: 1, is_idr: frame_num == 0 && lsb == 0, idr_pic_id: None,
            pic_order_cnt_lsb: lsb, delta_pic_order_cnt_bottom: 0, delta_pic_order_cnt: [0; 2],
            redundant_pic_cnt: 0, direct_spatial_mv_pred: true, num_ref_idx_active: [8, 8],
            ref_list_mods: [Vec::new(), Vec::new()], pwt: None, long_term_reference_flag: false,
            adaptive_marking: false, mmcos: Vec::new(), cabac_init_idc: 0, slice_qp_delta: 0,
            disable_deblocking_filter_idc: 0, slice_alpha_c0_offset_div2: 0, slice_beta_offset_div2: 0,
        }
    }

    fn store(state: &mut RefState, sps: &Sps, sh: SliceHeader, id: i32) -> R<Publisher> {
        let start = state.begin_picture(sps, &sh)?;
        let pool = Arc::new(Pool::new((16, if sh.field_pic { 16 } else { 32 }), false));
        let (pic, publisher) = RefPic::for_picture(id, &start, &sh, WHOLE, &pool)?;
        state.end_picture(sps, &sh, &start, Some(pic))?;
        Ok(publisher)
    }

    fn numbers(list: &[Option<RefSlot>]) -> Vec<i64> {
        list.iter().flatten().map(|slot| slot.num).collect()
    }

    #[test]
    fn field_numbering_and_sliding_window() -> R<()> {
        let mut s = sps();
        s.max_num_ref_frames = 1;
        let mut d = RefState::new();
        store(&mut d, &s, header(0, Some(false), 0), 0)?;
        assert!(d.begin_picture(&s, &header(0, Some(false), 1)).is_err());
        store(&mut d, &s, header(0, Some(true), 1), 1)?;
        assert!(d.begin_picture(&s, &header(0, Some(false), 2)).is_err());
        let mut current = header(1, Some(true), 2);
        let start = d.begin_picture(&s, &current)?;
        let lists = d.build_ref_lists(&s, &current, start.poc())?;
        assert_eq!(numbers(&lists[0]), [1, 0]);
        assert!(lists[0][0].as_ref().unwrap().pic.bottom_field);
        current.ref_list_mods[0].push(RefListMod::Sub(2));
        assert_eq!(numbers(&d.build_ref_lists(&s, &current, start.poc())?[0]), [0, 1]);
        store(&mut d, &s, current, 2)?;
        assert_eq!(d.entries.len(), 1);
        assert_eq!(d.entries[0].frame_num, 1);
        Ok(())
    }

    #[test]
    fn alternate_skips_unpaired_fields_and_orders_b_lists() -> R<()> {
        let s = sps();
        let mut d = RefState::new();
        store(&mut d, &s, header(0, Some(false), 0), 0)?;
        store(&mut d, &s, header(0, Some(true), 1), 1)?;
        store(&mut d, &s, header(1, Some(true), 6), 2)?;
        let mut sh = header(2, Some(false), 4);
        let start = d.begin_picture(&s, &sh)?;
        assert_eq!(numbers(&d.build_ref_lists(&s, &sh, start.poc())?[0]), [1, 2, 0]);
        sh.kind = SliceKind::B;
        let lists = d.build_ref_lists(&s, &sh, start.poc())?;
        assert_eq!(numbers(&lists[0]), [1, 0, 2]);
        assert_eq!(numbers(&lists[1]), [1, 2, 0]);
        Ok(())
    }

    #[test]
    fn long_term_field_numbers_and_single_field_removal() -> R<()> {
        let s = sps();
        let mut d = RefState::new();
        let mut first = header(0, Some(true), 0);
        first.long_term_reference_flag = true;
        store(&mut d, &s, first, 0)?;
        let mut second = header(0, Some(false), 1);
        second.adaptive_marking = true;
        second.mmcos.push(Mmco::CurrentToLong(0));
        store(&mut d, &s, second, 1)?;
        let mut next = header(1, Some(true), 2);
        let start = d.begin_picture(&s, &next)?;
        let lists = d.build_ref_lists(&s, &next, start.poc())?;
        assert_eq!(numbers(&lists[0]), [1, 0]);
        next.adaptive_marking = true;
        next.mmcos.push(Mmco::UnmarkLong(1));
        store(&mut d, &s, next, 2)?;
        let frame = header(2, None, 4);
        d.begin_picture(&s, &frame)?;
        assert!(numbers(&d.build_ref_lists(&s, &frame, 4)?[0]).is_empty());
        assert_eq!(d.entries.len(), 2);
        Ok(())
    }

    #[test]
    fn field_poc_types_and_mmco5() -> R<()> {
        let mut s = sps();
        let mut d = RefState::new();
        store(&mut d, &s, header(0, Some(false), 0), 0)?;
        s.pic_order_cnt_type = 1;
        s.offset_for_top_to_bottom_field = 3;
        let mut b = header(0, Some(true), 1);
        b.delta_pic_order_cnt = [-1, 0];
        assert_eq!(d.begin_picture(&s, &b)?.poc(), 2);
        s.pic_order_cnt_type = 2;
        assert_eq!(d.begin_picture(&s, &b)?.poc(), 0);
        s.pic_order_cnt_type = 0;
        let mut reset = header(1, Some(true), 7);
        reset.adaptive_marking = true;
        reset.mmcos.push(Mmco::ClearAll);
        store(&mut d, &s, reset, 1)?;
        assert_eq!(d.entries[0].pic.poc, 0);
        assert_eq!(d.begin_picture(&s, &header(0, Some(false), 15))?.poc(), -1);
        Ok(())
    }

    #[test]
    fn pair_is_woven_only_when_read() -> R<()> {
        let s = sps();
        let mut d = RefState::new();
        let top = store(&mut d, &s, header(0, Some(false), 0), 0)?;
        let bottom = store(&mut d, &s, header(0, Some(true), 1), 1)?;
        let frame = header(1, None, 2);
        d.begin_picture(&s, &frame)?;
        let list = d.build_ref_lists(&s, &frame, 2)?;
        let slot = list[0][0].as_ref().unwrap();
        assert_eq!(slot.pic.luma_h, 32);
        assert_eq!(slot.field(true)?.pic.poc, 1);
        for (publisher, value) in [(top, 17), (bottom, 53)] {
            let mut p = Picture::new(&publisher.pic.pool);
            p.luma.fill(value);
            p.cb.fill(value + 1);
            p.cr.fill(value + 2);
            publisher.finish(p);
        }
        for k in 0..3 {
            let plane = slot.pic.plane(k, 0)?;
            for (i, row) in plane.samples.chunks(plane.width).enumerate() {
                let expected = if i % 2 == 0 { 17 } else { 53 };
                assert!(row.iter().all(|&v| v == expected + k as Pixel));
            }
        }
        Ok(())
    }

    #[test]
    fn frame_to_fields_counts_rows_and_errors() -> R<()> {
        let s = sps();
        let mut d = RefState::new();
        let mut frame = header(0, None, 0);
        frame.delta_pic_order_cnt_bottom = 1;
        let publisher = store(&mut d, &s, frame, 0)?;
        let field = header(1, Some(false), 2);
        d.begin_picture(&s, &field)?;
        let list = d.build_ref_lists(&s, &field, 2)?;
        let top = &list[0][0].as_ref().unwrap().pic;
        let bottom = &list[0][1].as_ref().unwrap().pic;
        assert_eq!((top.poc, bottom.poc), (0, 1));
        assert_ne!(top.id, bottom.id);
        let mut p = Picture::new(&publisher.pic.pool);
        for (i, row) in p.luma.chunks_mut(16).enumerate() { row.fill(i as Pixel); }
        p.mbs[0].kind = MbKind::Inter;
        publisher.finish(p);
        assert_eq!(top.plane(0, 0)?.samples[16], 2);
        assert_eq!(bottom.plane(0, 0)?.samples[16], 3);
        assert!(top.mb(0, 0).is_err());
        Ok(())
    }
}
