//! Progressive 25 Hz intra coding with the default weighting matrix.
use super::{block::{basis,Code},tables::{LUMA,CHROMA,ZERO,ZIG,INTRA},feature,invalid,R};

#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
    used: usize,
}

impl Writer {
    fn put(&mut self, n: usize, value: usize) {
        let mut left=n;
        while left!=0 {
            if self.used==0 { self.bytes.push(0); }
            let take=left.min(8-self.used);
            left-=take;
            let chunk=(value>>left)&((1<<take)-1);
            let k=self.bytes.len()-1;
            self.bytes[k]|=(chunk<<(8-self.used-take)) as u8;
            self.used=(self.used+take)&7;
        }
    }

    fn start(&mut self, code: u8) {
        self.used=0;
        self.bytes.extend_from_slice(&[0,0,1,code]);
    }

    fn sequence(&mut self, w: usize, h: usize, chroma: usize, rate: usize) {
        let vbv=if chroma==1 {597} else {2880};
        self.start(0xb3);
        self.put(12,w);
        self.put(12,h);
        self.put(4,1);
        self.put(4,3);
        self.put(18,rate/400);
        self.put(1,1);
        self.put(10,vbv);
        self.put(3,0);
        self.start(0xb5);
        self.put(4,1);
        self.put(8,if chroma==1 {0x44} else {0x82});
        self.put(1,1);
        self.put(2,chroma);
        self.put(4,0);
        self.put(12,(rate/400)>>18);
        self.put(1,1);
        self.put(8,vbv>>10);
        self.put(8,0);
    }

    fn picture(&mut self, n: usize, chroma: usize) {
        self.start(0);
        self.put(10,n);
        self.put(3,1);
        self.put(16,65535);
        self.put(1,0);
        self.start(0xb5);
        self.put(4,8);
        self.put(16,65535);
        self.put(2,0);
        self.put(2,3);
        self.put(7,0b0100000);
        self.put(1,usize::from(chroma==1));
        self.put(2,2);
    }

    fn vlc(&mut self, table: &[Code], key: i16) -> bool {
        if let Some(&(bits,len,_))=table.iter().find(|entry| entry.2==key) {
            self.put(len as usize,bits as usize);
            true
        } else { false }
    }

    fn block(&mut self, coeff: &[i32;64], dc: &mut i32, luma: bool, q: usize) -> R<()> {
        let mean=(coeff[0]+4)/8;
        let diff=mean-*dc;
        *dc=mean;
        let len=32-diff.unsigned_abs().leading_zeros() as usize;
        if !self.vlc(if luma {LUMA} else {CHROMA},len as i16) {
            return Err(invalid("unrepresentable DC difference"));
        }
        self.put(len,(diff-i32::from(diff<0)) as usize);
        if coeff[1..].iter().all(|&v| v==0) {
            self.put(2,2);
            return Ok(());
        }
        let mut run=0;
        for &k in &ZIG[1..] {
            let step=i32::from(INTRA[k])*q as i32;
            let magnitude=(coeff[k].abs()*8+step/2)/step;
            if magnitude==0 {
                run+=1;
                continue;
            }
            let negative=coeff[k]<0;
            if magnitude<=63 && self.vlc(ZERO,(run*64+magnitude as usize) as i16) {
                self.put(1,usize::from(negative));
            } else {
                self.put(6,1);
                self.put(6,run);
                self.put(12,if negative {-magnitude} else {magnitude} as usize);
            }
            run=0;
        }
        self.put(2,2);
        Ok(())
    }
}

// The forward matrix is the transpose of the Annex A inverse. Keep the
// horizontal result in Q14 and round only the final coefficient.
fn forward(samples: &[u8;64]) -> [i32;64] {
    let m=basis();
    let mut tmp=[0i32;64];
    for y in 0..8 {
        let row=&samples[y*8..y*8+8];
        if row.iter().all(|&v| v==row[0]) {
            tmp[y*8]=i32::from(row[0])*8*m[0][0];
            continue;
        }
        for x in 0..4 {
            let a=i32::from(row[x]);
            let b=i32::from(row[7-x]);
            for u in 0..8 {
                tmp[y*8+u]+=if u%2==0 {a+b} else {a-b}*m[x][u];
            }
        }
    }
    let mut out=[0i32;64];
    for v in 0..8 {
        for u in 0..8 {
            let mut sum=1i64<<30;
            for y in 0..4 {
                let a=tmp[y*8+u];
                let b=tmp[(7-y)*8+u];
                sum+=i64::from(if v%2==0 {a+b} else {a-b})*i64::from(m[y][v]);
            }
            out[v*8+u]=(sum>>31) as i32;
        }
    }
    out
}

