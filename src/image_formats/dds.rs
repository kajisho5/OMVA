//! Microsoft DDS programming guide (DDS_HEADER, DDS_PIXELFORMAT, DDS_HEADER_DXT10),
//! Direct3D 9 compressed texture resources and DXGI_FORMAT.
//! https://learn.microsoft.com/en-us/windows/win32/direct3ddds/dx-graphics-dds-pguide
//! https://learn.microsoft.com/en-us/windows/win32/direct3d9/opaque-and-1-bit-alpha-textures
//! https://learn.microsoft.com/en-us/windows/win32/direct3d9/textures-with-alpha-channels
//! https://learn.microsoft.com/en-us/windows/win32/api/dxgiformat/ne-dxgiformat-dxgi_format
use super::*;
use Compression::{Dxt1,Dxt3,Dxt5};

type Color = [u8;4];

fn expand(v:u16) -> Color {
    let scale = |q:u16,m:u16| ((q*255+m/2)/m) as u8;
    [scale(v>>11,31),scale((v>>5)&63,63),scale(v&31,31),255]
}

fn palette(a:u16,b:u16,mode:Compression) -> [Color;4] {
    let mut colors = [expand(a),expand(b),[255;4],[255;4]];
    let sparse = mode==Dxt1 && a<=b;
    for c in 0..3 {
        let x = u16::from(colors[0][c]);
        let y = u16::from(colors[1][c]);
        if sparse { colors[2][c] = ((x+y)/2) as u8; }
        else {
            colors[2][c] = ((2*x+y+1)/3) as u8;
            colors[3][c] = ((x+2*y+1)/3) as u8;
        }
    }
    if sparse { colors[3] = [0;4]; }
    colors
}

fn alphas(a:u8,b:u8) -> [u8;8] {
    let mut values = [a,b,0,0,0,0,0,255];
    let n = if a>b {7u16} else {5};
    for i in 1..n {
        values[usize::from(i)+1] = (((n-i)*u16::from(a)+i*u16::from(b)+n/2)/n) as u8;
    }
    values
}

fn block(r:&mut Reader<'_>,mode:Compression) -> R<[Color;16]> {
    let bits = if mode==Dxt1 {0} else {u64::from_le_bytes(r.word()?)};
    let alpha = alphas(bits as u8,(bits>>8) as u8);
    let a = u16::from_le_bytes(r.word()?);
    let b = u16::from_le_bytes(r.word()?);
    let colors = palette(a,b,mode);
    let codes = u32::from_le_bytes(r.word()?);
    Ok(std::array::from_fn(|i| {
        let mut pixel = colors[(codes as usize>>(2*i))&3];
        if mode==Dxt3 { pixel[3] = ((bits>>(4*i))&15) as u8*17; }
        if mode==Dxt5 { pixel[3] = alpha[((bits>>(16+3*i))&7) as usize]; }
        pixel
    }))
}

#[derive(Clone,Copy)]
enum Layout {
    Packed(usize,[u32;4]),
    Wide(u32),
    Blocks(Compression),
}

const BGRA:[u32;4] = [0xff0000,0xff00,0xff,0xff000000];
const RGB565:[u32;4] = [0xf800,0x7e0,0x1f,0];
const RGB5551:[u32;4] = [0x7c00,0x3e0,0x1f,0x8000];
const RGBA4:[u32;4] = [0xf00,0xf0,0xf,0xf000];

impl Layout {
    fn shape(self,w:usize,h:usize) -> (usize,usize) {
        match self {
            Self::Packed(n,_)=>(n*w,h),
            Self::Wide(id)=>(if id==11 {8*w} else {16*w},h),
            Self::Blocks(m)=>(w.div_ceil(4)*if m==Dxt1 {8} else {16},h.div_ceil(4)),
        }
    }

