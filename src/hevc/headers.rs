//! Parameter sets and slice segment headers (§7.3.2–7.3.7).

use super::*;

#[derive(Default, Clone, Copy)]
pub struct Limits {
    pub capacity: usize,
    pub reorder: usize,
    pub latency: Option<u64>,
}

fn sublayers(b: &mut Bits) -> R<u32> {
    let layers = b.u(3)?;
    require(layers < 7, "too many temporal sublayers")?;
    require(b.flag()? || layers != 0, "single sublayer without temporal nesting")?;
    Ok(layers)
}

fn tier_level(b: &mut Bits, layers: u32) -> R<u32> {
    b.skip(88)?;
    let level = b.u(8)?;
    let mut extra = 0;
    for _ in 0..layers {
        if b.flag()? { extra += 88; }
        if b.flag()? { extra += 8; }
    }
    if layers != 0 {
        require(b.u(2 * (8 - layers))? == 0, "reserved sublayer bits")?;
    }
    b.skip(extra)?;
    Ok(level)
}

fn ordering(b: &mut Bits, layers: u32) -> R<Limits> {
    let mut limits = Limits::default();
    for _ in (if b.flag()? { 0 } else { layers })..=layers {
        let size = b.ue(15)?;
        let reorder = b.ue(size)? as usize;
        let increase = b.ue(u32::MAX)?;
        require(size as usize + 1 >= limits.capacity && reorder >= limits.reorder, "decreasing sublayer limits")?;
        limits = Limits {
            capacity: size as usize + 1, reorder,
            latency: increase.checked_sub(1).map(|v| v as u64 + reorder as u64),
        };
    }
    Ok(limits)
}

fn timing(b: &mut Bits) -> R<()> {
    require(b.u(32)? != 0 && b.u(32)? != 0, "zero clock rate in timing information")?;
    if b.flag()? {
        b.ue(u32::MAX)?;
    }
    Ok(())
}

#[derive(Default)]
struct Hrd {
    nal: bool,
    vcl: bool,
    sub: bool,
}

impl Hrd {
    fn read(&mut self, b: &mut Bits, layers: u32, common: bool) -> R<()> {
        if common {
            self.nal = b.flag()?;
            self.vcl = b.flag()?;
            if self.nal || self.vcl {
                self.sub = b.flag()?;
                b.skip(if self.sub { 46 } else { 23 })?;
            }
        }
        for _ in 0..=layers {
            let fixed = b.flag()? || b.flag()?;
            if fixed { b.ue(2047)?; }
            let count = if !fixed && b.flag()? { 0 } else { b.ue(31)? };
            for present in [self.nal, self.vcl] {
                if present {
                    for _ in 0..=count {
                        b.ue(u32::MAX)?;
                        b.ue(u32::MAX)?;
                        if self.sub {
                            b.ue(u32::MAX)?;
                            b.ue(u32::MAX)?;
                        }
                        b.flag()?;
                    }
                }
            }
        }
        Ok(())
    }
}

pub struct Vps {
    pub layers: u32,
}

impl Vps {
    pub fn read(b: &mut Bits) -> R<(u32, Self)> {
        let id = b.u(4)?;
        let base = b.u(2)?;
        if base != 3 { return Err(unsupported("unsupported_extension", "HEVC external base layer")); }
        b.skip(6)?;
        let layers = sublayers(b)?;
        require(b.u(16)? == 65535, "wrong VPS reserved bits")?;
        tier_level(b, layers)?;
        ordering(b, layers)?;
        let max_id = b.u(6)?;
        let sets = b.ue(1023)?;
        b.skip(((max_id + 1) * sets) as usize)?;
        if b.flag()? {
            timing(b)?;
            let mut hrd = Hrd::default();
            for i in 0..b.ue(sets + 1)? {
                b.ue(sets)?;
                let common = i == 0 || b.flag()?;
                hrd.read(b, layers, common)?;
            }
        }
        // A base-layer decoder does not use the VPS extension.
        if !b.flag()? { b.end()?; }
        Ok((id, Self { layers }))
    }
}

