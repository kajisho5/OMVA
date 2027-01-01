//! Prediction prediction from reconstructed samples (§8.4.5.2).
use super::*;
use unit::Prediction;
use transform::Transform;

// Tables 24 and 25. Directions on opposite sides of the diagonal
// exchange the roles of the two reference lines.
const ANGLE: [i32;31] = [0,1,2,3,4,6,8,10,12,14,16,18,20,23,26,29,32,
    35,39,45,51,57,64,73,86,102,128,171,256,341,512];
const CUBIC: [[i32;4];32] = [
    [0,64,0,0],
    [-1,63,2,0],
    [-2,62,4,0],
    [-2,60,7,-1],
    [-2,58,10,-2],
    [-3,57,12,-2],
    [-4,56,14,-2],
    [-4,55,15,-2],
    [-4,54,16,-2],
    [-5,53,18,-2],
    [-6,52,20,-2],
    [-6,49,24,-3],
    [-6,46,28,-4],
    [-5,44,29,-4],
    [-4,42,30,-4],
    [-4,39,33,-4],
    [-4,36,36,-4],
    [-4,33,39,-4],
    [-4,30,42,-4],
    [-4,29,44,-5],
    [-4,28,46,-6],
    [-3,24,49,-6],
    [-2,20,52,-6],
    [-2,18,53,-5],
    [-2,16,54,-4],
    [-2,15,55,-4],
    [-2,14,56,-4],
    [-2,12,57,-3],
    [-2,10,58,-2],
    [-1,7,60,-2],
    [0,4,62,-2],
    [0,2,63,-1],
];

struct Edges {
    // Index zero is the shared corner. Positive indices run away from it.
    top: Vec<i32>, left: Vec<i32>,
}

fn extend(mut refs: Vec<i32>, corner: usize, mid: i32, smooth: bool) -> Edges {
    let mut last = refs.iter().copied().find(|&v| v >= 0).unwrap_or(mid);
    for v in &mut refs {
        if *v < 0 { *v = last; } else { last = *v; }
    }
    if smooth {
        let mut prev = refs[0];
        for i in 1..refs.len()-1 {
            let a = refs[i];
            refs[i] = (prev+2*a+refs[i+1]+2)>>2;
            prev = a;
        }
    }
    let top = refs[corner..].to_vec();
    refs.truncate(corner+1);
    refs.reverse();
    Edges { top,left:refs }
}

// Earlier transform blocks are available before the CU is marked in
// the picture grid. Both angular and linear-model prediction use them.
fn previous(cu: Rect, tb: Rect, x: usize, y: usize) -> bool {
    x >= cu.x && x < cu.x+cu.w && y >= cu.y && y < cu.y+cu.h
        && (y < tb.y || y < tb.y+tb.h && x < tb.x)
}

#[test]
fn linear_model_sees_the_previous_transform() {
    let cu = Rect { x:320,y:64,w:64,h:64 };
    let tb = Rect { x:352,y:64,w:32,h:32 };
    assert!(previous(cu,tb,351,64));
    assert!(!previous(cu,tb,351,96));
    assert!(!previous(cu,tb,352,64));
}

impl Coding<'_,'_> {
    fn references(&self, tb: &Transform, cu: Rect, line: usize, size: Rect, smooth: bool) -> Edges {
        let (k,r) = (tb.k,tb.rect);
        let sub = if k == 0 { (1,1) } else { self.sub };
        let c = cu.plane(sub);
        let stride = self.p.w as usize/sub.0;
        let get = |x:usize,y:usize| {
            if x >= stride || y >= self.p.h as usize/sub.1 { return -1; }
            if previous(c,r,x,y) || self.neighbour(k.min(1),x*sub.0,y*sub.1).is_some() {
                self.canvas.planes[k][y*stride+x] as i32
            } else { -1 }
        };
        let (x,y) = (r.x.wrapping_sub(line+1),r.y.wrapping_sub(line+1));
        let corner = r.h+size.h+line;
        let mut refs = Vec::with_capacity(corner+1+r.w+size.w+line);
        for j in (0..=corner).rev() { refs.push(get(x,y.wrapping_add(j))); }
        for i in 1..=r.w+size.w+line { refs.push(get(x.wrapping_add(i),y)); }
        extend(refs,corner,1<<(self.s.depth-1),smooth)
    }

