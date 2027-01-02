use super::*;
use Format::*;

fn token<'a>(r:&mut Reader<'a>) -> R<&'a str> {
    loop {
        let n = r.0.iter().take_while(|v| v.is_ascii_whitespace()).count();
        r.take(n)?;
        if !r.0.starts_with(b"#") { break; }
        let n = r.0.iter().position(|&x| x==10).ok_or_else(|| bad("unterminated comment"))?;
        r.take(n+1)?;
    }
    let n = r.0.iter().position(u8::is_ascii_whitespace).unwrap_or(r.0.len());
    let bytes = r.take(n)?;
    if r.0.starts_with(b"\r\n") { r.take(2)?; } else if !r.0.is_empty() { r.take(1)?; }
    std::str::from_utf8(bytes).map_err(|_| bad("invalid portable raster token"))
}

fn number(r:&mut Reader<'_>) -> R<usize> {
    token(r)?.parse().map_err(|_| bad("invalid portable raster number"))
}

fn pam(r:&mut Reader<'_>) -> R<(usize,usize,usize,usize)> {
    let (mut w,mut h,mut d,mut max) = (0,0,0,0);
    let mut tuple = "";
    loop {
        match token(r)? {
            "WIDTH" if w==0=>w = number(r)?,
            "HEIGHT" if h==0=>h = number(r)?,
            "DEPTH" if d==0=>d = number(r)?,
            "MAXVAL" if max==0=>max = number(r)?,
            "TUPLTYPE"=>tuple = token(r)?,
            "ENDHDR"=>break,
            _=>return Err(limit("unknown or repeated PAM field")),
        }
    }
    if !matches!((d,tuple),(1,"GRAYSCALE"|"BLACKANDWHITE")|(2,"GRAYSCALE_ALPHA"|"BLACKANDWHITE_ALPHA")|
        (3,"RGB")|(4,"RGB_ALPHA")|(1..=4,"")) { return Err(limit("unsupported PAM tuple")); }
    Ok((w,h,d,max))
}

pub(super) fn read(f:Format,b:&[u8]) -> R<Image> {
    let mut r = Reader(b);
    if f==Hdr { return hdr(&mut r); }
    let magic = token(&mut r)?;
    let plain = matches!(magic,"P1"|"P2"|"P3");
    let (width,height,depth,max) = match (f,magic) {
        (Pam,"P7")=>pam(&mut r)?,
        (Pbm,"P1"|"P4")=>(number(&mut r)?,number(&mut r)?,1,1),
        (Pgm,"P2"|"P5")|(Ppm,"P3"|"P6")=>(number(&mut r)?,number(&mut r)?,if f==Pgm {1} else {3},number(&mut r)?),
        (Pfm,"PF"|"Pf")=>(number(&mut r)?,number(&mut r)?,if magic=="PF" {3} else {1},1),
        _=>return Err(bad("portable raster signature mismatch")),
    };
    let n = count(width,height)?;
    if !(1..=65535).contains(&max) { return Err(bad("invalid maximum sample")); }
    let scale = if f==Pfm { token(&mut r)?.parse::<f32>().map_err(|_| bad("invalid PFM scale"))? } else { 1.0 };
    if scale==0.0 || !scale.is_finite() { return Err(bad("non-finite or zero PFM scale")); }
    let mut pixels = Vec::new();
    let mut bits = 0;
    for i in 0..n {
        let mut p = [1.0;4];
        for v in &mut p[..depth] {
            if f==Pfm {
                let raw = r.word()?;
                *v = if scale<0.0 { f32::from_le_bytes(raw) } else { f32::from_be_bytes(raw) }*scale.abs();
                if !v.is_finite() { return Err(bad("invalid PFM sample")); }
                continue;
            }
            let x = if plain { number(&mut r)? }
                else if f==Pbm {
                    let shift = i%width%8;
                    if shift==0 { bits = r.take(1)?[0]; }
                    usize::from((bits>>(7-shift))&1)
                } else if max<256 { usize::from(r.take(1)?[0]) }
                else { usize::from(u16::from_be_bytes(r.word()?)) };
            if x>max { return Err(bad("portable sample above maximum")); }
            *v = if f==Pbm { (1-x) as f32 } else { x as f32/max as f32 };
        }
        if depth<=2 { p = [p[0],p[0],p[0],p[1]]; }
        pixels.push(p);
    }
    if f==Pfm {
        for y in 0..height/2 {
            for x in 0..width { pixels.swap(y*width+x,(height-1-y)*width+x); }
        }
    }
    if !(r.0.is_empty() || plain && r.0.iter().all(u8::is_ascii_whitespace)) { return Err(limit("additional portable rasters or trailing bytes")); }
    Ok(Image {width,height,pixels})
}