fn vui(b: &mut Bits, layers: u32) -> R<(ColorInfo, Option<(u16, u16)>, bool)> {
    let mut color = ColorInfo::default();
    let mut aspect = None;
    if b.flag()? {
        let table = [(1,1), (12,11), (10,11), (16,11), (40,33), (24,11), (20,11), (32,11),
                     (80,33), (18,11), (15,11), (64,33), (160,99), (4,3), (3,2), (2,1)];
        aspect = match b.u(8)? {
            0 => None,
            255 => {
                let (w, h) = (b.u(16)? as u16, b.u(16)? as u16);
                (w != 0 && h != 0).then_some((w, h))
            }
            i @ 1..=16 => Some(table[i as usize - 1]),
            _ => return Err(invalid("reserved VUI aspect ratio")),
        };
    }
    if b.flag()? { b.flag()?; }
    if b.flag()? {
        b.skip(3)?;
        color.full_range = b.flag()?;
        if b.flag()? {
            color.colour_primaries = Some(b.u(8)? as u8);
            color.transfer_characteristics = Some(b.u(8)? as u8);
            color.matrix_coefficients = Some(b.u(8)? as u8);
        }
    }
    if b.flag()? {
        color.chroma_location = Some(b.ue(5)? as u8);
        b.ue(5)?;
    }
    b.skip(1)?;
    let is_fields = b.flag()?;
    b.skip(1)?;
    if b.flag()? {
        for _ in 0..4 { b.ue(u32::MAX)?; }
    }
    if b.flag()? {
        timing(b)?;
        if b.flag()? { Hrd::default().read(b, layers, true)?; }
    }
    if b.flag()? {
        b.skip(3)?;
        for max in [4095, 16, 16, 15, 15] { b.ue(max)?; }
    }
    Ok((color, aspect, is_fields))
}

// Negative deltas nearest first, followed by positive deltas nearest first.
pub type Short = Vec<(i32, bool)>;

fn short_term(b: &mut Bits, sets: &[Short], inline: bool) -> R<Short> {
    let mut refs = Vec::new();
    if !sets.is_empty() && b.flag()? {
        let back = if inline { b.ue(sets.len() as u32 - 1)? as usize } else { 0 };
        let sign = if b.flag()? { -1 } else { 1 };
        let delta = sign * (b.ue(32767)? as i32 + 1);
        let base = &sets[sets.len() - back - 1];
        for &(poc, _) in base.iter().chain([(0, false)].iter()) {
            let used = b.flag()?;
            if (used || b.flag()?) && poc + delta != 0 {
                refs.push((poc + delta, used));
            }
        }
        refs.sort_by_key(|&(v, _)| (v > 0, v.abs()));
        require(refs.len() <= 15, "too many predicted references")?;
    } else {
        let before = b.ue(15)?;
        let after = b.ue(15 - before)?;
        for (count, sign) in [(before, -1), (after, 1)] {
            let mut delta = 0;
            for _ in 0..count {
                delta += sign * (b.ue(32767)? as i32 + 1);
                refs.push((delta, b.flag()?));
            }
        }
    }
    Ok(refs)
}

#[derive(Default)]
pub struct RangeTools {
    pub rotate: bool,
    pub skip_context: bool,
    pub implicit: bool,
    pub explicit: bool,
    pub extended: bool,
    pub disable_smoothing: bool,
    pub precision: bool,
    pub rice: bool,
    pub align: bool,
}

pub struct Pcm {
    pub depths: [u32; 2],
    pub min: usize,
    pub max: usize,
    pub unfiltered: bool,
}

// Table A.8. Level 8.5 has no normative bounds. Apply the largest
// supported picture dimensions as an implementation limit there.
#[derive(Clone, Copy)]
pub struct Level {
    pub samples: u32,
    pub segments: usize,
    pub columns: usize,
    pub rows: usize,
}

