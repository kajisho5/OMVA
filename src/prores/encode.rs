use super::{invalid, layout, scan, transform, vlc::Code, Format, R};
use crate::unsupported;

#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
    partial: u64,
    bits: u32,
}

impl Writer {
    fn put(&mut self, value: u32, n: u32) {
        self.partial = self.partial << n | u64::from(value);
        self.bits += n;
        while self.bits >= 8 {
            self.bits -= 8;
            self.bytes.push((self.partial >> self.bits) as u8);
        }
    }

    fn code(&mut self, Code(limit,rice,exp): Code, value: u32) {
        let threshold = limit << rice;
        if value < threshold {
            let n = (value >> rice) + 1 + rice;
            self.put((1 << rice) | (value & ((1 << rice)-1)),n);
        } else {
            let v = value-threshold+(1 << exp);
            self.put(v,limit+2*v.ilog2()+1-exp);
        }
    }

    fn signed(&mut self, code: Code, n: i32) {
        self.code(code, ((n << 1) ^ (n >> 31)) as u32);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits != 0 { self.put(0,8-self.bits); }
        self.bytes
    }
}

fn coefficients(blocks: &[[i32;64]], scan: &[usize;64]) -> Vec<u8> {
    let mut out = Writer::default();
    out.signed(Code::FIRST,blocks[0][0]);
    let mut diff = 3;
    for pair in blocks.windows(2) {
        let d = pair[1][0]-pair[0][0];
        out.signed(Code::dc(diff),if diff < 0 { -d } else { d });
        diff = d;
    }
    let mut zeros = 0;
    let (mut run,mut level) = (4,1);
    for &k in &scan[1..] {
        for b in blocks {
            if b[k] == 0 { zeros += 1; continue; }
            let value = b[k].unsigned_abs()-1;
            out.code(Code::run(run),zeros);
            out.code(Code::level(level),value);
            out.put((b[k]<0) as u32,1);
            run = zeros;
            zeros = 0;
            level = value;
        }
    }
    out.finish()
}

fn alpha(v: &[u16], depth: u8) -> Vec<u8> {
    let mut out = Writer::default();
    let mut i = 0;
    let mut prev = -1;
    while i < v.len() {
        let diff = i32::from(v[i])-prev;
        let abs = diff.unsigned_abs();
        let len = if depth == 8 { 5 } else { 8 };
        if abs != 0 && abs <= 1 << (len-2) {
            out.put((abs-1)*2 + (diff<0) as u32,len);
        } else {
            let modulo = 1 << depth;
            out.put(modulo | (diff as u32 & (modulo-1)),u32::from(depth)+1);
        }
        prev = i32::from(v[i]);
        let mut n = 1;
        while i+n < v.len() && v[i+n] == v[i] { n += 1; }
        match n {
            1 => out.put(1,1),
            2..=16 => out.put(n as u32-1,5),
            _ => out.put(n as u32-1,16),
        }
        i += n;
    }
    out.finish()
}

pub struct Encoder {
    f: Format,
    depth: u8,
    q: u8,
    scale: i32,
}

impl Encoder {
    /// Fixed quantization index 1..224, uniform weight 4.
    /// The input planes have a common depth of 8, 10 or 12 bits.
    pub fn new(f: Format, depth: u8, q: u8) -> R<Self> {
        f.check()?;
        if !matches!(depth,8|10|12) {
            return Err(unsupported("unsupported_bit_depth",&format!("ProRes input depth {depth}")));
        }
        Ok(Self { f, depth, q, scale: layout::scale(q)? })
    }

    pub fn sizes(&self) -> Vec<usize> {
        (0..3+(self.f.alpha!=0) as usize).map(|p| self.f.stride(p)*self.f.height).collect()
    }

