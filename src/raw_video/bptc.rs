//! BPTC normalized (Hap R) and floating-point (Hap HDR) textures.
use super::{bad,pixels,bptc_tables::*,HapFrame,HapFormat,R};

struct Bits(u128);
impl Bits {
    fn read(&mut self,n:u8) -> usize {
        let v = self.0 & ((1<<n)-1);
        self.0>>=n;
        v as usize
    }
}

const W2:[i32;4] = [0,21,43,64];
const W3:[i32;8] = [0,9,18,27,37,46,55,64];
const W4:[i32;16] = [0,4,9,13,17,21,26,30,34,38,43,47,51,55,60,64];

struct Partition { map:u32,anchors:[u8;3] }
impl Partition {
    fn new(count:u8,id:usize) -> Self {
        match count {
            2 => Self { map:P2[id],anchors:[0,A2[id],16] },
            3 => Self { map:P3[id],anchors:[0,A3A[id],A3B[id]] },
            _ => Self { map:0,anchors:[0,16,16] },
        }
    }

    fn subset(&self,i:usize) -> usize { ((self.map>>(2*i))&3) as usize }

    fn weights(&self,src:&mut Bits,n:u8) -> [i32;16] {
        let table:&[i32] = match n { 2=>&W2,3=>&W3,_=>&W4 };
        std::array::from_fn(|i| table[src.read(n-u8::from(self.anchors.contains(&(i as u8))))])
    }
}

fn mix(a:i32,b:i32,w:i32) -> i32 { (a*(64-w)+b*w+32)>>6 }

pub(super) fn rgba(block:&[u8]) -> R<[[u8;4];16]> {
    // GL_ARB_texture_compression_bptc Table M
    const MODES:[[u8;10];8] = [
        [3,4,0,0,4,0,1,0,3,0],[2,6,0,0,6,0,0,1,3,0],
        [3,6,0,0,5,0,0,0,2,0],[2,6,0,0,7,0,1,0,2,0],
        [1,0,2,1,5,6,0,0,2,3],[1,0,2,0,7,8,0,0,2,2],
        [1,0,0,0,7,7,1,0,4,0],[2,6,0,0,5,5,1,0,2,0],
    ];
    let mode = block[0].trailing_zeros() as usize;
    let &[sets,pb,rb,sel,color,alpha,extra,shared,bits,second] = MODES.get(mode).ok_or_else(|| bad("reserved BC7 mode"))?;
    let mut src = Bits(u128::from_le_bytes(block.try_into().unwrap())>>(mode+1));
    let partition = Partition::new(sets,src.read(pb));
    let rotation = src.read(rb);
    let swap = src.read(sel)!=0;
    let mut ends = [[0i32;4];6];
    let pairs = &mut ends[..sets as usize*2];
    for (j,n) in [color,color,color,alpha].into_iter().enumerate() {
        for p in &mut *pairs { p[j] = src.read(n) as i32; }
    }
    for pair in pairs.chunks_exact_mut(2) {
        let low = src.read(shared) as i32;
        for p in pair {
            let bit = low|src.read(extra) as i32;
            for (j,v) in p.iter_mut().enumerate() {
                let width = if j==3 { alpha } else { color };
                if width==0 { *v = 255; continue; }
                let n = width+shared+extra;
                *v = ((*v<<(extra+shared))|bit)<<(8-n);
                *v |= *v>>n;
            }
        }
    }
    let primary = partition.weights(&mut src,bits);
    let secondary = if second!=0 { partition.weights(&mut src,second) } else { primary };
    Ok(std::array::from_fn(|i| {
        let j = 2*partition.subset(i);
        let mut pixel:[u8;4] = std::array::from_fn(|k| {
            let w = if (k==3)^swap { secondary[i] } else { primary[i] };
            mix(ends[j][k],ends[j+1][k],w) as u8
        });
        if rotation!=0 { pixel.swap(3,rotation-1); }
        pixel
    }))
}

fn signed(x:i32,n:u8) -> i32 { (x<<(32-n))>>(32-n) }

fn expand(x:i32,n:u8,sign:bool) -> i32 {
    if x==0 || n>=15+u8::from(sign) { return x; }
    let max = (1<<(n-u8::from(sign)))-1;
    let v = if x.abs()>=max { 65535>>u8::from(sign) } else { ((x.abs()<<15)+16384)>>(n-1) };
    x.signum()*v
}

fn half(x:i32,sign:bool) -> u16 {
    ((x.abs()*31)>>(6-u8::from(sign))) as u16 | if x<0 { 32768 } else { 0 }
}

