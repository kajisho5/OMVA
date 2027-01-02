use super::*;

fn color(r:&mut Reader<'_>,bits:u8,gray:bool,alpha:bool) -> R<[f32;4]> {
    Ok(match (gray,bits) {
        (true,8|16)=>{
            let y = r.take(1)?[0];
            if bits==16 && !alpha { return Err(limit("the header of the TGA picture does not say what its second byte is")); }
            rgba([y,y,y,if bits==16 { r.take(1)?[0] } else { 255 }])
        }
        (false,15|16)=>{
            let v = u16::from_le_bytes(r.word()?);
            let ch = |s:u32| f32::from((v>>s)&31)/31.0;
            [ch(10),ch(5),ch(0),if alpha && v<32768 {0.0} else {1.0}]
        }
        (false,24|32)=>{
            let [b,g,a] = r.word()?;
            let opacity = if bits==32 {r.take(1)?[0]} else {255};
            rgba([a,g,b,if alpha {opacity} else {255}])
        }
        _=>return Err(limit("invalid TGA sample depth")),
    })
}

pub(super) fn read(data:&[u8]) -> R<Image> {
    let mut r = Reader(data);
    let h = r.take(18)?;
    let get = |i:usize| u16::from_le_bytes([h[i],h[i+1]]) as usize;
    let (width,height) = (get(12),get(14));
    let n = count(width,height)?;
    if !matches!(h[2],1..=3|9..=11) || h[1]>1 || h[17]&192!=0 { return Err(limit("invalid or interleaved TGA type")); }
    let (mode,bits) = (h[2]&7,h[16]);
    r.take(h[0] as usize)?;
    let mut palette = Vec::new();
    if h[1]==1 {
        for _ in 0..get(5) { palette.push(color(&mut r,h[7],false,h[17]&15!=0)?); }
    }
    let mut pixels = Vec::new();
    while pixels.len()<n {
        let tag = if h[2]>=9 { r.take(1)?[0] } else { 0 };
        let run = usize::from(tag&127)+1;
        if run>n-pixels.len() { return Err(bad("TGA packet overruns raster")); }
        for _ in 0..if tag>=128 {1} else {run} {
            let v = if mode==1 {
                let index = match bits {
                    8=>usize::from(r.take(1)?[0]),
                    16=>usize::from(u16::from_le_bytes(r.word()?)),
                    _=>return Err(limit("invalid TGA index size")),
                };
                *palette.get(index.wrapping_sub(get(3))).ok_or_else(|| bad("invalid TGA palette index"))?
            } else { color(&mut r,bits,mode==3,h[17]&15!=0)? };
            pixels.extend(std::iter::repeat_n(v,if tag>=128 {run} else {1}));
        }
    }
    if h[17]&32==0 { pixels.reverse(); }
    if (h[17]&16!=0) ^ (h[17]&32==0) {
        for row in pixels.chunks_exact_mut(width) { row.reverse(); }
    }
    Ok(Image {width,height,pixels})
}

pub(super) fn write(image:&Image,o:Options) -> R<Vec<u8>> {
    let (w,h) = (image.width,image.height);
    if w>65535 || h>65535 || !matches!(o.bits,5|8) { return Err(limit("TGA needs 16-bit dimensions and 5 or 8 bits per color")); }
    let alpha = image.alpha();
    let rle = o.compression==Compression::Rle;
    let mut out = vec![0;18];
    out[12..14].copy_from_slice(&(w as u16).to_le_bytes());
    out[14..16].copy_from_slice(&(h as u16).to_le_bytes());
    let mut raw = Vec::new();
    let step;
    if o.palette {
        if o.bits!=8 { return Err(limit("indexed TGA needs 8-bit entries")); }
        let (colors,indices) = indexed(image,256)?;
        out[1..3].copy_from_slice(&[1,1]);
        out[5..7].copy_from_slice(&(colors.len() as u16).to_le_bytes());
        out[7] = if alpha {32} else {24};
        for [r,g,b,a] in colors {
            out.extend([b,g,r]);
            if alpha { out.push(a); }
        }
        raw = indices;
        step = 1;
    } else {
        let gray = image.gray() && o.bits==8;
        out[2] = if gray {3} else {2};
        step = if o.bits==5 {2} else { (if gray {1} else {3})+usize::from(alpha) };
        for &p in &image.pixels {
            if o.bits==5 {
                let [r,g,b,_] = p.map(|x| (31.0*x).round() as u16);
                raw.extend(((u16::from(p[3]>=0.5)<<15)|(r<<10)|(g<<5)|b).to_le_bytes());
            } else {
                let [r,g,b,a] = byte(p);
                raw.push(b);
                if !gray { raw.extend([g,r]); }
                if alpha { raw.push(a); }
            }
        }
    }
    out[16] = (step*8) as u8;
    out[17] = 32+if !alpha {0} else if o.bits==5 {1} else {8};
    if rle {
        out[2] += 8;
        for row in raw.chunks_exact(w*step) {
            let mut rest = row;
            while !rest.is_empty() {
                let v = &rest[..step];
                let n = rest.chunks_exact(step).take(128).take_while(|&p| p==v).count();
                out.push(if n>1 {127+n as u8} else {0});
                out.extend(v);
                rest = &rest[n*step..];
            }
        }
    } else { out.extend(raw); }
    Ok(out)
}