    /// Return one independent frame. The caller supplies Y, Cb, Cr and optional alpha.
    pub fn encode(&self, planes: &[&[u16]]) -> R<Vec<u8>> {
        let sizes = self.sizes();
        if sizes.len() != planes.len() { return Err(invalid("wrong input plane count")); }
        for (p,(&size,plane)) in sizes.iter().zip(planes).enumerate() {
            if plane.len() != size {
                return Err(invalid(&format!("plane {p}: {} samples, expected {size}",plane.len())));
            }
            if let Some(i) = plane.iter().position(|&v| v >= 1 << self.depth) {
                return Err(invalid(&format!("plane {p} sample {i} exceeds {} bits",self.depth)));
            }
        }

        let f = self.f;
        let mut out = vec![0;28];
        out[4..8].copy_from_slice(b"icpf");
        out[8..10].copy_from_slice(&20u16.to_be_bytes());
        out[11] = (f.chroma != 2 || f.alpha != 0) as u8;
        out[12..16].copy_from_slice(b"OMVA");
        out[16..18].copy_from_slice(&(f.width as u16).to_be_bytes());
        out[18..20].copy_from_slice(&(f.height as u16).to_be_bytes());
        out[20] = f.chroma << 6 | f.interlace << 2;
        out[22..25].fill(2); // unspecified color characteristics
        out[25] = f.alpha/8;
        let step = 1+(f.interlace!=0) as usize;
        let widths = layout::widths(f.width.div_ceil(16),8);
        for field in 0..step {
            let parity = field ^ (f.interlace == 2) as usize;
            let height = (f.height-parity).div_ceil(step);
            let start = out.len();
            let count = widths.len()*height.div_ceil(16);
            out.extend_from_slice(&[64,0,0,0,0]);
            out.extend_from_slice(&u16::try_from(count).unwrap_or(0).to_be_bytes());
            out.push(3 << 4);
            let mut table = out.len();
            out.resize(table+count*2,0);
            let group = super::rows_per_group(height,16);
            let starts = (0..height).step_by(group).collect();
            let parts = super::parallel(starts, |first| {
                let mut bytes = Vec::new();
                let mut sizes = Vec::new();
                for y in (first..(first+group).min(height)).step_by(16) {
                    let mut x = 0;
                    for &mbs in &widths {
                        let offset = bytes.len();
                        let region = Region { x, y: y*step+parity, rows: (height-y).min(16), mbs, step };
                        self.slice(planes,&region,&mut bytes)?;
                        let size = u16::try_from(bytes.len()-offset)
                            .map_err(|_| invalid("encoded slice exceeds 65535 bytes"))?;
                        sizes.extend_from_slice(&size.to_be_bytes());
                        x += 16*mbs;
                    }
                }
                Ok((sizes,bytes))
            })?;
            for (sizes,bytes) in parts {
                out[table..table+sizes.len()].copy_from_slice(&sizes);
                table += sizes.len();
                out.extend(bytes);
            }
            let len = (out.len()-start) as u32;
            out[start+1..start+5].copy_from_slice(&len.to_be_bytes());
        }
        let len = out.len() as u32;
        out[..4].copy_from_slice(&len.to_be_bytes());
        Ok(out)
    }

    fn slice(&self, planes: &[&[u16]], r: &Region, out: &mut Vec<u8>) -> R<()> {
        let f = self.f;
        let start = out.len();
        let header = if f.alpha == 0 { 6 } else { 8 };
        out.resize(start+header,0);
        out[start] = (header << 3) as u8;
        out[start+1] = self.q;
        let scan = if f.interlace == 0 { &scan::FRAME } else { &scan::FIELD };
        for (p,src) in planes[..3].iter().enumerate() {
            let half = p != 0 && f.chroma == 2;
            let stride = f.stride(p);
            let n = r.mbs * if half { 2 } else { 4 };
            let mut blocks = [[0;64];32];
            for (b,q) in blocks[..n].iter_mut().enumerate() {
                let (bx,by) = f.block(p,b);
                let x = (r.x >> half as usize) + 8*bx;
                let pixels = std::array::from_fn(|i| {
                    let row = r.y+(by*8+i/8).min(r.rows-1)*r.step;
                    let sample = src[row*stride+(x+i%8).min(stride-1)];
                    f64::from(sample)*512.0/f64::from(1 << self.depth)-256.0
                });
                if pixels[1..].iter().all(|&v| v == pixels[0]) {
                    q[0] = (pixels[0]*16.0/f64::from(self.scale)).round() as i32;
                    continue;
                }
                let coeff = transform::forward(&pixels);
                *q = coeff.map(|v| (v*2.0/f64::from(self.scale)).round() as i32);
            }
            let data = coefficients(&blocks[..n],scan);
            if p < 2 || f.alpha != 0 {
                let size = u16::try_from(data.len()).map_err(|_| invalid("encoded component exceeds 65535 bytes"))?;
                let pos = start+2+p*2;
                out[pos..pos+2].copy_from_slice(&size.to_be_bytes());
            }
            out.extend(data);
        }
        if f.alpha != 0 {
            let width = r.mbs*16;
            let mut a = [0;2048];
            let max = (1u32 << self.depth)-1;
            for y in 0..r.rows {
                for x in 0..width {
                    let i = (r.y+y*r.step)*f.width+(r.x+x).min(f.width-1);
                    a[y*width+x] = ((u32::from(planes[3][i])*((1 << f.alpha)-1)+max/2)/max) as u16;
                }
            }
            out.extend(alpha(&a[..width*r.rows],f.alpha));
        }
        Ok(())
    }
}

struct Region {
    x: usize,
    y: usize,
    rows: usize,
    mbs: usize,
    step: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prores::{decode,vlc};

