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

pub(super) struct Header {
    dimensions: [usize; 3],
    pub(super) space: usize,
    pub(super) colours: usize,
    /// Whether exactly one channel follows those of colour, and it says how opaque the whole
    /// picture is, and the colours are not multiplied by it.
    pub(super) has_opacity: bool,
    precision: u8,
    palette: Vec<Column>,
    channels: Vec<Channel>,
    /// What else the file contains.
    pub(super) notes: Vec<&'static str>,
}

struct Column {
    depth: u8,
    values: Vec<u16>,
}

#[derive(Clone, Copy)]
struct Channel {
    component: usize,
    column: Option<usize>,
}

// I.3.3 and I.5.3.3. Only the first specification governs the channels.
// Keep native samples. The restricted profile describes a later display
// conversion, which this decoder does not perform. How many colours there
// are, and the number of their space.
fn colours(data: &[u8]) -> R<(usize, usize)> {
    if data.len() < 3 { return Err(bad("short JP2 colour specification")); }
    let payload = &data[3..];
    match data[0] {
        1 if payload.len() != 4 => Err(bad("invalid JP2 enumerated colourspace length")),
        1 => match get32(payload) {
            space @ (16 | 18) => Ok((3,space)),
            17 => Ok((1,17)),
            _ => Err(feature("JP2 enumerated colourspace")),
        },
        2 => {
            if payload.len() < 132 || get32(payload) != payload.len() || &payload[36..40] != b"acsp" {
                return Err(bad("invalid restricted JP2 ICC profile header"));
            }
            if !matches!(&payload[12..16], b"scnr" | b"mntr") || &payload[20..24] != b"XYZ " {
                return Err(feature("JP2 ICC profile class or connection space"));
            }
            match &payload[16..20] {
                b"RGB " => Ok((3,0)),
                b"GRAY" => Ok((1,0)),
                _ => Err(feature("JP2 ICC colourspace")),
            }
        }
        _ => Err(feature("JP2 colour specification")),
    }
}

fn palette(mut data: &[u8]) -> R<Vec<Column>> {
    let fields = take(&mut data, 3)?;
    let entries = get16(fields);
    let n = usize::from(fields[2]);
    if !(1..=1024).contains(&entries) || n == 0 {
        return Err(bad("invalid JP2 palette dimensions"));
    }
    let depths = take(&mut data, n)?;
    if depths.iter().any(|&b| b > 15) {
        return Err(feature("signed or over 16-bit JP2 palette"));
    }
    let stride: usize = depths.iter().map(|&b| 1 + usize::from(b >= 8)).sum();
    if data.len() != stride * entries { return Err(bad("invalid JP2 palette length")); }
    let mut columns: Vec<_> = depths.iter().map(|&b| Column {
        depth: b + 1, values: Vec::with_capacity(entries),
    }).collect();
    for _ in 0..entries {
        for col in &mut columns {
            let v = if col.depth <= 8 {
                u16::from(take(&mut data, 1)?[0])
            } else {
                get16(take(&mut data, 2)?) as u16
            };
            if u32::from(v) >> col.depth != 0 {
                return Err(bad("nonzero JP2 palette padding"));
            }
            col.values.push(v);
        }
    }
    Ok(columns)
}

fn mapping(data: &[u8], components: usize, columns: usize) -> R<Vec<Channel>> {
    if data.is_empty() || !data.len().is_multiple_of(4) || data.len() / 4 > 65535 {
        return Err(bad("invalid JP2 component mapping length"));
    }
    data.as_chunks::<4>().0.iter().map(|m| {
        let component = get16(m);
        if component >= components { return Err(bad("JP2 mapping refers to absent component")); }
        let column = match (m[2], usize::from(m[3])) {
            (0, 0) => None,
            (1, index) if index < columns => Some(index),
            _ => return Err(bad("invalid JP2 component mapping")),
        };
        Ok(Channel { component, column })
    }).collect()
}

