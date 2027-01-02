//! Native integer sample grids. RGB order for r210 and R10k, Y Cb Cr otherwise.
use crate::{corrupt,unsupported,PErr,R};
fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }

#[derive(Clone,Copy,PartialEq,Debug)]
pub enum Format { V210,R210,R10k,Uyvy,Yuy2,Nv12,P010 }
use Format::*;
pub type Planes = [Vec<u16>;3];

fn pixels(w:usize,h:usize) -> R<usize> {
    if w==0 || h==0 { return Err(bad("empty raw video grid")); }
    if w>16384 || h>16384 || w*h>1<<24 { return Err(no("raw video exceeds 16384 per axis or 16 Mi pixels")); }
    Ok(w*h)
}

impl Format {
    fn sizes(self,w:usize,h:usize) -> R<(usize,usize,usize)> {
        let n = pixels(w,h)?;
        if !matches!(self,R210|R10k) && w%2!=0 { return Err(no("packed YUV requires even width")); }
        if matches!(self,Nv12|P010) && h%2!=0 { return Err(no("semiplanar 420 requires even height")); }
        Ok(match self {
            V210 => (n,n/2,w.div_ceil(48)*128*h),
            R210|R10k => (n,n,4*n),
            Uyvy|Yuy2 => (n,n/2,2*n),
            Nv12 => (n,n/4,n*3/2),
            P010 => (n,n/4,n*3),
        })
    }

    /// Tightly packed rows, except the 128-byte row alignment of v210.
    pub fn pack(self,w:usize,h:usize,p:[&[u16];3]) -> R<Vec<u8>> {
        let (n,c,len) = self.sizes(w,h)?;
        let max = if matches!(self,Nv12|Uyvy|Yuy2) { 255 } else { 1023 };
        for (plane,count) in p.iter().zip([n,c,c]) {
            if plane.len()!=count || plane.iter().any(|&v| v>max) {
                return Err(bad("raw plane length or sample depth mismatch"));
            }
        }
        let [a,b,d] = p;
        let mut out = Vec::with_capacity(len);
        match self {
            R210|R10k => for i in 0..n {
                let rgb = ((a[i] as u32)<<20)|((b[i] as u32)<<10)|d[i] as u32;
                out.extend((rgb<<if self==R10k { 2 } else { 0 }).to_be_bytes());
            },
            Nv12|P010 => {
                let chroma = (0..c).flat_map(|i| [b[i],d[i]]);
                for x in a.iter().copied().chain(chroma) {
                    if self==P010 { out.extend((x<<6).to_le_bytes()); }
                    else { out.push(x as u8); }
                }
            }
            Uyvy|Yuy2|V210 => for row in 0..h {
                let mut word = 0u32;
                let mut shift = 0;
                for x in 0..w/2 {
                    let i = row*w/2+x;
                    let mut pair = [b[i],a[2*i],d[i],a[2*i+1]];
                    if self==Yuy2 { pair.swap(0,1); pair.swap(2,3); }
                    for value in pair {
                        if self!=V210 { out.push(value as u8); continue; }
                        word |= (value as u32)<<shift;
                        shift+=10;
                        if shift==30 { out.extend(word.to_le_bytes()); word=0; shift=0; }
                    }
                }
                if shift!=0 { out.extend(word.to_le_bytes()); }
                if self==V210 { out.resize((row+1)*(len/h),0); }
            },
        }
        Ok(out)
    }

    pub fn unpack(self,w:usize,h:usize,src:&[u8]) -> R<Planes> {
        let (n,c,len) = self.sizes(w,h)?;
        if src.len()!=len { return Err(bad("raw frame size mismatch")); }
        let (mut a,mut b,mut d) = (vec![0;n],vec![0;c],vec![0;c]);
        match self {
            R210|R10k => for (i,q) in src.chunks_exact(4).enumerate() {
                let word = u32::from_be_bytes([q[0],q[1],q[2],q[3]]);
                let rgb = if self==R10k { word>>2 } else { word };
                a[i] = ((rgb>>20)&1023) as u16;
                b[i] = ((rgb>>10)&1023) as u16;
                d[i] = (rgb&1023) as u16;
            },
            Nv12|P010 => {
                let value = |i:usize| if self==Nv12 { src[i] as u16 }
                    else { u16::from_le_bytes([src[2*i],src[2*i+1]])>>6 };
                for (i,x) in a.iter_mut().enumerate() { *x = value(i); }
                for i in 0..c { b[i] = value(n+2*i); d[i] = value(n+2*i+1); }
            }
            Uyvy|Yuy2|V210 => for (row,line) in src.chunks_exact(len/h).enumerate() {
                let get = |i:usize| {
                    if self!=V210 { return line[i] as u16; }
                    let j = i/3*4;
                    let bits = u32::from_le_bytes([line[j],line[j+1],line[j+2],line[j+3]]);
                    ((bits>>(10*(i%3)))&1023) as u16
                };
                for x in 0..w/2 {
                    let i = row*w/2+x;
                    let k = usize::from(self==Yuy2);
                    b[i] = get(4*x+k); d[i] = get(4*x+2+k);
                    a[2*i] = get(4*x+1-k); a[2*i+1] = get(4*x+3-k);
                }
            },
        }
        let result = [a,b,d];
        if matches!(self,V210|R210|R10k|P010) &&
            self.pack(w,h,[&result[0],&result[1],&result[2]])?!=src {
            return Err(bad("nonzero raw padding or reserved bits"));
        }
        Ok(result)
    }
}

