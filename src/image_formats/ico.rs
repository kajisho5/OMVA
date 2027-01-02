use super::*;
use raster::{long,short,put};

const PNG:&[u8] = b"\x89PNG\r\n\x1a\n";

fn crc(data:&[u8]) -> u32 {
    let mut value = u32::MAX;
    for &byte in data {
        value ^= u32::from(byte);
        for _ in 0..8 {
            value = (value>>1)^if value&1==0 {0} else {0xedb88320};
        }
    }
    !value
}

fn chunk(out:&mut Vec<u8>,name:&[u8;4],payload:&[u8]) {
    out.extend((payload.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend(name);
    out.extend(payload);
    out.extend(crc(&out[start..]).to_be_bytes());
}

fn png(image:&Image,o:Options) -> R<Vec<u8>> {
    if !matches!(o.bits,8|16) || o.palette && o.bits!=8 { return Err(limit("invalid icon PNG depth")); }
    let mut out = PNG.to_vec();
    let mut head = Vec::new();
    head.extend((image.width as u32).to_be_bytes());
    head.extend((image.height as u32).to_be_bytes());
    head.extend([o.bits,if o.palette {3} else {6},0,0,0]);
    chunk(&mut out,b"IHDR",&head);
    let mut raw = Vec::new();
    if o.palette {
        let (palette,indices) = indexed(image,256)?;
        let mut rgb = Vec::new();
        let mut alpha = Vec::new();
        for [r,g,b,a] in palette { rgb.extend([r,g,b]); alpha.push(a); }
        chunk(&mut out,b"PLTE",&rgb);
        chunk(&mut out,b"tRNS",&alpha);
        for row in indices.chunks_exact(image.width) { raw.push(0); raw.extend(row); }
    } else {
        for row in image.pixels.chunks_exact(image.width) {
            raw.push(0);
            for &p in row {
                if o.bits==8 { raw.extend(byte(p)); }
                else { for v in p { raw.extend(((v*65535.0).round() as u16).to_be_bytes()); } }
            }
        }
    }
    chunk(&mut out,b"IDAT",&zlib::deflate(&raw)?);
    chunk(&mut out,b"IEND",&[]);
    Ok(out)
}

fn unfilter(filter:u8,filtered:&[u8],row:&mut [u8],step:usize) -> R<()> {
    let mut diagonal = vec![0;step];
    for (i,&v) in filtered.iter().enumerate() {
        let a = if i<step {0} else {row[i-step]};
        let b = row[i];
        let c = std::mem::replace(&mut diagonal[i%step],b);
        let prediction = match filter {
            0=>0,1=>a,2=>b,3=>((u16::from(a)+u16::from(b))/2) as u8,
            4=>{
                let estimate = i16::from(a)+i16::from(b)-i16::from(c);
                let [da,db,dc] = [a,b,c].map(|x| (estimate-i16::from(x)).abs());
                if da<=db && da<=dc {a} else if db<=dc {b} else {c}
            }
            _=>return Err(bad("invalid icon PNG row filter")),
        };
        row[i] = v.wrapping_add(prediction);
    }
    Ok(())
}

// W3C PNG §§8–11. One previous row per pass, including narrow Adam7 passes.
fn embedded_png(b:&[u8],width:usize,height:usize) -> R<Image> {
    let mut r = Reader(&b[8..]);
    let (mut head,mut palette,mut trns) = (None,&[][..],&[][..]);
    let mut data = Vec::new();
    loop {
        let len = r.be32()? as usize;
        let bytes = r.take(len+4)?;
        if crc(bytes)!=r.be32()? { return Err(bad("icon PNG CRC mismatch")); }
        let (tag,body) = bytes.split_at(4);
        if head.is_none() && tag!=b"IHDR" { return Err(bad("missing PNG header")); }
        match tag {
            b"IHDR" if head.is_none() && len==13=>head = Some(body),
            b"PLTE" if len<=768 && len.is_multiple_of(3)=>palette = body,
            b"tRNS" if len<=256=>trns = body,
            b"IDAT"=>{
                if data.len()+body.len()>2<<20 { return Err(limit("oversized icon PNG payload")); }
                data.extend(body);
            }
            b"IEND" if len==0=>break,
            _ if tag[0]&32!=0=>{}
            _=>return Err(limit("invalid or unknown critical icon PNG chunk")),
        }
    }
    let h = head.ok_or_else(|| bad("missing PNG header"))?;
    let mut fields = Reader(h);
    if fields.be32()? as usize!=width || fields.be32()? as usize!=height || h[10..12]!=[0,0] || h[12]>1 {
        return Err(bad("inconsistent icon PNG header"));
    }
    let (bits,mode) = (h[8] as usize,h[9]);
    let channels = match (mode,bits) {
        (0,1|2|4|8|16)|(3,1|2|4|8)=>1,
        (2,8|16)=>3,(4,8|16)=>2,(6,8|16)=>4,
        _=>return Err(bad("invalid icon PNG color type or depth")),
    };
    let passes:&[(usize,usize,usize,usize)] = if h[12]==0 { &[(0,0,1,1)] }
        else { &[(0,0,8,8),(4,0,8,8),(0,4,4,8),(2,0,4,4),(0,2,2,4),(1,0,2,2),(0,1,1,2)] };
    let mut rows = Vec::new();
    let mut size = 0;
    for &(x,y,dx,dy) in passes {
        if x>=width || y>=height { continue; }
        let len = ((width-x).div_ceil(dx)*bits*channels).div_ceil(8);
        size += (len+1)*(height-y).div_ceil(dy);
        rows.push((x,y,dx,dy,len));
    }
    let raw = zlib::inflate(&data,size)?;
    let mut raw = Reader(&raw);
    let mut pixels = vec![[0.0;4];width*height];
    let max = (1u32<<bits)-1;
    for (x,y,dx,dy,len) in rows {
        let mut row = vec![0;len];
        for j in (y..height).step_by(dy) {
            unfilter(raw.take(1)?[0],raw.take(len)?,&mut row,(bits*channels).div_ceil(8))?;
            for (i,k) in (x..width).step_by(dx).enumerate() {
                let mut samples = [max as u16;4];
                for (c,v) in samples[..channels].iter_mut().enumerate() {
                    let pos = (i*channels+c)*bits;
                    *v = if bits==16 { u16::from_be_bytes([row[pos/8],row[pos/8+1]]) }
                        else { u16::from(row[pos/8]>>(8-bits-pos%8))&max as u16 };
                }
                let mut p = samples.map(|v| f32::from(v)/max as f32);
                if mode==3 {
                    let idx = samples[0] as usize;
                    let v = palette.get(idx*3..idx*3+3).ok_or_else(|| bad("invalid icon PNG palette index"))?;
                    p = rgba([v[0],v[1],v[2],trns.get(idx).copied().unwrap_or(255)]);
                } else {
                    if matches!(mode,0|4) { p = [p[0],p[0],p[0],p[1]]; }
                    if matches!(mode,0|2) && trns.len()==2*channels &&
                        trns.chunks_exact(2).zip(samples).all(|(s,v)| s==v.to_be_bytes()) { p[3] = 0.0; }
                }
                pixels[j*width+k] = p;
            }
        }
    }
    Ok(Image {width,height,pixels})
}

pub(super) fn read(b:&[u8]) -> R<Image> {
    if b.len()<22 || b[..4]!=[0,0,1,0] { return Err(bad("short or invalid ICO header")); }
    let end = 6+16*short(b,4);
    let entries = b.get(6..end).ok_or_else(|| bad("short icon directory"))?;
    let dim = |v:u8| if v==0 {256} else {v as usize};
    let entry = entries.chunks_exact(16).max_by_key(|e| (dim(e[0])*dim(e[1]),short(e,6)))
        .ok_or_else(|| bad("empty icon directory"))?;
    let (w,h) = (dim(entry[0]),dim(entry[1]));
    let (start,len) = (long(entry,12),long(entry,8));
    if start<end { return Err(bad("icon overlaps directory")); }
    let data = b.get(start..).and_then(|p| p.get(..len)).ok_or_else(|| bad("icon payload out of range"))?;
    if data.starts_with(PNG) { return embedded_png(data,w,h); }
    let image = raster::dib(data,None)?;
    if image.width!=w || image.height!=h { return Err(bad("icon and directory dimensions differ")); }
    Ok(image)
}

pub(super) fn write(image:&Image,o:Options) -> R<Vec<u8>> {
    let (w,h) = (image.width,image.height);
    if w>256 || h>256 { return Err(limit("ICO dimensions exceed 256")); }
    let mut out = vec![0;22];
    out[2] = 1;
    out[4] = 1;
    out[6] = w as u8;
    out[7] = h as u8;
    out[10] = 1;
    put(&mut out,18,22);
    if o.compression==Compression::Deflate {
        out[12] = 32;
        out.extend(png(image,o)?);
    } else {
        let mut opaque = image.clone();
        if o.palette {
            for p in &mut opaque.pixels {
                if !matches!(p[3],0.0|1.0) { return Err(limit("partial transparency needs a 32-bit or PNG icon")); }
                p[3] = 1.0;
            }
        }
        let mut bmp = raster::write(&opaque,o)?;
        put(&mut bmp,22,h*2);
        out[12] = bmp[28];
        out[8] = bmp[46];
        // Programs expect the oldest kind of header in an icon, in which 32 bits are
        // blue, green, red and alpha without saying so.
        let start = bmp.len()-w*h*usize::from(bmp[28])/8;
        if bmp[14]>40 && bmp[28]==32 {
            put(&mut bmp,14,40);
            put(&mut bmp,30,0);
            bmp.drain(54..start);
        }
        out.extend(&bmp[14..]);
        for row in image.pixels.chunks_exact(w).rev() {
            let start = out.len();
            out.resize(start+w.div_ceil(32)*4,0);
            for (i,p) in row.iter().enumerate() {
                if p[3]==0.0 { out[start+i/8] |= 128>>(i%8); }
            }
        }
    }
    let len = out.len()-22;
    put(&mut out,14,len);
    Ok(out)
}
