//! Adaptation parameter sets (§§7.3.2.6 and 7.4.3.18–20).
use super::*;

fn signed(b: &mut Reader, n: u32) -> R<i32> {
    Ok(if n != 0 && b.flag()? { -(n as i32) } else { n as i32 })
}

#[derive(Clone,Copy,Default)]
pub(super) struct Filter {
    pub coeff: [i32;12],
    pub clip: [u32;12],
}

impl Filter {
    fn read(b: &mut Reader, n: usize) -> R<Self> {
        let mut f = Self::default();
        for x in &mut f.coeff[..n] {
            let mag = b.ue(128)?;
            *x = signed(b,mag)?;
            check(*x < 128,"positive VVC ALF coefficient exceeds 127")?;
        }
        Ok(f)
    }

    fn clips(&mut self, b: &mut Reader, n: usize) -> R<()> {
        for x in &mut self.clip[..n] { *x = b.u(2)?; }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Filters {
    pub luma: Vec<Filter>, pub chroma: Vec<Filter>, pub cc: [Vec<[i32;7]>;2],
}

impl Filters {
    fn read(b: &mut Reader, chroma: bool) -> R<Self> {
        let mut result = Self::default();
        let y = b.flag()?;
        let c = chroma && b.flag()?;
        let cc = [chroma && b.flag()?,chroma && b.flag()?];
        check(y || c || cc[0] || cc[1],"empty VVC filter APS")?;
        if y {
            let clip = b.flag()?;
            let count = b.ue(24)?+1;
            let mut map = [0;25];
            for i in &mut map {
                *i = b.u(width(count))?;
                check(*i < count,"VVC ALF index exceeds filter count")?;
            }
            let mut bank = (0..count).map(|_| Filter::read(b,12)).collect::<R<Vec<_>>>()?;
            if clip { for f in &mut bank { f.clips(b,12)?; } }
            result.luma.extend(map.map(|i| bank[i as usize]));
        }
        if c {
            let clip = b.flag()?;
            for _ in 0..=b.ue(7)? {
                let mut filter = Filter::read(b,6)?;
                if clip { filter.clips(b,6)?; }
                result.chroma.push(filter);
            }
        }
        for (enabled,list) in cc.into_iter().zip(&mut result.cc) {
            if enabled {
                for _ in 0..=b.ue(3)? {
                    let mut coeff = [0;7];
                    for x in &mut coeff {
                        let v = b.u(3)?;
                        if v > 0 { *x = signed(b,1<<(v-1))?; }
                    }
                    list.push(coeff);
                }
            }
        }
        Ok(result)
    }
}

pub(super) struct Mapping {
    start: usize, end: usize, delta: [i32;16], crs: i32,
}

pub(super) struct Curve {
    pub pivot: [i32;17], pub scale: [i32;16], pub inverse: [i32;16], pub chroma: [i32;16],
    pub start: usize, pub end: usize,
}

impl Mapping {
    fn read(b: &mut Reader, chroma: bool) -> R<Self> {
        let start = b.ue(15)? as usize;
        let end = 15-b.ue(15-start as u32)? as usize;
        let bits = b.ue(14)?+1;
        let mut delta = [0;16];
        for d in &mut delta[start..=end] {
            let v = b.u(bits)?;
            *d = signed(b,v)?;
        }
        let crs = if chroma { let v = b.u(3)?; signed(b,v)? } else { 0 };
        Ok(Self { start,end,delta,crs })
    }

    pub fn derive(&self, depth: u32) -> R<Curve> {
        let org = 1 << (depth-4);
        let mut t = Curve { pivot:[0;17],scale:[0;16],inverse:[0;16],chroma:[2048;16],
            start:self.start,end:self.end };
        for i in 0..16 {
            t.pivot[i+1] = t.pivot[i];
            if i < self.start || i > self.end { continue; }
            let cw = org+self.delta[i];
            let allowed = org/8..8*org;
            check(allowed.contains(&cw) && allowed.contains(&(cw+self.crs)),"invalid VVC LMCS bin width")?;
            t.pivot[i+1] += cw;
            check(t.pivot[i]%(org/2) == 0 || t.pivot[i]/(org/2) != t.pivot[i+1]/(org/2),
                "invalid VVC LMCS pivot spacing")?;
            t.scale[i] = (cw*2048+org/2)/org;
            t.inverse[i] = org*2048/cw;
            t.chroma[i] = org*2048/(cw+self.crs);
        }
        check(t.pivot[16] < 1<<depth,"VVC LMCS pivots exceed sample range")?;
        Ok(t)
    }
}

pub(super) fn diagonal(w: usize, h: usize) -> Vec<usize> {
    let mut scan = Vec::with_capacity(w*h);
    for sum in 0..w+h-1 {
        for x in (sum+1).saturating_sub(h)..w.min(sum+1) { scan.push((sum-x)*w+x); }
    }
    scan
}

#[derive(Clone,Copy)]
pub(super) struct Matrix {
    pub dc: u8, pub data: [u8;64],
}

fn scaling(b: &mut Reader, chroma: bool) -> R<Vec<Matrix>> {
    let mut matrices: Vec<Matrix> = Vec::new();
    for id in 0..28 {
        let (n,first) = match id { 0..=1 => (2,0),2..=7 => (4,2),_ => (8,8) };
        let present = chroma || id%3 == 2 || id == 27;
        let copy = !present || b.flag()?;
        let predict = copy || b.flag()?;
        let distance = if present && predict && id != first { b.ue((id-first) as u32)? as usize } else { 0 };
        let base = if predict { 16 } else { 8 };
        let mut m = if distance == 0 { Matrix { dc:base,data:[base;64] } }
            else { matrices[id-distance] };
        if !copy {
            let mut next = 0;
            if id > 13 {
                next = b.se(-128,127)?;
                m.dc = (m.dc as i32+next) as u8;
                check(m.dc != 0,"zero VVC scaling DC coefficient")?;
            }
            for pos in diagonal(n,n) {
                if id < 26 || pos%8 < 4 || pos/8 < 4 { next += b.se(-128,127)?; }
                m.data[pos] = (m.data[pos] as i32+next) as u8;
                check(m.data[pos] != 0,"zero VVC scaling coefficient")?;
            }
        }
        if id <= 13 { m.dc = m.data[0]; }
        matrices.push(m);
    }
    Ok(matrices)
}

#[derive(Default)]
pub(super) struct Adaptation {
    pub filters: [Option<Filters>;8],
    pub maps: [Option<Mapping>;4],
    pub matrices: [Option<Vec<Matrix>>;8],
}

impl Adaptation {
    pub fn read(&mut self, b: &mut Reader) -> R<()> {
        let kind = b.u(3)?;
        if kind > 2 { return Ok(()); }
        let id = b.u(5)? as usize;
        check(id < if kind == 1 { 4 } else { 8 },"VVC APS identifier out of range")?;
        let chroma = b.flag()?;
        match kind {
            0 => self.filters[id] = Some(Filters::read(b,chroma)?),
            1 => self.maps[id] = Some(Mapping::read(b,chroma)?),
            _ => self.matrices[id] = Some(scaling(b,chroma)?),
        }
        b.extension()
    }

    pub fn filter(&self, id: usize) -> R<&Filters> {
        self.filters[id].as_ref().ok_or_else(|| bad("missing VVC filter APS"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_order_and_copy_defaults() {
        assert_eq!(diagonal(3,2),[0,3,1,4,2,5]);
        let mut b = Reader::new(&[255;7]);
        let m = scaling(&mut b,true).unwrap();
        assert_eq!(b.pos(),53);
        assert!(m.iter().all(|m| m.dc == 16 && m.data == [16;64]));
    }

    #[test]
    fn mapping_pivots_and_scale_bounds() {
        let mut m = Mapping { start:1,end:14,delta:[0;16],crs:0 };
        m.delta[1] = 32;
        m.delta[2] = -32;
        let t = m.derive(10).unwrap();
        assert_eq!(&t.pivot[..5],&[0,0,96,128,192]);
        assert_eq!(t.pivot[16],896);
        assert_eq!((t.scale[1],t.inverse[1],t.chroma[2]),(3072,1365,4096));
        m.crs = -7;
        m.delta[2] = -56;
        assert!(m.derive(10).is_err());
    }

    #[test]
    fn signed_filter_coefficient_bounds() {
        for sign in [0,1] {
            let mut b = Reader::new(if sign == 0 { &[1,2] } else { &[1,3] });
            let f = Filter::read(&mut b,1);
            if sign == 1 { assert_eq!(f.unwrap().coeff[0],-128); }
            else { assert!(f.is_err()); }
        }
    }
}