    fn parse(h:&[u32;31],r:&mut Reader<'_>) -> R<Self> {
        use Layout::*;
        let flags = h[19];
        if flags&4!=0 {
            return Ok(match &h[20].to_le_bytes() {
                b"DXT1"=>Blocks(Dxt1),b"DXT3"=>Blocks(Dxt3),b"DXT5"=>Blocks(Dxt5),
                b"DX10"=>{
                    let [id,dim,misc,array,alpha] = words(r)?;
                    if dim!=3 || misc!=0 || array!=1 || !matches!(alpha,0|1|3) {
                        return Err(limit("expected one 2D DDS texture with straight alpha"));
                    }
                    match id {
                        2|3|11=>Wide(id),
                        28|29=>Packed(4,[255,0xff00,0xff0000,0xff000000]),
                        71|72=>Blocks(Dxt1),74|75=>Blocks(Dxt3),77|78=>Blocks(Dxt5),
                        85=>Packed(2,RGB565),86=>Packed(2,RGB5551),115=>Packed(2,RGBA4),
                        87|91=>Packed(4,BGRA),88|93=>Packed(4,[0xff0000,0xff00,255,0]),
                        _=>return Err(limit("unsupported DXGI texture format")),
                    }
                }
                _=>return Err(limit("unsupported DDS FourCC")),
            });
        }
        if !matches!(flags,0x40|0x41|0x20000|0x20001) || !matches!(h[21],8|16|24|32) {
            return Err(limit("unsupported DDS pixel format"));
        }
        let mut masks = [h[22],h[23],h[24],if flags&1!=0 {h[25]} else {0}];
        let gray = flags&0x20000!=0;
        let mut used = 0;
        for (i,&mask) in masks.iter().enumerate() {
            if mask==0 && (i==3 && flags&1==0 || gray && matches!(i,1|2)) { continue; }
            if mask==0 || mask&used!=0 || mask.leading_zeros()+mask.trailing_zeros()+mask.count_ones()!=32
                || mask.leading_zeros()<32-h[21] || gray && matches!(i,1|2) {
                return Err(bad("invalid DDS channel masks"));
            }
            used |= mask;
        }
        if gray { masks[1] = masks[0]; masks[2] = masks[0]; }
        Ok(Packed(h[21] as usize/8,masks))
    }

    fn pixel(self,r:&mut Reader<'_>) -> R<[f32;4]> {
        match self {
            Self::Packed(n,masks)=>{
                let mut bytes = [0;4];
                bytes[..n].copy_from_slice(r.take(n)?);
                let v = u32::from_le_bytes(bytes);
                Ok(masks.map(|mask| if mask==0 {1.0} else {(v&mask) as f32/mask as f32}))
            }
            Self::Wide(11)=>{
                let mut p = [0.0;4];
                for x in &mut p { *x = f32::from(u16::from_le_bytes(r.word()?))/65535.0; }
                Ok(p)
            }
            Self::Wide(id)=>{
                let p = words::<4>(r)?.map(|v| if id==2 {f32::from_bits(v)} else {v as f32/u32::MAX as f32});
                if !p.iter().all(|v| v.is_finite()) || !(0.0..=1.0).contains(&p[3]) {
                    return Err(bad("invalid DDS floating point pixel"));
                }
                Ok(p)
            }
            Self::Blocks(_)=>Err(bad("expected raw DDS data")),
        }
    }
}

fn words<const N:usize>(r:&mut Reader<'_>) -> R<[u32;N]> {
    let mut a = [0;N];
    for x in &mut a { *x = u32::from_le_bytes(r.word()?); }
    Ok(a)
}

pub(super) fn read(data:&[u8]) -> R<Image> {
    let mut r = Reader(data);
    if r.take(4)?!=b"DDS " { return Err(bad("missing DDS signature")); }
    let h = words::<31>(&mut r)?;
    if h[0]!=124 || h[18]!=32 { return Err(bad("incorrect DDS header lengths")); }
    if h[27]!=0 || h[1]&0x800000!=0 || h[5]>1 { return Err(limit("expected a flat DDS texture")); }
    let (width,height) = (h[3] as usize,h[2] as usize);
    let n = count(width,height)?;
    let layout = Layout::parse(&h,&mut r)?;
    let (row,rows) = layout.shape(width,height);
    let pitch = if h[1]&8!=0 && !matches!(layout,Layout::Blocks(_)) { h[4] as usize } else { row };
    if pitch<row || pitch>r.0.len()/rows { return Err(bad("short DDS texture or invalid row pitch")); }
    let mut base = Reader(r.take(pitch*rows)?);
    // Return the full-resolution surface, but verify all declared mipmaps.
    let (mut w,mut hgt) = (width,height);
    for _ in 1..h[6] {
        if (w,hgt)==(1,1) { return Err(bad("too many DDS mip levels")); }
        w = (w/2).max(1); hgt = (hgt/2).max(1);
        let (bytes,lines) = layout.shape(w,hgt);
        r.take(bytes*lines)?;
    }
    if !r.0.is_empty() { return Err(bad("unexpected data after DDS surfaces")); }
    let mut pixels = vec![[0.0;4];n];
    if let Layout::Blocks(mode) = layout {
        for y in (0..height).step_by(4) {
            for x in (0..width).step_by(4) {
                let tile = block(&mut base,mode)?;
                for j in 0..4.min(height-y) {
                    for i in 0..4.min(width-x) { pixels[(y+j)*width+x+i] = rgba(tile[j*4+i]); }
                }
            }
        }
    } else {
        for line in pixels.chunks_exact_mut(width) {
            for p in line { *p = layout.pixel(&mut base)?; }
            base.take(pitch-row)?;
        }
    }
    Ok(Image{width,height,pixels})
}