// I.5.3.6: a channel index selects the result of CMAP. An association
// names its colour. Preserve opacity samples after the colour channels,
// without changing premultiplied values.
fn order(mut d: &[u8], channels: &[Channel], colours: usize) -> R<Vec<Channel>> {
    let n = get16(take(&mut d, 2)?);
    if n == 0 || d.len() != 6 * n { return Err(bad("invalid JP2 channel definition length")); }
    let mut colour = vec![None; colours];
    let mut opacity = vec![None; colours];
    let mut types = vec![None; channels.len()];
    for entry in d.as_chunks::<6>().0 {
        let i = get16(entry);
        let kind = get16(&entry[2..]);
        let association = get16(&entry[4..]);
        if i >= channels.len() || (association > colours && association != 65535) {
            return Err(bad("invalid JP2 channel index or association"));
        }
        if types[i].replace(kind).is_some_and(|previous| previous != kind) {
            return Err(feature("JP2 channel with multiple types"));
        }
        match kind {
            0 if (1..=colours).contains(&association) => {
                if colour[association - 1].replace(i).is_some() {
                    return Err(bad("duplicate JP2 colour association"));
                }
            }
            1 | 2 if association <= colours => {
                for (j, alpha) in opacity.iter_mut().enumerate() {
                    if (association == 0 || association == j + 1) && alpha.replace(i).is_some() {
                        return Err(bad("duplicate JP2 opacity association"));
                    }
                }
            }
            65535 => {}
            _ => return Err(feature("JP2 channel definition")),
        }
    }
    let mut mapped = Vec::new();
    for index in colour {
        mapped.push(channels[index.ok_or_else(|| bad("missing JP2 colour association"))?]);
    }
    for (i, kind) in types.into_iter().enumerate() {
        match kind {
            Some(0) => {}
            Some(_) => mapped.push(channels[i]),
            None => return Err(bad("missing JP2 channel definition")),
        }
    }
    Ok(mapped)
}

#[cfg(test)]
fn header(data:&[u8]) -> R<Header> { parse_header(data,false) }

fn parse_header(mut data: &[u8], jph:bool) -> R<Header> {
    let (kind,d) = next(&mut data)?;
    if kind != b"ihdr" || d.len() != 14 || d[11] != 7 || d[12] > 1 || d[13] > 1 {
        return Err(bad("invalid JP2 image header"));
    }
    let dimensions = [get32(&d[4..]),get32(d),get16(&d[8..])];
    if dimensions.contains(&0) || dimensions[2] > 16384 {
        return Err(bad("invalid JP2 image dimensions or component count"));
    }
    if d[10] != 255 && d[10] & 127 > 37 {
        return Err(bad("reserved JP2 component precision"));
    }
    let mut colour = None;
    let mut pclr = None;
    let mut cmap = None;
    let mut cdef = None;
    let mut bpcc = None;
    let mut notes = Vec::new();
    while !data.is_empty() {
        let (kind, value) = next(&mut data)?;
        match kind {
            b"colr" if colour.is_none() => colour = Some(colours(value)?),
            b"pclr" if pclr.is_none() => pclr = Some(value),
            b"cmap" if cmap.is_none() => cmap = Some(value),
            b"cdef" if cdef.is_none() => cdef = Some(value),
            b"bpcc" if bpcc.is_none() => bpcc = Some(value),
            b"pclr" | b"cmap" | b"cdef" | b"ihdr" | b"bpcc" => {
                return Err(bad("duplicate JP2 header field"));
            }
            _ => note(&mut notes, kind),
        }
    }
    if jph && colour.is_none() && d[12]==1 {
        return Err(feature("JPH with application-defined colour"));
    }
    let (colours,space) = colour.ok_or_else(|| bad("missing JP2 colour specification"))?;
    let nc = dimensions[2];
    if (d[10] == 255) != bpcc.is_some()
        || bpcc.is_some_and(|p| p.len() != nc || p.iter().any(|v| v & 127 > 37))
    {
        return Err(bad("invalid JP2 bits per component box"));
    }
    // The supported SIZ subset is unsigned with uniform precision.
    if d[10] & 128 != 0 {
        return Err(feature("signed or mixed JP2 component precision"));
    }
    let (palette, mut channels) = match (pclr, cmap) {
        (Some(p), Some(m)) => {
            let columns = palette(p)?;
            let channels = mapping(m, nc, columns.len())?;
            (columns, channels)
        }
        (None, None) if nc < colours => return Err(bad("too few direct JP2 colour channels")),
        (None, None) if cdef.is_none() => (Vec::new(), Vec::new()),
        (None, None) => {
            if cdef.is_none_or(|d| d.len() < 2 + 6 * nc) {
                return Err(bad("incomplete JP2 channel definitions"));
            }
            let direct = (0..nc).map(|component| Channel { component, column: None }).collect();
            (Vec::new(), direct)
        }
        _ => return Err(bad("JP2 palette and component mapping must occur together")),
    };
    // I.5.3.6: one definition of the type 1 for the whole picture.
    let has_opacity = cdef.is_some_and(|d| {
        let others = || d.get(2..).unwrap_or_default().as_chunks::<6>().0.iter().filter(|c| get16(&c[2..]) != 0);
        others().count() == 1 && others().all(|c| c[2..] == [0,1,0,0])
    });
    if let Some(definitions) = cdef {
        channels = order(definitions, &channels, colours)?;
    } else if !channels.is_empty() && channels.len() < colours {
        return Err(bad("too few JP2 palette channels"));
    }
    Ok(Header { dimensions, space, colours, has_opacity, precision: d[10], palette, channels, notes })
}

