//! Affine motion compensation and per-sample optical flow (§§8.5.5.9, 8.5.6.4).
use super::*;
use affine::Model;

fn optical(src: &Source<'_>, data: &mut [i32], model: Model) {
    let limit = 1<<13.max(src.depth+1);
    let pad = src.border(data,4,4);
    for (i,d) in data.iter_mut().enumerate() {
        let (x,y) = (i%4,i/4);
        let j = 7+x+6*y;
        let grad = |n:usize| (pad[j+n]>>6)-(pad[j-n]>>6);
        let diff = [0,1].map(|k| {
            let v = (4*x as i32-6)*model.dx[k]+(4*y as i32-6)*model.dy[k];
            ((v+128-(v>=0) as i32)>>8).clamp(-31,31)
        });
        *d += (grad(1)*diff[0]+grad(6)*diff[1]).clamp(-limit,limit-1);
    }
}

impl Coding<'_,'_> {
    pub(in crate::vvc::coding) fn predict_affine(&mut self, a: Affine, chroma: bool) -> R<Vec<Vec<i32>>> {
        let r = a.r;
        let models = a.cp.map(|v| Model::new(r,v,a.six));
        let fallback = models.map(|m| m.fallback(!a.m.refs.contains(&0)));
        let mut prof = [false;2];
        for i in 0..2 {
            if a.m.refs[i] == 0 || !self.h.prof || fallback[i] { continue; }
            let f = self.reference(i,a.m.refs[i] as usize-1)?;
            prof[i] = (models[i].dx != [0;2] || models[i].dy != [0;2])
                && f.frame.width == self.p.w && f.frame.height == self.p.h && f.scale == self.p.scale;
        }
        let at = |x:usize,y:usize| [0,1].map(|i| {
            if fallback[i] { models[i].at(r.w as i32/2,r.h as i32/2) }
            else { models[i].at(x as i32+2,y as i32+2) }
        });
        let mut out = Vec::new();
        for k in 0..if chroma { 3 } else { 1 } {
            let (sx,sy) = if k == 0 { (1,1) } else { self.sub };
            let stride = r.w/sx;
            let mut dst = vec![0;stride*(r.h/sy)];
            for y in (0..r.h).step_by(4*sy) {
                for x in (0..r.w).step_by(4*sx) {
                    let b = Rect { x:r.x+x,y:r.y+y,w:4*sx,h:4*sy };
                    let mut m = Motion { mv:at(x,y),..a.m };
                    if k == 0 { self.mark_motion(b,m); }
                    else if (sx,sy) != (1,1) {
                        let other = at(x+4*(sx-1),y+4*(sy-1));
                        for (v,w) in m.mv.iter_mut().zip(other) {
                            *v = [0,1].map(|i| (v[i]+w[i])/2);
                        }
                    }
                    let mut data = [Vec::new(),Vec::new()];
                    for (i,plane) in data.iter_mut().enumerate() {
                        if m.refs[i] == 0 { continue; }
                        let src = self.source(b,m,i,k,true)?;
                        *plane = src.interpolate(4,4);
                        if k == 0 && prof[i] { optical(&src,plane,models[i]); }
                    }
                    let values = self.combine_inter(m,k,data);
                    for (j,line) in values.chunks_exact(4).enumerate() {
                        let start = (y/sy+j)*stride+x/sx;
                        dst[start..start+4].copy_from_slice(line);
                    }
                }
            }
            if k == 0 && self.sh.lmcs {
                if let Some(curve) = self.curve {
                    for v in &mut dst { *v = curve.forward(*v,self.s.depth); }
                }
            }
            out.push(dst);
        }
        Ok(out)
    }
}