impl Level {
    fn read(id: u32) -> R<Self> {
        let (samples, segments, columns, rows) = match id {
            30 => (36864,16,1,1),
            60 => (122880,16,1,1),
            63 => (245760,20,1,1),
            90 => (552960,30,2,2),
            93 => (983040,40,3,3),
            120 | 123 => (2228224,75,5,5),
            150 | 153 | 156 => (8912896,200,10,11),
            180 | 183 | 186 => (35651584,600,20,22),
            189 => (80216064,600,20,22),
            210 | 213 | 216 | 255 => (142606336,1800,40,44),
            _ => return Err(invalid(&format!("invalid HEVC level {id}"))),
        };
        Ok(Self { samples, segments, columns, rows })
    }

    fn capacity(self, size: u32) -> usize {
        // A-2 for profiles without current-picture referencing.
        if size <= self.samples/4 { 16 }
        else if size <= self.samples/2 { 12 }
        else if size <= 3*self.samples/4 { 8 }
        else { 6 }
    }
}

pub struct Sps {
    pub level: Level,
    pub min_cb: usize,
    pub min_tb: usize,
    pub max_tb: usize,
    pub hierarchy: [usize; 2],
    pub scaling: Option<transform::Scaling>,
    pub amp: bool,
    pub pcm: Option<Pcm>,
    pub strong: bool,
    pub range: RangeTools,
    pub vps: u32,
    pub layers: u32,
    pub format: u32,
    pub separate: bool,
    pub width: u32,
    pub height: u32,
    pub crop: [u32; 4],
    pub depths: [u32; 2],
    pub poc_bits: u32,
    pub limits: Limits,
    pub ctb: u32,
    pub sao: bool,
    pub short: Vec<Short>,
    pub long: Option<Vec<(u32, bool)>>,
    pub temporal: bool,
    pub color: ColorInfo,
    pub aspect: Option<(u16, u16)>,
    /// Each picture is a field (`field_seq_flag`).
    pub is_fields: bool,
}

impl Sps {
    pub fn subsampling(&self, plane: usize) -> (usize, usize) {
        if plane == 0 { return (1, 1); }
        match self.format { 1 => (2, 2), 2 => (2, 1), _ => (1, 1) }
    }

    pub fn grid(&self) -> (u32, u32) {
        (self.width.div_ceil(self.ctb), self.height.div_ceil(self.ctb))
    }

