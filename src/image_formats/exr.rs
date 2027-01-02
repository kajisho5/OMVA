//! Single-part OpenEXR, preserving the data window and the channel values
//! as stored. UINT maps its full range to [0,1]. No alpha multiplication.
//! https://openexr.com/en/latest/OpenEXRFileLayout.html
//! https://openexr.com/en/latest/TechnicalIntroduction.html
use super::*;
use std::collections::BTreeMap;

const MAGIC:[u8;4] = [0x76,0x2f,0x31,1];

// IEEE 754 binary16. In the subnormal range the coefficient multiplies
// 2^-24. The normal exponent bias changes from 15 to 127.
fn expand(bits:u16) -> f32 {
    let sign = u32::from(bits&0x8000)<<16;
    let e = u32::from(bits>>10&31);
    let f = u32::from(bits&1023);
    let magnitude = match e {
        0=>(f as f32/16_777_216.0).to_bits(),
        31=>0x7f800000|f<<13,
        _=>(e+112)<<23|f<<13,
    };
    f32::from_bits(sign|magnitude)
}

fn half(v:f32) -> R<u16> {
    let bits = v.to_bits();
    let sign = ((bits>>16)&0x8000) as u16;
    let e = ((bits>>23)&255) as i32-127;
    if e< -25 { return Ok(sign); }
    if e>15 { return Err(limit("EXR HALF overflow, use FLOAT")); }
    let significand = (bits&0x7fffff)|0x800000;
    let shift = 13+(-14-e).max(0);
    let kept = significand>>shift;
    let rest = significand-(kept<<shift);
    let mid = 1<<(shift-1);
    let round = u32::from(rest>mid || rest==mid && kept&1!=0);
    let magnitude = (((e+14).max(0) as u32)<<10)+kept+round;
    if magnitude>=0x7c00 { return Err(limit("EXR HALF rounds to infinity, use FLOAT")); }
    Ok(sign|magnitude as u16)
}

#[derive(Clone,Copy)]
struct Channel { index:usize,kind:u32 }

impl Channel {
    fn size(self) -> usize { if self.kind==1 {2} else {4} }

    fn get(self,r:&mut Reader<'_>) -> R<f32> {
        let v = match self.kind {
            0=>(f64::from(u32::from_le_bytes(r.word()?))/f64::from(u32::MAX)) as f32,
            1=>expand(u16::from_le_bytes(r.word()?)),
            _=>f32::from_le_bytes(r.word()?),
        };
        if !v.is_finite() { return Err(limit("non-finite EXR channel sample")); }
        Ok(v)
    }

    fn put(self,buf:&mut Vec<u8>,v:f32) -> R<()> {
        match self.kind {
            0=>{
                if !(0.0..=1.0).contains(&v) { return Err(limit("EXR UINT requires normalized samples")); }
                buf.extend(((f64::from(v)*f64::from(u32::MAX)).round() as u32).to_le_bytes());
            }
            1=>buf.extend(half(v)?.to_le_bytes()),
            _=>buf.extend(v.to_le_bytes()),
        }
        Ok(())
    }
}

fn name<'a>(r:&mut Reader<'a>,max:usize) -> R<&'a [u8]> {
    let n = r.0.iter().take(max+1).position(|&b| b==0).ok_or_else(|| bad("unterminated or oversized EXR name"))?;
    let field = r.take(n+1)?;
    Ok(&field[..n])
}

