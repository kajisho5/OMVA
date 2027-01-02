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
        if self.source == self.target { return Ok((16*at as i32+delta,16)); }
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

/// The integer phase is the identity in all four filter banks.
#[inline]
fn transfer<T: Pixel>(out: &mut [T], src: &[T], blend: bool) {
    if blend {
        for (d,s) in out.iter_mut().zip(src) {
            *d = T::put((d.get()+s.get()+1) >> 1);
        }
    } else {
        out.copy_from_slice(src);
    }
}

/// Eight shifted rows, or eight shifts of one row, with one phase for
/// the entire output. Each slice covers the full width before filtering.
fn convolve<T: Pixel>(out: &mut [T], src: &[T], step: usize, taps: &[i32;8], max: i32, blend: bool) {
    match out.len() {
        4 => fixed::<T,4>(out,src,step,taps,max,blend),
        8 => fixed::<T,8>(out,src,step,taps,max,blend),
        16 => fixed::<T,16>(out,src,step,taps,max,blend),
        _ => fixed::<T,0>(out,src,step,taps,max,blend),
    }
}

fn fixed<T: Pixel, const W: usize>(out: &mut [T], src: &[T], step: usize, taps: &[i32;8], max: i32, blend: bool) {
    let out = if W == 0 { out } else { &mut out[..W] };
    let w = out.len();
    let rows = [0,1,2,3,4,5,6,7].map(|k| &src[k*step..][..w]);
    #[inline(always)]
    fn pixel<T: Pixel>(i: usize, rows: &[&[T];8], taps: &[i32;8], max: i32) -> i32 {
        if std::mem::size_of::<T>() == 1 {
            // The negative coefficients sum to at least -60 and the
            // positive ones to at most 188. Subtracting 128*128 puts
            // the final sum in i16. Modular partial sums give the same
            // result, while allowing eight neighbouring pixels per vector.
            let mut sum = 64i16-128*128;
            for k in 0..8 {
                sum = sum.wrapping_add((taps[k] as i16).wrapping_mul(rows[k][i].get() as i16));
            }
            i32::from((sum >> 7)+128).clamp(0,255)
        } else {
            // Even at 12 bits, 8 * 128 * 4095 + 64 fits comfortably.
            let mut sum = 64i32;
            for k in 0..8 {
                sum = sum.wrapping_add(taps[k].wrapping_mul(rows[k][i].get()));
            }
            (sum >> 7).max(0).min(max)
        }
    }
    if blend {
        for (i,d) in out.iter_mut().enumerate() { *d = T::put((d.get()+pixel(i,&rows,taps,max)+1) >> 1); }
    } else {
        for (i,d) in out.iter_mut().enumerate() { *d = T::put(pixel(i,&rows,taps,max)); }
    }
}

impl Region {
    #[inline]
    fn sample<T: Pixel>(&self, dst: &mut Plane<T>, src: &[T], width: usize, filter: usize, blend: bool) {
        let (x,dx) = self.horizontal;
        let (y,dy) = self.vertical;
        let left = x >> 4;
        let top = y >> 4;
        let height = src.len()/width;
        let inside_x = left >= 0 && left as usize+self.w <= width;
        if inside_x && dx == 16 && dy == 16 && (x|y)&15 == 0 &&
            top >= 0 && top as usize+self.h <= height {
            let mut input = top as usize*width+left as usize;
            let mut output = self.y*dst.stride+self.x;
            for _ in 0..self.h {
                transfer(&mut dst.data[output..output+self.w],&src[input..input+self.w],blend);
                input += width;
                output += dst.stride;
            }
            return;
        }
        let max = (1 << dst.depth)-1;
        let taps = &SUBPEL_FILTERS[filter];
        if (y|dy)&15 == 0 {
            let mut output = self.y*dst.stride+self.x;
            // Round and clip once, directly into the destination.
            for r in 0..self.h {
                let row = (top+r as i32*(dy >> 4)).clamp(0,height as i32-1) as usize;
                let input = &src[row*width..][..width];
                self.horizontal(&mut dst.data[output..output+self.w],input,taps,max,blend);
                output += dst.stride;
            }
        } else if dx == 16 && x&15 == 0 && inside_x && top >= 3 &&
            ((y+dy*(self.h as i32-1)) >> 4)+4 < height as i32 {
            let base = (top as usize-3)*width+left as usize;
            self.vertical(dst,&src[base..],width,taps,max,blend);
        } else {
            // Separate small and large blocks so a 4x4 prediction need
            // not initialise a full 64x134 intermediate array.
            let rows = (((self.h-1)*dy as usize+15) >> 4)+8;
            if rows*self.w <= 512 {
                self.both::<T,512>(dst,src,width,taps,blend,rows);
            } else {
                self.both::<T,{134*64}>(dst,src,width,taps,blend,rows);
            }
        }
    }