struct Source<'a> {
    width: usize,
    height: usize,
    chroma: usize,
    planes: [&'a [u8];3],
}

impl Source<'_> {
    fn samples(&self, c: usize, x: usize, y: usize) -> [u8;64] {
        let w=self.width/if c==0 {1} else {2};
        let h=self.height/if c!=0 && self.chroma==1 {2} else {1};
        std::array::from_fn(|i| self.planes[c][(y+i/8).min(h-1)*w+(x+i%8).min(w-1)])
    }

    fn row(&self, out: &mut Writer, y: usize, q: usize) -> R<()> {
        out.start((y+1) as u8);
        out.put(5,q);
        out.put(1,0);
        let mut dc=[128;3];
        for x in 0..self.width.div_ceil(16) {
            let before=out.bytes.len();
            out.put(2,3); // increment one and intra
            for i in 0..if self.chroma==1 {6} else {8} {
                let c=if i<4 {0} else {1+i%2};
                let left=if c==0 {16*x+8*(i%2)} else {8*x};
                let top=if c!=0 && self.chroma==1 {8*y} else {16*y+8*(i/2%2)};
                let block=self.samples(c,left,top);
                out.block(&forward(&block),&mut dc[c],c==0,q)?;
            }
            if self.chroma==1 && out.bytes.len()-before>=576 {
                return Err(feature("macroblock exceeds Main profile budget, raise quantizer"));
            }
        }
        Ok(())
    }
}