fn number(r:&mut Reader<'_>) -> R<i32> { Ok(i32::from_le_bytes(r.word()?)) }

fn size(r:&mut Reader<'_>) -> R<usize> {
    usize::try_from(number(r)?).map_err(|_| bad("negative EXR field length"))
}

fn channels(data:&[u8],max:usize) -> R<Vec<Channel>> {
    let mut r = Reader(data);
    let mut list = vec![];
    let mut seen = 0u8;
    loop {
        let n = name(&mut r,max)?;
        let index = match n {
            b""=>break,b"R"=>0,b"G"=>1,b"B"=>2,b"A"=>3,b"Y"=>4,
            _=>return Err(limit("EXR requires RGB or Y channels, optionally alpha")),
        };
        if seen&(1<<index)!=0 { return Err(bad("duplicate EXR channel")); }
        seen |= 1<<index;
        let kind = u32::from_le_bytes(r.word()?);
        if kind>2 || u32::from_le_bytes(r.word()?)>1 { return Err(bad("invalid EXR channel type or flags")); }
        if number(&mut r)?!=1 || number(&mut r)?!=1 { return Err(limit("subsampled EXR channels")); }
        list.push(Channel {index,kind});
    }
    if !r.0.is_empty() { return Err(bad("trailing EXR channel data")); }
    if !matches!(seen&!8,7|16) { return Err(limit("EXR requires RGB or Y channels, optionally alpha")); }
    list.sort_by_key(|c| b"RGBAY"[c.index]);
    Ok(list)
}

#[derive(Clone,Copy)]
struct Window { x:i32,y:i32,w:usize,h:usize }

fn window(data:&[u8]) -> R<Window> {
    let mut r = Reader(data);
    let x = number(&mut r)?;
    let y = number(&mut r)?;
    let w = i64::from(number(&mut r)?)-i64::from(x)+1;
    let h = i64::from(number(&mut r)?)-i64::from(y)+1;
    if !(1..=i32::MAX as i64).contains(&w) || !(1..=i32::MAX as i64).contains(&h) || !r.0.is_empty() {
        return Err(bad("invalid EXR window"));
    }
    Ok(Window { x,y,w:w as usize,h:h as usize })
}

struct Layout {
    bounds:Window,
    channels:Vec<Channel>,
    compression:u8,
    tiled:bool,
    sx:usize,sy:usize,
}

struct Chunk { x:usize,y:usize,w:usize,h:usize }

impl Layout {
    fn new(bounds:Window,channels:Vec<Channel>,compression:u8,tile:Option<(usize,usize)>) -> R<Self> {
        let block = match compression {
            0..=2=>1,3=>16,4=>32,
            _=>return Err(limit("unsupported EXR compression")),
        };
        let (sx,sy) = tile.unwrap_or((bounds.w,block));
        if sx==0 || sy==0 || sx.max(sy)>i32::MAX as usize { return Err(bad("invalid EXR tile size")); }
        Ok(Self { bounds,channels,compression,tiled:tile.is_some(),sx,sy })
    }

    fn columns(&self) -> usize { self.bounds.w.div_ceil(self.sx) }
    fn chunks(&self) -> usize { self.columns()*self.bounds.h.div_ceil(self.sy) }

    fn chunk(&self,i:usize) -> Chunk {
        let x = i%self.columns()*self.sx;
        let y = i/self.columns()*self.sy;
        Chunk {x,y,w:self.sx.min(self.bounds.w-x),h:self.sy.min(self.bounds.h-y)}
    }

    fn coordinate(&self,c:&Chunk) -> ([u8;16],usize) {
        let mut tag = [0;16];
        if self.tiled {
            tag[..4].copy_from_slice(&((c.x/self.sx) as i32).to_le_bytes());
            tag[4..8].copy_from_slice(&((c.y/self.sy) as i32).to_le_bytes());
            (tag,16)
        } else {
            tag[..4].copy_from_slice(&(self.bounds.y+c.y as i32).to_le_bytes());
            (tag,4)
        }
    }

    fn bytes(&self,c:&Chunk) -> usize {
        c.w*c.h*self.channels.iter().map(|ch| ch.size()).sum::<usize>()
    }
}

fn header(r:&mut Reader<'_>) -> R<Layout> {
    if r.word::<4>()?!=MAGIC { return Err(bad("invalid EXR signature")); }
    let version = u32::from_le_bytes(r.word()?);
    if version&!0x600!=2 { return Err(limit("expected single-part flat EXR version 2")); }
    let max = if version&0x400!=0 {255} else {31};
    let mut attrs = BTreeMap::new();
    loop {
        let key = name(r,max)?;
        if key.is_empty() { break; }
        let t = name(r,max)?;
        let n = size(r)?;
        if t.is_empty() || attrs.insert(key,(t,r.take(n)?)).is_some() { return Err(bad("empty type or duplicate EXR attribute")); }
    }
    let get = |key:&[u8],kind:&[u8],length:usize| {
        let &(t,value) = attrs.get(key).ok_or_else(|| bad("missing required EXR attribute"))?;
        if t!=kind || length!=0 && value.len()!=length { return Err(bad("incorrect EXR attribute type or length")); }
        Ok(value)
    };
    let channels = channels(get(b"channels",b"chlist",0)?,max)?;
    let bounds = window(get(b"dataWindow",b"box2i",16)?)?;
    count(bounds.w,bounds.h)?;
    window(get(b"displayWindow",b"box2i",16)?)?;
    let compression = get(b"compression",b"compression",1)?[0];
    let order = get(b"lineOrder",b"lineOrder",1)?[0];
    get(b"screenWindowCenter",b"v2f",8)?;
    for k in [b"pixelAspectRatio" as &[u8],b"screenWindowWidth"] {
        // FFmpeg 9.1 omits pixelAspectRatio for raw video with unknown
        // aspect. Returning samples in dataWindow order needs no display
        // geometry. Still validate the attribute whenever supplied.
        if k==b"pixelAspectRatio" && !attrs.contains_key(k) { continue; }
        let v = f32::from_le_bytes(Reader(get(k,b"float",4)?).word()?);
        if !v.is_finite() || v<0.0 || k==b"pixelAspectRatio" && v==0.0 { return Err(bad("invalid EXR aspect or screen width")); }
    }
    let tile = if version&0x200!=0 {
        let mut desc = Reader(get(b"tiles",b"tiledesc",9)?);
        let pair = (size(&mut desc)?,size(&mut desc)?);
        if !matches!(desc.0[0],0|16) { return Err(limit("EXR multiple resolution levels")); }
        Some(pair)
    } else { None };
    if order>1+u8::from(tile.is_some()) { return Err(bad("invalid EXR line order")); }
    let layout = Layout::new(bounds,channels,compression,tile)?;
    if attrs.contains_key(b"chunkCount" as &[u8]) && size(&mut Reader(get(b"chunkCount",b"int",4)?))?!=layout.chunks() {
        return Err(bad("EXR chunk count mismatch"));
    }
    Ok(layout)
}

fn generate(l:&Layout) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend((if l.tiled {0x202u32} else {2}).to_le_bytes());
    let mut attr = |key:&str,kind:&str,data:&[u8]| {
        out.extend(key.as_bytes());
        out.push(0);
        out.extend(kind.as_bytes());
        out.push(0);
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
    };
    let mut list = vec![];
    for c in &l.channels {
        list.extend([b"RGBAY"[c.index],0]);
        for field in [c.kind,0,1,1] { list.extend(field.to_le_bytes()); }
    }
    list.push(0);
    attr("channels","chlist",&list);
    attr("compression","compression",&[l.compression]);
    let b = l.bounds;
    let mut bounds = vec![];
    for v in [b.x,b.y,b.x+b.w as i32-1,b.y+b.h as i32-1] { bounds.extend(v.to_le_bytes()); }
    attr("dataWindow","box2i",&bounds);
    attr("displayWindow","box2i",&bounds);
    attr("lineOrder","lineOrder",&[0]);
    attr("pixelAspectRatio","float",&1f32.to_le_bytes());
    attr("screenWindowCenter","v2f",&[0;8]);
    attr("screenWindowWidth","float",&1f32.to_le_bytes());
    if l.tiled {
        let mut desc = vec![];
        desc.extend((l.sx as u32).to_le_bytes());
        desc.extend((l.sy as u32).to_le_bytes());
        desc.push(0);
        attr("tiles","tiledesc",&desc);
    }
    out.push(0);
    out
}