    pub fn read(b: &mut Bits) -> R<(u32, Self)> {
        let vps = b.u(4)?;
        let layers = sublayers(b)?;
        let level = tier_level(b, layers)?;
        let id = b.ue(15)?;
        let format = b.ue(3)?;
        let separate = format == 3 && b.flag()?;
        let width = b.ue(33776)?;
        let height = b.ue(33776)?;
        let level = Level::read(level)?;
        let max = level.samples;
        require(width * height <= max && width * width <= 8 * max && height * height <= 8 * max,
                "HEVC dimensions exceed level")?;
        let mut crop = [0; 4];
        if b.flag()? {
            let sx = if matches!(format, 1 | 2) { 2 } else { 1 };
            let sy = if format == 1 { 2 } else { 1 };
            crop = [b.ue(width)? * sx, b.ue(width)? * sx, b.ue(height)? * sy, b.ue(height)? * sy];
        }
        require(crop[0] + crop[1] < width && crop[2] + crop[3] < height, "empty HEVC conformance window")?;
        let depths = [8 + b.ue(8)?, 8 + b.ue(8)?];
        let poc_bits = 4 + b.ue(12)?;
        let limits = ordering(b, layers)?;
        require(limits.capacity <= level.capacity(width * height), "HEVC DPB exceeds level")?;
        let min = 3 + b.ue(3)?;
        let log = min + b.ue(6 - min)?;
        require(log >= 4 && width % (1 << min) == 0 && height % (1 << min) == 0, "invalid SPS coding block grid")?;
        let ctb = 1 << log;
        let min_tb = 2 + b.ue(min - 3)?;
        require(min_tb <= 5, "invalid SPS minimum transform size")?;
        let max_tb = min_tb + b.ue(5.min(log) - min_tb)?;
        let hierarchy = [b.ue(log - min_tb)? as usize, b.ue(log - min_tb)? as usize];
        let scaling = if b.flag()? {
            let present = b.flag()?;
            Some(transform::Scaling::read(b, present)?)
        } else { None };
        let amp = b.flag()?;
        let sao = b.flag()?;
        let pcm = if b.flag()? {
            let bits = [1 + b.u(4)?, 1 + b.u(4)?];
            require(bits[0] <= depths[0] && (format == 0 || bits[1] <= depths[1]), "PCM depth exceeds SPS depth")?;
            let small = 3 + b.ue(2)?;
            let large = small + b.ue(5 - small)?;
            require(large <= log, "PCM size exceeds CTB")?;
            Some(Pcm { depths: bits, min: 1 << small, max: 1 << large, unfiltered: b.flag()? })
        } else { None };
        let mut short = Vec::new();
        for _ in 0..b.ue(64)? {
            let set = short_term(b, &short, false)?;
            short.push(set);
        }
        let long = if b.flag()? {
            let mut entries = Vec::new();
            for _ in 0..b.ue(32)? {
                entries.push((b.u(poc_bits)?, b.flag()?));
            }
            Some(entries)
        } else { None };
        let temporal = b.flag()?;
        let strong = b.flag()?;
        let mut tools = RangeTools::default();
        let (color, aspect, is_fields) = if b.flag()? { vui(b, layers)? } else { Default::default() };
        if b.flag()? {
            let range = b.flag()?;
            if b.u(3)? != 0 { return Err(unsupported("unsupported_extension", "HEVC SPS extension")); }
            let extension = b.u(4)? != 0;
            if range {
                tools = RangeTools {
                    rotate: b.flag()?, skip_context: b.flag()?, implicit: b.flag()?, explicit: b.flag()?,
                    extended: b.flag()?, disable_smoothing: b.flag()?, precision: b.flag()?,
                    rice: b.flag()?, align: b.flag()?,
                };
            }
            if extension { b.extension()?; }
        }
        b.end()?;
        Ok((id, Self { level, min_cb: 1 << min, min_tb: 1 << min_tb, max_tb: 1 << max_tb,
            hierarchy, scaling, amp, pcm, strong, range: tools, vps, layers, format, separate, width, height, crop, depths, poc_bits,
            limits, ctb, sao, short, long, temporal, color, aspect, is_fields }))
    }
}

#[derive(Clone, Copy, Default)]
pub struct Filter {
    pub off: bool,
    pub beta: i32,
    pub tc: i32,
}

impl Filter {
    fn read(b: &mut Bits) -> R<Self> {
        if b.flag()? {
            Ok(Self { off: true, ..Self::default() })
        } else {
            Ok(Self { off: false, beta: 2 * b.se(-6, 6)?, tc: 2 * b.se(-6, 6)? })
        }
    }
}

#[derive(Default)]
pub struct Pps {
    pub sign_hiding: bool,
    pub constrained: bool,
    pub transform_skip: usize,
    pub delta_depth: Option<u32>,
    pub bypass: bool,
    pub scaling: Option<transform::Scaling>,
    pub cross: bool,
    pub offset_depth: u32,
    pub offset_table: Vec<[i32; 2]>,
    pub sao_scale: [u32; 2],
    pub sps: u32,
    dependent: bool,
    output: bool,
    extra: usize,
    cabac_init: bool,
    refs: [u32; 2],
    qp: i32,
    pub offsets: [i32; 2],
    chroma_qp: bool,
    weights: [bool; 2],
    pub tiles: bool,
    pub tile_counts: [usize; 2],
    pub tile_sizes: [Vec<usize>; 2],
    pub across_tiles: bool,
    pub sync: bool,
    across: bool,
    override_filter: bool,
    filter: Filter,
    lists: bool,
    pub parallel: usize,
    extension: bool,
    offset_list: bool,
}