fn pack(p:[f32;4],masks:[u32;4]) -> u32 {
    let mut result = 0;
    for (&value,mask) in p.iter().zip(masks) {
        if mask!=0 {
            let shift = mask.trailing_zeros();
            result |= ((value*(mask>>shift) as f32+0.5) as u32)<<shift;
        }
    }
    result
}

fn distance(a:Color,b:Color) -> u32 {
    let d = |c:usize| u32::from(a[c].abs_diff(b[c]));
    d(0)*d(0)+d(1)*d(1)+d(2)*d(2)
}

fn alpha_codes(tile:&[Color;16],a:u8,b:u8) -> (u32,u64) {
    let palette = alphas(a,b);
    let mut bits = u64::from(a)|(u64::from(b)<<8);
    let mut cost = 0;
    for (i,p) in tile.iter().enumerate() {
        let (error,code) = palette.iter().enumerate().map(|(j,&v)| (v.abs_diff(p[3]),j)).min().unwrap_or_default();
        bits |= (code as u64)<<(16+3*i);
        cost += u32::from(error)*u32::from(error);
    }
    (cost,bits)
}

fn encode_block(out:&mut Vec<u8>,tile:&[Color;16],mode:Compression) {
    if mode==Dxt3 {
        let mut bits = 0;
        for (i,p) in tile.iter().enumerate() { bits |= ((u64::from(p[3])+8)/17)<<(4*i); }
        out.extend(bits.to_le_bytes());
    } else if mode==Dxt5 {
        let (mut low,mut high,mut middle_min,mut middle_max) = (255,0,255,0);
        for &[_,_,_,a] in tile {
            low = low.min(a);
            high = high.max(a);
            if a!=0 { middle_min = middle_min.min(a); }
            if a!=255 { middle_max = middle_max.max(a); }
        }
        let mut best = alpha_codes(tile,high,low);
        if middle_min<=middle_max { best = best.min(alpha_codes(tile,middle_min,middle_max)); }
        out.extend(best.1.to_le_bytes());
    }
    // The longest chord in RGB space gives a starting axis. Fit the
    // endpoints to the chosen indices, keeping only improvements.
    let transparent = |p:Color| mode==Dxt1 && p[3]<128;
    let sparse = tile.iter().any(|&p| transparent(p));
    let (mut max_dist,mut a,mut b) = (0,0,0);
    for (i,&p) in tile.iter().enumerate() {
        if transparent(p) { continue; }
        for &q in &tile[i..] {
            if transparent(q) { continue; }
            let dist = distance(p,q);
            if dist>=max_dist {
                max_dist = dist;
                a = pack(rgba(p),RGB565) as u16;
                b = pack(rgba(q),RGB565) as u16;
            }
        }
    }
    let mut best = (u32::MAX,0,0,0);
    for _ in 0..4 {
        if (a>b)==sparse { std::mem::swap(&mut a,&mut b); }
        let table = palette(a,b,mode);
        let three = mode==Dxt1 && a<=b;
        let (mut cost,mut codes) = (0,0u32);
        let (mut xx,mut xy,mut yy) = (0,0,0);
        let (mut xp,mut yp) = ([0;3],[0;3]);
        let scale = if three {2} else {3};
        for (i,&p) in tile.iter().enumerate() {
            if transparent(p) { codes |= 3<<(2*i); continue; }
            let (mut err,mut index) = (u32::MAX,0);
            for (j,&v) in table.iter().take(if three {3} else {4}).enumerate() {
                let d = distance(v,p);
                if d<err { err = d; index = j; }
            }
            cost += err;
            codes |= (index as u32)<<(2*i);
            let y = [0,scale,1,2][index];
            let x = scale-y;
            xx+=x*x; xy+=x*y; yy+=y*y;
            for c in 0..3 {
                xp[c] += i32::from(p[c])*x*scale;
                yp[c] += i32::from(p[c])*y*scale;
            }
        }
        if cost>=best.0 { break; }
        best = (cost,a,b,codes);
        let det = xx*yy-xy*xy;
        if det==0 || cost==0 { break; }
        let (mut left,mut right) = ([0.0;4],[0.0;4]);
        for c in 0..3 {
            let normalize = |v:i32| (v as f32/(det*255) as f32).clamp(0.0,1.0);
            left[c] = normalize(yy*xp[c]-xy*yp[c]);
            right[c] = normalize(xx*yp[c]-xy*xp[c]);
        }
        a = pack(left,RGB565) as u16;
        b = pack(right,RGB565) as u16;
    }
    out.extend(best.1.to_le_bytes());
    out.extend(best.2.to_le_bytes());
    out.extend(best.3.to_le_bytes());
}

