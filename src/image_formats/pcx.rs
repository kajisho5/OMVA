//! PC Paintbrush. https://www.fileformat.info/format/pcx/egff.htm
//! https://moddingwiki.shikadi.net/wiki/PCX_Format (planar order and raw extension)
use super::*;

fn line(r:&mut Reader<'_>,rle:bool,row:&mut [u8]) -> R<()> {
    if !rle {
        row.copy_from_slice(r.take(row.len())?);
        return Ok(());
    }
    let mut pos = 0;
    while pos<row.len() {
        let token = r.take(1)?[0];
        let (n,value) = if token<192 { (1,token) } else { (usize::from(token&63),r.take(1)?[0]) };
        if n==0 || pos+n>row.len() { return Err(bad("invalid PCX scanline run")); }
        row[pos..pos+n].fill(value);
        pos += n;
    }
    Ok(())
}

pub(super) fn read(data:&[u8]) -> R<Image> {
    let mut r = Reader(data);
    let h = r.take(128)?;
    if h[0]!=10 || !matches!(h[1],0|2|3|4|5) || h[2]>1 { return Err(bad("invalid PCX header")); }
    let short = |i:usize| usize::from(u16::from_le_bytes([h[i],h[i+1]]));
    let size = |lo:usize,hi:usize| hi.checked_sub(lo).map(|n| n+1).ok_or_else(|| bad("inverted PCX bounds"));
    let width = size(short(4),short(8))?;
    let height = size(short(6),short(10))?;
    count(width,height)?;
    let bits = usize::from(h[3]);
    let planes = usize::from(h[65]);
    let true_color = bits==8 && matches!(planes,3|4);
    if !true_color && (!matches!(bits,1|2|4|8) || planes==0 || bits*planes>4 && (bits,planes)!=(8,1)) {
        return Err(limit("unsupported PCX bit depth or plane count"));
    }
    let stride = short(66);
    if stride<(width*bits).div_ceil(8) { return Err(bad("short PCX row stride")); }
    let rle = h[2]==1;
    let len = stride*planes;
    let minimum = if rle { len.div_ceil(63) } else { len };
    if minimum>r.0.len()/height { return Err(bad("short PCX raster")); }
    let mut row = vec![0;len];
    let mut pixels = Vec::new();
    let mut indices = Vec::new();
    for _ in 0..height {
        // A run may cross a plane boundary within one scanline.
        line(&mut r,rle,&mut row)?;
        if true_color {
            for x in 0..width {
                let a = if planes==4 {row[3*stride+x]} else {255};
                pixels.push(rgba([row[x],row[stride+x],row[2*stride+x],a]));
            }
        } else {
            for x in 0..width {
                let mut index = 0;
                for c in 0..planes {
                    let v = row[c*stride+x*bits/8]>>(8-bits-x*bits%8);
                    index |= (v & (255>>(8-bits)))<<(c*bits);
                }
                indices.push(index);
            }
        }
    }
    if !true_color {
        let palette = if r.0.first()==Some(&12) {
            r.take(1)?;
            r.take(768)?
        } else if bits==8 {
            if short(68)!=2 { return Err(bad("missing PCX VGA palette")); }
            &[][..]
        } else if bits*planes==1 && (matches!(h[1],0|3) || h[16..22]==[0;6]) {
            &[0,0,0,255,255,255][..]
        } else if matches!(h[1],0|3) { return Err(limit("PCX needs an explicit color palette")); }
        else { &h[16..64] };
        for index in indices {
            let i = 3*usize::from(index);
            pixels.push(if palette.is_empty() { rgba([index,index,index,255]) }
                else { rgba([palette[i],palette[i+1],palette[i+2],255]) });
        }
    }
    if !r.0.is_empty() { return Err(bad("trailing PCX image data")); }
    Ok(Image{width,height,pixels})
}

fn pack(mut row:&[u8],out:&mut Vec<u8>) {
    while let Some(&v) = row.first() {
        let n = row.iter().take(63).take_while(|&&x| x==v).count();
        if n>1 || v>=192 { out.push(192+n as u8); }
        out.push(v);
        row = &row[n..];
    }
}

pub(super) fn write(image:&Image,options:Options) -> R<Vec<u8>> {
    let (w,h) = (image.width,image.height);
    if w>65536 || h>65536 { return Err(limit("PCX coordinates exceed 16 bits")); }
    if !matches!(options.compression,Compression::None|Compression::Rle) { return Err(limit("PCX uses RLE")); }
    if image.pixels.iter().any(|p| p[3]!=1.0) { return Err(limit("PCX requires opaque pixels")); }
    let depth = usize::from(options.bits);
    if !matches!(depth,1|2|4|8) { return Err(limit("PCX expects 1, 2, 4 or 8 bits")); }
    let indexed = depth<8 || options.palette;
    let bits = if depth<8 {1} else {8};
    let planes = if !indexed {3} else {depth/bits};
    let stride = (w*bits).div_ceil(16)*2;
    if stride>65535 { return Err(limit("PCX row stride exceeds 16 bits")); }
    // ZSoft v5 mandates an RLE stream even for the default profile.
    let mut out = vec![10,5,1,bits as u8,0,0,0,0];
    for v in [w-1,h-1,72,72] { out.extend((v as u16).to_le_bytes()); }
    out.resize(65,0);
    out.push(planes as u8);
    out.extend((stride as u16).to_le_bytes());
    out.push(1);
    out.resize(128,0);
    let mut colors = std::collections::BTreeMap::new();
    let mut palette = [0;768];
    let mut line = vec![0;stride*planes];
    for row in image.pixels.chunks_exact(w) {
        line.fill(0);
        for (x,&p) in row.iter().enumerate() {
            let [r,g,b,_] = byte(p);
            if indexed {
                let next = colors.len();
                let index = *colors.entry([r,g,b]).or_insert(next);
                if index>=1<<depth { return Err(limit("too many distinct colors for PCX palette")); }
                palette[3*index..3*index+3].copy_from_slice(&[r,g,b]);
                if bits==8 { line[x] = index as u8; }
                else {
                    for c in 0..planes { line[c*stride+x/8] |= (((index>>c)&1) as u8)<<(7-x%8); }
                }
            } else {
                line[x] = r; line[stride+x] = g; line[2*stride+x] = b;
            }
        }
        for plane in line.chunks_exact(stride) {
            pack(plane,&mut out);
        }
    }
    if indexed {
        if bits==8 { out.push(12); out.extend(palette); }
        else { out[16..64].copy_from_slice(&palette[..48]); }
    }
    Ok(out)
}
