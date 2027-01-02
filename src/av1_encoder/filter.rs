//! AV1 §7.14 luma deblocking, with equal levels, sharpness zero and no deltas.
use super::lossy::Picture;

struct Limits {
    level:i32, boundary:i32, variance:i32, unit:i32,
}

impl Limits {
    fn new(strength:usize,depth:usize) -> Self {
        let level=strength as i32;
        let unit=1<<(depth-8);
        Self {level:level*unit,boundary:(3*level+4)*unit,variance:(level>>4)*unit,unit}
    }

    fn filter(&self,pixels:&mut [i32],at:usize,step:usize,long:bool) {
        let p=|i:usize| pixels[at-(i+1)*step];
        let q=|i:usize| pixels[at+i*step];
        let (p0,p1,q0,q1)=(p(0),p(1),q(0),q(1));
        if 2*(p0-q0).abs()+(p1-q1).abs()/2>self.boundary {return;}
        let variation=(p1-p0).abs().max((q1-q0).abs());
        if variation>self.level {return;}
        for i in 2..=3 {
            if (p(i)-p(i-1)).abs()>self.level || (q(i)-q(i-1)).abs()>self.level {return;}
        }
        let flat=|i| (p(i)-p0).abs()<=self.unit && (q(i)-q0).abs()<=self.unit;
        if (1..=3).all(flat) {
            if long && (4..=6).all(flat) { wide::<6>(pixels,at,step); }
            else { wide::<3>(pixels,at,step); }
            return;
        }

        // The midpoint cancels in differences. Clamp the signed adjustment
        // and clip the adjusted pixels in their original unsigned range.
        let hev=variation>self.variance;
        let half=128*self.unit;
        let signed=|v:i32| v.clamp(-half,half-1);
        let pixel=|v:i32| v.clamp(0,2*half-1);
        let outer=if hev {signed(p1-q1)} else {0};
        let delta=signed(outer+3*(q0-p0));
        let first=signed(delta+4)>>3;
        let second=signed(delta+3)>>3;
        pixels[at]=pixel(q0-first);
        pixels[at-step]=pixel(p0+second);
        if !hev {
            let extra=(first+1)>>1;
            pixels[at+step]=pixel(q1-extra);
            pixels[at-2*step]=pixel(p1+extra);
        }
    }
}

// Keep the original taps while writing the results. Slide the uniform
// part of the kernel and add the extra weights at its centre (§7.14.6.4).
fn wide<const R:usize>(pixels:&mut [i32],at:usize,step:usize) {
    let start=at-(R+1)*step;
    let mut samples=[0;14];
    for (i,v) in samples[..2*R+2].iter_mut().enumerate() {
        *v=pixels[start+i*step];
    }
    let mut sum=samples[0]*(R as i32-1)+samples[..R+2].iter().sum::<i32>();
    for i in 1..=2*R {
        let value=if R==3 {
            (sum+samples[i]+4)>>3
        } else {
            (sum+samples[i-1]+samples[i]+samples[i+1]+8)>>4
        };
        pixels[start+i*step]=value;
        sum+=samples[(i+R+1).min(2*R+1)]-samples[i.saturating_sub(R)];
    }
}

pub(super) fn apply(rec:&mut Picture,strength:usize,sizes:&[usize]) {
    if strength==0 {return;}
    let limits=Limits::new(strength,rec.depth);
    let cols=rec.w/8;
    // Every transform here covers its prediction block. Filter vertical
    // boundaries first so the horizontal pass reads the resulting pixels.
    for vertical in [true,false] {
        let (step,along,previous)=if vertical {(1,rec.w,1)} else {(rec.w,1,cols)};
        for y in (0..rec.h).step_by(8) {
            for x in (0..rec.w).step_by(8) {
                let i=y/8*cols+x/8;
                let position=if vertical {x} else {y};
                if position==0 || !position.is_multiple_of(sizes[i]) {continue;}
                let long=sizes[i].min(sizes[i-previous])==16;
                for j in 0..8 {
                    limits.filter(&mut rec.planes[0],y*rec.w+x+j*along,step,long);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(depth:usize) -> Picture {
        let mut y=vec![10;32*16];
        for row in y.as_chunks_mut::<32>().0 { row[16..].fill(26); }
        Picture {depth,w:32,h:16,planes:[y,vec![7;128],vec![8;128]]}
    }

    #[test]
    fn step_response() {
        let mut rec=picture(8);
        apply(&mut rec,32,&[16;8]);
        // On a step of height 16 the increment equals the weight of the
        // taps that reach the right side of the boundary.
        assert_eq!(&rec.planes[0][9..23],&[10,11,12,13,14,15,17,19,21,22,23,24,25,26]);
        assert_eq!(rec.planes[1],vec![7;128]);
        assert_eq!(rec.planes[2],vec![8;128]);
        let mut rec=picture(8);
        apply(&mut rec,32,&[8,8,16,16,8,8,16,16]);
        assert_eq!(&rec.planes[0][12..20],&[10,12,14,16,20,22,24,26]);
    }

    #[test]
    fn horizontal_edges() {
        let mut rec=picture(10);
        rec.planes[0][..256].fill(100);
        rec.planes[0][256..].fill(164);
        let original=rec.planes[0].clone();
        apply(&mut rec,63,&[16;8]);
        assert_eq!(rec.planes[0],original);
        apply(&mut rec,11,&[8;8]);
        assert_eq!(rec.planes[0],original);
        apply(&mut rec,12,&[8;8]);
        for (row,v) in rec.planes[0].as_chunks::<32>().0[4..12].iter().zip([100,108,116,124,140,148,156,164]) {
            assert_eq!(*row,[v;32]);
        }
    }

    #[test]
    fn narrow_filter() {
        let limits=Limits::new(32,8);
        let mut low=[8,9,10,10,18,18,19,20];
        limits.filter(&mut low,4,1,false);
        assert_eq!(low,[8,9,12,13,15,16,19,20]);
        let mut high=[7,7,7,10,18,21,21,21];
        limits.filter(&mut high,4,1,false);
        assert_eq!(high,[7,7,7,11,17,21,21,21]);
        let mut edge=[0,0,0,0,255,255,255,255];
        limits.filter(&mut edge,4,1,false);
        assert_eq!(edge,[0,0,0,0,255,255,255,255]);
    }
}
