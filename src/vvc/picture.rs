//! Tile boundaries, slice maps (§6.5) and picture parameters (§7.3.2.5).
use super::*;
use sequence::{read_ids,subsampling,window};

fn divisions(b: &mut Reader, n: u32, count: u32, limit: u32) -> R<Vec<u32>> {
    let mut at = 0;
    let mut edges = vec![0];
    let mut size = n;
    while at < n {
        let index = edges.len() as u32;
        check(index <= limit,"VVC partition count exceeds level")?;
        if index <= count { size = b.ue(n-at-1)?+1; }
        at = n.min(at+size);
        edges.push(at);
    }
    check(edges.len() > count as usize,"VVC partition sizes exceed extent")?;
    Ok(edges)
}

pub(super) struct Layout {
    pub cols: Vec<u32>, pub rows: Vec<u32>, pub stride: u32, pub height: u32,
    pub tile_filter: bool, pub slice_filter: bool, pub rect: bool,
    pub ids: Vec<u32>, pub slices: Vec<Vec<Vec<u32>>>,
}

impl Layout {
    pub fn count(&self) -> u32 { ((self.cols.len()-1)*(self.rows.len()-1)) as u32 }

    pub fn tile(&self, addr: u32) -> usize {
        let x = self.cols.partition_point(|&c| c <= addr%self.stride)-1;
        let y = self.rows.partition_point(|&r| r <= addr/self.stride)-1;
        y*(self.cols.len()-1)+x
    }

    pub fn raster(&self, start: u32, len: u32) -> Vec<u32> {
        let mut result = Vec::new();
        for t in start..start+len {
            let x = t as usize%(self.cols.len()-1);
            let y = t as usize/(self.cols.len()-1);
            self.add(&mut result,x,self.rows[y],self.rows[y+1]);
        }
        result
    }

    fn add(&self, out: &mut Vec<u32>, col: usize, top: u32, bottom: u32) {
        for y in top..bottom {
            let left = y*self.stride;
            out.extend(left+self.cols[col]..left+self.cols[col+1]);
        }
    }

    fn single(&mut self, s: &Sequence) -> R<()> {
        if s.sub.areas.len() == 1 {
            self.slices = vec![vec![self.raster(0,self.count())]];
            return Ok(());
        }
        for a in &s.sub.areas {
            let mut list = Vec::new();
            let x0 = self.cols.binary_search(&a.x).map_err(|_| bad("VVC subpicture begins inside tile column"))?;
            let x1 = self.cols.binary_search(&(a.x+a.w)).map_err(|_| bad("VVC subpicture ends inside tile column"))?;
            let y0 = self.rows.partition_point(|&r| r <= a.y)-1;
            let y1 = self.rows.partition_point(|&r| r < a.y+a.h);
            if a.y != self.rows[y0] || a.y+a.h != self.rows[y1] {
                check(x1 == x0+1 && y1 == y0+1,"VVC subpicture cuts multiple tiles")?;
            }
            for y in y0..y1 {
                for x in x0..x1 {
                    self.add(&mut list,x,self.rows[y].max(a.y),self.rows[y+1].min(a.y+a.h));
                }
            }
            self.slices.push(vec![list]);
        }
        Ok(())
    }

    // Eq. 21. A tile split into CTU rows advances the slice index
    // several times but advances the tile index only once.
    fn rectangles(&mut self, b: &mut Reader, s: &Sequence) -> R<u32> {
        let total = self.stride*self.height;
        let n = b.ue(total.min(s.limits.slices)-1)?+1;
        let delta = n > 2 && b.flag()?;
        let (cols,rows) = (self.cols.len()-1,self.rows.len()-1);
        let mut tile = 0;
        let mut height = 1;
        let mut seen = vec![false;total as usize];
        let mut i = 0;
        self.slices.resize_with(s.sub.areas.len(),Vec::new);
        while i < n {
            check(tile < cols*rows,"VVC slice starts after last tile")?;
            let (x,y) = (tile%cols,tile/cols);
            let last = i == n-1;
            let (right,down) = (cols-x,rows-y);
            let w = if last || right == 1 { right } else { b.ue(right as u32-1)? as usize+1 };
            if last || down == 1 { height = down; }
            else if delta || x == 0 { height = b.ue(down as u32-1)? as usize+1; }
            check(height <= down,"VVC slice taller than remaining tile rows")?;
            let h = self.rows[y+1]-self.rows[y];
            let explicit = if w == 1 && height == 1 && h > 1 && !last { b.ue(h-1)? } else { 0 };
            let parts = if explicit > 0 { divisions(b,h,explicit,n-i)? } else { vec![0,h] };
            for pair in parts.windows(2) {
                let mut list = Vec::new();
                if explicit > 0 { self.add(&mut list,x,self.rows[y]+pair[0],self.rows[y]+pair[1]); }
                else {
                    for r in y..y+height {
                        for c in x..x+w { self.add(&mut list,c,self.rows[r],self.rows[r+1]); }
                    }
                }
                let sub = if self.ids.len() == 1 { 0 } else {
                    s.sub.areas.iter().position(|a| a.contains(self.cols[x],self.rows[y]+pair[0]))
                        .ok_or_else(|| bad("VVC slice outside all subpictures"))?
                };
                for &addr in &list {
                    check(!std::mem::replace(&mut seen[addr as usize],true),"overlapping VVC slices")?;
                    check(self.ids.len() == 1 || s.sub.areas[sub].contains(addr%self.stride,addr/self.stride),
                        "VVC slice crosses subpicture boundary")?;
                }
                self.slices[sub].push(list);
                i += 1;
            }
            if i < n && delta {
                let step = b.se(-(tile as i32),(cols*rows-tile-1) as i32)?;
                check(step != 0,"zero VVC tile index delta")?;
                tile = (tile as i32+step) as usize;
            } else {
                tile += w;
                if tile.is_multiple_of(cols) { tile += (height-1)*cols; }
            }
        }
        check(!seen.contains(&false),"missing CTUs from VVC slices")?;
        Ok(n)
    }

