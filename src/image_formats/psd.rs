//! Adobe Photoshop File Formats Specification, PSD version 1. The final
//! section contains the merged image, with each channel stored separately.
use super::*;
use std::collections::BTreeMap;

#[path="tiff/packbits.rs"]
mod packbits;

fn section<'a>(r:&mut Reader<'a>) -> R<&'a [u8]> {
    let n = r.be32()? as usize;
    r.take(n)
}

fn short(r:&mut Reader) -> R<usize> { Ok(usize::from(u16::from_be_bytes(r.word()?))) }

fn dimensions(width:usize,height:usize,bits:usize) -> R<usize> {
    if width>30000 || height>30000 { return Err(limit("PSD dimensions exceed 30000")); }
    if !matches!(bits,8|16|32) { return Err(limit("PSD requires 8, 16 or 32 bit channels")); }
    count(width,height)
}

fn resources(data:&[u8]) -> R<Option<usize>> {
    let mut r = Reader(data);
    let mut transparent = None;
    while !r.0.is_empty() {
        if r.take(4)?!=b"8BIM" { return Err(bad("invalid Photoshop resource signature")); }
        let id = short(&mut r)?;
        let n = usize::from(r.take(1)?[0]);
        r.take(n+usize::from(n.is_multiple_of(2)))?;
        let value = section(&mut r)?;
        if !value.len().is_multiple_of(2) { r.take(1)?; }
        match id {
            1047=>{
                if value.len()!=2 || transparent.is_some() { return Err(bad("invalid PSD transparency index")); }
                let index = short(&mut Reader(value))?;
                if index>=256 { return Err(bad("PSD transparency index outside palette")); }
                transparent = Some(index);
            }
            1057=>{
                let merged = value.get(4).ok_or_else(|| bad("short PSD version information"))?;
                if *merged==0 { return Err(limit("PSD has no merged image")); }
            }
            _=>{}
        }
    }
    Ok(transparent)
}

fn unpack(mut r:Reader<'_>,height:usize,channels:usize,stride:usize) -> R<Vec<u8>> {
    let rows = channels*height;
    let expected = rows*stride;
    match short(&mut r)? {
        0 if r.0.len()==expected=>Ok(r.0.to_vec()),
        0=>Err(bad("PSD raw image size mismatch")),
        1=>{
            let mut sizes = Reader(r.take(2*rows)?);
            let mut raw = Vec::new();
            for _ in 0..rows {
                let count = short(&mut sizes)?;
                let row = packbits::unpack(r.take(count)?,stride)?;
                raw.extend(row);
            }
            if !r.0.is_empty() { return Err(bad("bytes after last PSD RLE row")); }
            Ok(raw)
        }
        2=>{
            // Accept either one complete merged stream or one independent
            // zlib stream for each channel. Verify every channel boundary.
            let (mut raw,used) = zlib::inflate_prefix(r.0,expected)?;
            r.take(used)?;
            let plane = height*stride;
            if raw.len()!=expected {
                if raw.len()!=plane { return Err(bad("incomplete first PSD ZIP channel")); }
                for _ in 1..channels {
                    let (data,used) = zlib::inflate_prefix(r.0,plane)?;
                    if data.len()!=plane { return Err(bad("short PSD ZIP channel")); }
                    raw.extend(data);
                    r.take(used)?;
                }
            }
            if !r.0.is_empty() { return Err(bad("trailing bytes after PSD ZIP data")); }
            Ok(raw)
        }
        _=>Err(limit("unsupported PSD compression")),
    }
}