// Technical Introduction, "Data Compression". Controlled OpenEXR 3.5.5
// vectors for 128 repeated HALF words 0x1234 give differences 34 80*127
// 5e 80*127 after zlib, or ff34 7e80 ff5e 7e80 under RLE. Ramps in
// each byte confirm one predictor across both byte streams.
fn runs(raw:&[u8]) -> Vec<u8> {
    let mut buf = vec![];
    let mut i = 0;
    let repeat = |at:usize| at+2<raw.len() && raw[at]==raw[at+1] && raw[at]==raw[at+2];
    while i<raw.len() {
        let a = i;
        if repeat(a) {
            i+=3;
            while i<raw.len() && i-a<128 && raw[i]==raw[a] { i+=1; }
            buf.extend([(i-a-1) as u8,raw[a]]);
        } else {
            i+=1;
            while i<raw.len() && i-a<127 && !repeat(i) { i+=1; }
            buf.push((a as isize-i as isize) as u8);
            buf.extend(&raw[a..i]);
        }
    }
    buf
}

fn unrle(data:&[u8],n:usize) -> R<Vec<u8>> {
    let mut r = Reader(data);
    let mut out = vec![];
    while !r.0.is_empty() {
        let [b] = r.word()?;
        let k = if b<128 {usize::from(b)+1} else {256-usize::from(b)};
        if k>n-out.len() { return Err(bad("EXR run overflows pixel block")); }
        if b<128 { out.resize(out.len()+k,r.take(1)?[0]); }
        else { out.extend(r.take(k)?); }
    }
    if out.len()!=n { return Err(bad("short EXR RLE block")); }
    Ok(out)
}