impl Header {
    /// How many planes the picture has in the end.
    pub(super) fn channels(&self) -> usize {
        if self.channels.is_empty() { self.dimensions[2] } else { self.channels.len() }
    }

    /// Of each channel, what `components` has for the component that it comes from.
    pub(super) fn of_channels<T: Copy>(&self, components: Vec<T>) -> Vec<T> {
        if self.channels.is_empty() { components } else { self.channels.iter().map(|c| components[c.component]).collect() }
    }

    pub(super) fn check(&self, dimensions: [usize;3], depth: u8) -> R<()> {
        if self.dimensions != dimensions {
            return Err(bad("JP2 image header disagrees with codestream dimensions"));
        }
        // Keep the existing compatibility case for writers that store
        // depth instead of depth minus one. SIZ still determines precision.
        if self.precision + 1 != depth && self.precision != depth {
            return Err(bad("JP2 component precision disagrees with SIZ"));
        }
        Ok(())
    }
}

pub(super) fn finish(header: Option<Header>, mut image: Image) -> R<Image> {
    let Some(header) = header else { return Ok(image); };
    header.check([image.width,image.height,image.planes.len()],image.depth)?;
    if header.channels.is_empty() { return Ok(image); }
    super::size(image.width, image.height, header.channels.len())?;
    let mut planes = Vec::with_capacity(header.channels.len());
    let mut depth = None;
    for m in header.channels {
        let source = &image.planes[m.component];
        let column = m.column.map(|i| &header.palette[i]);
        let bits = column.map_or(image.depth, |col| col.depth);
        if depth.replace(bits).is_some_and(|d| d != bits) {
            return Err(feature("mixed JP2 channel precisions"));
        }
        let samples = if let Some(column) = column {
            source.iter().map(|&i| {
                column.values.get(usize::from(i)).copied().ok_or_else(|| bad("JP2 sample outside palette"))
            }).collect::<R<_>>()?
        } else {
            source.clone()
        };
        planes.push(samples);
    }
    image.depth = depth.unwrap_or(image.depth);
    image.planes = planes;
    Ok(image)
}

/// Names a box that nothing here makes use of.
fn note(notes: &mut Vec<&'static str>, kind: &[u8]) {
    let name = match kind {
        b"res " => "resolution",
        b"xml " => "XML",
        b"uuid" | b"uinf" => "UUID data",
        b"jp2i" => "statement about rights",
        b"colr" => "further statement about the colours",
        _ => "unknown boxes",
    };
    if !notes.contains(&name) { notes.push(name); }
}