pub(super) fn write(image:&Image,options:Options) -> R<Vec<u8>> {
    use Layout::*;
    let (w,h) = (image.width,image.height);
    let layout = match (options.compression,options.bits,options.uint) {
        (Compression::None,8,_)=>Packed(4,BGRA),
        (Compression::None,16,false)=>{
            let masks = if image.pixels.iter().all(|p| p[3]==1.0) {RGB565}
                else if image.pixels.iter().all(|p| matches!(p[3],0.0|1.0)) {RGB5551}
                else {RGBA4};
            Packed(2,masks)
        }
        (Compression::None,16,true)=>Wide(11),
        (Compression::None,32,uint)=>Wide(if uint {3} else {2}),
        (Dxt1|Dxt3|Dxt5,8,_)=>Blocks(options.compression),
        _=>return Err(limit("expected raw DDS 8/16/32 or DXT1/3/5 from 8-bit components")),
    };
    let mut header = [0u32;31];
    header[0] = 124;
    header[1] = 0x1007;
    header[2] = h as u32;
    header[3] = w as u32;
    header[18] = 32;
    header[26] = 0x1000;
    let (row,rows) = layout.shape(w,h);
    if matches!(layout,Blocks(_)) {
        header[1] |= 0x80000;
        header[4] = (row*rows) as u32;
    } else {
        header[1] |= 8;
        header[4] = row as u32;
    }
    if let Packed(n,masks) = layout {
        header[19] = 0x40|u32::from(masks[3]!=0);
        header[21] = n as u32*8;
        header[22..26].copy_from_slice(&masks);
    } else {
        header[19] = 4;
        header[20] = u32::from_le_bytes(*match layout {
            Blocks(Dxt1)=>b"DXT1",Blocks(Dxt3)=>b"DXT3",Blocks(Dxt5)=>b"DXT5",_=>b"DX10",
        });
    }
    let mut out = Vec::with_capacity(148+row*rows);
    out.extend(b"DDS ");
    for v in header { out.extend(v.to_le_bytes()); }
    match layout {
        Packed(n,masks)=>for &p in &image.pixels { out.extend(&pack(p,masks).to_le_bytes()[..n]); }
        Wide(id)=>{
            for v in [id,3,0,1,1] { out.extend(v.to_le_bytes()); }
            for &v in image.pixels.iter().flatten() {
                match id {
                    11=>out.extend(((v*65535.0+0.5) as u16).to_le_bytes()),
                    3=>out.extend(((f64::from(v)*f64::from(u32::MAX)+0.5) as u32).to_le_bytes()),
                    _=>out.extend(v.to_le_bytes()),
                }
            }
        }
        Blocks(mode)=>{
            for y in (0..h).step_by(4) {
                for x in (0..w).step_by(4) {
                    let tile = std::array::from_fn(|i| {
                        let index = (y+i/4).min(h-1)*w+(x+i%4).min(w-1);
                        byte(image.pixels[index])
                    });
                    encode_block(&mut out,&tile,mode);
                }
            }
        }
    }
    Ok(out)
}
