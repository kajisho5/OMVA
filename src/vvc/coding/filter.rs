//! CTU filter selection, §§7.3.11.2–3, 9.3.4.2.2.
use super::*;

impl Coding<'_,'_> {
    pub(super) fn filters(&mut self) -> R<Ctb> {
        let stride = self.p.layout.stride as usize;
        let left = (self.addr%stride > 0 && self.available(self.addr-1)).then(|| self.canvas.units[self.addr-1]);
        let up = (self.addr >= stride && self.available(self.addr-stride)).then(|| self.canvas.units[self.addr-stride]);
        let mut ctb = Ctb { slice:self.slice,tile:self.tile,..Ctb::default() };
        if self.sh.sao != [false;2] {
            if left.is_some() && self.c.bin(57,0)? { ctb.sao = left.unwrap().sao; }
            else if up.is_some() && self.c.bin(57,0)? { ctb.sao = up.unwrap().sao; }
            else {
                let bits = self.s.depth.min(10);
                for k in 0..if self.s.format == 0 { 1 } else { 3 } {
                    if !self.sh.sao[k.min(1)] { continue; }
                    let kind = if k == 2 { ctb.sao[1].kind }
                        else if self.c.bin(58,0)? { 1+self.c.bypass()? as u32 } else { 0 };
                    if kind == 0 { continue; }
                    let mut offset = [0;4];
                    for x in &mut offset {
                        *x = (self.c.unary((1<<(bits-5))-1)? << (self.s.depth-bits)) as i32;
                    }
                    let class = if kind == 1 {
                        for x in &mut offset { if *x != 0 && self.c.bypass()? { *x = -*x; } }
                        self.c.bits(5)?
                    } else {
                        offset[2] *= -1;
                        offset[3] *= -1;
                        if k == 2 { ctb.sao[1].class } else { self.c.bits(2)? }
                    };
                    ctb.sao[k] = Sao { kind,class,offset };
                }
            }
        }
        let a = &self.sh.alf;
        if a.enabled {
            for k in 0..3 {
                if k > 0 && a.chroma[k-1].is_none() { continue; }
                let ctx = 3*k+left.is_some_and(|v| v.alf[k].is_some()) as usize
                    +up.is_some_and(|v| v.alf[k].is_some()) as usize;
                if !self.c.bin(52,ctx)? { continue; }
                let index = if k == 0 {
                    if !a.luma.is_empty() && self.c.bin(53,0)? {
                        let id = a.luma[self.c.truncated(a.luma.len() as u32)? as usize];
                        check(!self.aps.filter(id)?.luma.is_empty(),"VVC APS has no luma filter")?;
                        16+id
                    } else { self.c.bits(4)? as usize }
                } else {
                    let n = self.aps.filter(a.chroma[k-1].unwrap())?.chroma.len();
                    check(n > 0,"VVC APS has no chroma filter")?;
                    let mut index = 0;
                    while index+1 < n && self.c.bin(56,k-1)? { index += 1; }
                    index
                };
                ctb.alf[k] = Some(index);
            }
            for (k,&id) in a.cc.iter().enumerate() {
                if let Some(id) = id {
                    let n = self.aps.filter(id)?.cc[k].len();
                    check(n > 0,"VVC APS has no cross-component filter")?;
                    let ctx = left.is_some_and(|v| v.cc[k] > 0) as usize+up.is_some_and(|v| v.cc[k] > 0) as usize;
                    if self.c.bin(54+k,ctx)? { ctb.cc[k] = 1+self.c.unary(n as u32-1)? as usize; }
                }
            }
        }
        Ok(ctb)
    }
}

pub(super) struct Boundaries<'a> {
    pub a: &'a Access, pub s: &'a Sequence, pub p: &'a Picture, pub h: &'a Header,
    pub units: &'a [Ctb],
}

