//! VP9 §8.8, 4:2:0, sharpness zero, no level deltas, ALLOW_8X8.
use super::lossy::Picture;

struct Filter {
    scale:i32, limit:i32, boundary:i32, threshold:i32,
}

impl Filter {
    fn new(strength:usize,depth:usize) -> Self {
        let scale=1<<(depth-8);
        let lvl=strength as i32;
        Self {scale,limit:lvl*scale,boundary:(3*lvl+4)*scale,threshold:(lvl>>4)*scale}
    }

    fn sample(&self,plane:&mut [i32],pos:usize,stride:usize,wide:bool) {
        let base=pos-4*stride;
        let s:[i32;8]=std::array::from_fn(|i| plane[base+i*stride]);
        let [p3,p2,p1,p0,q0,q1,q2,q3]=s;
        if 2*(p0-q0).abs()+(p1-q1).abs()/2>self.boundary { return; }
        let near=(p1-p0).abs().max((q1-q0).abs());
        if near>self.limit || (p3-p2).abs()>self.limit || (p2-p1).abs()>self.limit
            || (q3-q2).abs()>self.limit || (q2-q1).abs()>self.limit { return; }
        if wide && near<=self.scale && (p3-p0).abs()<=self.scale && (p2-p0).abs()<=self.scale
            && (q3-q0).abs()<=self.scale && (q2-q0).abs()<=self.scale {
            // Seven taps with a double weight at the centre. Repeated
            // endpoint samples replace taps beyond the eight inputs.
            let mut sum=3*p3+p2+p1+p0+q0;
            for i in 1usize..7 {
                plane[base+i*stride]=(sum+s[i]+4)>>3;
                sum+=s[(i+4).min(7)]-s[i.saturating_sub(3)];
            }
            return;
        }

        let half=self.scale*128;
        let clamp=|x:i32| x.clamp(-half,half-1);
        let clip=|x:i32| x.clamp(0,2*half-1);
        let high=near>self.threshold;
        let adjust=if high {clamp(p1-q1)} else {0};
        let delta=clamp(adjust+3*(q0-p0));
        let d1=clamp(delta+4)>>3;
        let d2=clamp(delta+3)>>3;
        plane[pos-stride]=clip(p0+d2);
        plane[pos]=clip(q0-d1);
        if !high {
            let d=(d1+1)>>1;
            plane[pos-2*stride]=clip(p1+d);
            plane[pos+stride]=clip(q1-d);
        }
    }
}

pub(super) fn apply(rec:&mut Picture,strength:usize,sizes:&[usize],skipped_inter:&[bool]) {
    if strength==0 {return;}
    let filter=Filter::new(strength,rec.depth);
    let (cols,rows)=(rec.w/8,rec.h/8);
    // Complete both directions in each superblock before entering the
    // next. A neighbouring superblock may read the filtered samples.
    for sy in (0..rows).step_by(8) {
        for sx in (0..cols).step_by(8) {
            for k in 0..3 {
                let chroma=k!=0;
                let width=if chroma {rec.w/2} else {rec.w};
                let span=if chroma {4} else {8};
                for vertical in [true,false] {
                    let (step,along)=if vertical {(1,width)} else {(width,1)};
                    for y in sy..(sy+8).min(rows) {
                        for x in sx..(sx+8).min(cols) {
                            let edge=if vertical {x} else {y};
                            if edge==0 {continue;}
                            // Chroma uses the context of the top-left cell
                            // of each 2x2 group, including at a partial edge.
                            let i=if chroma {(y&!1)*cols+(x&!1)} else {y*cols+x};
                            let small=chroma && sizes[i]==8;
                            let block=edge%2==0 || (!chroma && sizes[i]==8);
                            if !block {
                                if skipped_inter[i] {continue;}
                                if chroma && (!small || (!vertical && x+1==cols && cols%2==1)) {
                                    continue;
                                }
                            }
                            // A multiple of 32 plane samples promotes a
                            // four-sample transform to the wider filter.
                            let wide=!small || edge%8==0;
                            let start=(y*width+x)*span;
                            for j in 0..span {
                                filter.sample(&mut rec.planes[k],start+j*along,step,wide);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w:usize,h:usize) -> Picture {
        Picture {w,h,depth:8,planes:std::array::from_fn(|k| vec![10;w*h/if k==0 {1} else {4}])}
    }

    #[test]
    fn skipped_luma() {
        let mut rec=picture(16,16);
        for line in rec.planes[0].as_chunks_mut::<16>().0 { line[8..].fill(26); }
        let original=rec.planes[0].clone();
        apply(&mut rec,32,&[16;4],&[true;4]);
        assert_eq!(rec.planes[0],original);
        apply(&mut rec,32,&[16;4],&[false;4]);
        assert_eq!(&rec.planes[0][4..12],&[10,12,14,16,20,22,24,26]);
        rec.planes[0]=original;
        apply(&mut rec,32,&[8;4],&[true;4]);
        assert_eq!(&rec.planes[0][4..12],&[10,12,14,16,20,22,24,26]);
    }

    #[test]
    fn chroma_width() {
        // Two equal steps in 4x4 chroma. Only the one at x=32
        // receives the wider filter, across the superblock boundary.
        let mut rec=picture(80,8);
        for line in rec.planes[1].as_chunks_mut::<40>().0 {
            line[8..32].fill(26);
        }
        apply(&mut rec,32,&[8;10],&[false;10]);
        assert_eq!(&rec.planes[1][4..12],&[10,10,13,16,20,23,26,26]);
        assert_eq!(&rec.planes[1][28..36],&[26,24,22,20,16,14,12,10]);
    }

    #[test]
    fn last_chroma_column() {
        let mut rec=picture(24,16);
        rec.planes[2][4*12..].fill(26);
        apply(&mut rec,32,&[8;6],&[false;6]);
        assert_eq!(&rec.planes[2][4*12..5*12],&[20,20,20,20,20,20,20,20,26,26,26,26]);
    }

    #[test]
    fn high_depth_mask() {
        let mut values=[100,100,100,100,164,164,164,164];
        Filter::new(11,10).sample(&mut values,4,1,true);
        assert_eq!(values,[100,100,100,100,164,164,164,164]);
        Filter::new(12,10).sample(&mut values,4,1,true);
        assert_eq!(values,[100,108,116,124,140,148,156,164]);
        let mut detail=[7,7,7,10,18,21,21,21];
        Filter::new(32,8).sample(&mut detail,4,1,true);
        assert_eq!(detail,[7,7,7,11,17,21,21,21]);
    }
}
