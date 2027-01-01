//! Luma mapping and chroma residual scaling (§§8.7.5.3 and 8.8.2).
use super::*;
use adaptation::Curve;

impl Curve {
    pub(super) fn forward(&self, v: i32, depth: u32) -> i32 {
        let i = (v>>(depth-4)) as usize;
        let d = v-((i as i32)<<(depth-4));
        self.pivot[i]+((d*self.scale[i]+1024)>>11)
    }

    fn segment(&self, sample: i32) -> usize {
        let active = &self.pivot[self.start+1..=self.end+1];
        (self.start+active.partition_point(|&p| p <= sample)).min(15)
    }

    fn unmap(&self, sample: i32, depth: u32) -> u16 {
        let i = self.segment(sample);
        let input = (i as i32)<<(depth-4);
        let delta = (self.inverse[i]*(sample-self.pivot[i])+1024)>>11;
        (input+delta).clamp(0,(1<<depth)-1) as u16
    }
}

pub(super) fn inverse(canvas: &mut Surface, curve: &Curve, a: &Access, p: &Picture, s: &Sequence) {
    let table: Vec<_> = (0..1<<s.depth).map(|x| curve.unmap(x,s.depth)).collect();
    let ctu = 1<<s.ctu;
    for (y,row) in canvas.planes[0].chunks_exact_mut(p.w as usize).enumerate() {
        let start = (y/ctu)*p.layout.stride as usize;
        for (x,block) in row.chunks_mut(ctu).enumerate() {
            if a.slices[canvas.units[start+x].slice-1].lmcs {
                for v in block { *v = table[*v as usize]; }
            }
        }
    }
}

impl Coding<'_,'_> {
    pub(super) fn scale_chroma(&self, tb: &mut transform::Transform, cu: Rect) {
        let Some(curve) = self.curve else { return };
        if !self.sh.lmcs || !self.h.scale_chroma || tb.data.len() <= 4 { return; }
        let size = self.ctu.min(64);
        let mut x = tb.rect.x*self.sub.0/size*size;
        let mut y = tb.rect.y*self.sub.1/size*size;
        let cell = self.canvas.grid[0].at(x,y);
        if cell.w as usize > size || cu.w > size { x = x/self.ctu*self.ctu; }
        if cell.h as usize > size || cu.h > size { y = y/self.ctu*self.ctu; }
        let [left,top] = self.neighbours(0,Rect { x,y,..cu });
        let (w,h) = (self.p.w as usize,self.p.h as usize);
        let plane = &self.canvas.planes[0];
        let mut sum = 0;
        let mut count = 0;
        if left.is_some() {
            for i in 0..size { sum += plane[(y+i).min(h-1)*w+x-1] as i32; }
            count += size as i32;
        }
        if top.is_some() {
            for i in 0..size { sum += plane[(y-1)*w+(x+i).min(w-1)] as i32; }
            count += size as i32;
        }
        let limit = 1<<self.s.depth;
        let average = if count == 0 { limit/2 } else { (sum+count/2)/count };
        let scale = curve.chroma[curve.segment(average)];
        for v in &mut tb.data {
            let r = (*v).clamp(-limit,limit-1);
            *v = r.signum()*((r.abs()*scale+1024)>>11);
        }
    }
}

#[test]
fn inverse_uses_next_segment_at_pivot() {
    let mut curve = Curve { pivot:[0;17],scale:[0;16],inverse:[0;16],chroma:[0;16],start:1,end:2 };
    curve.pivot[2] = 8;
    curve.pivot[3..].fill(40);
    curve.inverse[1] = 4096;
    curve.inverse[2] = 1024;
    assert_eq!([0,7,8,9,39,40].map(|s| curve.unmap(s,8)),[16,30,32,33,48,48]);
}