/// Encode tightly packed 8-bit planar YCbCr frames. Chroma is 1 for 4:2:0
/// and 2 for 4:2:2. The linear quantizer scale code is in 1..=31.
pub fn encode(width: usize, height: usize, chroma: usize, q: usize, raw: &[u8]) -> R<Vec<u8>> {
    if !matches!(chroma,1|2) || !(1..=31).contains(&q) ||
        !(2..=1920).contains(&width) || !(2..=1088).contains(&height) ||
        width%2!=0 || (chroma==1 && height%2!=0) {
        return Err(feature(&format!("unsupported {width}x{height} chroma {chroma} quantizer {q}")));
    }
    let n=width*height;
    let uv=if chroma==1 {n/4} else {n/2};
    let size=n+2*uv;
    if raw.is_empty() || raw.len()%size!=0 { return Err(invalid("empty or partial input frame")); }
    let rate=if chroma==1 {80_000_000} else {300_000_000};
    let mut out=Writer::default();
    out.sequence(width,height,chroma,rate);
    let mut last=0;
    for (i,frame) in raw.chunks_exact(size).enumerate() {
        let src=Source { width,height,chroma,planes:[&frame[..n],&frame[n..n+uv],&frame[n+uv..]] };
        out.picture(i,chroma);
        let rows=height.div_ceil(16);
        if width*height<262144 {
            for y in 0..rows { src.row(&mut out,y,q)?; }
        } else {
            // A slice resets all predictors. Join successive groups in raster order.
            let workers=std::thread::available_parallelism().map_or(1,|n| n.get().min(4));
            let chunk=rows.div_ceil(workers);
            std::thread::scope(|scope| -> R<()> {
                let mut tasks=Vec::new();
                let input=&src;
                for first in (0..rows).step_by(chunk) {
                    let task=std::thread::Builder::new().spawn_scoped(scope,move || -> R<Vec<u8>> {
                        let mut part=Writer::default();
                        for y in first..rows.min(first+chunk) { input.row(&mut part,y,q)?; }
                        Ok(part.bytes)
                    }).map_err(|_| feature("cannot start slice worker"))?;
                    tasks.push(task);
                }
                for task in tasks {
                    let bytes=task.join().map_err(|_| feature("slice worker failed"))??;
                    out.bytes.extend_from_slice(&bytes);
                }
                Ok(())
            })?;
        }
        // Bound every removal interval independently, including the final start code.
        if out.bytes.len()-last+4>rate/(8*25) {
            return Err(feature(&format!("picture {i} exceeds High level rate, raise quantizer")));
        }
        last=out.bytes.len();
    }
    out.start(0xb7);
    Ok(out.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mpeg2::decode;

    #[test]
    fn flat_blocks() {
        for v in [0,1,63,127,128,255] {
            let coeff=forward(&[v;64]);
            assert_eq!(coeff[0],i32::from(v)*8);
            assert_eq!(coeff[1..],[0;63]);
        }
    }

    #[test]
    fn planes() {
        for c in [1,2] {
            let n=18*34;
            let uv=if c==1 {n/4} else {n/2};
            let mut raw=vec![22;n];
            raw.extend(vec![119;uv]);
            raw.extend(vec![231;uv]);
            let data=encode(18,34,c,4,&raw.repeat(3)).unwrap();
            let mut i=0;
            decode(&data,|f| {
                assert!(f.random_access && f.progressive);
                assert_eq!(f.source_index,i);
                assert_eq!((f.width,f.height,f.chroma),(18,34,c));
                assert_eq!(f.planes.concat(),raw);
                i+=1;
                Ok(())
            }).unwrap();
            assert_eq!(i,3);
        }
    }

    #[test]
    fn fields() {
        let mut out=Writer::default();
        out.sequence(16,32,1,200000*400);
        out.bytes[17]&=!8;
        for parity in [1,2] {
            let start=out.bytes.len();
            out.picture(0,1);
            out.bytes[start+14]=0xf0|parity;
            out.bytes[start+15]=0;
            out.bytes[start+16]=0;
            let raw=vec![parity*80;384];
            Source { width:16,height:16,chroma:1,planes:[&raw[..256],&raw[256..320],&raw[320..]] }
                .row(&mut out,0,4).unwrap();
        }
        decode(&out.bytes,|f| {
            assert!(f.top_field_first && !f.progressive);
            for (i,row) in f.planes[0].chunks_exact(16).enumerate() {
                assert_eq!(row,[80*(1+i as u8%2);16]);
            }
            Ok(())
        }).unwrap();
    }

    #[test]
    fn inter_then_intra() {
        let mut out=Writer { bytes:encode(32,16,1,4,&[21;768]).unwrap(),used:0 };
        out.bytes.truncate(out.bytes.len()-4);
        out.start(0);
        out.put(10,1);
        out.put(3,2);
        out.put(16,65535);
        out.put(4,7);
        out.put(1,0);
        out.start(0xb5);
        out.put(4,8);
        out.put(16,0x11ff);
        out.put(4,3);
        out.put(10,0b0100000110);
        out.start(1);
        out.put(6,8);
        out.put(6,0b100111); // Forward prediction, zero motion.
        out.put(6,0b100011); // Intra, all DC differences zero.
        for _ in 0..4 { out.put(5,0b10010); }
        for _ in 0..2 { out.put(4,0b0010); }
        let mut frames=0;
        decode(&out.bytes,|f| {
            if frames==1 {
                for row in f.planes[0].chunks_exact(32) {
                    assert_eq!(row[..16],[21;16]);
                    assert_eq!(row[16..],[128;16]);
                }
            }
            frames+=1;
            Ok(())
        }).unwrap();
        assert_eq!(frames,2);
    }

    #[test]
    fn reject() {
        for (w,h,c,q) in [(0,16,1,4),(16,0,2,4),(16,16,0,4),(16,16,1,0),(16,16,1,32),(16,16,2,3)] {
            assert!(encode(w,h,c,q,&[0;384]).is_err());
        }
        assert!(encode(16,16,1,4,&[]).is_err());
        let data=encode(16,16,1,4,&[0;384]).unwrap();
        assert!(decode(&data[..data.len()-7],|_| Ok(())).is_err());
    }
}