mod piz;

fn pack(l:&Layout,c:&Chunk,raw:Vec<u8>) -> R<Vec<u8>> {
    if l.compression==0 { return Ok(raw); }
    let packed = if l.compression==4 {
        piz::encode(l,c,&raw)?
    } else {
        let mut d = Vec::with_capacity(raw.len());
        let mut previous = 128;
        for &b in raw.iter().step_by(2).chain(raw[1..].iter().step_by(2)) {
            d.push(b.wrapping_sub(previous).wrapping_add(128));
            previous = b;
        }
        if l.compression==1 { runs(&d) } else { zlib::deflate(&d)? }
    };
    Ok(if packed.len()<raw.len() { packed } else { raw })
}

fn unpack(l:&Layout,c:&Chunk,data:&[u8]) -> R<Vec<u8>> {
    let n = l.bytes(c);
    if l.compression==4 { return piz::decode(l,c,data); }
    let mut d = if l.compression==1 { unrle(data,n)? } else { zlib::inflate(data,n)? };
    if d.len()!=n { return Err(bad("EXR inflated block length mismatch")); }
    for i in 1..n { d[i] = d[i].wrapping_add(d[i-1]).wrapping_sub(128); }
    let mut out = Vec::with_capacity(n);
    for i in 0..n/2 { out.extend([d[i],d[i+n/2]]); }
    Ok(out)
}

pub(super) fn read(data:&[u8]) -> R<Image> {
    let mut r = Reader(data);
    let l = header(&mut r)?;
    let table = r.take(l.chunks()*8)?;
    let first = data.len()-r.0.len();
    let mut offsets = Reader(table);
    let mut spans = vec![];
    for i in 0..l.chunks() {
        let offset = usize::try_from(u64::from_le_bytes(offsets.word()?)).map_err(|_| bad("EXR chunk offset overflow"))?;
        if offset<first { return Err(bad("EXR offset points into header")); }
        let mut block = Reader(data.get(offset..).ok_or_else(|| bad("invalid EXR chunk offset"))?);
        let c = l.chunk(i);
        let (tag,n) = l.coordinate(&c);
        if block.take(n)?!=&tag[..n] { return Err(bad("EXR coordinates disagree with offset table")); }
        let bytes = size(&mut block)?;
        if bytes==0 || bytes>l.bytes(&c) || l.compression==0 && bytes!=l.bytes(&c) {
            return Err(bad("invalid EXR pixel block length"));
        }
        block.take(bytes)?;
        spans.push((offset,data.len()-block.0.len()));
    }
    spans.sort_unstable();
    if spans.windows(2).any(|s| s[0].1>s[1].0) { return Err(bad("overlapping EXR chunks")); }
    drop(spans);

    // Populate only after checking the offset table. Its order is fixed
    // independently of lineOrder and physical chunk order.
    let (width,height) = (l.bounds.w,l.bounds.h);
    let mut pixels = Vec::new();
    let mut offsets = Reader(table);
    for i in 0..l.chunks() {
        let offset = u64::from_le_bytes(offsets.word()?) as usize;
        let c = l.chunk(i);
        let mut block = Reader(&data[offset+if l.tiled {16} else {4}..]);
        let n = size(&mut block)?;
        let payload = block.take(n)?;
        let decoded;
        let mut raw = Reader(if n==l.bytes(&c) { payload } else {
            decoded = unpack(&l,&c,payload)?;
            &decoded
        });
        if c.x==0 { pixels.resize((c.y+c.h)*width,[0.0,0.0,0.0,1.0]); }
        for y in c.y..c.y+c.h {
            let start = width*y+c.x;
            for &ch in &l.channels {
                for pixel in &mut pixels[start..start+c.w] {
                    let v = ch.get(&mut raw)?;
                    if ch.index==4 { pixel[..3].fill(v); } else { pixel[ch.index] = v; }
                }
            }
        }
    }
    Ok(Image {width,height,pixels})
}