    fn read(b: &mut Reader, s: &Sequence, w: u32, h: u32, split: bool, mixed: bool) -> R<Self> {
        let stride = w.div_ceil(1<<s.ctu);
        let height = h.div_ceil(1<<s.ctu);
        let n = s.sub.areas.len();
        check(split || n == 1 && !mixed,"VVC partition required by SPS or mixed NAL types")?;
        let explicit = b.flag()?;
        check(explicit == s.sub.ids.is_empty(),"inconsistent VVC subpicture id mapping")?;
        let ids = if explicit {
            if split { check(b.ue(65535)?+1 == n as u32,"VVC PPS subpicture count mismatch")?; }
            check(b.ue(15)?+1 == s.sub.bits,"VVC PPS subpicture id width mismatch")?;
            read_ids(b,s.sub.bits,n)?
        } else { s.sub.ids.clone() };
        let mut layout = Self { cols:vec![0,stride],rows:vec![0,height],stride,height,
            tile_filter:false,slice_filter:false,rect:true,ids,slices:Vec::new() };
        if split {
            check(b.u(2)?+5 == s.ctu,"VVC PPS CTU size differs from SPS")?;
            let (nx,ny) = (b.ue(stride-1)?+1,b.ue(height-1)?+1);
            layout.cols = divisions(b,stride,nx,s.limits.columns)?;
            layout.rows = divisions(b,height,ny,s.limits.tiles/(layout.cols.len() as u32-1))?;
            if layout.count() > 1 {
                layout.tile_filter = b.flag()?;
                layout.rect = b.flag()?;
                check(layout.rect || !mixed && s.sub.bits == 0,"VVC raster slices with subpicture syntax")?;
            }
        }
        let single = layout.rect && (!split || b.flag()?);
        let mut slices = 0;
        if single { layout.single(s)?; }
        else if layout.rect { slices = layout.rectangles(b,s)?; }
        layout.slice_filter = split && (!layout.rect || single || slices > 1) && b.flag()?;
        Ok(layout)
    }
}

#[derive(Clone,Copy,Default)]
pub(super) struct Deblock {
    pub off: bool, pub offsets: [[i32;2];3],
}

impl Deblock {
    pub fn read(b: &mut Reader, off: bool, chroma: bool) -> R<Self> {
        let mut offsets = [[0;2];3];
        if !off {
            for pair in offsets.iter_mut().take(if chroma { 3 } else { 1 }) {
                *pair = [b.se(-12,12)?*2,b.se(-12,12)?*2];
            }
            if !chroma { offsets = [offsets[0];3]; }
        }
        Ok(Self { off,offsets })
    }
}

pub(super) fn qp_offsets(b: &mut Reader, joint: bool) -> R<[i32;3]> {
    Ok([b.se(-12,12)?,b.se(-12,12)?,if joint { b.se(-12,12)? } else { 0 }])
}

#[derive(Default)]
pub(super) struct Controls {
    pub chroma: bool, pub qp: [i32;3], pub joint: bool, pub slice_offsets: bool,
    pub list: Vec<[i32;3]>, pub override_filter: bool, pub deblock: Deblock,
    pub dbf_ph: bool, pub rpl_ph: bool, pub sao_ph: bool, pub alf_ph: bool, pub wp_ph: bool, pub qp_ph: bool,
    pub ph_extension: bool, pub sh_extension: bool,
}

impl Controls {
    fn read(b: &mut Reader, s: &Sequence, split: bool, weighted: bool) -> R<Self> {
        let mut c = Self { chroma:b.flag()?,..Self::default() };
        if c.chroma {
            check(s.format != 0,"chroma offsets for monochrome VVC picture")?;
            c.qp = qp_offsets(b,false)?;
            c.joint = b.flag()?;
            if c.joint {
                check(s.tools.joint,"VVC joint chroma offset without joint coding")?;
                c.qp[2] = b.se(-12,12)?;
            }
            c.slice_offsets = b.flag()?;
            if b.flag()? {
                for _ in 0..=b.ue(5)? { c.list.push(qp_offsets(b,c.joint)?); }
            }
        }
        if b.flag()? {
            c.override_filter = b.flag()?;
            let off = b.flag()?;
            c.dbf_ph = split && c.override_filter && b.flag()?;
            c.deblock = Deblock::read(b,off,c.chroma)?;
        }
        if split {
            c.rpl_ph = b.flag()?;
            c.sao_ph = b.flag()?;
            c.alf_ph = b.flag()?;
            c.wp_ph = weighted && c.rpl_ph && b.flag()?;
            c.qp_ph = b.flag()?;
        }
        c.ph_extension = b.flag()?;
        c.sh_extension = b.flag()?;
        b.extension()?;
        Ok(c)
    }
}