    pub(super) fn reconstruct(&mut self, tb: Transform, cu: Rect, pred: &Prediction) -> R<()> {
        let (k,r) = (tb.k,tb.rect);
        if !pred.inter.is_empty() {
            let sub = if k == 0 { (1,1) } else { self.sub };
            let base = cu.plane(sub);
            let stride = self.p.w as usize/sub.0;
            let plane = &mut self.canvas.planes[k];
            for (i,res) in tb.data.into_iter().enumerate() {
                let (x,y) = (r.x+i%r.w,r.y+i/r.w);
                let p = pred.inter[k][(y-base.y)*base.w+x-base.x];
                plane[y*stride+x] = (p+res).clamp(0,(1<<self.s.depth)-1) as u16;
            }
            return Ok(());
        }
        if let Some(bv) = pred.bv { return self.copy_block(tb,bv); }
        let mip = pred.mip.filter(|_| k == 0 || pred.direct);
        let isp = k == 0 && pred.isp != 0;
        let size = if mip.is_some() { Rect { w:1,h:1,..r } } else if isp { cu } else { r };
        let mode = transform::wide(pred.mode[k.min(1)],size.w,size.h);
        let line = if k == 0 { pred.line } else { 0 };
        let filter = matches!(mode,0|-14|-12|-10|-6|2|34|66|72|76|78|80);
        let smooth = mip.is_none() && filter && k == 0 && !isp && line == 0 && r.w*r.h > 32;
        let e = self.references(&tb,cu,line,size,smooth);
        let max = (1<<self.s.depth)-1;
        let (w,h) = (r.w,r.h);
        let mut data = vec![0;w*h];
        if let Some(id) = mip { e.matrix(w,h,id,max,&mut data)?; }
        else if mode >= 81 { self.cross_component(r,cu.plane(self.sub),mode,&e,&mut data)?; }
        else if mode == 0 { e.planar(w,h,&mut data); }
        else if mode == 1 { data.fill(e.dc(w,h,line)); }
        else {
            let n = (w.ilog2()+h.ilog2())/2;
            let dist = (mode-50).abs().min((mode-18).abs());
            let gaussian = !filter && line == 0 && !isp && dist > [24,24,24,14,2,0,0][n as usize];
            e.angular(&mut data,Direction { w,h,mode,line,luma:k==0,gaussian,max })?;
        }
        if mip.is_none() && w.min(h) >= 4 && line == 0 && !pred.bdpcm[k.min(1)] && mode < 81 && !(19..50).contains(&mode) {
            e.combine(w,h,mode,max,&mut data);
        }
        let stride = self.p.w as usize/if k == 0 { 1 } else { self.sub.0 };
        let plane = &mut self.canvas.planes[k];
        for (pos,(&a,b)) in data.iter().zip(tb.data).enumerate() {
            plane[(r.y+pos/w)*stride+r.x+pos%w] = (a+b).clamp(0,max) as u16;
        }
        Ok(())
    }
}

struct Direction { w: usize,h: usize,mode: i32,line: usize,luma: bool,gaussian: bool,max: i32 }

fn angle(mode: i32) -> (i32,i32) {
    let d = if mode >= 34 { mode-50 } else { 18-mode };
    let i = d.unsigned_abs() as usize;
    let a = ANGLE[if mode < 0 { i-2 } else { i }];
    (a*d.signum(),if a == 0 { 0 } else { (16384+a/2)/a })
}

impl Edges {
    fn planar(&self, w: usize, h: usize, out: &mut [i32]) {
        for (i,v) in out.iter_mut().enumerate() {
            let (x,y) = (i%w+1,i/w+1);
            let a = (h-y) as i32*self.top[x]+y as i32*self.left[h+1];
            let b = (w-x) as i32*self.left[y]+x as i32*self.top[w+1];
            *v = (a*w as i32+b*h as i32+(w*h) as i32)>>(w.ilog2()+h.ilog2()+1);
        }
    }

