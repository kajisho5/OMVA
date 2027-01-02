//! Inverse mapping on native component grids. Coordinates are in sample units.
use crate::{corrupt,math,unsupported,PErr,R};

fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }

use super::Layout;

#[derive(Clone,Copy)]
pub struct Plane<'a> { w:usize,h:usize,bits:u8,p:&'a [u16] }

pub fn planes(layout:Layout,w:usize,h:usize,bits:u8,p:[&[u16];3]) -> R<[Plane<'_>;3]> {
    let (a,b) = match layout {
        Layout::Yuv420 => (2,2), Layout::Yuv422 => (2,1), _ => (1,1),
    };
    let (cw,ch) = (w.div_ceil(a),h.div_ceil(b));
    Ok([Plane::new(w,h,bits,p[0])?,Plane::new(cw,ch,bits,p[1])?,Plane::new(cw,ch,bits,p[2])?])
}

fn area(w:usize,h:usize) -> R<usize> {
    let n = w.checked_mul(h).ok_or_else(|| bad("geometry area overflow"))?;
    if n==0 { return Err(bad("empty geometry grid")); }
    if n>32*1024*1024 {
        return Err(unsupported("unsupported_format","geometry plane exceeds 32 Mi samples"));
    }
    Ok(n)
}

#[derive(Clone,Copy)]
pub enum Warp<'a> {
    Zoom { factor:f64, pan_x:f64, pan_y:f64 },
    Scroll(i32,i32),
    Shear { horizontal:f64, vertical:f64 },
    Displace(&'a [[i16;2]]),
    /// Forward coefficients mapping ideal radius to measured radius.
    Lens { k1:f64,k2:f64 },
}

pub enum Stereo { SideBySide,TopBottom,AlternatingRows }

impl<'a> Plane<'a> {
    pub fn new(w:usize,h:usize,bits:u8,p:&'a [u16]) -> R<Self> {
        if !(8..=16).contains(&bits) {
            return Err(unsupported("unsupported_format","geometry requires 8 to 16 bits"));
        }
        if area(w,h)?!=p.len() || p.iter().any(|&x| x as u32>=1<<bits) {
            return Err(bad("geometry plane length or code value is invalid"));
        }
        Ok(Self {w,h,bits,p})
    }

    fn read(self,x:f64,y:f64,wrap_x:bool,wrap_y:bool) -> u16 {
        let index = |v:f64,n:usize,wrap:bool| {
            let i = v.round() as i64;
            if wrap { i.rem_euclid(n as i64) as usize }
            else { i.clamp(0,n as i64-1) as usize }
        };
        self.p[index(y,self.h,wrap_y)*self.w+index(x,self.w,wrap_x)]
    }

    /// Nearest neighbour, extending the edge except for circular scroll.
    /// Pan is a source offset. Shear applies horizontal then vertical shear.
    pub fn warp(self,op:Warp<'_>) -> R<Vec<u16>> {
        let valid = match op {
            Warp::Zoom{factor,pan_x,pan_y} => (1e-6..=1e6).contains(&factor) &&
                pan_x.abs()<=1e9 && pan_y.abs()<=1e9,
            Warp::Shear{horizontal,vertical} => horizontal.abs()<=100. && vertical.abs()<=100.,
            Warp::Lens{k1,k2} => k1.abs()<=100. && k2.abs()<=100.,
            Warp::Displace(m) => m.len()==self.p.len(),
            Warp::Scroll(..) => true,
        };
        if !valid { return Err(bad("invalid geometry parameter or displacement length")); }
        let (cx,cy) = ((self.w-1) as f64/2.,(self.h-1) as f64/2.);
        let scale = self.w.max(self.h) as f64/2.;
        let mut out = Vec::with_capacity(self.p.len());
        for i in 0..self.p.len() {
            let (x,y) = ((i%self.w) as f64-cx,(i/self.w) as f64-cy);
            let (a,b) = match op {
                Warp::Zoom{factor,pan_x,pan_y} => (x/factor+pan_x,y/factor+pan_y),
                Warp::Scroll(dx,dy) => (x-dx as f64,y-dy as f64),
                Warp::Shear{horizontal,vertical} => {
                    let v = y-vertical*x;
                    (x-horizontal*v,v)
                }
                Warp::Displace(map) => (x+map[i][0] as f64,y+map[i][1] as f64),
                Warp::Lens{k1,k2} => {
                    let r2 = (x*x+y*y)/(scale*scale);
                    let f = 1.+r2*(k1+k2*r2);
                    (x*f,y*f)
                }
            };
            let wrap = matches!(op,Warp::Scroll(..));
            out.push(self.read(a+cx,b+cy,wrap,wrap));
        }
        Ok(out)
    }

    /// Rectilinear view into a full equirectangular panorama. Yaw and
    /// horizontal field of view are degrees. Positive pitch looks up.
    pub fn view(self,w:usize,h:usize,yaw:f64,pitch:f64,fov:f64) -> R<Vec<u16>> {
        let n = area(w,h)?;
        if !(-360.0..=360.).contains(&yaw) || !(-90.0..=90.).contains(&pitch) ||
            !(1.0..=179.).contains(&fov) {
            return Err(bad("invalid panorama orientation or field of view"));
        }
        // Every ray samples the same texel, including at the seam.
        if self.p.len()==1 { return Ok(vec![self.p[0];n]); }
        // Normalize before adding the per-ray longitude so equivalent
        // headings agree even when a ray lies on a texel boundary.
        let yaw = if yaw>=180. { yaw-360. } else if yaw< -180. { yaw+360. } else { yaw };
        let (c,s) = math::turn(pitch/180.);
        let (a,b) = math::turn(fov/360.);
        let focal = w as f64*0.5*a/b;
        let mut out = Vec::with_capacity(n);
        for y in 0..h {
            for x in 0..w {
                let right = x as f64-(w-1) as f64/2.;
                let up = (h-1) as f64/2.-y as f64;
                let forward = c*focal-s*up;
                let high = s*focal+c*up;
                let lon = math::degrees(forward,right)+yaw;
                let square = forward*forward+right*right;
                let mut horizontal = 0.;
                if square>0. {
                    horizontal = f64::from_bits((square.to_bits()>>1)+(1023<<51));
                    for _ in 0..7 { horizontal = 0.5*(horizontal+square/horizontal); }
                }
                let lat = math::degrees(horizontal,high);
                let u = ((lon+180.)*self.w as f64/360.).floor();
                let v = ((90.-lat)*self.h as f64/180.).floor();
                out.push(self.read(u,v,true,false));
            }
        }
        Ok(out)
    }