// Filter only complete CTU rows in each band. All reads are from
// the previous filtering stage, so these writes are independent.
pub(super) fn bands(dst: &mut [u16], src: &[u16], row: usize,
    apply: impl Fn(usize,&mut [u16]) -> R<()> + Sync) -> R<()> {
    if dst.len() < 131072 { return apply(0,dst); }
    let workers = std::thread::available_parallelism().map_or(1,|v| v.get().min(4));
    let rows = dst.len().div_ceil(row).div_ceil(workers);
    if rows*row >= dst.len() { return apply(0,dst); }
    let run = &apply;
    std::thread::scope(|scope| {
        let mut tasks = Vec::new();
        let mut blocks = dst.chunks_mut(rows*row);
        let first = blocks.next()?;
        for (i,block) in blocks.enumerate() {
            let task = std::thread::Builder::new().spawn_scoped(scope,move || run((i+1)*rows,block));
            tasks.push(task.ok()?);
        }
        let mut result = run(0,first);
        for task in tasks {
            result = result.and(task.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
        Some(result)
    }).unwrap_or_else(|| { dst.copy_from_slice(src); apply(0,dst) })
}

impl Boundaries<'_> {
    pub fn addr(&self, x: usize, y: usize) -> usize {
        (y>>self.s.ctu)*self.p.layout.stride as usize+(x>>self.s.ctu)
    }

    pub fn across(&self, from: usize, to: usize) -> bool {
        if from == to { return true; }
        let (c,d) = (&self.units[from],&self.units[to]);
        if c.tile != d.tile && !self.p.layout.tile_filter { return false; }
        if c.slice == d.slice { return true; }
        let sub = self.a.slices[c.slice-1].sub;
        self.p.layout.slice_filter && (self.s.sub.areas[sub].filter || sub == self.a.slices[d.slice-1].sub)
    }

    pub fn sao(&self, planes: &mut [Vec<u16>], sub: (usize,usize)) -> R<()> {
        let cols = self.p.layout.stride as usize;
        let size = 1<<self.s.ctu;
        for (k,dst) in planes.iter_mut().enumerate() {
            if self.units.iter().all(|ctb| ctb.sao[k].kind == 0) { continue; }
            let src = dst.clone();
            let (sx,sy) = if k == 0 { (1,1) } else { sub };
            let (w,h) = (self.p.w as usize/sx,self.p.h as usize/sy);
            let row = size/sy*w;
            bands(dst,&src,row,|first,dst| {
                let base = first*row;
                let start = first*cols;
                let count = dst.len().div_ceil(row)*cols;
                for (i,ctb) in self.units[start..start+count].iter().enumerate() {
                    let addr = start+i;
                    let sao = ctb.sao[k];
                    if sao.kind == 0 { continue; }
                    let left = addr%cols*(size/sx);
                    let top = addr/cols*(size/sy);
                    for y in top..(top+size/sy).min(h) {
                        for x in left..(left+size/sx).min(w) {
                            let index = y*w+x;
                            let v = src[index] as i32;
                            let change = if sao.kind == 1 { sao.band(v,self.s.depth) }
                            else {
                                let (dx,dy) = [(1isize,0isize),(0,1),(1,1),(-1,1)][sao.class as usize];
                                let other = |sign:isize| {
                                    let i = x.wrapping_add_signed(sign*dx);
                                    let j = y.wrapping_add_signed(sign*dy);
                                    if i >= w || j >= h || !self.across(addr,self.addr(i*sx,j*sy)) { return None; }
                                    if x != i && self.h.edges[0].contains(&((x.max(i)*sx) as u32))
                                        || y != j && self.h.edges[1].contains(&((y.max(j)*sy) as u32)) { return None; }
                                    Some(src[j*w+i] as i32)
                                };
                                let (Some(a),Some(b)) = (other(-1),other(1)) else { continue };
                                sao.edge(a,v,b)
                            };
                            dst[index-base] = (v+change).clamp(0,(1<<self.s.depth)-1) as u16;
                        }
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}

impl Sao {
    fn band(self, v: i32, depth: u32) -> i32 {
        let i = ((v>>(depth-5))-self.class as i32)&31;
        self.offset.get(i as usize).copied().unwrap_or(0)
    }

    fn edge(self, a: i32, v: i32, b: i32) -> i32 {
        let [low,lower,higher,high] = self.offset;
        match (v-a).signum()+(v-b).signum() {
            -2 => low, -1 => lower, 1 => higher, 2 => high, _ => 0,
        }
    }
}

#[test]
fn wrapping_bands_and_edge_signs() {
    let sao = Sao { kind:1,class:30,offset:[3,1,-2,-4] };
    assert_eq!([959,960,1023,0,63,64].map(|v| sao.band(v,10)),[0,3,1,-2,-4,0]);
    assert_eq!([1,2,3,4,5].map(|v| sao.edge(2,v,4)),[3,1,0,-2,-4]);
}

#[test]
fn partial_last_ctu_row() {
    let row = 512*64;
    let mut dst = vec![0;512*280];
    let src = dst.clone();
    bands(&mut dst,&src,row,|first,part| {
        for (i,v) in part.iter_mut().enumerate() { *v = (first+i/row) as u16; }
        Ok(())
    }).unwrap();
    for (i,v) in dst.chunks(row).enumerate() {
        assert!(v.iter().all(|&x| x == i as u16));
    }
}
