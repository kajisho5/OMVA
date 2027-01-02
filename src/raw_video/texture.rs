//! S3TC, RGTC1 and scaled YCoCg blocks in raster order.
use super::{R,bad,no,pixels,HapFormat,HapFrame};
use HapFormat::{Hap,Alpha,Q,QAlpha,AlphaOnly,HdrSigned,HdrUnsigned};

type Pixel = [u8;4];
type Tile = [Pixel;16];

// Endpoint ladders measured with 32 red and 64 green constant RGB565
// blocks. Interpolate after expansion and truncate at each selector.
const FIVE:[u8;32] = [0,8,16,25,33,41,49,58,66,74,82,90,99,107,115,123,
    132,140,148,156,164,173,181,189,197,205,214,222,230,238,247,255];
const SIX:[u8;64] = [0,4,8,12,16,20,24,28,32,36,40,45,49,53,57,61,
    65,69,73,77,81,85,89,93,97,101,105,109,113,117,121,125,130,134,
    138,142,146,150,154,158,162,166,170,174,178,182,186,190,194,198,
    202,206,210,214,219,223,227,231,235,239,243,247,251,255];

fn rgb(v:u16) -> [u8;3] {
    let x = v as usize;
    [FIVE[x>>11],SIX[(x>>5)&63],FIVE[x&31]]
}

fn palette(a:u16,b:u16,bc1:bool) -> [[u8;3];4] {
    let (x,y) = (rgb(a),rgb(b));
    let mix = |p:u16,q:u16| std::array::from_fn(|i| ((p*u16::from(x[i])+q*u16::from(y[i]))/(p+q)) as u8);
    if bc1 && a<=b { [x,y,mix(1,1),[0;3]] } else { [x,y,mix(2,1),mix(1,2)] }
}

fn ramp(a:u8,b:u8) -> [u8;8] {
    let mut v = [a,b,0,0,0,0,0,255];
    let n = if a>b { 7 } else { 5 };
    for k in 1..n { v[k+1] = (((n-k)*a as usize+k*b as usize)/n) as u8; }
    v
}

fn scalar(p:&[u8]) -> [u8;16] {
    let levels = ramp(p[0],p[1]);
    let bits = u64::from_le_bytes(p[..8].try_into().unwrap())>>16;
    std::array::from_fn(|i| levels[((bits>>(3*i))&7) as usize])
}

fn clamp(v:i32) -> u8 { v.clamp(0,255) as u8 }

fn decode(f:HapFormat,tex:&[u8],mask:&[u8]) -> Tile {
    if f==AlphaOnly { return scalar(tex).map(|a| [255,255,255,a]); }
    let c = &tex[tex.len()-8..];
    let p = palette(u16::from_le_bytes([c[0],c[1]]),u16::from_le_bytes([c[2],c[3]]),f==Hap);
    let luma = if f==Hap { [255;16] } else { scalar(tex) };
    let alpha = if f==QAlpha { scalar(mask) } else { [255;16] };
    std::array::from_fn(|i| {
        let [r,g,b] = p[((c[4+i/4]>>(2*(i%4)))&3) as usize];
        if !matches!(f,Q|QAlpha) { return [r,g,b,luma[i]]; }
        let scale = 1+i32::from(b)/8;
        let co = (i32::from(r)-128)/scale;
        let cg = (i32::from(g)-128)/scale;
        let y = i32::from(luma[i]);
        [clamp(y+co-cg),clamp(y+cg),clamp(y-co-cg),alpha[i]]
    })
}

fn encode_scalar(x:[u8;16],out:&mut Vec<u8>) {
    let lo = *x.iter().min().unwrap();
    let hi = *x.iter().max().unwrap();
    let interior_lo = x.iter().copied().filter(|&a| a>0).min().unwrap_or(lo);
    let interior_hi = x.iter().copied().filter(|&a| a<255).max().unwrap_or(hi);
    let mut best = (u32::MAX,0);
    for (a,b) in [(hi,lo),(interior_lo,interior_hi)] {
        let table = ramp(a,b);
        let mut bits = u64::from(a)+256*u64::from(b);
        let mut cost = 0;
        for (i,v) in x.iter().enumerate() {
            let (err,index) = table.iter().enumerate().map(|(k,&y)| (v.abs_diff(y),k)).min().unwrap();
            bits |= (index as u64)<<(16+3*i);
            cost+=u32::from(err).pow(2);
        }
        if cost<best.0 { best = (cost,bits); }
    }
    out.extend(best.1.to_le_bytes());
}

fn pack([r,g,b]:[i32;3]) -> u16 {
    let q = |x,m| (u16::from(clamp(x))*m+127)/255;
    (q(r,31)<<11)|(q(g,63)<<5)|q(b,31)
}

fn distance(a:[i32;3],b:[i32;3]) -> i32 {
    (a[0]-b[0]).pow(2)+(a[1]-b[1]).pow(2)+(a[2]-b[2]).pow(2)
}

