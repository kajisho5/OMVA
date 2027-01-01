//! Transform coefficient parsing, §7.3.11.11. The first pass uses
//! partial levels even where later passes have already finished.
use super::*;
use adaptation::diagonal;

#[derive(Default)]
pub(super) struct Flags {
    pub lfnst_ac: bool, pub no_lfnst: bool, pub mts_ac: bool, pub no_mts: bool,
}

struct Scan {
    cols: usize, rows: usize, sw: usize, sh: usize,
    groups: Vec<usize>, positions: Vec<usize>,
}

impl Scan {
    fn new(w: usize, h: usize, stride: usize) -> Self {
        let (sw,sh) = if w.min(h) >= 4 { (4,4) }
            else if w*h <= 8 { (2,2) }
            else if w < 4 { (w,16/w) } else { (16/h,h) };
        let (cols,rows) = (w/sw,h/sh);
        let groups = diagonal(cols,rows);
        let positions = diagonal(sw,sh).into_iter().map(|i| i%sw+i/sw*stride).collect();
        Self { cols,rows,sw,sh,groups,positions }
    }

    fn base(&self, g: usize, stride: usize) -> usize {
        g%self.cols*self.sw+g/self.cols*self.sh*stride
    }
}

fn prefix(c: &mut Cabac, table: usize, size: usize, limit: usize, luma: bool) -> R<usize> {
    if size == 1 { return Ok(0); }
    let log = size.ilog2() as usize;
    let (offset,shift) = if luma { ([0,0,3,6,10,15][log-1],(log+1)>>2) }
        else { (20,(size>>3).min(2)) };
    let mut n = 0;
    while n < limit.ilog2() as usize*2-1 && c.bin(table,offset+(n>>shift))? { n += 1; }
    Ok(n)
}

fn suffix(c: &mut Cabac, n: usize) -> R<usize> {
    if n <= 3 { return Ok(n); }
    let len = (n>>1)-1;
    Ok(((2+(n&1))<<len)+c.bits(len as u32)? as usize)
}

fn next(state: usize, level: u32) -> usize {
    [[0,2,1,3],[2,0,3,1]][(level&1) as usize][state]
}

fn near(data: &[u32], i: usize, w: usize, hist: u32) -> [u32;5] {
    let x = i%w;
    let mut v = [0,hist,hist,0,hist];
    if x+1 < w {
        v[0] = data[i+1];
        if x+2 < w { v[1] = data[i+2]; }
        if i+w < data.len() { v[2] = data[i+w+1]; }
    }
    if i+w < data.len() {
        v[3] = data[i+w];
        if i+2*w < data.len() { v[4] = data[i+2*w]; }
    }
    v
}

fn rice(sum: u32, base: u32, ext: bool) -> u32 {
    let shift = if ext { [32,128,512,2048].partition_point(|&x| x <= sum) as u32*2 } else { 0 };
    let n = (sum>>shift).saturating_sub(5*base);
    shift+match n { 0..=6 => 0,7..=13 => 1,14..=27 => 2,_ => 3 }
}

fn contexts(sum: usize, count: usize, d: usize, luma: bool, state: usize, last: bool) -> (usize,usize) {
    let group = state.saturating_sub(1);
    let sig = sum.div_ceil(2).min(3)+if luma {
        12*group+if d < 2 { 8 } else if d < 5 { 4 } else { 0 }
    } else { 36+8*group+4*(d < 2) as usize };
    let offset = (sum-count).min(4);
    let gt = if last { if luma { 0 } else { 21 } }
        else if luma { 1+offset+match d { 0 => 15,1|2 => 10,3..=9 => 5,_ => 0 } }
        else { 22+offset+5*(d == 0) as usize };
    (sig,gt)
}

impl Coding<'_,'_> {
    pub(super) fn range(&self) -> u32 {
        if self.s.tools.precision { (self.s.depth+6).clamp(15,20) } else { 15 }
    }

