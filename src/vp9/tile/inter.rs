//! Motion compensation (§8.5.2). The integer reference position
//! uses plane coordinates, the phase uses luma coordinates.
use super::*;

fn average(mvs: &[Mv;4], i: usize, sx: usize, sy: usize) -> Mv {
    if sx+sy == 0 { return mvs[i]; }
    let mut sum = [0;2];
    for y in 0..=sy {
        for x in 0..=sx {
            let v = mvs[i+y*2+x];
            sum[0] += v[0];
            sum[1] += v[1];
        }
    }
    let n = 1 << (sx+sy);
    sum.map(|v| (v+v.signum()*(n/2))/n)
}

struct Axis {
    sub: usize,
    origin: usize,
    length: usize,
    extent: usize,
    source: u32,
    target: u32,
}

impl Axis {
    fn scale(&self, at: usize, mv: i32) -> R<(i32,i32)> {
        require(self.source <= 2*self.target && self.target <= 16*self.source,"VP9 block scale out of range")?;
        let low = -16*(self.origin+self.length+4) as i32;
        let high = 16*(self.extent-self.origin+3) as i32;
        let delta = ((2*mv) >> self.sub).clamp(low,high);
        let scale = ((self.source as i64) << 14)/self.target as i64;
        let base = at as i64*scale >> 14;
        let phase = ((16*(at << self.sub) as i64*scale) >> 14)&15;
        let start = 16*base+phase+((delta as i64*scale) >> 14);
        Ok((start as i32,((16*scale) >> 14) as i32))
    }
}

struct Region {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    horizontal: (i32,i32),
    vertical: (i32,i32),
}

impl Region {
    fn sample(&self, dst: &mut Plane, src: &[u16], width: usize, filter: usize, blend: bool) {
        let last = (src.len()/width) as i32-1;
        let (x,dx) = self.horizontal;
        let (y,dy) = self.vertical;
        // Integer motion within the reference picture needs neither
        // interpolation pass. Leave edge extension to the general case.
        if dx == 16 && dy == 16 && (x|y)&15 == 0 && x >= 0 && y >= 0 &&
            (x >> 4) as usize+self.w <= width && (y >> 4) as usize+self.h <= last as usize+1 {
            let mut input = (y >> 4) as usize*width+(x >> 4) as usize;
            let mut output = self.y*dst.stride+self.x;
            for _ in 0..self.h {
                let row = &src[input..input+self.w];
                let out = &mut dst.data[output..output+self.w];
                if blend {
                    for (d,&s) in out.iter_mut().zip(row) { *d = (*d+s+1) >> 1; }
                } else { out.copy_from_slice(row); }
                input += width;
                output += dst.stride;
            }
            return;
        }
        self.interpolate(dst,src,width,filter,blend);
    }

    fn interpolate(&self, dst: &mut Plane, src: &[u16], width: usize, filter: usize, blend: bool) {
        let taps = &SUBPEL_FILTERS[filter];
        let last = (src.len()/width) as i32-1;
        let (x,dx) = self.horizontal;
        let (y,dy) = self.vertical;
        let rows = (((self.h-1)*dy as usize+15) >> 4)+8;
        let max = (1 << dst.depth)-1;
        let mut tmp = [0u16;134*64];
        for r in 0..rows {
            let base = ((y >> 4)+r as i32-3).clamp(0,last) as usize*width;
            for c in 0..self.w {
                let p = x+c as i32*dx;
                let mut sum = 0;
                for (k,&v) in taps[(p&15) as usize].iter().enumerate() {
                    let col = ((p >> 4)+k as i32-3).clamp(0,width as i32-1);
                    sum += v*src[base+col as usize] as i32;
                }
                tmp[r*self.w+c] = ((sum+64) >> 7).clamp(0,max) as u16;
            }
        }
        for r in 0..self.h {
            let p = (y&15)+dy*r as i32;
            let start = (self.y+r)*dst.stride+self.x;
            for c in 0..self.w {
                let mut sum = 0;
                for (k,&v) in taps[(p&15) as usize].iter().enumerate() {
                    sum += v*tmp[((p >> 4) as usize+k)*self.w+c] as i32;
                }
                let s = ((sum+64) >> 7).clamp(0,max) as u16;
                let out = &mut dst.data[start+c];
                *out = if blend { (*out+s+1) >> 1 } else { s };
            }
        }
    }
}

impl Saved {
    pub(super) fn predict(&self, h: &Header, b: &Info, p: usize, plane: &mut Plane,
                          (x0,y0): (usize,usize), origin: usize) -> R<()> {
        let (sx,sy) = shifts(h,p);
        let offset = origin*8 >> sx;
        let width = (8*NUM_8X8_BLOCKS_WIDE_LOOKUP[b.size]) >> sx;
        let height = (8*NUM_8X8_BLOCKS_HIGH_LOOKUP[b.size]) >> sy;
        let (w,bh) = if b.size < 3 { (4,4) } else { (width,height) };
        for (j,&reference) in b.refs.iter().enumerate() {
            if reference == 0 { continue; }
            let slot = h.refs[reference as usize-1];
            let src = self.get(slot)?;
            let ax = Axis { sub:sx,origin:x0+offset,length:width,extent:h.width.div_ceil(8) as usize*8 >> sx,source:src.width,target:h.width };
            let ay = Axis { sub:sy,origin:y0,length:height,extent:plane.height,source:src.height,target:h.height };
            let stride = (src.width as usize).div_ceil(1 << sx);
            let mut i = 0;
            for y in (y0..y0+height).step_by(bh) {
                for x in (x0..x0+width).step_by(w) {
                    let [row,col] = average(&b.mv[j],i,sx,sy);
                    let horizontal = ax.scale(x+offset,col)?;
                    let vertical = ay.scale(y,row)?;
                    let area = Region { x,y,w,h:bh,horizontal,vertical };
                    area.sample(plane,&src.planes[p],stride,b.filter,j != 0);
                    i += 1;
                }
            }
        }
        Ok(())
    }
}

#[test]
fn chroma_rounding_and_scale() {
    let m = [[-1,2],[-2,5],[-3,8],[-4,9]];
    assert_eq!(average(&m,0,1,1),[-3,6]);
    assert_eq!(average(&m,1,1,0),[-3,7]);
    assert_eq!(average(&m,0,0,1),[-2,5]);
    let a = Axis { sub:1,origin:4,length:8,extent:32,source:80,target:64 };
    assert_eq!(a.scale(5,-1).unwrap(),(102,20));
    assert_eq!(a.scale(4,0).unwrap(),(80,20));
}