pub(super) fn unwrap(input: &[u8]) -> R<(&[u8], Option<Header>)> {
    if input.starts_with(&[255,79]) { return Ok((input,None)); }
    let mut data = input.strip_prefix(SIGNATURE).ok_or_else(|| bad("missing SOC or JP2 signature"))?;
    let (kind,d) = next(&mut data)?;
    if kind == b"ftyp" && d.len()>=12 && d.len().is_multiple_of(4) && !d[8..].as_chunks::<4>().0.contains(b"jp2 ") {
        if d.starts_with(b"jpx ") { return Err(feature("JPX without JP2 compatibility")); }
    }
    let jph = d.starts_with(b"jph ");
    if kind != b"ftyp" || d.len() < 12 || !d.len().is_multiple_of(4)
        || (jph && d[4..8]!=[0;4]) || !d[8..].as_chunks::<4>().0.contains(if jph {b"jph "} else {b"jp2 "})
    { return Err(bad("missing JP2 file type or compatibility")); }
    let mut dimensions: Option<Header> = None;
    let mut stream = None;
    let mut notes = Vec::new();
    while !data.is_empty() {
        let (kind,d) = next(&mut data)?;
        match kind {
            b"jp2h" if dimensions.is_none() => dimensions = Some(parse_header(d,jph)?),
            b"jp2h" | b"ftyp" | b"jP  " => return Err(bad("duplicate JP2 header")),
            b"jp2c" if dimensions.is_none() => return Err(bad("codestream before JP2 header")),
            b"jp2c" if stream.is_some() => return Err(feature("multiple JP2 codestreams")),
            b"jp2c" => stream = Some(d),
            _ => note(&mut notes, kind),
        }
    }
    if let Some(header) = &mut dimensions { header.notes.extend(notes); }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn ihdr(n: u8) -> Vec<u8> {
        let mut h = Vec::new();
        append(&mut h,b"ihdr",&[0,0,0,1, 0,0,0,2, 0,n, 7,7,0,0]);
        h
    }

    #[test]
    fn writer_declares_native_colour() {
        for (count,colour) in [(1,17),(3,16)] {
            let image = Image { width:1,height:1,depth:8,planes:vec![vec![0];count] };
            let jp2 = wrap(&[],&image);
            let i = jp2.windows(4).position(|w| w==b"colr").unwrap();
            assert_eq!(&jp2[i+4..i+11],&[1,0,0,0,0,0,colour]);
        }
    }

    #[test]
    fn direct_colour_needs_all_channels() {
        for colour in [16,18] {
            for n in 1..=3 {
                let mut h = ihdr(n);
                append(&mut h,b"colr",&[1,0,0,0,0,0,colour]);
                assert_eq!(header(&h).is_ok(),n==3);
            }
        }
    }

    #[test]
    fn direct_precision_must_be_unsigned() {
        let mut h = ihdr(1);
        h[18] |= 128;
        append(&mut h,b"colr",&[1,0,0,0,0,0,17]);
        assert!(header(&h).is_err());
        let image = Image { width:2,height:1,depth:8,planes:vec![vec![0,255]] };
        assert!(header(&h).and_then(|v| finish(Some(v),image)).is_err());
    }

    #[test]
    fn check_direct_precision_before_decoding_tiles() {
        let mut h = ihdr(1);
        append(&mut h,b"colr",&[1,0,0,0,0,0,17]);
        let info = header(&h).unwrap();
        assert!(info.check([2,1,1],8).is_ok());
        assert!(info.check([2,1,1],12).is_err());
    }

    #[test]
    fn palette_and_direct_opacity() {
        let mut h = ihdr(2);
        append(&mut h,b"pclr",&[0,2,3, 7,7,7, 10,20,30, 40,50,60]);
        append(&mut h,b"cmap",&[0,1,0,0, 0,0,1,2, 0,0,1,1, 0,0,1,0]);
        append(&mut h,b"colr",&[1,0,0,0,0,0,16]);
        append(&mut h,b"cdef",&[
            0,4, 0,0,0,1,0,0, 0,1,0,0,0,3, 0,2,0,0,0,2, 0,3,0,0,0,1,
        ]);
        let mut input = Image {
            width: 2, height: 1, depth: 8, planes: vec![vec![1,0], vec![255,127]],
        };
        let out = finish(Some(header(&h).unwrap()), input.clone()).unwrap();
        assert_eq!(out.planes, [vec![40,10], vec![50,20], vec![60,30], vec![255,127]]);
        input.planes[0][0] = 2;
        assert!(finish(Some(header(&h).unwrap()), input.clone()).is_err());
        input.width = 1;
        assert!(finish(Some(header(&h).unwrap()), input).is_err());
    }

    #[test]
    fn palette_depth_and_bounds() {
        let p = palette(&[0,2,1,9, 0,0,3,255]).unwrap();
        assert_eq!(p[0].values, [0,1023]);
        assert!(palette(&[0,2,1,9, 0,0,4,0]).is_err());
        assert!(palette(&[0,2,1,9, 0,0,3]).is_err());
        assert!(mapping(&[0,0,1,1], 1, 1).is_err());
        assert!(mapping(&[0,1,1,0], 1, 1).is_err());
        let mut h = ihdr(1);
        append(&mut h,b"colr",&[1,0,0,0,0,0,16]);
        append(&mut h,b"pclr",&[0,1,3, 7,7,7, 1,2,3]);
        assert!(header(&h).is_err());
    }

    #[test]
    fn direct_channel_order_and_duplicates() {
        let c: Vec<_> = (0..3).map(|component| Channel { component, column: None }).collect();
        let mut d = [0,3, 0,0,0,0,0,3, 0,1,0,0,0,2, 0,2,0,0,0,1];
        let mapped = order(&d, &c, 3).unwrap();
        assert_eq!(mapped.iter().map(|m| m.component).collect::<Vec<_>>(), [2,1,0]);
        d[19] = 2;
        assert!(order(&d, &c, 3).is_err());
    }
}
