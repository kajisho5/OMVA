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
    pub tc_chroma: [u8; CHROMA_BLOCKS],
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
            tc_chroma: [0; CHROMA_BLOCKS],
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
    pub luma: Vec<Pixel>,
    pub cb: Vec<Pixel>,
    pub cr: Vec<Pixel>,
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
            let (sx, sy) = pool.layout.steps();
            let chroma_len = if pool.only_luma { 0 } else { luma_w / sx * (luma_h / sy) };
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
        self.slice_qp = 26 + self.pps.pic_init_qp_minus26 + sh.slice_qp_delta;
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

impl<'a> Sequence<'a> {
    fn new(codec: &str, config: &'a Config, only_luma: bool, timescale: u32, deadline_ms: Option<u64>) -> R<Self> {
        let start = Instant::now();
        check_request(codec, config, false, timescale, deadline_ms)?;
        let (sps_map, pps_map) = parameter_sets(config)?;
        let (caps, refstate) = (capabilities(), dpb::RefState::new());
        Ok(Sequence { config, deadline_ms, start, caps, sps_map, pps_map, refstate, only_luma, pool: None, next_unit: 0, next: 0 })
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
        let mut component = 0;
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
            if pps.num_slice_groups_minus1 > 0 && !(sps.separate_colour_plane_flag && sps.frame_mbs_only_flag && pps.group_runs[0] != 0) {
                return Err(crate::unsupported("unsupported_element", "H.264 FMO in PPS (num_slice_groups_minus1 > 0)"));
            }
            let mut br = BitReader::new(&data);
            if sps.separate_colour_plane_flag {
                let mut prefix = BitReader::new(&data);
                component = plane_id(&mut prefix)?;
            }
            let header = parse_slice_header(&mut br, sps, pps, nal_type_of(nal)?, nal_ref_idc_of(nal))?;
            let position = br.pos_bits();
            let display = sps.display_size();
            if display.0 == 0 || display.1 == 0 {
                return Err(invalid_bitstream("SPS crop leaves no display samples"));
            }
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
            let mut pps = pps.clone();
            if component != 0 {
                let lists = resolve_scaling_lists(sps, &pps);
                pps.pic_scaling_matrix_present = true;
                for i in 0..2 {
                    pps.scaling_4x4_present[i * 3] = true;
                    pps.scaling_4x4[i * 3] = lists.l4[component + 3 * i];
                    pps.scaling_8x8_present[i] = true;
                    pps.scaling_8x8[i] = lists.l8[2 * component + i];
                }
            }
            slices.push(Slice { data, position, header, end_mb: 0, pps, ref_lists });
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
        let groups = slices[0].pps.num_slice_groups_minus1 > 0;
        let slices_group_runs = slices[0].pps.group_runs;
        for slice in slices.iter_mut().rev() {
            if groups != (slice.pps.num_slice_groups_minus1 > 0) || slice.pps.group_runs != slices_group_runs {
                return Err(invalid_bitstream("slice group map changes within one picture"));
            }
            if groups { slice.end_mb = end_mb; continue; }
            let start_mb = slice.header.first_mb_in_slice as usize;
            if start_mb >= end_mb {
                return Err(invalid_bitstream("slice macroblock range out of bounds"));
            }
            slice.end_mb = std::mem::replace(&mut end_mb, start_mb);
        }
        let layout = Layout::of(&sps);
        if !slices[0].header.is_idr && self.pool.as_ref().is_some_and(|pool| pool.layout != layout || pool.size.0 != size.0) {
            return Err(invalid_bitstream("coded format changed without IDR"));
        }
        let pool = match self.pool.take().filter(|pool| pool.size == size && pool.layout == layout) {
            Some(pool) => pool,
            None => Arc::new(dpb::Pool::with_layout(size, self.only_luma || sps.chroma_array_type() == 0, layout)),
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
        let groups = if dec.pps.num_slice_groups_minus1 > 0 {
            Some(interleaved_groups(&slices, dec.pic.mbs.len())?)
        } else { None };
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
            else if let Some(order) = &groups {
                decode_slice::<true>(&mut dec, &mut br, 0, order[idx].len(), &order[idx])?;
            } else { decode_slice::<false>(&mut dec, &mut br, first_mb, end_mb, &[])?; }
        }
        if groups.is_some() {
            // A slice may return to a row above the one most recently
            // completed. Filter only after the whole picture is present.
            for row in 0..dec.pic.height_mbs as usize { deblock::deblock_row(&mut dec, row)?; }
        } else if mbaff { fields::finish(&mut dec)?; } else { dec.end_picture()?; }

        let Decoder { sps, pic, publisher, .. } = dec;
        let (width, height) = sps.display_size();
        let height = height >> field as u32;
        let mut crop = CropRect::of(&sps, pic.luma_w, width, height);
        crop.top >>= field as usize;
        let samples = match publisher {
            Some(publisher) => publisher.finish(pic),
            None => dpb::Samples::Own(pic),
        };
        let frame = DecodedFrame::empty(&sps, width, height, source_index, pts, random_access, is_interlaced);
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
fn store_pcm(dec: &mut Decoder, mb_addr: usize, samples: &[Pixel], qp: i32) {
    let (x, y) = dec.mb_xy(mb_addr);
    let (x, y, stride) = (x as usize, y as usize, dec.pic.luma_w);
    let (luma, chroma) = samples.split_at(256);
    for (r, row) in luma.chunks_exact(16).enumerate() {
        let at = (y * 16 + r) * stride + x * 16;
        dec.pic.luma[at..at + 16].copy_from_slice(row);
    }
    let planes = [&mut dec.pic.cb, &mut dec.pic.cr].into_iter().filter(|plane| !plane.is_empty());
    let (sx, sy) = dec.pic.pool.layout.steps();
    let (w, h) = (16 / sx, 16 / sy);
    for (plane, samples) in planes.zip(chroma.chunks_exact(w * h)) {
        for (r, row) in samples.chunks_exact(w).enumerate() {
            let at = (y * h + r) * (stride / sx) + x * w;
            plane[at..at + w].copy_from_slice(row);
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
        tc_chroma: [16; CHROMA_BLOCKS],
        tc_chroma_dc: [(w * h / 16) as u8; 2],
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
fn decode_slice<const MAPPED: bool>(dec: &mut Decoder, br: &mut BitReader, start_mb: usize, end_mb: usize, order: &[usize]) -> R<()> {
    let address = |i: usize| if MAPPED { order[i] } else { i };
    let finish = |dec: &mut Decoder, mb: usize| {
        if MAPPED {
            dec.slice_qp = dec.pic.mbs[mb].qp;
            Ok(())
        } else { self::end_mb(dec, mb) }
    };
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
        for i in start_mb..end_mb {
            let mb_addr = address(i);
            begin(dec, mb_addr)?;
            // In P and B slices mb_skip_flag precedes every macroblock.
            if dec.slice_kind != SliceKind::I && cabac::decode_skip_flag(dec, &mut engine, mb_addr) {
                decode_skip_mb(dec, mb_addr)?;
            } else {
                cabac::decode_mb_cabac(dec, &mut engine, mb_addr, &mut coeffs)?;
                pred::reconstruct_mb(dec, mb_addr, &mut coeffs)?;
            }
            finish(dec, mb_addr)?;
            // end_of_slice_flag follows every macroblock, skipped or not.
            if engine.decode_terminate() != (i + 1 == end_mb) {
                return Err(invalid_bitstream(SLICE_END));
            }
        }
        return Ok(());
    }
    let mut i = start_mb;
    while i < end_mb {
        if dec.slice_kind != SliceKind::I {
            // In P and B slices mb_skip_run precedes every coded macroblock.
            let run = br.ue()? as usize;
            if run > end_mb - i {
                return Err(invalid_bitstream("mb_skip_run exceeds the slice"));
            }
            for _ in 0..run {
                let mb_addr = address(i);
                begin(dec, mb_addr)?;
                decode_skip_mb(dec, mb_addr)?;
                finish(dec, mb_addr)?;
                i += 1;
            }
            if i == end_mb {
                break;
            }
            if !more_rbsp_data(br) {
                return Err(invalid_bitstream("slice data ends before its last macroblock"));
            }
        }
        let mb_addr = address(i);
        begin(dec, mb_addr)?;
        cavlc::decode_mb_cavlc(dec, br, mb_addr, &mut coeffs)?;
        pred::reconstruct_mb(dec, mb_addr, &mut coeffs)?;
        finish(dec, mb_addr)?;
        i += 1;
    }
    if more_rbsp_data(br) {
        return Err(invalid_bitstream(SLICE_END));
    }
    Ok(())
}

// Interleaved map units (§8.2.2.1) for independently coded progressive
// planes. A new slice replaces the current owner of its group. Visiting
// addresses once in raster order produces NextMbAddress for every slice.
fn interleaved_groups(slices: &[Slice], count: usize) -> R<Vec<Vec<usize>>> {
    let mut first = vec![None; count];
    for (i, s) in slices.iter().enumerate() {
        let at = first.get_mut(s.header.first_mb_in_slice as usize)
            .ok_or_else(|| invalid_bitstream("slice starts outside picture"))?;
        if at.replace(i).is_some() { return Err(invalid_bitstream("duplicate slice start")); }
    }
    let mut order = vec![Vec::new(); slices.len()];
    let mut owners = [None; 8];
    let pps = &slices[0].pps;
    let runs = &pps.group_runs[..=pps.num_slice_groups_minus1 as usize];
    if runs.iter().any(|&n| n == 0 || n as usize > count) { return Err(invalid_bitstream("invalid slice group run length")); }
    let mut group = 0;
    let mut left = runs[0];
    for (mb, start) in first.into_iter().enumerate() {
        if start.is_some() { owners[group] = start; }
        let i = owners[group].ok_or_else(|| invalid_bitstream("slice group has no first slice"))?;
        order[i].push(mb);
        left -= 1;
        if left == 0 {
            group = (group + 1) % runs.len();
            left = runs[group];
        }
    }
    Ok(order)
}