pub(super) struct Picture {
    pub id: usize, pub sps: usize, pub mixed: bool,
    pub w: u32, pub h: u32, pub crop: [u32;4], pub scale: [i32;4],
    pub output: bool, pub layout: Layout, pub cabac: bool,
    pub active: [usize;2], pub rpl1: bool, pub wp: bool, pub bipred: bool,
    pub wrap: u32, pub qp: i32, pub delta: bool, pub control: Controls,
}

impl Picture {
    pub fn read(b: &mut Reader, sequences: &[Option<Sequence>;16]) -> R<Self> {
        let id = b.u(6)? as usize;
        let sps = b.u(4)? as usize;
        let s = sequences[sps].as_ref().ok_or_else(|| bad("missing VVC SPS for PPS"))?;
        let mixed = b.flag()?;
        let (w,h) = (b.ue(s.w)?,b.ue(s.h)?);
        let unit = 1 << s.min.max(3);
        check(w != 0 && h != 0 && w%unit == 0 && h%unit == 0,"invalid VVC picture dimensions")?;
        let same = (w,h) == (s.w,s.h);
        check(same || s.resize,"unexpected VVC resolution change")?;
        let crop = if b.flag()? {
            check(!same,"VVC crop restated in PPS")?;
            window(b,s.format,w,h)?
        } else if same { s.crop } else { [0;4] };
        let mut scale = crop.map(|x| x as i32);
        if b.flag()? {
            check(s.resample,"VVC scaling window without resampling")?;
            let (x,y) = subsampling(s.format);
            for (pair,(n,d)) in scale.chunks_exact_mut(2).zip([(w,x),(h,y)]) {
                let m = (n/d) as i32;
                let a = b.se(-15*m,m-1)?;
                let c = b.se(-15*m,m-1)?;
                check((-15*m..m).contains(&(a+c)),"invalid VVC scaling window")?;
                pair[0] = a*d as i32;
                pair[1] = c*d as i32;
            }
        }
        let output = b.flag()?;
        let split = !b.flag()?;
        let layout = Layout::read(b,s,w,h,split,mixed)?;
        let cabac = b.flag()?;
        let active = [b.ue(14)? as usize+1,b.ue(14)? as usize+1];
        let rpl1 = b.flag()?;
        let wp = b.flag()?;
        let bipred = b.flag()?;
        check((!wp || s.tools.wp) && (!bipred || s.tools.bipred),"VVC weighted prediction disabled by SPS")?;
        let wrap = if b.flag()? {
            let min = (1 << s.ctu)+(2 << s.min);
            check(s.tools.wrap && w >= min,"invalid VVC wraparound configuration")?;
            w-(b.ue((w-min)>>s.min)? << s.min)
        } else { 0 };
        let qp = 26+b.se(-26-6*(s.depth as i32-8),37)?;
        let delta = b.flag()?;
        let control = Controls::read(b,s,split,wp || bipred)?;
        Ok(Self { id,sps,mixed,w,h,crop,scale,output,layout,cabac,active,rpl1,wp,bipred,wrap,qp,delta,control })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_last_tile_and_partial_tile() {
        // Widths 1, 3, followed by two inferred widths 3 and 2.
        let mut b = Reader::new(&[0b10110000]);
        assert_eq!(divisions(&mut b,9,2,4).unwrap(),[0,1,4,7,9]);
        assert!(divisions(&mut Reader::new(&[0x80]),7,1,6).is_err());
        assert!(divisions(&mut Reader::new(&[0x60]),2,2,3).is_err());
    }

    #[test]
    fn tile_scan_is_not_picture_raster_order() {
        let layout = Layout { cols:vec![0,2,3],rows:vec![0,2,3],stride:3,height:3,
            tile_filter:false,slice_filter:false,rect:false,ids:vec![0],slices:Vec::new() };
        assert_eq!(layout.raster(0,4),[0,1,3,4,2,5,6,7,8]);
        assert_eq!(layout.raster(1,2),[2,5,6,7]);
        assert_eq!((0..9).map(|x| layout.tile(x)).collect::<Vec<_>>(),[0,0,1,0,0,1,2,2,3]);
    }

    #[test]
    fn deblock_chroma_inherits_both_offsets() {
        let d = Deblock::read(&mut Reader::new(&[0b01000101]),false,false).unwrap();
        assert_eq!(d.offsets,[[2,-4];3]);
    }
}
