use super::*;

pub(super) fn short(b:&[u8],i:usize) -> usize { u16::from_le_bytes([b[i],b[i+1]]) as usize }
pub(super) fn long(b:&[u8],i:usize) -> usize { u32::from_le_bytes([b[i],b[i+1],b[i+2],b[i+3]]) as usize }
pub(super) fn put(b:&mut [u8],i:usize,n:usize) { b[i..i+4].copy_from_slice(&(n as u32).to_le_bytes()); }

fn index(p:&[u8],x:usize,bits:usize) -> usize {
    (usize::from(p[x*bits/8])>>(8-bits-x*bits%8))&((1<<bits)-1)
}

fn decompress(data:&[u8],w:usize,h:usize,bits:usize) -> R<Vec<u8>> {
    let mut r = Reader(data);
    let mut indices = Vec::new();
    let (mut x,mut y) = (0,0);
    loop {
        let [n,v] = r.word()?;
        match (n,v) {
            (0,1)=>break,
            (0,0)=>{ x = 0; y += 1; }
            (0,2)=>{
                let [dx,dy] = r.word()?;
                x += usize::from(dx);
                y += usize::from(dy);
            }
            _=>{
                let run = usize::from(if n==0 { v } else { n });
                if x+run>(w*bits).next_multiple_of(32)/bits || y>=h { return Err(bad("BMP run extends outside scanline")); }
                let single = [v];
                let p = if n==0 { r.take((run*bits).div_ceil(16)*2)? } else { &single };
                // Some encoders include the final DIB alignment bytes in the run.
                indices.resize(y*w+x.min(w),0);
                for i in 0..run.min(w.saturating_sub(x)) {
                    indices.push(index(p,if n==0 {i} else {i%(8/bits)},bits) as u8);
                }
                x += run;
            }
        }
        if x>(w*bits).next_multiple_of(32)/bits || y>h { return Err(bad("invalid BMP delta")); }
    }
    indices.resize(w*h,0);
    Ok(indices)
}

pub(super) fn read(b:&[u8]) -> R<Image> {
    if b.len()<26 || &b[..2]!=b"BM" || long(b,2)!=b.len() || long(b,10)<14 { return Err(bad("invalid BMP header")); }
    dib(&b[14..],Some(long(b,10)-14))
}

// ICO stores two bitmaps under one header, with no file header or pixel offset.
pub(super) fn dib(b:&[u8],offset:Option<usize>) -> R<Image> {
    let icon = offset.is_none();
    if b.len()<12 { return Err(bad("short bitmap header")); }
    let header = long(b,0);
    if !matches!(header,12|40|52|56|108|124) || b.len()<header { return Err(limit("unknown or truncated bitmap header")); }
    let core = header==12;
    let (width,h,planes,compression,colors) = if core {
        (short(b,4),short(b,6) as i32,8,0,0)
    } else { (long(b,4),long(b,8) as i32,12,long(b,16),long(b,32)) };
    let bits = short(b,planes+2);
    let height = h.unsigned_abs() as usize/if icon {2} else {1};
    let n = count(width,height)?;
    if short(b,planes)!=1 || !matches!(bits,1|2|4|8|16|24|32) || icon && (width>256 || height>256 || h%2!=0) {
        return Err(bad("invalid bitmap planes, depth or icon size"));
    }
    let mut start = header;
    let mut masks:[usize;4] = if bits==16 { [0x7c00,0x3e0,31,0] } else { [0xff0000,0xff00,255,0] };
    let compressed = matches!(compression,1|2);
    match compression {
        0=>{}
        1|2 if h>0 && !icon && bits==8/compression=>{}
        3|6 if matches!(bits,16|32)=>{
            let bytes = if header>=56 || compression==6 {16} else {12};
            start = start.max(40+bytes);
            if b.len()<start { return Err(bad("truncated bitmap masks")); }
            let mut used = 0;
            for (i,m) in masks.iter_mut().take(bytes/4).enumerate() {
                *m = long(b,40+i*4);
                if *m==0 && i==3 { continue; }
                if *m==0 || (*m&used)!=0 || m.count_ones()+m.trailing_zeros()>bits as u32
                    || (*m>>m.trailing_zeros()).count_ones()!=(*m>>m.trailing_zeros()).trailing_ones() {
                    return Err(bad("invalid bitmap channel mask"));
                }
                used |= *m;
            }
        }
        _=>return Err(limit("invalid bitmap compression or bit depth")),
    }
    let mut palette = Vec::new();
    if bits<=8 {
        let entries = if colors==0 {1<<bits} else {colors};
        if entries>1<<bits { return Err(bad("excess BMP palette entries")); }
        let size = if core {3} else {4};
        let data = b.get(start..start+entries*size).ok_or_else(|| bad("short bitmap palette"))?;
        for c in data.chunks_exact(size) { palette.push(rgba([c[2],c[1],c[0],255])); }
        start += data.len();
    }
    let at = offset.unwrap_or(start);
    if at<start || at>b.len() { return Err(bad("bad bitmap pixel offset")); }
    let stride = (width*bits).div_ceil(32)*4;
    let bytes = &b[at..];
    if !compressed && bytes.len()/stride<height { return Err(bad("truncated DIB raster")); }
    let indices = if compressed { decompress(bytes,width,height,bits)? } else { Vec::new() };
    if bits==32 && compression==0 && bytes[..stride*height].chunks_exact(4).any(|p| p[3]!=0) {
        masks[3] = 0xff000000;
    }
    let mask_stride = width.div_ceil(32)*4;
    let has_mask = icon && bytes.len()>=(stride+mask_stride)*height;
    // Some ICO writers omit the per-row AND padding. An all-clear mask has
    // the same meaning with either layout. Never infer missing nonzero bits.
    if icon && !has_mask {
        let mask = &bytes[stride*height..];
        if mask.len()<(width*height).div_ceil(8) || mask.iter().any(|&x| x!=0) {
            return Err(bad("incomplete icon AND bitmap"));
        }
    }
    let mut pixels = Vec::with_capacity(n);
    for j in 0..height {
        let y = if h>0 { height-1-j } else { j };
        for x in 0..width {
            let mut p = if bits<=8 {
                let k = if compressed { usize::from(indices[y*width+x]) } else { index(&bytes[y*stride..],x,bits) };
                *palette.get(k).ok_or_else(|| bad("invalid bitmap palette index"))?
            } else {
                let row = &bytes[y*stride+x*(bits/8)..];
                let value = row[..bits/8].iter().rev().fold(0usize,|a,&v| (a<<8)+v as usize);
                masks.map(|m| if m==0 {1.0} else {(value&m) as f32/m as f32})
            };
            if has_mask && index(&bytes[height*stride+y*mask_stride..],x,1)!=0 { p[3] = 0.0; }
            pixels.push(p);
        }
    }
    Ok(Image {width,height,pixels})
}