fn hdr(block:&[u8],sign:bool) -> R<[[u16;3];16]> {
    let mut src = Bits(u128::from_le_bytes(block.try_into().unwrap()));
    let mut m = src.read(2);
    if m>=2 { m+=4*src.read(3); }
    // Table MF and Table F. Only modes 3 and 30 store all endpoints directly.
    let (n,delta,layout):(u8,[u8;3],&[u8]) = match m {
        0=>(10,[5;3],&F0),1=>(7,[6;3],&F1),2=>(11,[5,4,4],&F2),
        6=>(11,[4,5,4],&F6),10=>(11,[4,4,5],&F10),14=>(9,[5;3],&F14),
        18=>(8,[6,5,5],&F18),22=>(8,[5,6,5],&F22),26=>(8,[5,5,6],&F26),
        30=>(6,[6;3],&F30),3=>(10,[10;3],&F3),7=>(11,[9;3],&F7),
        11=>(12,[8;3],&F11),15=>(16,[4;3],&F15),_=>return Err(bad("reserved BC6H mode")),
    };
    let mut ends = [[0i32;4];3];
    for &field in layout {
        let x = field as usize;
        ends[x/64][x/16%4] |= (src.read(1) as i32)<<(x%16);
    }
    let one = layout.len()==60;
    for (channel,row) in ends.iter_mut().enumerate() {
        let first = row[0];
        for (j,x) in row.iter_mut().enumerate() {
            if j>0 && !matches!(m,3|30) { *x = (first+signed(*x,delta[channel]))&((1<<n)-1); }
            if sign { *x = signed(*x,n); }
            *x = expand(*x,n,sign);
        }
    }
    let partition = if one { Partition::new(1,0) } else { Partition::new(2,src.read(5)) };
    let weights = partition.weights(&mut src,if one { 4 } else { 3 });
    Ok(std::array::from_fn(|i| {
        let j = 2*partition.subset(i);
        ends.map(|row| half(mix(row[j],row[j+1],weights[i]),sign))
    }))
}

impl HapFrame {
    /// RGB half-float bit patterns. No display conversion or tone mapping.
    pub fn rgb16f(&self) -> R<Vec<[u16;3]>> {
        let sign = match self.format {
            HapFormat::HdrSigned=>true,HapFormat::HdrUnsigned=>false,_=>return Err(bad("expected Hap HDR")),
        };
        let mut out = vec![[0;3];self.width*self.height];
        let cols = self.width.div_ceil(4);
        for (i,b) in self.texture.chunks_exact(16).enumerate() {
            for (k,p) in hdr(b,sign)?.into_iter().enumerate() {
                let x = 4*(i%cols)+k%4;
                let y = 4*(i/cols)+k/4;
                if x<self.width && y<self.height { out[y*self.width+x] = p; }
            }
        }
        Ok(out)
    }
}

// Use the longest sampled color direction as the line segment for
// interpolation. In HDR, fit the line in the signed half-bit domain
// where interpolation actually takes place.
type Sample = [i32;4];
fn error(a:Sample,b:Sample) -> i64 {
    a.into_iter().zip(b).map(|(x,y)| i64::from(x-y).pow(2)).sum()
}
fn endpoints(tile:&[Sample;16]) -> [Sample;2] {
    let far = |p| *tile.iter().max_by_key(|&&v| error(v,p)).unwrap();
    let a = far(tile[0]);
    [a,far(a)]
}

fn indices(tile:&[Sample;16],p:[Sample;2],weights:&[i32]) -> (bool,u64,i64) {
    let mut score = 0;
    let mut selectors = [0;16];
    let width = weights.len().trailing_zeros();
    let mut palette = [[0;4];16];
    for (v,&w) in palette.iter_mut().zip(weights) {
        *v = std::array::from_fn(|k| mix(p[0][k],p[1][k],w));
    }
    for (&pixel,s) in tile.iter().zip(&mut selectors) {
        let (cost,id) = palette[..weights.len()].iter().enumerate()
            .map(|(i,&v)| (error(pixel,v),i)).min().unwrap();
        *s = id;
        score+=cost;
    }
    // Reversing the endpoint order preserves the palette and makes
    // the high bit of the anchor zero.
    let flip = selectors[0]>=weights.len()/2;
    let mut bits = 0u64;
    for (i,s) in selectors.into_iter().enumerate() {
        let index = if flip { weights.len()-1-s } else { s };
        bits |= (index as u64)<<(i as u32*width).saturating_sub(1);
    }
    (flip,bits,score)
}

struct Writer { value:u128,at:u8 }
impl Writer {
    fn put(&mut self,v:i32,n:u8) {
        self.value |= ((v as u128)&((1<<n)-1))<<self.at;
        self.at+=n;
    }
    fn finish(self,indices:u64) -> [u8;16] { (self.value|((indices as u128)<<self.at)).to_le_bytes() }
}

