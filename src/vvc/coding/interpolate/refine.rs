//! Decoder-side motion vector refinement and bi-directional optical
//! flow (§§8.5.3, 8.5.6.5). The search uses 10-bit bilinear samples.
//! Only the final interpolation uses the regular filters.
use super::*;
use motion::Vector;

impl Source<'_> {
    fn search_area(&self, w: usize, h: usize) -> Vec<i32> {
        let [hor,ver] = self.axes;
        let u = hor.coordinate(0,4);
        let v = ver.coordinate(0,4);
        let (fx,fy) = (u&15,v&15);
        let shift = self.depth-6;
        let bilinear = |a,b,f,n:u32| ((16-f)*a+f*b+(1<<(n-1)))>>n;
        let mut out = Vec::with_capacity((w+4)*(h+4));
        for y in 0..h+4 {
            let j = (v>>4)+y as i32-2;
            for x in 0..w+4 {
                let i = (u>>4)+x as i32-2;
                let get = |dx:i32,dy:i32| self.plane[ver.index(j+dy)*self.stride+hor.index(i+dx)] as i32;
                let a = if fx == 0 { bilinear(get(0,0),get(0,1),fy,shift) }
                    else {
                        let row = |dy| bilinear(get(0,dy),get(1,dy),fx,shift);
                        if fy == 0 { row(0) } else { bilinear(row(0),row(1),fy,4) }
                    };
                out.push(a);
            }
        }
        out
    }

    pub(super) fn border(&self, data: &[i32], w: usize, h: usize) -> Vec<i32> {
        let mut out = vec![0;(w+2)*(h+2)];
        let shift = 6-(self.depth-8).min(4);
        let [hor,ver] = self.axes;
        for y in 0..h+2 {
            for x in 0..w+2 {
                out[y*(w+2)+x] = if y == 0 || x == 0 || y > h || x > w {
                    let i = hor.index(((hor.coordinate(x,4)+8)>>4)-1);
                    let j = ver.index(((ver.coordinate(y,4)+8)>>4)-1);
                    (self.plane[j*self.stride+i] as i32)<<shift
                } else { data[(y-1)*w+x-1] };
            }
        }
        out
    }
}

fn delta(a: i32, c: i32, b: i32) -> i32 {
    let d = a+b-2*c;
    if d == 0 { 0 } else if a == c { -8 } else if b == c { 8 }
    else { (8*(a-b)/d).clamp(-7,7) }
}

fn search(a: &[i32], b: &[i32], w: usize, h: usize) -> (Vector,i32) {
    let stride = w+4;
    let cost = |index:usize| {
        let offset = (index/5) as i32*stride as i32+(index%5) as i32-2*stride as i32-2;
        let mut sum = 0;
        for y in (2..h+2).step_by(2) {
            for x in 2..w+2 {
                let p = (y*stride+x) as i32;
                sum += (a[(p+offset) as usize]-b[(p-offset) as usize]).abs();
            }
        }
        if index == 12 { sum-(sum>>2) } else { sum }
    };
    let initial = cost(12);
    if initial < (w*h) as i32 { return ([0,0],initial); }
    let sad: [i32;25] = std::array::from_fn(cost);
    let mut i = 12;
    for j in 0..25 { if sad[j] < sad[i] { i = j; } }
    let mut mv = [i%5,i/5].map(|p| (p as i32-2)*16);
    if mv.iter().all(|v| v.abs() < 32) {
        mv[0] += delta(sad[i-1],sad[i],sad[i+1]);
        mv[1] += delta(sad[i-5],sad[i],sad[i+5]);
    }
    (mv,sad[i])
}

fn flow(a: &[i32], b: &[i32], w: usize, h: usize, depth: u32) -> Vec<i32> {
    let stride = w+2;
    let shift = 7-(depth-8).min(4);
    let grad = |s:&[i32],p:usize,d:usize| (s[p+d]>>6)-(s[p-d]>>6);
    let mut out = vec![0;w*h];
    for y in (0..h).step_by(4) {
        for x in (0..w).step_by(4) {
            let (mut gx,mut gy,mut xy,mut ix,mut iy) = (0,0,0,0,0);
            for j in y..y+6 {
                for i in x..x+6 {
                    let p = j.clamp(1,h)*stride+i.clamp(1,w);
                    let dx = (grad(a,p,1)+grad(b,p,1))>>1;
                    let dy = (grad(a,p,stride)+grad(b,p,stride))>>1;
                    let diff = (a[p]>>4)-(b[p]>>4);
                    gx += dx.abs();
                    gy += dy.abs();
                    xy += dy.signum()*dx;
                    ix -= dx.signum()*diff;
                    iy -= dy.signum()*diff;
                }
            }
            let vx = if gx == 0 { 0 } else { ((ix*4)>>gx.ilog2()).clamp(-15,15) };
            let vy = if gy == 0 { 0 } else { ((iy*4-((vx*xy)>>1))>>gy.ilog2()).clamp(-15,15) };
            for j in y..y+4 {
                for i in x..x+4 {
                    let p = (j+1)*stride+i+1;
                    let d = vx*(grad(a,p,1)-grad(b,p,1))+vy*(grad(a,p,stride)-grad(b,p,stride));
                    out[j*w+i] = ((a[p]+b[p]+d+(1<<(shift-1)))>>shift).clamp(0,(1<<depth)-1);
                }
            }
        }
    }
    out
}