impl Pps {
    pub fn read(b: &mut Bits) -> R<(u32, Self)> {
        let id = b.ue(63)?;
        let mut p = Self {
            sps: b.ue(15)?, dependent: b.flag()?, output: b.flag()?, extra: b.u(3)? as usize,
            ..Self::default()
        };
        p.sign_hiding = b.flag()?;
        p.cabac_init = b.flag()?;
        p.refs = [1 + b.ue(14)?, 1 + b.ue(14)?];
        p.qp = 26 + b.se(-74, 25)?;
        p.constrained = b.flag()?;
        if b.flag()? { p.transform_skip = 4; }
        if b.flag()? { p.delta_depth = Some(b.ue(3)?); }
        p.offsets = [b.se(-12, 12)?, b.se(-12, 12)?];
        p.chroma_qp = b.flag()?;
        p.weights[1] = b.flag()?;
        p.weights[0] = b.flag()?;
        p.bypass = b.flag()?;
        p.tiles = b.flag()?;
        p.sync = b.flag()?;
        if p.tiles {
            let cols = b.ue(39)?;
            let rows = b.ue(43)?;
            p.tile_counts = [cols as usize + 1, rows as usize + 1];
            if !b.flag()? {
                for (sizes, count) in p.tile_sizes.iter_mut().zip(p.tile_counts) {
                    for _ in 1..count { sizes.push(b.ue(2111)? as usize + 1); }
                }
            }
            p.across_tiles = b.flag()?;
        }
        p.across = b.flag()?;
        if b.flag()? {
            p.override_filter = b.flag()?;
            p.filter = Filter::read(b)?;
        }
        if b.flag()? { p.scaling = Some(transform::Scaling::read(b, true)?); }
        p.lists = b.flag()?;
        p.parallel = 2 + b.ue(4)? as usize;
        p.extension = b.flag()?;
        if b.flag()? {
            let range = b.flag()?;
            if b.u(3)? != 0 { return Err(unsupported("unsupported_extension", "HEVC PPS extension")); }
            let extension = b.u(4)? != 0;
            if range {
                if p.transform_skip != 0 { p.transform_skip <<= b.ue(3)?; }
                p.cross = b.flag()?;
                p.offset_list = b.flag()?;
                if p.offset_list {
                    p.offset_depth = b.ue(3)?;
                    for _ in 0..=b.ue(5)? {
                        p.offset_table.push([b.se(-12, 12)?, b.se(-12, 12)?]);
                    }
                }
                p.sao_scale = [b.ue(6)?, b.ue(6)?];
            }
            if extension { b.extension()?; }
        }
        b.end()?;
        Ok((id, p))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Long {
    pub lsb: u32,
    pub used: bool,
    pub cycle: Option<i64>,
}

#[derive(Default, Clone)]
pub struct Slice {
    pub offsets: [i32; 2],
    pub cu_offsets: bool,
    pub across: bool,
    pub init: usize,
    pub starts: Vec<usize>,
    pub discard: bool,
    pub address: usize,
    pub dependent: bool,
    pub output: bool,
    pub lsb: u32,
    pub short: Short,
    pub lists: [Vec<usize>; 2],
    pub weights: [Vec<[Weight; 3]>; 2],
    pub collocated: Option<(usize, usize)>,
    pub zero_l1: bool,
    pub merge_count: usize,
    pub long: Vec<Long>,
    pub kind: u32,
    pub sao: [bool; 2],
    pub qp: i32,
    pub filter: Filter,
}

#[derive(Clone, Copy, Default)]
pub struct Weight {
    pub denom: u32,
    pub factor: i32,
    pub offset: i32,
}

impl Slice {
    fn weights(&mut self, b: &mut Bits, s: &Sps, chroma: bool, counts: &[u32]) -> R<()> {
        let y = b.ue(7)? as i32;
        let c = if chroma { y + b.se(-y, 7 - y)? } else { 0 };
        let mut flags = 0;
        for (list, &count) in counts.iter().enumerate() {
            let luma = b.u(count)?;
            let colour = if chroma { b.u(count)? } else { 0 };
            flags += luma.count_ones() + 2 * colour.count_ones();
            require(flags <= 24, "too many signalled prediction weights")?;
            for i in (0..count).rev() {
                let mut weights = [Weight::default(); 3];
                for (plane, w) in weights.iter_mut().enumerate() {
                    let channel = (plane != 0) as usize;
                    w.denom = [y, c][channel] as u32;
                    w.factor = 1 << w.denom;
                    if [luma, colour][channel] & (1 << i) == 0 { continue; }
                    w.factor += b.se(-128, 127)?;
                    let depth = s.depths[channel];
                    let shift = if s.range.precision { 0 } else { depth - 8 };
                    let half = 1 << (depth - shift - 1);
                    w.offset = if plane == 0 {
                        b.se(-half, half - 1)?
                    } else {
                        let delta = b.se(-4*half, 4*half - 1)?;
                        (half + delta - ((half * w.factor) >> w.denom)).clamp(-half, half - 1)
                    } << shift;
                }
                self.weights[list].push(weights);
            }
        }
        Ok(())
    }

    fn rps(&mut self, b: &mut Bits, s: &Sps) -> R<()> {
        self.lsb = b.u(s.poc_bits)?;
        self.short = if b.flag()? {
            s.short[b.index(s.short.len())?].clone()
        } else {
            short_term(b, &s.short, true)?
        };
        if let Some(table) = &s.long {
            let count = if table.is_empty() { 0 } else { b.ue(table.len() as u32)? };
            let n = b.ue(16)?;
            require(count + n + (self.short.len() as u32) < s.limits.capacity as u32, "RPS exceeds DPB")?;
            let mut cycle = 0;
            for i in 0..count + n {
                let (lsb, used) = if i < count {
                    table[b.index(table.len())?]
                } else {
                    (b.u(s.poc_bits)?, b.flag()?)
                };
                if i == count { cycle = 0; }
                let present = b.flag()?;
                if present { cycle += b.ue(1 << (32 - s.poc_bits))? as i64; }
                self.long.push(Long { lsb, used, cycle: present.then_some(cycle) });
            }
        }
        Ok(())
    }

    fn independent(&mut self, b: &mut Bits, nal: Nal, p: &Pps, s: &Sps) -> R<()> {
        b.skip(p.extra)?;
        self.kind = b.ue(2)?;
        self.init = 2 - self.kind as usize;
        require(!nal.irap() || self.kind == 2, "inter slice in base-layer IRAP")?;
        self.output = !p.output || b.flag()?;
        if s.separate { require(b.u(2)? < 3, "invalid colour plane")?; }
        let temporal = if matches!(nal.kind, 19 | 20) {
            false
        } else {
            self.rps(b, s)?;
            s.temporal && b.flag()?
        };
        require(self.short.len() + self.long.len() < s.limits.capacity, "reference set exceeds DPB")?;
        let chroma = s.format != 0 && !s.separate;
        if s.sao {
            self.sao = [b.flag()?, chroma && b.flag()?];
        }
        if self.kind < 2 {
            let lists = 2 - self.kind as usize;
            let mut refs = p.refs;
            if b.flag()? {
                for n in &mut refs[..lists] { *n = 1 + b.ue(14)?; }
            }
            let total = self.short.iter().filter(|r| r.1).count() + self.long.iter().filter(|r| r.used).count();
            require(total > 0, "inter slice without a current reference")?;
            for (list, &n) in refs[..lists].iter().enumerate() {
                let modified = p.lists && total > 1 && b.flag()?;
                for i in 0..n {
                    self.lists[list].push(if modified { b.index(total)? } else { i as usize % total });
                }
            }
            self.zero_l1 = lists == 2 && b.flag()?;
            if p.cabac_init && b.flag()? { self.init = 3 - self.init; }
            if temporal {
                let list = (lists == 2 && !b.flag()?) as usize;
                let index = if refs[list] > 1 { b.ue(refs[list] - 1)? } else { 0 };
                self.collocated = Some((list, index as usize));
            }
            if p.weights[self.kind as usize] { self.weights(b, s, chroma, &refs[..lists])?; }
            self.merge_count = 5 - b.ue(4)? as usize;
        }
        self.qp = p.qp + b.se(-99, 99)?;
        require((-(s.depths[0] as i32 - 8) * 6..=51).contains(&self.qp), "slice QP outside range")?;
        self.offsets = p.offsets;
        if p.chroma_qp {
            for offset in &mut self.offsets {
                *offset += b.se(-12, 12)?;
                require(offset.abs() <= 12, "slice chroma QP offset outside range")?;
            }
        }
        self.cu_offsets = p.offset_list && b.flag()?;
        self.filter = if p.override_filter && b.flag()? { Filter::read(b)? } else { p.filter };
        self.across = p.across && (!(self.sao.contains(&true) || !self.filter.off) || b.flag()?);
        Ok(())
    }

    pub fn read(b: &mut Bits, nal: Nal, discard: bool, p: &Pps, s: &Sps, previous: Option<&Slice>) -> R<Self> {
        let (w, h) = s.grid();
        let dependent = previous.is_some() && p.dependent && b.flag()?;
        let address = if previous.is_some() {
            let address = b.index((w * h) as usize)?;
            require(address != 0, "second segment at CTB zero")?;
            address
        } else { 0 };
        let mut slice = if let Some(prev) = previous.filter(|_| dependent) {
            prev.clone()
        } else {
            let mut slice = Slice { discard, ..Self::default() };
            slice.independent(b, nal, p, s)?;
            slice
        };
        slice.dependent = dependent;
        slice.address = address;
        slice.starts.clear();
        if p.tiles || p.sync {
            let [cols,rows] = if p.tiles { p.tile_counts } else { [1,1] };
            require(cols <= s.level.columns && rows <= s.level.rows &&
                cols <= w as usize && rows <= h as usize, "tile grid exceeds level or picture")?;
            let subsets = cols * if p.sync { h as usize } else { rows };
            let count = b.ue(subsets as u32 - 1)?;
            if count != 0 {
                let bits = 1 + b.ue(31)?;
                require(count as usize <= b.0.remaining() / bits as usize, "truncated entry point table")?;
                let mut bytes = 0u64;
                for _ in 0..count {
                    bytes += b.u(bits)? as u64 + 1;
                    slice.starts.push(usize::try_from(bytes).map_err(|_| invalid("HEVC entry point overflow"))?);
                }
            }
        }
        if p.extension {
            let len = b.ue(256)?;
            b.skip(len as usize * 8)?;
        }
        b.align()?;
        require(b.0.remaining() >= 9, "missing slice data")?;
        Ok(slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpb_level_thresholds() {
        let level = Level::read(30).unwrap();
        for (size,count) in [(9216,16),(9217,12),(18432,12),(18433,8),(27648,8),(27649,6)] {
            assert_eq!(level.capacity(size),count);
        }
        assert!(Level::read(31).is_err());
    }

    #[test]
    fn predicted_set_crosses_zero_and_retains_unused_entries() {
        // Predict from [-3, -5, 1] with delta +3. Remove the zero, keep
        // -2 as a following reference, then sort 3 before 4.
        let mut bits = Bits::new(&[0b10011101, 0b11000000]).unwrap();
        let sets = [vec![(-3, true), (-5, true), (1, true)]];
        assert_eq!(short_term(&mut bits, &sets, false).unwrap(), [(-2, false), (3, true), (4, true)]);
    }
}