    pub(super) fn coefficients(&mut self, r: Rect, k: usize, skip: bool, bdpcm: bool, sbt: bool, flags: &mut Flags) -> R<Vec<i32>> {
        let (w,h) = (r.w,r.h);
        check(w*h >= 4 && (w*h >= 16 || w.min(h) >= 2) && w <= 64 && h <= 64,"invalid VVC transform shape")?;
        let range = self.range();
        let mut output = vec![0;w*h];
        if skip && !self.sh.disable_ts {
            self.skip_coefficients(w,h,bdpcm,&mut output)?;
        } else {
            let luma = k == 0;
            let max = if luma && sbt && self.s.tools.mts && w.max(h) <= 32 { 16 } else { 32 };
            let (zw,zh) = (w.min(max),h.min(max));
            let px = prefix(&mut self.c,120,w,zw,luma)?;
            let py = prefix(&mut self.c,121,h,zh,luma)?;
            let mut x = suffix(&mut self.c,px)?;
            let mut y = suffix(&mut self.c,py)?;
            if self.sh.reverse { x = zw-1-x; y = zh-1-y; }
            let scan = Scan::new(zw,zh,w);
            let last = y*w+x;
            let g = y/scan.sh*scan.cols+x/scan.sw;
            let lg = scan.groups.iter().position(|&p| p == g).ok_or_else(|| bad("invalid VVC last coefficient group"))?;
            let lp = scan.positions.iter().position(|&p| p+scan.base(g,w) == last)
                .ok_or_else(|| bad("invalid VVC last coefficient"))?;
            flags.lfnst_ac |= lg == 0 && zw.min(zh) >= 4 && !skip && lp > 0;
            flags.no_lfnst |= lg > 0 && zw.min(zh) >= 4 || lp > 7 && zw == zh && matches!(zw,4|8);
            flags.mts_ac |= luma && (lg > 0 || lp > 0);
            let mut partial = vec![0;w*h];
            let mut levels = vec![0;w*h];
            let mut coded = vec![false;scan.groups.len()];
            let mut bins = (zw*zh*7)>>2;
            let mut q = 0;
            let ext = self.s.tools.rice_ext;
            let base_level = if ext { 1+(self.sh.kind != 2) as u32+(self.s.depth <= 12) as u32 } else { 4 };
            let mut update = self.s.tools.persistent;
            let hist = if update { 1<<self.stat[k] } else { 0 };
            for j in (0..=lg).rev() {
                let g = scan.groups[j];
                let (gx,gy) = (g%scan.cols,g/scan.cols);
                let neighbour = gx+1 < scan.cols && coded[g+1] || gy+1 < scan.rows && coded[g+scan.cols];
                let mut infer = j != 0 && j != lg;
                if infer && !self.c.bin(122,2*(!luma as usize)+neighbour as usize)? {
                    // Zero levels also advance the dependent quantizer.
                    // An even number of zero transitions is the identity.
                    continue;
                }
                coded[g] = true;
                flags.no_mts |= luma && (gx > 3 || gy > 3);
                let base = scan.base(g,w);
                let end = if j == lg { lp+1 } else { scan.positions.len() };
                let initial = q;
                let mut split = end;
                while split > 0 && bins >= 4 {
                    split -= 1;
                    let i = base+scan.positions[split];
                    let v = near(&partial,i,w,0);
                    let sum = v.iter().sum::<u32>() as usize;
                    let count = v.iter().filter(|&&x| x != 0).count();
                    let (sig,gt) = contexts(sum,count,i%w+i/w,luma,q,i == last);
                    let significant = if i == last || split == 0 && infer { true }
                        else { bins -= 1; self.c.bin(123,sig)? };
                    if significant {
                        infer = false;
                        bins -= 1;
                        let mut value = 1;
                        if self.c.bin(125,gt)? {
                            bins -= 2;
                            value = 2+self.c.bin(124,gt)? as u32+2*self.c.bin(125,gt+32)? as u32;
                        }
                        partial[i] = value;
                    }
                    if self.sh.dep { q = next(q,partial[i]); }
                }
                for &pos in scan.positions[split..end].iter().rev() {
                    let i = base+pos;
                    levels[i] = partial[i];
                    if partial[i] >= 4 {
                        let param = rice(near(&levels,i,w,hist).iter().sum(),base_level,ext);
                        let remainder = self.c.remainder(param,range)?;
                        if update && remainder > 0 {
                            self.stat[k] = (self.stat[k]+remainder.ilog2()+2)>>1;
                            update = false;
                        }
                        levels[i] += 2*remainder;
                    }
                }
                for &pos in scan.positions[..split].iter().rev() {
                    let i = base+pos;
                    let param = rice(near(&levels,i,w,hist).iter().sum(),0,ext);
                    let zero = (1+(q > 1) as u32)<<param;
                    let v = self.c.remainder(param,range)?;
                    if update && v > 0 {
                        self.stat[k] = (self.stat[k]+v.ilog2())>>1;
                        update = false;
                    }
                    levels[i] = if v == zero { 0 } else { v+(v < zero) as u32 };
                    if self.sh.dep { q = next(q,levels[i]); }
                }
                let first = scan.positions.iter().position(|&p| levels[base+p] > 0);
                let Some(first) = first else {
                    check(j == 0 && lg != 0,"empty coded VVC coefficient group")?;
                    continue;
                };
                let hidden = self.sh.sign && scan.positions.iter().skip(first+4).any(|&p| levels[base+p] != 0);
                let mut parity = 0;
                q = initial;
                for &pos in scan.positions.iter().rev() {
                    let i = base+pos;
                    let v = levels[i];
                    if v > 0 {
                        parity ^= v&1;
                        let negative = if hidden && pos == scan.positions[first] { parity != 0 } else { self.c.bypass()? };
                        let level = if self.sh.dep { 2*v-(q > 1) as u32 } else { v } as i32;
                        output[i] = if negative { -level } else { level };
                    }
                    if self.sh.dep { q = next(q,v); }
                }
            }
        }
        check(output.iter().all(|&v| (-(1<<range)..1<<range).contains(&v)),"VVC coefficient exceeds transform range")?;
        Ok(output)
    }