#[test]
fn symmetric_search_and_flat_flow() {
    let a:Vec<i32> = (0..400).map(|i| i%20*50).collect();
    let b:Vec<i32> = a.iter().map(|v| v+100).collect();
    // All vertical offsets tie. The first strict improvement wins.
    assert_eq!(search(&a,&b,16,16),([16,-32],0));
    assert_eq!(delta(2,2,6),-8);
    assert_eq!(delta(5,2,3),4);
    assert_eq!(flow(&[160;100],&[480;100],8,8,10),vec![20;64]);
}

impl Coding<'_,'_> {
    pub(in crate::vvc::coding) fn refine(&mut self, r: Rect, m: Motion, chroma: bool, dmvr: bool, bdof: bool) -> R<Vec<Vec<i32>>> {
        let mut result = vec![vec![0;r.w*r.h]];
        if chroma { result.resize(3,vec![0;r.w*r.h/self.sub.0/self.sub.1]); }
        let (w,h) = (r.w.min(16),r.h.min(16));
        for y in (r.y..r.y+r.h).step_by(h) {
            for x in (r.x..r.x+r.w).step_by(w) {
                let b = Rect { x,y,w,h };
                let mut refined = m;
                let mut optical = bdof;
                if dmvr {
                    let a = self.source(b,m,0,0,false)?.search_area(w,h);
                    let c = self.source(b,m,1,0,false)?.search_area(w,h);
                    let (d,sad) = search(&a,&c,w,h);
                    optical &= sad >= (2*w*h) as i32;
                    for i in 0..2 {
                        refined.mv[i] = [0,1].map(|j| {
                            (m.mv[i][j]+if i == 0 { d[j] } else { -d[j] }).clamp(-131072,131071)
                        });
                    }
                    let stride = self.p.w as usize/8;
                    for j in (y..y+h).step_by(8) {
                        for i in (x..x+w).step_by(8) {
                            let at = j.div_ceil(8)*stride+i.div_ceil(8);
                            self.canvas.refined[at] = Some(refined.mv);
                        }
                    }
                }
                for (k,dst) in result.iter_mut().enumerate() {
                    let sub = if k == 0 { (1,1) } else { self.sub };
                    let block = b.plane(sub);
                    let cu = r.plane(sub);
                    let mut data = [Vec::new(),Vec::new()];
                    for (list,plane) in data.iter_mut().enumerate() {
                        let mut src = self.source(b,refined,list,k,false)?;
                        if dmvr {
                            for (j,(u,n)) in [(block.x,block.w),(block.y,block.h)].into_iter().enumerate() {
                                let padding = if k == 0 { 3 } else { 1 };
                                let start = u as i32+(m.mv[list][j]>>(4+([sub.0,sub.1][j]-1)));
                                src.axes[j].pad = Some((start-padding,start+n as i32+padding));
                            }
                        }
                        *plane = src.interpolate(block.w,block.h);
                        if optical && k == 0 { *plane = src.border(plane,w,h); }
                    }
                    let mut values = if optical && k == 0 { flow(&data[0],&data[1],w,h,self.s.depth) }
                        else { self.combine_inter(m,k,data) };
                    if k == 0 && self.sh.lmcs {
                        if let Some(curve) = self.curve {
                            for v in &mut values { *v = curve.forward(*v,self.s.depth); }
                        }
                    }
                    for (j,line) in values.chunks_exact(block.w).enumerate() {
                        let start = (block.y-cu.y+j)*cu.w+block.x-cu.x;
                        dst[start..start+block.w].copy_from_slice(line);
                    }
                }
            }
        }
        Ok(result)
    }
}