pub(super) fn write(f:Format,image:&Image,o:Options) -> R<Vec<u8>> {
    let (w,h) = (image.width,image.height);
    let max = if matches!(f,Pgm|Ppm|Pam) {
        if !(1..=16).contains(&o.bits) { return Err(limit("Netpbm needs 1 to 16 bits")); }
        (1u32<<o.bits)-1
    } else { 1 };
    let mut out = match f {
        Pbm=>format!("P4\n{w} {h}\n"),
        Pgm=>format!("P5\n{w} {h}\n{max}\n"),
        Ppm=>format!("P6\n{w} {h}\n{max}\n"),
        Pam=>format!("P7\nWIDTH {w}\nHEIGHT {h}\nDEPTH 4\nMAXVAL {max}\nTUPLTYPE RGB_ALPHA\nENDHDR\n"),
        Pfm=>format!("PF\n{w} {h}\n-1.0\n"),
        Hdr=>format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {h} +X {w}\n"),
        _=>return Err(limit("unknown portable raster")),
    }.into_bytes();
    for y in 0..h {
        let row = if f==Pfm { h-1-y } else { y };
        let line = &image.pixels[row*w..row*w+w];
        if f==Pbm {
            for group in line.chunks(8) {
                out.push(group.iter().enumerate().fold(0u8,|b,(i,p)| b|(u8::from(p[0]==0.0)<<(7-i))));
            }
            continue;
        }
        let start = out.len();
        for p in line {
            if f==Hdr {
                let m = p[0].max(p[1]).max(p[2]);
                if m==0.0 { out.extend([0;4]); continue; }
                let e = (m.to_bits()>>23)+2;
                if !(3..=255).contains(&e) { return Err(limit("RGBE exponent out of range")); }
                let scale = crate::math::exp2(136.0-f64::from(e));
                for &v in &p[..3] { out.push((f64::from(v)*scale) as u8); }
                out.push(e as u8);
                continue;
            }
            let depth = match f { Pgm=>1,Pam=>4,_=>3 };
            for &v in &p[..depth] {
                if f==Pfm { out.extend(v.to_le_bytes()); }
                else if max<256 { out.push((v*max as f32).round() as u8); }
                else { out.extend(((v*max as f32).round() as u16).to_be_bytes()); }
            }
        }
        if f==Hdr && o.compression==Compression::Rle && (8..32768).contains(&w) {
            let raw = out.split_off(start);
            out.extend([2,2]);
            out.extend((w as u16).to_be_bytes());
            for i in 0..4 {
                let plane:Vec<_> = raw.chunks_exact(4).map(|p| p[i]).collect();
                let mut x = 0;
                while x<w {
                    let n = plane[x..].iter().take(127).take_while(|&&v| v==plane[x]).count();
                    if n>1 { out.extend([128+n as u8,plane[x]]); }
                    else { out.extend([1,plane[x]]); }
                    x += n;
                }
            }
        }
    }
    Ok(out)
}

// Radiance File Formats, pp. 31–33. Repeat markers in old records are
// little-endian digits, while new records are four independent streams.
fn scan(r:&mut Reader<'_>,len:usize) -> R<Vec<[u8;4]>> {
    let mut row = Vec::new();
    if (8..32768).contains(&len) && r.0.starts_with(&[2,2]) && r.0.get(2).is_some_and(|&v| v<128) {
        r.take(2)?;
        if u16::from_be_bytes(r.word()?) as usize!=len { return Err(bad("Radiance scan length mismatch")); }
        row.resize(len,[0;4]);
        for i in 0..4 {
            let mut x = 0;
            while x<len {
                let tag = usize::from(r.take(1)?[0]);
                let n = if tag>128 { tag-128 } else { tag };
                if n==0 || n>len-x { return Err(bad("invalid RGBE run")); }
                let values = r.take(if tag>128 {1} else {n})?;
                for j in 0..n { row[x+j][i] = values[j%values.len()]; }
                x += n;
            }
        }
    } else {
        let mut shift = 0;
        while row.len()<len {
            let p = r.word()?;
            if p[..3]==[1;3] {
                if row.is_empty() || shift>24 { return Err(bad("invalid Radiance repeat")); }
                let n = usize::from(p[3])<<shift;
                if n>len-row.len() { return Err(bad("Radiance repeat overrun")); }
                row.resize(row.len()+n,row[row.len()-1]);
                shift += 8;
            } else {
                row.push(p);
                shift = 0;
            }
        }
    }
    Ok(row)
}

fn hdr(r:&mut Reader<'_>) -> R<Image> {
    let end = r.0.windows(2).position(|p| p==b"\n\n").ok_or_else(|| bad("missing Radiance header terminator"))?;
    let head = r.take(end+2)?;
    if !(head.starts_with(b"#?RADIANCE\n") || head.starts_with(b"#?RGBE\n"))
        || !head.split(|&v| v==10).any(|line| line==b"FORMAT=32-bit_rle_rgbe") {
        return Err(limit("expected Radiance RGBE"));
    }
    let (a,m,b,n) = (token(r)?,number(r)?,token(r)?,number(r)?);
    let axis = |s:&str| matches!(s,"+X"|"-X"|"+Y"|"-Y");
    if !axis(a) || !axis(b) || a[1..]==b[1..] { return Err(bad("invalid Radiance axes")); }
    let columns = a.ends_with('X');
    let (width,height) = if columns {(m,n)} else {(n,m)};
    let size = count(width,height)?;
    let mut pixels = Vec::new();
    let pos = |s:&str,i:usize,len:usize| if matches!(s,"-X"|"+Y") { len-1-i } else { i };
    for y in 0..m {
        let row = scan(r,n)?;
        for (x,[u,v,w,e]) in row.into_iter().enumerate() {
            let scale = if e==0 { 0.0 } else { crate::math::exp2(f64::from(e)-136.0) as f32 };
            let (i,j) = (pos(a,y,m),pos(b,x,n));
            let index = if columns { j*width+i } else { i*width+j };
            if pixels.len()<size { pixels.resize(size,[0.0;4]); }
            pixels[index] = [f32::from(u)*scale,f32::from(v)*scale,f32::from(w)*scale,1.0];
        }
    }
    if !r.0.is_empty() { return Err(bad("trailing Radiance raster data")); }
    Ok(Image {width,height,pixels})
}