pub(super) fn compress(tile:[[u8;4];16]) -> [u8;16] {
    let pixels = tile.map(|p| p.map(i32::from));
    let mut best = (i64::MAX,[0;16]);
    // Mode 6 shares four-bit indices between color and alpha. Fit
    // both possible low bits for each endpoint.
    let ends = endpoints(&pixels);
    for flags in 0..4 {
        let mut p:[Sample;2] = std::array::from_fn(|j| {
            let low = flags>>j&1;
            ends[j].map(|v| (v&254)|low)
        });
        let (flip,sel,cost) = indices(&pixels,p,&W4);
        if cost>=best.0 { continue; }
        if flip { p.swap(0,1); }
        let mut w = Writer { value:64,at:7 };
        for k in 0..4 {
            for v in p { w.put(v[k]>>1,7); }
        }
        for v in p { w.put(v[0],1); }
        best = (cost,w.finish(sel));
    }
    // Mode 5 can instead use independent selectors for one component.
    for rot in 0..4 {
        let rotated = pixels.map(|mut p| { p.swap(3,(rot+3)%4); p });
        let rgb = rotated.map(|[r,g,b,_]| [r,g,b,0]);
        let alpha = rotated.map(|[_,_,_,a]| [0,0,0,a]);
        let mut colors = endpoints(&rgb).map(|p| p.map(|v| v&254|v>>7));
        let mut scalar = endpoints(&alpha);
        let (flip,c,dc) = indices(&rgb,colors,&W2);
        let (reverse,a,da) = indices(&alpha,scalar,&W2);
        if dc+da>=best.0 { continue; }
        if flip { colors.swap(0,1); }
        if reverse { scalar.swap(0,1); }
        let mut w = Writer { value:32,at:6 };
        w.put(rot as i32,2);
        for k in 0..3 {
            for v in colors { w.put(v[k]>>1,7); }
        }
        for v in scalar { w.put(v[3],8); }
        best = (dc+da,w.finish(c|(a<<31)));
    }
    best.1
}

fn hdr_block(tile:[[u16;3];16],sign:bool) -> [u8;16] {
    let pixels = tile.map(|p| {
        let [r,g,b] = p.map(|x| {
            let mag = i32::from(x&32767);
            let value = (mag*(64>>u8::from(sign))+15)/31;
            if x>=32768 { -value } else { value }
        });
        [r,g,b,0]
    });
    // Direct ten-bit endpoints cover the full dynamic range without
    // constraining the distance between the two ends of the line.
    let mut p = endpoints(&pixels).map(|v| v.map(|x| {
        let q = (x.abs()/64).min(if sign { 511 } else { 1023 });
        q*x.signum()
    }));
    let expanded = p.map(|v| v.map(|x| expand(x,10,sign)));
    let (flip,sel,_) = indices(&pixels,expanded,&W4);
    if flip { p.swap(0,1); }
    let mut w = Writer { value:3,at:5 };
    for v in p { for &x in &v[..3] { w.put(x,10); } }
    w.finish(sel)
}

impl HapFrame {
    pub fn from_rgb16f(width:usize,height:usize,sign:bool,data:&[[u16;3]]) -> R<Self> {
        if data.len()!=pixels(width,height)? || data.iter().flatten().any(|&x| x&0x7fff>=0x7c00 || (!sign && x>0x8000)) {
            return Err(bad("expected finite RGB half samples within Hap HDR range"));
        }
        let mut tex = Vec::new();
        for y in (0..height).step_by(4) {
            for x in (0..width).step_by(4) {
                let tile = std::array::from_fn(|i| data[(y+i/4).min(height-1)*width+(x+i%4).min(width-1)]);
                tex.extend(hdr_block(tile,sign));
            }
        }
        Self::from_blocks(width,height,if sign { HapFormat::HdrSigned } else { HapFormat::HdrUnsigned },tex,Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn floating_tiles() {
        for signed in [false,true] {
            let value = [0x3c00,if signed { 0xc000 } else { 0x4000 },0];
            let frame = HapFrame::from_rgb16f(7,5,signed,&[value;35]).unwrap();
            let result = frame.rgb16f().unwrap();
            for p in result { assert!(p.into_iter().zip(value).all(|(x,y)| x.abs_diff(y)<=32)); }
        }
        assert!(HapFrame::from_rgb16f(1,1,false,&[[0xc000;3]]).is_err());
        assert!(HapFrame::from_rgb16f(1,1,true,&[[0x7e00;3]]).is_err());
    }

    #[test]
    fn rotated_alpha() {
        let tile = std::array::from_fn(|i| [(i*17) as u8,32,180,if i%2==0 { 0 } else { 255 }]);
        let result = rgba(&compress(tile)).unwrap();
        for (a,b) in result.into_iter().zip(tile) {
            assert_eq!(a[3],b[3]);
            assert!(a[0].abs_diff(b[0])<46);
        }
    }
}