    fn horizontal<T: Pixel>(&self, out: &mut [T], row: &[T], taps: &[[i32;8];16], max: i32, blend: bool) {
        let (x,dx) = self.horizontal;
        let phase = x&15;
        let whole = phase == 0 && dx == 16;
        let left = if whole { x >> 4 } else { (x >> 4)-3 };
        let need = if whole { self.w } else { ((phase as usize+dx as usize*(self.w-1)) >> 4)+8 };
        let mut edge = [T::default();134];
        let src = if left >= 0 && left as usize+need <= row.len() {
            &row[left as usize..]
        } else {
            // Extend once, sharing the extra taps between neighbours.
            for (i,v) in edge[..need].iter_mut().enumerate() {
                *v = row[(left+i as i32).clamp(0,row.len() as i32-1) as usize];
            }
            &edge[..need]
        };
        if whole {
            transfer(out,&src[..self.w],blend);
        } else if dx == 16 {
            convolve(out,src,1,&taps[phase as usize],max,blend);
        } else {
            for (i,d) in out.iter_mut().enumerate() {
                let p = phase as usize+i*dx as usize;
                let window = &src[p >> 4..][..8];
                let sample = if p&15 == 0 {
                    window[3].get()
                } else {
                    let mut sum = 64i32;
                    for k in 0..8 {
                        sum = sum.wrapping_add(taps[p&15][k].wrapping_mul(window[k].get()));
                    }
                    (sum >> 7).clamp(0,max)
                };
                *d = T::put(if blend { (d.get()+sample+1) >> 1 } else { sample });
            }
        }
    }

    fn vertical<T: Pixel>(&self, dst: &mut Plane<T>, src: &[T], stride: usize, taps: &[[i32;8];16], max: i32, blend: bool) {
        let (y,dy) = self.vertical;
        let mut output = self.y*dst.stride+self.x;
        for r in 0..self.h {
            let p = (y&15)+dy*r as i32;
            let src = &src[(p >> 4) as usize*stride..];
            let out = &mut dst.data[output..output+self.w];
            if p&15 == 0 {
                transfer(out,&src[3*stride..][..self.w],blend);
            } else {
                convolve(out,src,stride,&taps[(p&15) as usize],max,blend);
            }
            output += dst.stride;
        }
    }

    #[inline(never)]
    fn both<T: Pixel, const N: usize>(&self, dst: &mut Plane<T>, src: &[T], width: usize,
                                      taps: &[[i32;8];16], blend: bool, rows: usize) {
        let temp = &mut [T::default();N][..rows*self.w];
        let top = (self.vertical.0 >> 4)-3;
        let last = (src.len()/width) as i32-1;
        let max = (1 << dst.depth)-1;
        for (r,out) in temp.chunks_exact_mut(self.w).enumerate() {
            let base = (top+r as i32).clamp(0,last) as usize*width;
            self.horizontal(out,&src[base..base+width],taps,max,false);
        }
        self.vertical(dst,temp,self.w,taps,max,blend);
    }
}