    fn skip_coefficients(&mut self, w: usize, h: usize, bdpcm: bool, output: &mut [i32]) -> R<()> {
        let scan = Scan::new(w,h,w);
        let mut coded = vec![false;scan.groups.len()];
        let mut signs = vec![0i32;w*h];
        let mut bins = w*h*7/4;
        let mut infer = true;
        let range = self.range();
        for (j,&g) in scan.groups.iter().enumerate() {
            let left = g%scan.cols > 0 && coded[g-1];
            let above = g >= scan.cols && coded[g-scan.cols];
            if !(j+1 == coded.len() && infer) && !self.c.bin(122,4+left as usize+above as usize)? { continue; }
            coded[g] = true;
            infer = false;
            let base = scan.base(g,w);
            let len = scan.positions.len();
            let mut level = [0u32;16];
            let mut first = 0;
            let mut need = true;
            while first < len && bins >= 4 {
                let i = base+scan.positions[first];
                let a = if i%w > 0 { signs[i-1] } else { 0 };
                let b = if i >= w { signs[i-w] } else { 0 };
                let count = (a != 0) as usize+(b != 0) as usize;
                let sig = if first+1 == len && need { true } else { bins -= 1; self.c.bin(123,60+count)? };
                if sig {
                    need = false;
                    let ctx = 3*bdpcm as usize+match (a+b).signum() { 0 => 0,1 => 1,_ => 2 };
                    signs[i] = if self.c.bin(126,ctx)? { -1 } else { 1 };
                    bins -= 2;
                    level[first] = if self.c.bin(125,if bdpcm { 67 } else { 64+count })? {
                        bins -= 1;
                        2+self.c.bin(124,32)? as u32
                    } else { 1 };
                }
                first += 1;
            }
            let mut second = 0;
            while second < len && bins >= 4 {
                if level[second] >= 2 {
                    for k in 68..=71 {
                        bins -= 1;
                        if !self.c.bin(125,k)? { break; }
                        level[second] += 2;
                    }
                }
                second += 1;
            }
            let mut nonzero = false;
            for (n,&pos) in scan.positions.iter().enumerate() {
                let i = base+pos;
                let mut v = level[n];
                let mut sign = signs[i];
                if n >= first {
                    v = self.c.remainder(self.sh.rice,range)?;
                    if v > 0 { sign = if self.c.bypass()? { -1 } else { 1 }; }
                } else {
                    if v >= if n < second { 10 } else { 2 } { v += 2*self.c.remainder(self.sh.rice,range)?; }
                    if !bdpcm && v > 0 {
                        let left = if i%w > 0 { output[i-1].unsigned_abs() } else { 0 };
                        let up = if i >= w { output[i-w].unsigned_abs() } else { 0 };
                        let pred = left.max(up);
                        if v == 1 && pred > 0 { v = pred; } else if v <= pred { v -= 1; }
                    }
                }
                nonzero |= v > 0;
                output[i] = sign*v as i32;
            }
            check(nonzero,"empty VVC transform skip group")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rice_thresholds_and_state_transitions() {
        for base in [0,4] {
            let params = [0,6,7,13,14,27,28,31].map(|n| rice(n+5*base,base,false));
            assert_eq!(params,[0,0,1,1,2,2,3,3]);
        }
        assert_eq!([0,1,2,3].map(|s| next(next(s,0),0)),[0,1,2,3]);
        assert_eq!([0,1,2,3].map(|s| next(s,1)),[2,0,3,1]);
    }

    #[test]
    fn subblock_scans_cover_each_coefficient_once() {
        for (w,h) in [(1,16),(2,8),(4,4),(8,16),(32,32),(16,2)] {
            let s = Scan::new(w,h,w);
            let mut all = Vec::new();
            for &g in &s.groups { for &p in &s.positions { all.push(s.base(g,w)+p); } }
            all.sort_unstable();
            assert_eq!(all,(0..w*h).collect::<Vec<_>>());
        }
    }
}
