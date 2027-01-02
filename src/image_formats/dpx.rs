use super::*;

fn row_size(samples:usize,bits:usize,packing:usize) -> usize {
    match (bits,packing) {
        (10,1|2)=>samples.div_ceil(3)*4,
        (12,1|2)=>samples*2,
        (10|12,0)=>(samples*bits).div_ceil(32)*4,
        _=>samples*bits/8,
    }
}

pub(super) fn read(b:&[u8]) -> R<Image> {
    if b.len()<1664 || !matches!(&b[..4],b"SDPX"|b"XPDS") { return Err(bad("short or invalid DPX header")); }
    let be = b[0]==b'S';
    let word = |p:&[u8],i:usize| {
        let v = u32::from_le_bytes([p[i],p[i+1],p[i+2],p[i+3]]);
        if be { v.swap_bytes() } else { v }
    };
    let half = |p:&[u8],i:usize| {
        let v = u16::from_le_bytes([p[i],p[i+1]]);
        if be { v.swap_bytes() } else { v }
    };
    let get = |i| word(b,i) as usize;
    let (w,h,offset,bits,packing) = (get(772),get(776),get(808),b[803] as usize,half(b,804) as usize);
    let n = count(w,h)?;
    let orient = half(b,768);
    if orient>7 || half(b,770)!=1 || get(780)!=0 || half(b,806)!=0 || packing>2
        || !matches!(bits,8|10|12|16|32) { return Err(limit("expected a single unsigned DPX element")); }
    let channels = match b[800] { 6=>1,50=>3,51|52=>4,_=>return Err(limit("unknown DPX descriptor")) };
    let magick = is_magick(b);
    if !magick && ![0,0xffffffff,b.len()].contains(&get(16)) { return Err(bad("DPX length mismatch")); }
    if offset<1664 || offset!=get(4) || offset>b.len() {
        return Err(bad("invalid DPX offset or size"));
    }
    // Use the element size. Some writers put the RGB8 size in the file header even for deep data.
    let bytes = row_size(w*channels,bits,packing);
    let len = b.len()-offset;
    let mut stride = bytes+match get(812) { 0xffffffff=>0,v=>v };
    // Some producers include alignment in the packed record, with zero explicit padding.
    if stride==bytes && len==bytes.next_multiple_of(4)*h { stride = bytes.next_multiple_of(4); }
    if len/stride<h { return Err(bad("truncated DPX rows")); }
    // ImageMagick 7 writes RGBA12 as a continuous MSB-first bit stream
    // inside each 8*w-byte record. The padding follows the last pixel.
    let contiguous = magick && b[800]==51
        && bits==12 && packing==1 && stride==8*w;
    let (width,height) = if orient<4 { (w,h) } else { (h,w) };
    // The codes of black and white, if they are not the least and the largest one.
    let most = ((1u64<<bits)-1) as u32;
    let (low,high) = match (word(b,784),word(b,792)) { (low,high) if low<high && high<=most=>(low,high),_=>(0,most) };
    let real = bits==32 && !magick;
    let mut pixels = vec![[1.0;4];n];
    for y in 0..h {
        let row = &b[offset+y*stride..][..bytes];
        for x in 0..w {
            let i = if orient&1!=0 { w-1-x } else { x };
            let j = if orient&2!=0 { h-1-y } else { y };
            let p = &mut pixels[if orient<4 { j*w+i } else { i*h+j }];
            for (k,v) in p[..channels].iter_mut().enumerate() {
                let s = channels*x+k;
                let raw = match (bits,packing) {
                    (8,_)=>u32::from(row[s]),
                    (16,_)=>u32::from(half(row,s*2)),
                    (32,_)=>word(row,s*4),
                    (10,1|2)=>(word(row,s/3*4)>>(20-s%3*10+if packing==1 {2} else {0}))&1023,
                    (12,1) if contiguous=>{
                        let i = 3*s/2;
                        let pair = u16::from_be_bytes([row[i],row[i+1]]);
                        u32::from(if s%2==0 { pair>>4 } else { pair&4095 })
                    }
                    (12,1|2)=>u32::from(half(row,s*2)>>if packing==1 {4} else {0})&4095,
                    _=>{
                        let pos = s*bits;
                        let start = pos/32*4;
                        let mut a = u64::from(word(row,start));
                        if pos%32+bits>32 { a |= u64::from(word(row,start+4))<<32; }
                        ((a>>(pos%32))&((1<<bits)-1)) as u32
                    }
                };
                *v = if real { f32::from_bits(raw) }
                    else if k==3 || channels==4 && b[800]==52 && k==0 { raw as f32/most as f32 }
                    else { ((f64::from(raw)-f64::from(low))/f64::from(high-low)) as f32 };
                if !v.is_finite() { return Err(bad("a DPX sample that is no number")); }
            }
            if channels==1 { p[1] = p[0]; p[2] = p[0]; }
            if b[800]==52 { p.reverse(); }
        }
    }
    Ok(Image {width,height,pixels})
}

/// ImageMagick writes whole numbers with 32 bits, where SMPTE 268M has real ones.
pub(super) fn is_magick(b:&[u8]) -> bool {
    [b"https://imagemagick.org\0" as &[u8],b"https://legacy.imagemagick.org\0"].iter().any(|name| b.get(160..).is_some_and(|b| b.starts_with(name)))
}

pub(super) fn write(image:&Image,o:Options) -> R<Vec<u8>> {
    let (w,h,bits) = (image.width,image.height,o.bits as usize);
    if !matches!(bits,8|10|12|16|32) { return Err(limit("unsupported DPX depth")); }
    let channels = if image.alpha() { 4 } else { 3 };
    let packing = usize::from(matches!(bits,10|12));
    let stride = row_size(w*channels,bits,packing).next_multiple_of(4);
    let mut b = vec![0;2048+stride*h];
    b[..4].copy_from_slice(b"SDPX");
    b[8..12].copy_from_slice(b"V2.0");
    let max = ((1u64<<bits)-1) as u32;
    for (i,n) in [(4,2048),(16,b.len()),(24,1664),(28,384),(660,u32::MAX as usize),
        (768,1),(772,w),(776,h),(792,if bits==32 {0} else {max as usize}),(800,((47+channels)<<24)|bits),(804,packing<<16),(808,2048)] {
        b[i..i+4].copy_from_slice(&(n as u32).to_be_bytes());
    }
    for (line,row) in image.pixels.chunks_exact(w).zip(b[2048..].chunks_exact_mut(stride)) {
        for (s,&v) in line.iter().flat_map(|p| &p[..channels]).enumerate() {
            let raw = if bits==32 { v.to_bits() } else { (f64::from(v)*f64::from(max)).round() as u32 };
            match bits {
                8=>row[s] = raw as u8,
                10=>{
                    let code = (raw<<(22-s%3*10)).to_be_bytes();
                    for (dst,x) in row[s/3*4..].iter_mut().zip(code) { *dst |= x; }
                }
                12|16=>row[s*2..s*2+2].copy_from_slice(&((raw as u16)<<(16-bits)).to_be_bytes()),
                _=>row[s*4..s*4+4].copy_from_slice(&raw.to_be_bytes()),
            }
        }
    }
    Ok(b)
}