impl<T: Pixel> Saved<T> {
    pub(super) fn predict(&self, h: &Header, b: &Info, p: usize, plane: &mut Plane<T>,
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
                    let [row,col] = if b.size >= 3 { b.mv[j][0] } else { average(&b.mv[j],i,sx,sy) };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centred_byte_sums_fit() {
        for taps in SUBPEL_FILTERS.iter().flatten() {
            let sum = |negative| taps.iter().filter(|&&k| (k < 0) == negative).sum::<i32>();
            assert!(sum(true) >= -60 && sum(false) <= 188);
            assert!(i16::try_from(255*sum(true)+64-128*128).is_ok());
            assert!(i16::try_from(255*sum(false)+64-128*128).is_ok());
        }
    }

    /// Direct evaluation of both convolutions (§8.5.2.4) for each pixel,
    /// including phase zero and every tap that falls outside the image.
    fn compare<T: Pixel>(depth: u32) {
        let max = (1 << depth)-1;
        let (width,height) = (81,75);
        let src: Vec<T> = (0..width*height).map(|i| {
            T::put(match i%5 {
                0 => 0,
                1 => max,
                _ => (i as i32*727+i as i32/79*101)&max,
            })
        }).collect();
        let mut dst = Plane::<T>::new(80,72,depth);
        dst.data.resize(dst.stride*72,T::put(0));
        let mut check = |w,h,x,y,dx,dy,filter:usize,blend| {
            let region = Region { x:5,y:3,w,h,horizontal:(x,dx),vertical:(y,dy) };
            dst.data.fill(T::put(57));
            region.sample(&mut dst,&src,width,filter,blend);
            let taps = &SUBPEL_FILTERS[filter];
            let clip = |sum:i32| ((sum+64) >> 7).clamp(0,max);
            for j in 0..h {
                let py = y+dy*j as i32;
                let row = (3+j)*dst.stride+5;
                assert_eq!(dst.data[row-1].get(),57);
                assert_eq!(dst.data[row+w].get(),57);
                for i in 0..w {
                    let px = x+dx*i as i32;
                    let mut sum = 0;
                    for (r,&v) in taps[(py&15) as usize].iter().enumerate() {
                        let sy = ((py >> 4)+r as i32-3).clamp(0,height as i32-1) as usize;
                        let mut line = 0;
                        for (c,&u) in taps[(px&15) as usize].iter().enumerate() {
                            let sx = ((px >> 4)+c as i32-3).clamp(0,width as i32-1) as usize;
                            line += u*src[sy*width+sx].get();
                        }
                        sum += v*clip(line);
                    }
                    let expected = if blend { (clip(sum)+58) >> 1 } else { clip(sum) };
                    assert_eq!(dst.data[row+i].get(),expected,"{depth}-bit filter {filter} at ({px},{py})");
                }
            }
        };
        for f in 0..4 {
            for phase in 0..256 {
                check(4,4,96+(phase&15),128+(phase >> 4),16,16,f,phase%3 == 0);
            }
            for w in [8,16,32,64] {
                for blend in [false,true] {
                    check(w,w,127,135,16,16,f,blend);
                    check(w,w,128,135,16,16,f,blend);
                    check(w,w,127,128,16,16,f,blend);
                    check(w,w,-35,-16,16,16,f,blend);
                    check(w,w,144,192,16,16,f,blend);
                    check(w,w,-9,37,23,1,f,blend);
                    check(w,w,213,21,1,19,f,blend);
                    check(w,w,15,15,32,32,f,blend);
                    check(w,w,81,-16,17,32,f,blend);
                }
            }
        }
    }

    #[test]
    fn filters_match_the_two_clipped_passes() {
        compare::<u8>(8);
        compare::<u16>(10);
        compare::<u16>(12);
    }
}