#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Y4m {
    pub width:usize,pub height:usize,pub fps:(u32,u32),pub chroma:u16,
}

impl Y4m {
    fn length(self) -> R<usize> {
        let n = pixels(self.width,self.height)?;
        if self.fps.0==0 || self.fps.1==0 { return Err(bad("zero Y4M rate component")); }
        let cw = self.width.div_ceil(2);
        Ok(n+2*match self.chroma {
            420 => cw*self.height.div_ceil(2),422 => cw*self.height,444 => n,
            _ => return Err(no("Y4M needs 420jpeg, 422 or 444")),
        })
    }

    pub fn write(self,frames:&[&[u8]]) -> R<Vec<u8>> {
        let n = self.length()?;
        if frames.is_empty() || frames.len()>1_000_000 || frames.len()>128*1024*1024/(n+6) {
            return Err(no("requires a nonempty Y4M stream under 128 MiB"));
        }
        let suffix = if self.chroma==420 { "jpeg" } else { "" };
        let mut out = format!("YUV4MPEG2 W{} H{} F{}:{} Ip C{}{suffix}\n",self.width,self.height,self.fps.0,self.fps.1,self.chroma).into_bytes();
        for p in frames {
            if p.len()!=n { return Err(bad("wrong Y4M payload size")); }
            out.extend(b"FRAME\n"); out.extend(*p);
        }
        Ok(out)
    }

    pub fn read(src:&[u8]) -> R<(Self,Vec<&[u8]>)> {
        let end = src.iter().take(512).position(|&x| x==10).ok_or_else(|| bad("missing short Y4M header"))?;
        let header = std::str::from_utf8(&src[..end]).map_err(|_| bad("invalid Y4M header text"))?;
        let mut tokens = header.split_whitespace();
        if tokens.next()!=Some("YUV4MPEG2") { return Err(bad("wrong Y4M signature")); }
        let mut info = Self{width:0,height:0,fps:(0,0),chroma:0};
        let mut progressive = false;
        let parse = |s:&str| s.parse::<u32>().map_err(|_| bad("invalid Y4M number"));
        let mut seen = [false;256];
        for tag in tokens {
            if std::mem::replace(&mut seen[tag.as_bytes()[0] as usize],true) { return Err(bad("duplicate Y4M tag")); }
            if let Some(v) = tag.strip_prefix('W') { info.width = parse(v)? as usize; }
            else if let Some(v) = tag.strip_prefix('H') { info.height = parse(v)? as usize; }
            else if let Some(v) = tag.strip_prefix('F') {
                let (a,b) = v.split_once(':').ok_or_else(|| bad("invalid Y4M frame rate"))?;
                info.fps = (parse(a)?,parse(b)?);
            } else {
                match tag {
                    "Ip" => progressive = true,
                    "C420jpeg" => info.chroma=420,"C422" => info.chroma=422,"C444" => info.chroma=444,
                    _ => return Err(no("unsupported Y4M header tag")),
                }
            }
        }
        if !progressive { return Err(no("explicit progressive Y4M only")); }
        let stride = info.length()?+6;
        let data = &src[end+1..];
        if data.is_empty() || !data.len().is_multiple_of(stride) { return Err(bad("incomplete Y4M frames")); }
        if data.len()/stride>1_000_000 { return Err(no("too many Y4M frames")); }
        let frames = data.chunks_exact(stride).map(|b| b.strip_prefix(b"FRAME\n")
            .ok_or_else(|| bad("missing Y4M frame delimiter"))).collect::<R<Vec<_>>>()?;
        Ok((info,frames))
    }
}

/// One uncompressed Hap section, in native GPU blocks.
#[derive(Debug,PartialEq)]
pub struct Hap<'a> { pub kind:u8, pub texture:&'a [u8] }

impl<'a> Hap<'a> {
    fn check(&self,w:usize,h:usize) -> R<()> {
        pixels(w,h)?;
        let bytes = match self.kind {
            0xab => 8,0xae|0xaf => 16,
            _ => return Err(no("only single Hap BC1, BC3 and YCoCg BC3 without secondary compression")),
        };
        if self.texture.len()!=w.div_ceil(4)*h.div_ceil(4)*bytes {
            return Err(bad("wrong Hap texture size"));
        }
        Ok(())
    }
    pub fn read(w:usize,h:usize,b:&'a [u8]) -> R<Self> {
        let [a,c,d,kind,mut_tail @ ..] = b else { return Err(bad("short Hap header")); };
        let mut n = u32::from_le_bytes([*a,*c,*d,0]);
        let mut texture = mut_tail;
        if n==0 {
            let Some((extra,t)) = texture.split_first_chunk::<4>() else { return Err(bad("short extended Hap header")); };
            n = u32::from_le_bytes(*extra);
            texture = t;
        }
        if n as usize!=texture.len() { return Err(bad("wrong Hap section length")); }
        let frame = Self{kind:*kind,texture};
        frame.check(w,h)?;
        Ok(frame)
    }
    pub fn write(&self,w:usize,h:usize) -> R<Vec<u8>> {
        self.check(w,h)?;
        let n = self.texture.len() as u32;
        let mut out = vec![0,0,0,self.kind];
        if n<1<<24 { out[..3].copy_from_slice(&n.to_le_bytes()[..3]); }
        else { out.extend(n.to_le_bytes()); }
        out.extend(self.texture);
        Ok(out)
    }
}