pub(super) fn write(image:&Image,o:Options) -> R<Vec<u8>> {
    let (w,h) = (image.width,image.height);
    let alpha = image.alpha();
    let bits = match (o.palette,o.bits) {
        (true,1|2|4|8)=>o.bits as usize,
        (false,5) if !alpha=>16,
        (false,8)=>if alpha {32} else {24},
        _=>return Err(limit("invalid bitmap depth")),
    };
    let rle = o.compression==Compression::Rle;
    if rle && !matches!(bits,4|8) || alpha && o.palette { return Err(limit("invalid bitmap palette or RLE mode")); }
    let header = if alpha {108} else {40};
    let mut b = vec![0;14+header];
    b[..2].copy_from_slice(b"BM");
    for (i,n) in [(14,header),(18,w),(22,h),(26,(bits<<16)|1)] { put(&mut b,i,n); }
    let mut indices = Vec::new();
    if o.palette {
        let (colors,idx) = indexed(image,1<<bits)?;
        indices = idx;
        put(&mut b,46,colors.len());
        for [r,g,a,_] in colors { b.extend([a,g,r,0]); }
        if rle { put(&mut b,30,8/bits); }
    } else if alpha {
        for (i,v) in [(30,3),(54,0xff0000),(58,0xff00),(62,255),(66,0xff000000),(70,0x73524742)] {
            put(&mut b,i,v);
        }
    }
    let at = b.len();
    put(&mut b,10,at);
    for y in (0..h).rev() {
        let start = b.len();
        if rle {
            let mut row = &indices[y*w..y*w+w];
            while !row.is_empty() {
                let v = row[0];
                let n = row.iter().take(255).take_while(|&&x| x==v).count();
                b.extend([n as u8,if bits==4 {v*17} else {v}]);
                row = &row[n..];
            }
            b.extend([0,0]);
            continue;
        }
        if o.palette {
            for group in indices[y*w..y*w+w].chunks(8/bits) {
                b.push(group.iter().enumerate().fold(0,|a,(i,&v)| a|v<<(8-(i+1)*bits)));
            }
        } else {
            for &p in &image.pixels[y*w..y*w+w] {
                if bits==16 {
                    let [r,g,v,_] = p.map(|x| (31.0*x).round() as u16);
                    b.extend(((r<<10)|(g<<5)|v).to_le_bytes());
                } else {
                    let [r,g,v,a] = byte(p);
                    b.extend([v,g,r]);
                    if alpha { b.push(a); }
                }
            }
        }
        b.resize(start+(w*bits).div_ceil(32)*4,0);
    }
    if rle { b.extend([0,1]); }
    let len = b.len();
    put(&mut b,2,len);
    put(&mut b,34,len-at);
    Ok(b)
}
