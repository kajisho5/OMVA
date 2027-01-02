//! Project saved motion fields onto the current 8x8 grid (§§7.9, 7.19).
use super::*;

#[derive(Clone,Copy,Default)]
pub(super) struct Sample {
    mv: Mv,
    distance: i32,
}

impl Sample {
    pub(super) fn project(self, n: i32) -> Mv {
        let factor = n.clamp(-31,31)*(16384/self.distance);
        self.mv.map(|v| {
            let a = v as i64*factor as i64;
            (a.signum()*((a.abs()+8192) >> 14).min(16383)) as i32
        })
    }
}

#[derive(Default)]
pub(super) struct Field {
    grid: Vec<Sample>,
    width: usize,
    height: usize,
}

impl Field {
    pub(super) fn at(&self, x: usize, y: usize) -> Option<Sample> {
        self.grid.get(y/8*self.width+x/8).copied().filter(|s| s.distance > 0)
    }

    pub(super) fn store<T: super::Sample>(s: &Sequence, h: &Header, data: &Data<T>) -> Self {
        if !s.ref_mvs || h.intra() || h.refresh == 0 { return Self::default(); }
        let (width,height) = (data.planes[0].w/8,data.planes[0].h/8);
        let mut grid = Vec::with_capacity(width*height);
        for y in 0..height {
            for x in 0..width {
                let info = data.info(x*8+4,y*8+4);
                let mut sample = Sample::default();
                for (r,mv) in info.refs.into_iter().zip(info.mv) {
                    if r == 0 || mv.iter().any(|v| v.abs() >= 4096) { continue; }
                    let distance = s.distance(h.hint,h.hints[r as usize-1]);
                    if (1..=31).contains(&distance) { sample = Sample { mv,distance }; }
                    else if distance > 31 { sample = Sample::default(); }
                }
                grid.push(sample);
            }
        }
        Self { grid,width,height }
    }

    pub(super) fn estimate(s: &Sequence, h: &Header, slots: &Slots) -> R<Self> {
        if !h.use_mvs { return Ok(Self::default()); }
        let width = h.width.div_ceil(8) as usize;
        let height = h.height.div_ceil(8) as usize;
        let mut grid = Vec::new();
        let mut stamp = 1;
        for i in [0,4,5,6,1] {
            let src = slots.get(h.refs[i])?;
            if i == 0 && src.h.hints[6] == h.hints[3] { continue; }
            let d = s.distance(h.hints[i],h.hint);
            if (i >= 4 && d <= 0) || ((i == 6 || i == 1) && stamp < 0) { continue; }
            let sign = if i >= 4 { 1 } else { -1 };
            let f = &src.field;
            if f.width != width || f.height != height { continue; }
            if i >= 4 { stamp -= 1; }
            if d.abs() > 31 { continue; }
            grow(&mut grid,width*height,Sample::default())?;
            for (j,&v) in f.grid.iter().enumerate() {
                if v.distance == 0 { continue; }
                let [dy,dx] = v.project(d*sign);
                let (x,y) = ((j%width) as i32,(j/width) as i32);
                let (u,t) = (x+sign*(dx/64),y+sign*(dy/64));
                if t >> 3 == y >> 3 && (u >> 3).abs_diff(x >> 3) <= 1 &&
                    (t as usize) < height && (u as usize) < width {
                    grid[t as usize*width+u as usize] = v;
                }
            }
        }
        Ok(Self { grid,width,height })
    }
}

#[test]
fn signed_projection() {
    let sample = Sample { mv:[-5,7],distance:2 };
    assert_eq!(sample.project(1),[-3,4]);
    assert_eq!(sample.project(-1),[3,-4]);
    assert_eq!(sample.project(100),[-78,109]);
}