pub(super) fn read(data:&[u8]) -> R<Image> {
    let mut r = Reader(data);
    if r.take(4)?!=b"8BPS" { return Err(bad("PSD signature")); }
    if short(&mut r)?!=1 { return Err(limit("expected Photoshop PSD version 1")); }
    if r.take(6)?!=[0;6] { return Err(bad("invalid PSD reserved fields")); }
    let channels = short(&mut r)?;
    let height = r.be32()? as usize;
    let width = r.be32()? as usize;
    let bits = short(&mut r)?;
    let n = dimensions(width,height,bits)?;
    let mode = short(&mut r)?;
    let colors = match mode {1|2=>1,3=>3,_=>return Err(limit("unsupported PSD color mode"))};
    if channels<colors || channels>colors+1 { return Err(limit("unexpected PSD channel count")); }
    let palette = section(&mut r)?;
    if mode==2 {
        if bits!=8 || palette.len()!=768 { return Err(bad("invalid PSD color table")); }
    } else if !palette.is_empty() { return Err(bad("unexpected PSD color table")); }
    let transparent = resources(section(&mut r)?)?;
    let layers = section(&mut r)?;
    // Only a negative number of layers makes the channel behind the colours the opacity of
    // the picture. It is a saved selection otherwise.
    let info = if layers.is_empty() { layers } else { section(&mut Reader(layers))? };
    let is_opacity = info.first().is_some_and(|byte| byte>>7==1);
    let raw = unpack(r,height,channels,width*(bits/8))?;
    if raw.len()!=n*channels*(bits/8) { return Err(bad("short PSD image data")); }
    let mut pixels = vec![[0.,0.,0.,1.];n];
    for (c,channel) in raw.chunks_exact(n*(bits/8)).enumerate() {
        for (p,d) in pixels.iter_mut().zip(channel.chunks_exact(bits/8)) {
            let f = match bits {
                8=>f32::from(d[0])/255.0,
                16=>f32::from(u16::from_be_bytes([d[0],d[1]]))/65535.0,
                _=>f32::from_be_bytes([d[0],d[1],d[2],d[3]]),
            };
            if !f.is_finite() { return Err(bad("non-finite PSD sample")); }
            if c==colors && !is_opacity { continue; }
            if c==colors {
                if !(0.0..=1.0).contains(&f) { return Err(bad("invalid PSD opacity")); }
                p[3] = f;
            } else if mode==2 {
                let i = d[0] as usize;
                *p = rgba([palette[i],palette[256+i],palette[512+i],if transparent==Some(i) {0} else {255}]);
            } else if mode==1 { p[..3].fill(f); }
            else { p[c] = f; }
        }
    }
    Ok(Image {width,height,pixels})
}

fn resource(out:&mut Vec<u8>,id:u16,value:u16) {
    out.extend(b"8BIM");
    out.extend(id.to_be_bytes());
    out.extend([0,0,0,0,0,2]);
    out.extend(value.to_be_bytes());
}

fn indexed(image:&Image,out:&mut Vec<u8>) -> R<Vec<u8>> {
    let mut table = [0;768];
    let mut entries = BTreeMap::new();
    let mut transparent = None;
    let mut indices = Vec::new();
    for &p in &image.pixels {
        if p[3]!=0.0 && p[3]!=1.0 { return Err(limit("indexed PSD needs binary opacity")); }
        let color = byte(p);
        let next = entries.len();
        let slot = *entries.entry(color).or_insert(next);
        if slot>=256 { return Err(limit("PSD palette exceeds 256 colors")); }
        if color[3]==0 && transparent.replace(slot).is_some_and(|other| other!=slot) {
            return Err(limit("PSD permits a single transparent palette entry"));
        }
        for c in 0..3 { table[c*256+slot]=color[c]; }
        indices.push(slot as u8);
    }
    out.extend(768u32.to_be_bytes());
    out.extend(table);
    let mut resources = Vec::new();
    resource(&mut resources,1046,entries.len() as u16);
    if let Some(index) = transparent { resource(&mut resources,1047,index as u16); }
    out.extend((resources.len() as u32).to_be_bytes());
    out.extend(resources);
    Ok(indices)
}