// Alternate between the best color index per pixel and the least-squares
// endpoints for those indices. Keep the best quantized result seen.
fn encode_color(x:[[i32;3];16],bc1:bool,out:&mut Vec<u8>) {
    let far = |p| *x.iter().max_by_key(|&&v| distance(v,p)).unwrap();
    let mut a = pack(far(x[0]));
    let mut b = pack(far(rgb(a).map(i32::from)));
    let mut best = (i32::MAX,0u64);
    for _ in 0..5 {
        if a<b { std::mem::swap(&mut a,&mut b); }
        let colors = palette(a,b,bc1).map(|c| c.map(i32::from));
        let mut bits = u64::from(a)+(u64::from(b)<<16);
        let (mut aa,mut ab,mut bb) = (0,0,0);
        let (mut ax,mut bx) = ([0;3],[0;3]);
        let mut cost = 0;
        for (i,&v) in x.iter().enumerate() {
            let (err,index) = colors.iter().enumerate().map(|(k,&c)| (distance(c,v),k)).min().unwrap();
            bits |= (index as u64)<<(32+i*2);
            cost+=err;
            let u = [3,0,2,1][index];
            let w = 3-u;
            aa+=u*u; ab+=u*w; bb+=w*w;
            for j in 0..3 { ax[j]+=3*u*v[j]; bx[j]+=3*w*v[j]; }
        }
        if cost<best.0 { best = (cost,bits); }
        let d = aa*bb-ab*ab;
        if d==0 || cost==0 { break; }
        let first = pack(std::array::from_fn(|j| (bb*ax[j]-ab*bx[j]+d/2)/d));
        let second = pack(std::array::from_fn(|j| (aa*bx[j]-ab*ax[j]+d/2)/d));
        if (first,second)==(a,b) { break; }
        (a,b) = (first,second);
    }
    out.extend(best.1.to_le_bytes());
}

fn encode(tile:Tile,f:HapFormat,out:&mut Vec<u8>,alpha:&mut Vec<u8>) {
    if matches!(f,Alpha|AlphaOnly|QAlpha) {
        encode_scalar(tile.map(|p| p[3]),if f==QAlpha { alpha } else { &mut *out });
    }
    if f==AlphaOnly { return; }
    if matches!(f,Q|QAlpha) {
        let ycc = tile.map(|p| {
            let [r,g,b,_] = p.map(i32::from);
            [r+2*g+b,2*(r-b),2*g-r-b]
        });
        encode_scalar(ycc.map(|v| ((v[0]+2)/4) as u8),out);
        let span = ycc.iter().map(|v| v[1].abs().max(v[2].abs())).max().unwrap();
        let scale = if span<128 { 4 } else if span<256 { 2 } else { 1 };
        let centered = |v| (514+v*scale)/4;
        encode_color(ycc.map(|v| [centered(v[1]),centered(v[2]),8*(scale-1)]),false,out);
    } else {
        encode_color(tile.map(|[r,g,b,_]| [r,g,b].map(i32::from)),f==Hap,out);
    }
}

impl HapFrame {
    pub fn rgba(&self) -> R<Vec<u8>> {
        if matches!(self.format,HdrSigned|HdrUnsigned) { return Err(no("use rgb16f for Hap HDR")); }
        let mut out = vec![0;self.width*self.height*4];
        let cols = self.width.div_ceil(4);
        for (i,tex) in self.texture.chunks_exact(self.format.bytes()).enumerate() {
            let mask = if self.format==QAlpha { &self.alpha[8*i..8*i+8] } else { &[][..] };
            let block = if self.format==HapFormat::R { super::bptc::rgba(tex)? } else { decode(self.format,tex,mask) };
            for (j,p) in block.iter().enumerate() {
                let x = 4*(i%cols)+j%4;
                let y = 4*(i/cols)+j/4;
                if x>=self.width || y>=self.height { continue; }
                let at = 4*(self.width*y+x);
                out[at..at+4].copy_from_slice(p);
            }
        }
        Ok(out)
    }

    pub fn from_rgba(width:usize,height:usize,format:HapFormat,src:&[u8]) -> R<Self> {
        if pixels(width,height)?*4!=src.len() { return Err(bad("incorrect RGBA plane size")); }
        if matches!(format,HdrSigned|HdrUnsigned) { return Err(no("use from_rgb16f for Hap HDR")); }
        let mut texture = Vec::new();
        let mut alpha = Vec::new();
        for y in (0..height).step_by(4) {
            for x in (0..width).step_by(4) {
                let tile = std::array::from_fn(|k| {
                    let at = 4*(width*(y+k/4).min(height-1)+(x+k%4).min(width-1));
                    src[at..at+4].try_into().unwrap()
                });
                if format==HapFormat::R { texture.extend(super::bptc::compress(tile)); }
                else { encode(tile,format,&mut texture,&mut alpha); }
            }
        }
        Self::from_blocks(width,height,format,texture,alpha)
    }
}
