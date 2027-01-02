//! Silicon Graphics Image File Format, Paul Haeberli, version 1.0.
//! https://paulbourke.net/dataformats/sgirgb/sgiversion.html
use super::*;

fn unpack(line:&[u8],size:usize,width:usize,values:&mut Vec<u16>) -> R<()> {
    // Counts and samples both occupy one component word, even for 16 bits.
    let mut r = Reader(line);
    let word = |r:&mut Reader<'_>| -> R<u16> {
        if size==1 { Ok(u16::from(r.take(1)?[0])) } else { Ok(u16::from_be_bytes(r.word()?)) }
    };
    // Some encoders end at the exact table byte count without a zero token.
    while !r.0.is_empty() {
        let token = word(&mut r)?;
        let n = usize::from(token&127);
        if n==0 { break; }
        if values.len()+n>width { return Err(bad("SGI run exceeds scanline")); }
        if token&128==0 { values.resize(values.len()+n,word(&mut r)?); }
        else { for _ in 0..n { values.push(word(&mut r)?); } }
    }
    if values.len()!=width || !r.0.is_empty() { return Err(bad("incorrect SGI scanline length")); }
    Ok(())
}

pub(super) fn read(data:&[u8]) -> R<Image> {
    let mut r = Reader(data);
    let h = r.take(512)?;
    let short = |i:usize| usize::from(u16::from_be_bytes([h[i],h[i+1]]));
    if short(0)!=474 || h[2]>1 || !matches!(h[3],1|2) { return Err(bad("invalid SGI header")); }
    let (dim,width,height,planes) = (short(4),short(6),short(8),short(10));
    if !matches!(dim,1..=3) || dim<3 && planes!=1 || dim==1 && height!=1 {
        return Err(bad("inconsistent SGI dimensions"));
    }
    if !matches!(planes,1|3|4) || h[104..108]!=[0;4] { return Err(limit("expected gray, RGB or RGBA SGI")); }
    let n = count(width,height)?;
    let size = usize::from(h[3]);
    let peak = if size==1 {255.0} else {65535.0};
    let rows = height*planes;
    let mut lines = Vec::new();
    if h[2]==1 {
        let mut starts = Reader(r.take(rows*4)?);
        let mut lengths = Reader(r.take(rows*4)?);
        for _ in 0..rows {
            let start = starts.be32()? as usize;
            let len = lengths.be32()? as usize;
            if start<512+rows*8 || start>data.len() || len>data.len()-start || len<size*2*width.div_ceil(127) {
                return Err(bad("invalid SGI row offset or size"));
            }
            lines.push(&data[start..start+len]);
        }
    } else {
        lines.extend(r.take(n*planes*size)?.chunks_exact(width*size));
        if !r.0.is_empty() { return Err(bad("extra SGI pixels")); }
    }
    let mut pixels = Vec::new();
    let mut values = Vec::new();
    for y in (0..height).rev() {
        let base = pixels.len();
        pixels.resize(base+width,[0.0,0.0,0.0,1.0]);
        for c in 0..planes {
            let line = lines[c*height+y];
            values.clear();
            if h[2]==1 { unpack(line,size,width,&mut values)?; }
            else if size==1 { values.extend(line.iter().copied().map(u16::from)); }
            else { values.extend(line.chunks_exact(2).map(|v| u16::from_be_bytes([v[0],v[1]]))); }
            for (p,&v) in pixels[base..].iter_mut().zip(&values) {
                p[c] = f32::from(v)/peak;
                if planes==1 { p[1] = p[c]; p[2] = p[c]; }
            }
        }
    }
    Ok(Image{width,height,pixels})
}

fn pack(mut row:&[u16],mut emit:impl FnMut(u16)) {
    while !row.is_empty() {
        let run = row.iter().take(127).take_while(|&&x| x==row[0]).count();
        if run>=2 {
            emit(run as u16); emit(row[0]);
            row = &row[run..];
        } else {
            let n = row.windows(2).take(127).position(|p| p[0]==p[1]).unwrap_or(row.len().min(127));
            emit(128+n as u16);
            for &v in &row[..n] { emit(v); }
            row = &row[n..];
        }
    }
    emit(0);
}

pub(super) fn write(image:&Image,options:Options) -> R<Vec<u8>> {
    let (w,h) = (image.width,image.height);
    if w>65535 || h>65535 { return Err(limit("SGI dimensions exceed 16 bits")); }
    let size = match options.bits { 8=>1,16=>2,_=>return Err(limit("SGI requires 8 or 16 bits")) };
    let rle = match options.compression {
        Compression::None=>false,Compression::Rle=>true,_=>return Err(limit("SGI supports raw or RLE storage")),
    };
    // Some decoders treat a single channel as a 256-entry color map.
    // Store deep gray as RGB so these readers retain the full precision.
    let planes = if image.pixels.iter().any(|p| p[3]!=1.0) {4}
        else if size==1 && image.pixels.iter().all(|p| p[0]==p[1] && p[1]==p[2]) {1} else {3};
    let mut b = vec![1,218,u8::from(rle),size];
    for n in [if planes==1 {2} else {3},w,h,planes] { b.extend((n as u16).to_be_bytes()); }
    let peak = if size==1 {255u32} else {65535};
    b.extend(0u32.to_be_bytes());
    b.extend(peak.to_be_bytes());
    let rows = h*planes;
    b.resize(512+if rle {8*rows} else {0},0);
    let mut values = Vec::with_capacity(w);
    for i in 0..rows {
        let y = h-1-i%h;
        let start = b.len();
        values.clear();
        values.extend(image.pixels[y*w..(y+1)*w].iter().map(|p| (p[i/h]*peak as f32+0.5) as u16));
        let emit = |v:u16| if size==1 {b.push(v as u8)} else {b.extend(v.to_be_bytes())};
        if rle {
            pack(&values,emit);
            for (idx,num) in [(i,start),(i+rows,b.len()-start)] {
                b[512+idx*4..516+idx*4].copy_from_slice(&(num as u32).to_be_bytes());
            }
        } else { values.iter().copied().for_each(emit); }
    }
    Ok(b)
}