pub(super) fn write(image:&Image,options:Options) -> R<Vec<u8>> {
    let (width,height,bits) = (image.width,image.height,options.bits as usize);
    if dimensions(width,height,bits)?!=image.pixels.len() { return Err(bad("invalid PSD raster length")); }
    if options.uint && bits==32 { return Err(limit("PSD 32-bit channels require floating point")); }
    if options.palette && bits!=8 { return Err(limit("PSD palettes use eight-bit indices")); }
    let mode:u16 = if options.palette {2}
        else if image.pixels.iter().all(|p| p[0]==p[1] && p[1]==p[2]) {1}
        else {3};
    let colors = if mode==3 {3} else {1};
    let alpha = mode!=2 && image.pixels.iter().any(|p| p[3]!=1.0);
    let channels = colors+usize::from(alpha);
    let mut out = b"8BPS\0\x01\0\0\0\0\0\0".to_vec();
    out.extend((channels as u16).to_be_bytes());
    out.extend((height as u32).to_be_bytes());
    out.extend((width as u32).to_be_bytes());
    out.extend((bits as u16).to_be_bytes());
    out.extend(mode.to_be_bytes());
    let raw = if mode==2 { indexed(image,&mut out)? } else {
        out.extend([0;8]);
        let mut raw = Vec::new();
        for c in 0..channels {
            for p in &image.pixels {
                let f = p[if c==colors {3} else {c}];
                match bits {
                    8=>raw.push((f*255.).round() as u8),
                    16=>raw.extend(((f*65535.).round() as u16).to_be_bytes()),
                    _=>raw.extend(f.to_be_bytes()),
                }
            }
        }
        raw
    };
    let stride = width*(bits/8);
    let zip = matches!(options.compression,Compression::Zip|Compression::Deflate);
    if alpha || (zip && mode!=2) {
        // A negative layer count identifies the extra plane as merged
        // transparency. For ZIP also supply a layer so readers that only
        // handle compression per channel can use that representation.
        let section = out.len();
        out.extend([0;8]);
        out.extend((if alpha {-1i16} else {1i16}).to_be_bytes());
        out.extend([0;8]);
        out.extend((height as u32).to_be_bytes());
        out.extend((width as u32).to_be_bytes());
        out.extend((channels as u16).to_be_bytes());
        let table = out.len();
        for c in 0..channels {
            let id = if c==colors { -1 } else { c as i16 };
            out.extend(id.to_be_bytes());
            out.extend([0;4]);
        }
        out.extend(b"8BIMnorm");
        out.extend([255,0,0,0]);
        out.extend(16u32.to_be_bytes());
        out.extend([0;8]);
        out.extend(b"\x05Image\0\0");
        for (i,plane) in raw.chunks_exact(height*stride).enumerate() {
            let start = out.len();
            compress(&mut out,plane,stride,options.compression)?;
            let length = (out.len()-start) as u32;
            out[table+6*i+2..table+6*i+6].copy_from_slice(&length.to_be_bytes());
        }
        if !out.len().is_multiple_of(2) { out.push(0); }
        let n = (out.len()-section-8) as u32;
        out[section..section+4].copy_from_slice(&(n+8).to_be_bytes());
        out[section+4..section+8].copy_from_slice(&n.to_be_bytes());
        out.extend([0;4]);
    } else { out.extend([0;4]); }
    compress(&mut out,&raw,stride,options.compression)?;
    Ok(out)
}

fn compress(out:&mut Vec<u8>,raw:&[u8],stride:usize,method:Compression) -> R<()> {
    match method {
        Compression::None=>{ out.extend([0,0]); out.extend(raw); }
        Compression::Rle|Compression::PackBits=>{
            out.extend([0,1]);
            let sizes = out.len();
            out.resize(sizes+2*(raw.len()/stride),0);
            for (i,row) in raw.chunks_exact(stride).enumerate() {
                let encoded = packbits::pack(row,stride);
                let size = u16::try_from(encoded.len()).map_err(|_| limit("PSD RLE row exceeds 65535 bytes"))?;
                out[sizes+i*2..sizes+i*2+2].copy_from_slice(&size.to_be_bytes());
                out.extend(encoded);
            }
        }
        Compression::Zip|Compression::Deflate=>{
            out.extend([0,2]);
            out.extend(zlib::deflate(raw)?);
        }
        _=>return Err(limit("unsupported PSD compression")),
    }
    Ok(())
}