    pub fn pixel_art(self,factor:usize) -> R<Vec<u16>> {
        let n = self.p.len().checked_mul(factor).and_then(|x| x.checked_mul(factor))
            .ok_or_else(|| bad("pixel art area overflow"))?;
        area(n,1)?;
        let mut out = Vec::with_capacity(n);
        for row in self.p.chunks_exact(self.w) {
            for _ in 0..factor {
                for &v in row { out.extend(std::iter::repeat_n(v,factor)); }
            }
        }
        Ok(out)
    }

    /// Box radius grows by one every falloff rows outside the focus band.
    pub fn miniature(self,first:usize,last:usize,falloff:usize,radius:usize) -> R<Vec<u16>> {
        if first>last || last>=self.h || falloff==0 || radius>16 {
            return Err(bad("invalid miniature band, falloff or radius (maximum 16)"));
        }
        let mut out = Vec::with_capacity(self.p.len());
        for y in 0..self.h {
            let r = y.abs_diff(y.clamp(first,last)).div_ceil(falloff).min(radius);
            if r==0 {
                out.extend_from_slice(&self.p[y*self.w..(y+1)*self.w]);
                continue;
            }
            let top = y.saturating_sub(r);
            let bottom = (y+r+1).min(self.h);
            let column = |x:usize| -> u64 {
                (top..bottom).map(|j| u64::from(self.p[j*self.w+x])).sum()
            };
            // Only the entering and leaving columns change within a row.
            let mut sum = (0..r.min(self.w)).map(column).sum::<u64>();
            for x in 0..self.w {
                if x+r<self.w { sum += column(x+r); }
                if x>r { sum -= column(x-r-1); }
                let width = (x+r+1).min(self.w)-x.saturating_sub(r);
                let count = (width*(bottom-top)) as u64;
                out.push(((sum+count/2)/count) as u16);
            }
        }
        Ok(out)
    }

    /// Pack separate eye planes. Subsampled grids are packed per eye.
    pub fn stereo(self,right:Self,layout:Stereo) -> R<Vec<u16>> {
        if (self.w,self.h,self.bits)!=(right.w,right.h,right.bits) {
            return Err(bad("stereo eye dimensions or depths differ"));
        }
        let mut out = Vec::with_capacity(area(self.p.len(),2)?);
        let span = match layout { Stereo::TopBottom => self.p.len(), Stereo::AlternatingRows|Stereo::SideBySide => self.w };
        for (l,r) in self.p.chunks_exact(span).zip(right.p.chunks_exact(span)) {
            out.extend_from_slice(l);
            out.extend_from_slice(r);
        }
        Ok(out)
    }
}

impl Stereo {
    pub fn dimensions(&self,eye_width:usize,eye_height:usize) -> R<(usize,usize)> {
        let n = area(eye_width,eye_height)?;
        area(n,2)?;
        Ok(match self {
            Self::SideBySide => (eye_width*2,eye_height),
            Self::TopBottom|Self::AlternatingRows => (eye_width,eye_height*2),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equivalent_yaw_hits_the_same_meridian() {
        let samples:Vec<_> = (0..36).collect();
        let p = Plane::new(6,6,8,&samples).unwrap();
        assert_eq!(p.view(3,1,-180.,0.,90.).unwrap(),[23,18,18]);
        for yaw in [-120.,240.] {
            assert_eq!(p.view(1,1,yaw,0.,90.).unwrap(),[19]);
        }
        for yaw in [-360.,-270.,-180.,-90.,0.] {
            assert_eq!(p.view(7,5,yaw,30.,90.).unwrap(),p.view(7,5,yaw+360.,30.,90.).unwrap());
        }
        assert_eq!(p.view(1,1,0.,90.,90.).unwrap(),[3]);
        assert_eq!(p.view(1,1,0.,-90.,90.).unwrap(),[33]);
    }

    #[test]
    fn clipped_box_at_each_scale() {
        let pixels:Vec<_> = (0..63).map(|n| (n*37)%256).collect();
        let p = Plane::new(9,7,8,&pixels).unwrap();
        for (first,last,falloff,radius) in [(0,0,1,16),(2,4,2,2),(6,6,1,0)] {
            let result = p.miniature(first,last,falloff,radius).unwrap();
            for (i,&actual) in result.iter().enumerate() {
                let y = i/9;
                let r = y.abs_diff(y.clamp(first,last)).div_ceil(falloff).min(radius);
                let mut sum = 0;
                let mut count = 0;
                for (j,&v) in pixels.iter().enumerate() {
                    if (j%9).abs_diff(i%9)<=r && (j/9).abs_diff(y)<=r {
                        sum += u32::from(v);
                        count += 1;
                    }
                }
                assert_eq!(u32::from(actual),(sum+count/2)/count);
            }
        }
    }
}
