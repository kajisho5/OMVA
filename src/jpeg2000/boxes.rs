//! T.800 Annex I, JP2 boxes.
use super::{bad, feature, get16, get32, take, Image, R};

const SIGNATURE: &[u8] = b"\0\0\0\x0cjP  \r\n\x87\n";

fn next<'a>(data: &mut &'a [u8]) -> R<(&'a [u8], &'a [u8])> {
    let total = data.len();
    let header = take(data,8)?;
    let (len,offset) = match get32(header) {
        0 => (total, 8),
        1 => {
            let bytes = take(data,8)?;
            if get32(bytes) != 0 { return Err(feature("JP2 box over 4 GiB")); }
            (get32(&bytes[4..]), 16)
        }
        len => (len,8),
    };
    Ok((&header[4..], take(data,len.checked_sub(offset).ok_or_else(|| bad("short JP2 box"))?)?))
}

fn header(mut data: &[u8]) -> R<[usize; 3]> {
    let (kind,d) = next(&mut data)?;
    if kind != b"ihdr" || d.len() != 14 || d[11] != 7 || d[12] > 1 || d[13] > 1 {
        return Err(bad("invalid JP2 image header"));
    }
    let dimensions = [get32(&d[4..]),get32(d),get16(&d[8..])];
    let mut colour = false;
    while !data.is_empty() {
        let (kind, value) = next(&mut data)?;
        match kind {
            b"colr" if !colour => {
                if value.len() < 3 { return Err(bad("short JP2 colour specification")); }
                if value[0] != 1 || value.len() != 7 || !matches!(get32(&value[3..]),16..=18) {
                    return Err(feature("JP2 colour specification"));
                }
                colour = true;
            }
            b"pclr" | b"cmap" | b"cdef" => return Err(feature("JP2 palette or component mapping")),
            b"ihdr" => return Err(bad("duplicate JP2 image header")),
            _ => {}
        }
    }
    if !colour { return Err(bad("missing JP2 colour specification")); }
    Ok(dimensions)
}

pub(super) fn unwrap(input: &[u8]) -> R<(&[u8], Option<[usize; 3]>)> {
    if input.starts_with(&[255,79]) { return Ok((input,None)); }
    let mut data = input.strip_prefix(SIGNATURE).ok_or_else(|| bad("missing SOC or JP2 signature"))?;
    let (kind,d) = next(&mut data)?;
    if kind != b"ftyp" || d.len() < 12 || !d.len().is_multiple_of(4)
        || !d[8..].chunks_exact(4).any(|b| b == b"jp2 ")
    { return Err(bad("missing JP2 file type or compatibility")); }
    let mut dimensions = None;
    let mut stream = None;
    while !data.is_empty() {
        let (kind,d) = next(&mut data)?;
        match kind {
            b"jp2h" if dimensions.is_none() => dimensions = Some(header(d)?),
            b"jp2h" | b"ftyp" | b"jP  " => return Err(bad("duplicate JP2 header")),
            b"jp2c" if dimensions.is_none() => return Err(bad("codestream before JP2 header")),
            b"jp2c" if stream.is_some() => return Err(feature("multiple JP2 codestreams")),
            b"jp2c" => stream = Some(d),
            _ => {}
        }
    }
    Ok((stream.ok_or_else(|| bad("missing JP2 codestream"))?, dimensions))
}

fn append(out: &mut Vec<u8>, kind: &[u8;4], data: &[u8]) {
    out.extend_from_slice(&((data.len()+8) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
}

pub(super) fn wrap(stream: &[u8], image: &Image) -> Vec<u8> {
    let mut out = SIGNATURE.to_vec();
    append(&mut out,b"ftyp",b"jp2 \0\0\0\0jp2 ");
    let mut header = Vec::new();
    let mut d = (image.height as u32).to_be_bytes().to_vec();
    d.extend_from_slice(&(image.width as u32).to_be_bytes());
    d.extend_from_slice(&[0,image.planes.len() as u8,image.depth-1,7,0,0]);
    append(&mut header,b"ihdr",&d);
    let colour = if image.planes.len() == 1 { 17 } else { 16 };
    append(&mut header,b"colr",&[1,0,0,0,0,0,colour]);
    append(&mut out,b"jp2h",&header);
    append(&mut out,b"jp2c",stream);
    out
}