    fn dc(&self, w: usize, h: usize, line: usize) -> i32 {
        let mut sum = 0;
        if w >= h { sum += self.top[line+1..=line+w].iter().sum::<i32>(); }
        if h >= w { sum += self.left[line+1..=line+h].iter().sum::<i32>(); }
        let n = if w == h { 2*w } else { w.max(h) } as i32;
        (sum+n/2)/n
    }

    fn angular(&self, out: &mut [i32], dir: Direction) -> R<()> {
        let Direction { w,h,mode,line,luma,gaussian,max } = dir;
        check((-14..=80).contains(&mode),"VVC intra direction outside Table 24")?;
        let vertical = mode >= 34;
        let (main,side,limit) = if vertical { (&self.top,&self.left,h) } else { (&self.left,&self.top,w) };
        let (a,inv) = angle(mode);
        let sample = |n:i32| {
            if n < 0 { side[(((-n*inv+256)>>9) as usize).min(limit)] }
            else { main[(n as usize).min(main.len()-1)] }
        };
        for (i,v) in out.iter_mut().enumerate() {
            let (x,y) = if vertical { (i%w,i/w) } else { (i/w,i%w) };
            let t = (y+1+line) as i32*a;
            let base = (x+line) as i32+(t>>5);
            let f = t&31;
            *v = if luma {
                let j = f>>1;
                let filter = if gaussian { [16-j,32-j,16+j,j] } else { CUBIC[f as usize] };
                let mut sum = 32;
                for (n,c) in filter.into_iter().enumerate() { sum += c*sample(base+n as i32); }
                (sum>>6).clamp(0,max)
            } else { ((32-f)*sample(base+1)+f*sample(base+2)+16)>>5 };
        }
        Ok(())
    }

    fn combine(&self, w: usize, h: usize, mode: i32, max: i32, out: &mut [i32]) {
        let flat = matches!(mode,0|1);
        let axis = matches!(mode,18|50);
        let inv = if flat || axis { 0 } else { angle(mode).1 };
        let scale = if flat || axis { ((w.ilog2()+h.ilog2()-2)>>2) as i32 } else {
            let n = if mode > 50 { h } else { w };
            (8+n.ilog2() as i32-(3*inv-2).ilog2() as i32).min(2)
        };
        if scale < 0 { return; }
        let weight = |i:usize| 32>>((2*i)>>scale).min(6);
        let diff = |v:i32,edge:&[i32],i:usize,j:usize| {
            if axis { edge[i+1]-edge[0] } else {
                let offset = ((j as i32+1)*inv+256)>>9;
                edge[(i+1+offset as usize).min(edge.len()-1)]-v
            }
        };
        for (i,v) in out.iter_mut().enumerate() {
            let (x,y) = (i%w,i/w);
            let a = if mode <= 18 { weight(y)*diff(*v,&self.top,x,y) } else { 0 };
            let b = if flat || mode >= 50 { weight(x)*diff(*v,&self.left,y,x) } else { 0 };
            *v = (*v+((a+b+32)>>6)).clamp(0,max);
        }
    }
}

// Keep the specified order of comparisons even for ties. Equal lumas
// need not have equal chromas, and a different grouping changes the fit.
fn fit(mut p: [(i32,i32);4]) -> (i32,i32,i32) {
    if p[0].0 > p[2].0 { p.swap(0,2); }
    if p[1].0 > p[3].0 { p.swap(1,3); }
    if p[0].0 > p[3].0 { p.swap(0,1); p.swap(2,3); }
    if p[2].0 > p[1].0 { p.swap(2,1); }
    let mean = |i:usize| ((p[i].0+p[i+2].0+1)>>1,(p[i].1+p[i+2].1+1)>>1);
    let (y0,c0) = mean(0);
    let (y1,c1) = mean(1);
    let d = y1-y0;
    if d == 0 || c0 == c1 { return (0,c0,0); }
    let x = d.ilog2() as i32;
    let norm = ((d<<4)>>x)&15;
    let y = (c1-c0).abs().ilog2() as i32+1;
    let factor = [8,15,14,13,13,12,12,11,11,10,10,9,9,9,9,8][norm as usize];
    let mut a = ((c1-c0)*factor+(1<<(y-1)))>>y;
    let k = 3+x+(norm != 0) as i32-y;
    if k < 1 { a = 15*a.signum(); }
    (a,c0-((a*y0)>>k.max(1)),k.max(1))
}