    #[test]
    fn sign_and_scan_transitions() {
        let mut q = [[0;64];8];
        for (i,dc) in [-13,-15,-14,-14,0,2,3,1].into_iter().enumerate() {
            q[i][0] = dc;
        }
        for (i,v) in [1,-2,3,-4,5,9,-16,512].into_iter().enumerate() {
            q[i][i+1] = v;
        }
        q[7][63] = -500;
        for scan in [&scan::FRAME,&scan::FIELD] {
            let data = coefficients(&q,scan);
            let mut actual = [[0;64];8];
            vlc::coefficients(&data,&mut actual,scan).unwrap();
            assert_eq!(actual,q);
        }
    }

    #[test]
    fn run_lengths_and_differences() {
        for depth in [8,16] {
            for n in [1,2,16,17,2048] {
                let v = vec![123;n];
                let mut dst = vec![0;n];
                vlc::alpha(&alpha(&v,depth),depth,&mut dst).unwrap();
                assert_eq!(dst,v);
            }
            let v = [0,1,9,1,0,255,254,190,0,64,65,64];
            let mut dst = [0;12];
            vlc::alpha(&alpha(&v,depth),depth,&mut dst).unwrap();
            assert_eq!(dst,v);
        }
    }

    #[test]
    fn interlaced_padding_and_alpha_conversion() {
        for mode in 0..3 {
            let f = Format { width: 65,height: 51,chroma: 3,alpha: 8,interlace: mode };
            let e = Encoder::new(f,8,1).unwrap();
            let y: Vec<_> = (0..65*51).map(|i| if i/65%2 == 0 { 16 } else { 235 }).collect();
            let c = vec![128;y.len()];
            let a: Vec<_> = (0..y.len()).map(|i| (i%256) as u16).collect();
            let bytes = e.encode(&[&y,&c,&c,&a]).unwrap();
            let frame = decode(&bytes,10).unwrap();
            assert_eq!(frame.format,f);
            for i in 0..y.len() {
                assert!((i32::from(frame.planes[0][i])-i32::from(y[i])*4).abs() <= 1);
                assert_eq!(frame.planes[1][i],512);
                assert_eq!(frame.planes[3][i],((u32::from(a[i])*1023+127)/255) as u16);
            }
        }
    }

    #[test]
    fn version_zero_forbids_444() {
        let f = Format { width: 16,height: 16,chroma: 3,alpha: 0,interlace: 0 };
        let e = Encoder::new(f,10,8).unwrap();
        let mut b = e.encode(&[&[512;256][..];3]).unwrap();
        assert!(decode(&b,10).is_ok());
        b[11] = 0;
        assert!(decode(&b,10).is_err());
    }

    #[test]
    fn aspect_and_rate_codes() {
        let f = Format { width: 1,height: 1,chroma: 2,alpha: 0,interlace: 0 };
        let mut frame = Encoder::new(f,10,1).unwrap().encode(&[&[0],&[0],&[0]]).unwrap();
        for code in 0..=255 {
            frame[21] = code;
            assert_eq!(crate::prores::inspect(&frame).is_ok(),
                code >> 4 <= 3 && code & 15 <= 11, "header byte {code}");
        }
    }

    #[test]
    fn reject_bad_inputs() {
        let f = Format { width: 1,height: 1,chroma: 2,alpha: 0,interlace: 0 };
        assert!(Encoder::new(f,10,0).is_err());
        assert!(Encoder::new(f,11,1).is_err());
        let e = Encoder::new(f,10,1).unwrap();
        assert!(e.encode(&[&[0],&[0]]).is_err());
        assert!(e.encode(&[&[0],&[0],&[]]).is_err());
        assert!(e.encode(&[&[0],&[0],&[1024]]).is_err());
        let data = e.encode(&[&[0],&[0],&[0]]).unwrap();
        for i in 0..data.len() { assert!(decode(&data[..i],10).is_err()); }
        for (i,v) in [(4,0),(11,2),(20,0xc0),(25,3),(27,2),(28,0),(36,255)] {
            let mut bad = data.clone();
            bad[i] = v;
            assert!(decode(&bad,10).is_err(), "byte {i}");
        }
    }
}

#[cfg(test)]
mod parallel_tests {
    use super::*;
    use crate::prores::decode;

    #[test]
    fn field_boundaries_and_flat_samples() {
        for order in 0..3 {
            let f = Format { width: 17,height: 533,chroma: 2,alpha: 0,interlace: order };
            let enc = Encoder::new(f,10,4).unwrap();
            let c = vec![512;9*f.height];
            let y: Vec<_> = (0..f.width*f.height).map(|i| (i/f.width+128) as u16).collect();
            let coded = enc.encode(&[&y,&c,&c]).unwrap();
            let out = decode(&coded,10).unwrap();
            assert_eq!(out.planes[1],c);
            for (a,b) in y.iter().zip(out.planes[0].iter()) {
                assert!(a.abs_diff(*b) <= 2);
            }
        }
    }
}
