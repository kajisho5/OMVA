//! Motion vector syntax and spatial candidates (§§5.11, 7.10).
use super::*;

// Row, column in eighths of a luma sample.
pub(super) type Mv = [i32;2];

impl Tile<'_> {
    pub(super) fn vector(&mut self, mut pred: Mv, copy: bool) -> R<Mv> {
        let k = copy as usize;
        let c = &mut self.c;
        let r = &mut self.r;
        let joint = r.read(&mut c.mv_joint[k])?;
        for (i,v) in pred.iter_mut().enumerate() {
            if joint & (2 >> i) == 0 { continue; }
            let negative = r.read(&mut c.mv_sign[k][i])? != 0;
            let class = r.read(&mut c.mv_class[k][i])?;
            let integer = if class == 0 { r.read(&mut c.mv_class0_bit[k][i])? } else {
                let mut bits = 1 << class;
                for j in 0..class { bits |= r.read(&mut c.mv_bit[k][i][j])? << j; }
                bits
            };
            let frac = if self.h.integer { 3 } else if class == 0 {
                r.read(&mut c.mv_class0_fr[k][i][integer])?
            } else { r.read(&mut c.mv_fr[k][i])? };
            let hp = if !self.h.high_precision { 1 } else if class == 0 {
                r.read(&mut c.mv_class0_hp[k][i])?
            } else { r.read(&mut c.mv_hp[k][i])? };
            let mag = (integer*8+frac*2+hp+1) as i32;
            *v += if negative { -mag } else { mag };
        }
        require(pred.iter().all(|v| v.abs() < 16384),"AV1 motion vector outside signed 15-bit range")?;
        Ok(pred)
    }

    fn scan_line(&self, b: &Block, col: bool, distance: usize, mut visit: impl FnMut(Info,usize)) {
        let (u,v,n,edge,start) = if col { (b.y,b.x,b.h(),self.bottom,self.left) }
            else { (b.x,b.y,b.w(),self.right,self.top) };
        let d = distance*4-if distance > 1 { v&4 } else { 0 };
        if v < start+d { return; }
        let first = if distance > 1 { u|4 } else { u };
        let min = if n >= 64 { 16 } else if distance > 1 { 8 } else { 4 };
        let mut pos = first;
        while pos < edge.min(first+n.min(64)) {
            let info = if col { self.frame.info(v-d,pos) } else { self.frame.info(pos,v-d) };
            let sizes = if col { &NUM_4X4_BLOCKS_HIGH } else { &NUM_4X4_BLOCKS_WIDE };
            let step = (sizes[info.size as usize]*4).min(n).max(min);
            visit(info,step/2);
            pos += step;
        }
    }

    fn clamp(&self, b: &Block, mv: Mv) -> Mv {
        let p = &self.frame.planes[0];
        let limit = |v: i32, x: usize, n: usize, end: usize| {
            v.clamp(-128-8*(x+n) as i32,128+8*(end-x) as i32)
        };
        [limit(mv[0],b.y,b.h(),p.h),limit(mv[1],b.x,b.w(),p.w)]
    }

    fn copy_predictor(&self, b: &Block) -> Mv {
        let mut stack = Vec::<(Mv,usize)>::new();
        let add = |stack: &mut Vec<(Mv,usize)>, info: Info, weight| {
            if !info.inter { return; }
            if let Some(entry) = stack.iter_mut().find(|entry| entry.0 == info.mv) {
                entry.1 += weight;
            } else if stack.len() < 8 { stack.push((info.mv,weight)); }
        };
        self.scan_line(b,false,1,|i,w| add(&mut stack,i,w));
        self.scan_line(b,true,1,|i,w| add(&mut stack,i,w));
        if b.y > self.top && b.w().max(b.h()) <= 64 && b.x+b.w() < self.right {
            add(&mut stack,self.frame.info(b.x+b.w(),b.y-1),4);
        }
        // A legal copy vector is never zero. Distant candidates only
        // supply a predictor if the first group was empty, but repeated
        // vectors still add weight to that first group.
        let nearest = stack.len();
        if b.x > self.left && b.y > self.top { add(&mut stack,self.frame.info(b.x-1,b.y-1),4); }
        for d in [3,5] {
            if d == 3 || b.h() > 4 { self.scan_line(b,false,d,|i,w| add(&mut stack,i,w)); }
            if d == 3 || b.w() > 4 { self.scan_line(b,true,d,|i,w| add(&mut stack,i,w)); }
        }
        if nearest > 0 { stack.truncate(nearest); }
        if let Some(&(mv,_)) = stack.iter().rev().max_by_key(|e| e.1) { return self.clamp(b,mv); }
        let sb = self.s.sb as i32;
        if b.y-self.top < sb as usize { [0,-8*(sb+256)] } else { [-8*sb,0] }
    }

    pub(super) fn copy_block(&mut self, b: &mut Block) -> R<()> {
        b.inter = true;
        b.mv = self.vector(self.copy_predictor(b),true)?;
        let [dy,dx] = b.mv.map(|v| v/8);
        let (x,y) = (b.x as i32+dx,b.y as i32+dy);
        let (right,bottom) = (x+b.w() as i32,y+b.h() as i32);
        let (sx,sy) = self.s.format.sub;
        let left = if b.chroma && b.w() == 4 && sx == 1 { x-4 } else { x };
        let top = if b.chroma && b.h() == 4 && sy == 1 { y-4 } else { y };
        require(left >= self.left as i32 && top >= self.top as i32 && right <= self.right as i32 &&
            bottom <= self.bottom as i32,"AV1 intra copy leaves tile")?;
        let sb = self.s.sb as i32;
        let rows = b.y as i32/sb-(bottom-1)/sb;
        let cols = b.x as i32/64-(right-1)/64;
        let pitch = (self.right-self.left).div_ceil(64) as i32;
        require(rows >= 0 && rows*pitch+cols > 4 && rows*(4+sb/64)+cols > 4,
            "AV1 intra copy violates superblock delay")?;
        for p in &mut self.frame.planes[..if b.chroma { 3 } else { 1 }] {
            let (w,h) = b.dimensions(p);
            let (x,y) = ((b.x >> p.sx)&!3,(b.y >> p.sy)&!3);
            // Bilinear filtering at integer or half chroma positions.
            let (fx,fy) = ((dx & p.sx as i32) as usize,(dy & p.sy as i32) as usize);
            for j in y..y+h {
                for i in x..x+w {
                    let u = (i as i32+(dx >> p.sx)) as usize;
                    let v = (j as i32+(dy >> p.sy)) as usize;
                    let k = v*p.stride+u;
                    let l = k+fy*p.stride;
                    let sum = p.data[k]+p.data[k+fx]+p.data[l]+p.data[l+fx];
                    p.data[j*p.stride+i] = (sum+2)/4;
                }
            }
        }
        Ok(())
    }
}