impl Coding<'_,'_> {
    fn cross_component(&self, r: Rect, cu: Rect, mode: i32, e: &Edges, out: &mut [i32]) -> R<()> {
        let (sx,sy) = self.sub;
        let (x,y) = (r.x*sx,r.y*sy);
        let (w,h) = (r.w,r.h);
        let has = |i:usize,j:usize| previous(cu,r,i/sx,j/sy) || self.neighbour(1,i,j).is_some();
        let left = has(x.wrapping_sub(1),y);
        let top = has(x,y.wrapping_sub(1));
        let nt = if !top || mode == 82 { 0 } else if mode == 81 { w }
            else { w+(w..w+w.min(h)).take_while(|&i| has(x+sx*i,y-1)).count() };
        let nl = if !left || mode == 83 { 0 } else if mode == 81 { h }
            else { h+(h..h+h.min(w)).take_while(|&i| has(x-1,y+sy*i)).count() };
        if nt+nl == 0 { out.fill(1<<(self.s.depth-1)); return Ok(()); }
        let stride = self.p.w as usize;
        let sample = |i:i32,j:i32| {
            let u = x.saturating_add_signed(if !left { i.max(0) } else { i } as isize);
            let v = y.saturating_add_signed(if !top { j.max(0) } else { j } as isize);
            self.canvas.planes[0][v*stride+u] as i32
        };
        let luma = |i:i32,j:i32| {
            if sx == 1 { return sample(i,j); }
            let u = i*2;
            let row = |v| sample(u-1,v)+2*sample(u,v)+sample(u+1,v);
            if sy == 1 || j == -1 && y.is_multiple_of(self.ctu) { return (row(j)+2)>>2; }
            let v = j*2;
            if self.s.tools.collocated[1] {
                (row(v)+2*sample(u,v)+sample(u,v-1)+sample(u,v+1)+4)>>3
            } else { (row(v)+row(v+1)+4)>>3 }
        };
        let four = (nt == 0 || nl == 0) as usize;
        let mut p = [(0,0);4];
        let mut count = 0;
        for (side,n) in [nt,nl].into_iter().enumerate() {
            for pos in 0..n.min(2<<four) {
                let i = (n>>(2+four))+pos*(n>>(1+four)).max(1);
                p[count] = if side == 0 { (luma(i as i32,-1),e.top[1+i]) }
                    else { (luma(-1,i as i32),e.left[1+i]) };
                count += 1;
            }
        }
        if count == 2 { p = [p[1],p[0],p[1],p[0]]; }
        else { check(count == 4,"invalid VVC cross-component sample count")?; }
        let (a,b,k) = fit(p);
        for (i,v) in out.iter_mut().enumerate() {
            *v = (((luma((i%w) as i32,(i/w) as i32)*a)>>k)+b).clamp(0,(1<<self.s.depth)-1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_model_pairs_and_ties() {
        assert_eq!(fit([(1,10),(17,18),(1,10),(17,18)]),(4,10,3));
        assert_eq!(fit([(17,10),(1,18),(17,10),(1,18)]),(-4,19,3));
        assert_eq!(fit([(5,0),(5,7),(5,3),(5,8)]),(0,2,0));
    }

    #[test]
    fn substitution_smoothing_and_dc() {
        let e = extend(vec![-1,-1,6,2,-1,12,8],3,512,true);
        assert_eq!(e.left,[3,5,6,6]);
        assert_eq!(e.top,[3,5,9,8]);
        assert_eq!(e.dc(2,2,0),6);
        assert_eq!(e.dc(2,1,0),7);
        assert_eq!(e.dc(1,2,0),6);
    }

    #[test]
    fn constant_lines_preserved_in_every_direction() {
        let e = extend(vec![-1;39],19,721,false);
        let mut a = [0;64];
        for mode in (-14..0).chain(2..=80) {
            for line in [0,1,2] {
                e.angular(&mut a,Direction { w:8,h:8,mode,line,luma:true,gaussian:false,max:1023 }).unwrap();
                if line == 0 && !(19..50).contains(&mode) { e.combine(8,8,mode,1023,&mut a); }
                assert_eq!(a,[721;64]);
            }
        }
        assert_eq!(angle(-14),(512,32));
        assert_eq!(angle(66),(32,512));
        assert_eq!(angle(34),(-32,512));
    }
}

impl Edges {
    fn matrix(&self, w: usize, h: usize, (transpose,mode): (bool,u32), max: i32, out: &mut [i32]) -> R<()> {
        use weights::*;
        let (n,m,limit) = match (w,h) {
            (4,4) => (4,2,16),
            (4,_)|(_,4)|(8,8) => (4,4,8),
            _ => (8,4,6),
        };
        check(w.min(h) >= n && mode < limit,"invalid VVC matrix mode or block size")?;
        let mut input = [0;8];
        for (i,(edge,size)) in [(&self.top,w),(&self.left,h)].into_iter().enumerate() {
            let step = size/m;
            let base = (i^transpose as usize)*m;
            for (j,chunk) in edge[1..=size].chunks_exact(step).enumerate() {
                input[base+j] = (chunk.iter().sum::<i32>()+step as i32/2)/step as i32;
            }
        }
        let origin = input[0];
        input[0] = (max+1)/2;
        let samples = &input[(n == 8) as usize..2*m];
        let (dx,dy) = (w/n,h/n);
        let blend = |a:i32,b:i32,t:usize,d:usize| (a*(d-t) as i32+b*t as i32+d as i32/2)/d as i32;
        for y in 0..n {
            let row = ((y+1)*dy-1)*w;
            let mut prev = self.left[(y+1)*dy];
            for x in 0..n {
                let at = mode as usize*n*n+if transpose { x*n+y } else { y*n+x };
                let weights: &[u8] = if n == 8 { &W2[at] } else if m == 2 { &W0[at] } else { &W1[at] };
                let mut sum = 32;
                for (&s,&v) in samples.iter().zip(weights) { sum += (s-origin)*(v as i32-32); }
                let next = (origin+(sum>>6)).clamp(0,max);
                for i in 0..dx { out[row+x*dx+i] = blend(prev,next,i+1,dx); }
                prev = next;
            }
            for x in 0..w {
                let a = if y == 0 { self.top[x+1] } else { out[row-dy*w+x] };
                for i in 1..dy { out[row-i*w+x] = blend(out[row+x],a,i,dy); }
            }
        }
        Ok(())
    }
}

#[test]
fn matrix_tables_and_transposition() {
    use weights::*;
    let sum = |a:&[u8]| a.iter().map(|&v| v as u32).sum::<u32>();
    assert_eq!([sum(W0.as_flattened()),sum(W1.as_flattened()),sum(W2.as_flattened())],[45638,40817,111825]);
    let e = Edges { top:vec![0,10,10,20,20],left:vec![0,30,30,40,40] };
    let mut out = [0;16];
    e.matrix(4,4,(false,0),255,&mut out).unwrap();
    assert_eq!(out[0],26);
    let mut tr = [0;16];
    Edges { top:e.left,left:e.top }.matrix(4,4,(true,0),255,&mut tr).unwrap();
    for i in 0..16 { assert_eq!(out[i],tr[(i%4)*4+i/4]); }
}

impl Coding<'_,'_> {
    pub(super) fn combine_planar(&self, r: Rect, samples: &mut [Vec<i32>]) {
        let a = self.neighbour(0,r.x.wrapping_sub(1),r.y+r.h-1);
        let b = self.neighbour(0,r.x+r.w-1,r.y.wrapping_sub(1));
        let weight = 1+[a,b].into_iter().flatten().filter(|c| c.intra).count() as i32;
        for (k,plane) in samples.iter_mut().enumerate() {
            let rect = if k == 0 { r } else { r.plane(self.sub) };
            let (w,h) = (rect.w,rect.h);
            if w < 4 { continue; }
            let tb = Transform { rect,k,skip:false,joint:0,data:Vec::new() };
            let edge = self.references(&tb,r,0,rect,k == 0 && w*h > 32);
            let mut intra = vec![0;w*h];
            edge.planar(w,h,&mut intra);
            if h >= 4 { edge.combine(w,h,0,(1<<self.s.depth)-1,&mut intra); }
            for (v,p) in plane.iter_mut().zip(intra) { *v = (*v*(4-weight)+p*weight+2)>>2; }
        }
    }
}