pub(super) fn write(image:&Image,options:Options) -> R<Vec<u8>> {
    let bounds = Window { x:0,y:0,w:image.width,h:image.height };
    if count(bounds.w,bounds.h)?!=image.pixels.len() { return Err(bad("EXR pixel count mismatch")); }
    let kind = if options.uint {0} else {
        match options.bits {
            8|16=>1,32=>2,_=>return Err(limit("choose 16-bit HALF or 32-bit FLOAT for EXR")),
        }
    };
    let compression = match options.compression {
        Compression::None=>0,Compression::Rle=>1,Compression::Zips=>2,Compression::Zip=>3,Compression::Piz=>4,
        _=>return Err(limit("choose EXR compression none, RLE, ZIPS, ZIP or PIZ")),
    };
    let alpha = image.pixels.iter().any(|v| v[3]!=1.0);
    let channels = (0..if alpha {4} else {3}).rev().map(|index| Channel {index,kind}).collect();
    let l = Layout::new(bounds,channels,compression,options.tile)?;
    let mut out = generate(&l);
    let table = out.len();
    out.resize(table+l.chunks()*8,0);
    for i in 0..l.chunks() {
        let c = l.chunk(i);
        let at = table+8*i;
        let offset = out.len() as u64;
        out[at..at+8].copy_from_slice(&offset.to_le_bytes());
        let (tag,n) = l.coordinate(&c);
        out.extend(&tag[..n]);
        let mut raw = Vec::with_capacity(l.bytes(&c));
        for y in c.y..c.y+c.h {
            let start = y*image.width+c.x;
            for ch in &l.channels {
                for pixel in &image.pixels[start..start+c.w] { ch.put(&mut raw,pixel[ch.index])?; }
            }
        }
        let data = pack(&l,&c,raw)?;
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary16() {
        for bits in 0..=u16::MAX {
            let v = expand(bits);
            if v.is_finite() { assert_eq!(half(v).unwrap(),bits); }
        }
        assert_eq!(half(1.0+1.0/2048.0).unwrap(),0x3c00);
        assert_eq!(half(1.0+3.0/2048.0).unwrap(),0x3c02);
        assert!(half(65520.0).is_err());
    }

    #[test]
    fn unknown_aspect() {
        let img = Image { width:1,height:1,pixels:vec![[1.0;4]] };
        let mut data = write(&img,Options::default()).unwrap();
        let key = b"pixelAspectRatio";
        let pos = data.windows(key.len()).position(|v| v==key).unwrap();
        data[pos] = b'X';
        assert_eq!(read(&data).unwrap(),img);
    }

    #[test]
    fn fixed_vectors() {
        let l = Layout::new(Window {x:0,y:0,w:128,h:1},vec![Channel {index:4,kind:1}],4,None).unwrap();
        let c = l.chunk(0);
        // Y=0, 128 pixels, PIZ. Empty bitmap, two one-bit codes,
        // one zero and the run marker followed by 127 repetitions.
        let mut v = vec![255,31,0,0];
        for n in [24u32,0,1,2,10,0] { v.extend(n.to_le_bytes()); }
        v.extend([4,16,95,192]);
        assert_eq!(unpack(&l,&c,&v).unwrap(),vec![0;256]);
        for i in 0..v.len() { assert!(unpack(&l,&c,&v[..i]).is_err()); }
        v[31] = 128;
        assert!(unpack(&l,&c,&v).is_err());
        let l = Layout { compression:1,..l };
        assert_eq!(unpack(&l,&c,&[255,52,126,128,255,94,126,128]).unwrap(),[52,18].repeat(128));
    }
}
