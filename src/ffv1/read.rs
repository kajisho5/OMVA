use super::{bad, dimensions, params, range::Reader, slice, states, transform, Format, Frame, Params, Plane, Rect, State};
use crate::{unsupported, R};

struct History {
    rect: Rect,
    ids: Vec<usize>,
    states: Vec<State>,
}

/// Keep one decoder per track. A rejected frame does not replace the
/// parameters or probability states from the preceding successful frame.
pub struct Decoder {
    width: usize,
    height: usize,
    params: Option<Params>,
    history: Vec<History>,
}

fn check_grid(p: &Params, w: usize, h: usize) -> R<()> {
    if p.cols == 0 || p.rows == 0 || p.cols > w || p.rows > h {
        return Err(bad("invalid slice grid dimensions"));
    }
    if p.cols*p.rows > 4096 { return Err(unsupported("unsupported_format", "FFV1 grid over 4096 slices")); }
    Ok(())
}

// Section 4.9. Walk backwards, validating the size and parity of each
// slice before interpreting any range-coded fields.
fn split<'a>(mut data: &'a [u8], p: &Params) -> R<Vec<&'a [u8]>> {
    let mut result = Vec::new();
    let footer = if p.ec { 8 } else { 3 };
    while !data.is_empty() {
        if data.len() <= footer || result.len() >= p.cols*p.rows { return Err(bad("slice footer or count")); }
        let pos = data.len()-footer;
        let d = &data[pos..];
        let len = u32::from_be_bytes([0,d[0],d[1],d[2]]) as usize;
        if len == 0 || len > pos { return Err(bad("slice_size exceeds frame or is zero")); }
        if p.ec && (d[3] != 0 || params::crc(&data[pos-len..]) != 0) {
            return Err(bad(&format!("error status or CRC at slice footer {pos}")));
        }
        result.push(&data[pos-len..pos]);
        data = &data[..pos-len];
    }
    if result.is_empty() { return Err(bad("empty frame")); }
    result.reverse();
    Ok(result)
}

struct Header {
    rect: Rect,
    ids: Vec<usize>,
    structure: u8,
    sar: [u32;2],
}

fn header(bits: &mut Reader<'_>, p: &Params) -> R<Header> {
    let mut ids = vec![0;2+usize::from(p.alpha)];
    if p.version < 3 {
        return Ok(Header { rect: Rect { x:0,y:0,w:1,h:1 }, ids, structure:0, sar:[0,0] });
    }
    let mut state = [128;32];
    let mut read = || bits.symbol(&mut state,false).map(|v| v as usize);
    let r = Rect { x: read()?, y: read()?, w: read()?+1, h: read()?+1 };
    if r.w > p.cols || r.h > p.rows || r.x > p.cols-r.w || r.y > p.rows-r.h {
        return Err(bad("slice rectangle outside grid"));
    }
    for id in &mut ids {
        *id = read()?;
        if *id >= p.quant.len() { return Err(bad("slice quantizer set index")); }
    }
    let structure = read()?;
    if structure > 3 { return Err(bad("reserved picture structure")); }
    let mut sar = [read()? as u32,read()? as u32];
    if sar.contains(&0) { sar = [0,0]; }
    Ok(Header { rect:r,ids,structure:structure as u8,sar })
}

fn format(p: &Params, width: usize, height: usize) -> R<Format> {
    let f = Format { width,height,depth:p.depth,rgb:p.rgb,chroma:p.chroma,hsub:p.hsub,vsub:p.vsub,alpha:p.alpha };
    f.check().map_err(|_| bad("invalid frame format in parameters"))?;
    Ok(f)
}

/// Whether decoding can begin with the packet.
pub fn is_key(packet: &[u8]) -> R<bool> {
    Reader::new(packet)?.bit(&mut 128)
}

/// What the configuration record says about the pictures, or if it is empty, the key frame
/// `packet`.
pub fn format_of(width: usize, height: usize, configuration: &[u8], packet: &[u8]) -> R<Format> {
    let params = if configuration.is_empty() {
        let mut bits = Reader::new(packet)?;
        if !bits.bit(&mut 128)? { return Err(bad("first frame is not a keyframe")); }
        params::parse(&mut bits,false)?
    } else { params::configuration(configuration)? };
    format(&params,width,height)
}

impl Decoder {
    /// Use an empty record for versions zero and one.
    pub fn new(width: usize, height: usize, configuration: &[u8]) -> R<Self> {
        dimensions(width,height)?;
        let params = if configuration.is_empty() { None } else {
            let p = params::configuration(configuration)?;
            check_grid(&p,width,height)?;
            format(&p,width,height)?;
            Some(p)
        };
        Ok(Self { width,height,params,history:Vec::new() })
    }

    /// Available after reading the configuration record or first keyframe.
    pub fn version(&self) -> Option<(u8,u32)> {
        self.params.as_ref().map(|p| (p.version,p.micro))
    }

    pub fn decode(&mut self, packet: &[u8]) -> R<Frame> {
        let v3 = self.params.as_ref().filter(|p| p.version == 3);
        let parts = if let Some(p) = v3 { split(packet,p)? } else { vec![packet] };
        let mut first = Reader::new(parts[0])?;
        let keyframe = first.bit(&mut 128)?;
        if !keyframe && self.history.is_empty() { return Err(bad("first frame is not a keyframe")); }
        let inline = if keyframe && v3.is_none() {
            Some(params::parse(&mut first,false)?)
        } else { None };
        let p = inline.as_ref().or(self.params.as_ref()).ok_or_else(|| bad("missing parameters"))?;
        if p.intra && !keyframe { return Err(bad("non-keyframe in intra stream")); }
        check_grid(p,self.width,self.height)?;
        let f = format(p,self.width,self.height)?;
        let mut covered = vec![false;p.cols*p.rows];
        let mut history = Vec::new();
        let mut previous = Some(first);
        let mut metadata = None;
        let mut result = Vec::new();
        let mut contexts = 0;
        // Validate metadata, coverage and context limits in slice order
        // before the workers allocate image planes and clone states.
        crate::parallel::in_order(
            &super::helpers(f,parts.len()),
            |job| decode_part(f,p,job),
            |part| {
                let (area,planes,record) = part?;
                result.push((area,planes));
                history.push(record);
                Ok(())
            },
            |push,_| {
                for (i,data) in parts.into_iter().enumerate() {
                    let mut bits = if let Some(first) = previous.take() { first } else { Reader::new(data)? };
                    if p.coder == 2 { bits.set_table(&p.table); }
                    let h = header(&mut bits,p)?;
                    let r = h.rect;
                    if p.version == 3 && f.width*f.height > 101376 && r.w*r.h > p.cols*p.rows/4 {
                        return Err(bad("slice exceeds one quarter of a large frame"));
                    }
                    for y in r.y..r.y+r.h {
                        for x in r.x..r.x+r.w {
                            if std::mem::replace(&mut covered[y*p.cols+x],true) { return Err(bad("overlapping slices")); }
                        }
                    }
                    let info = (h.structure,h.sar);
                    if metadata.replace(info).is_some_and(|old| old != info) { return Err(bad("inconsistent slice metadata")); }
                    let area = r.pixels(p,f)?;
                    for &id in &h.ids { contexts += p.initial[id].len(); }
                    if contexts > 1 << 22 { return Err(unsupported("unsupported_format","FFV1 frame exceeds context limit")); }
                    let old = if keyframe { None } else {
                        let old = self.history.iter().find(|old| old.rect == r)
                            .ok_or_else(|| bad("slice layout changed without keyframe"))?;
                        if old.ids != h.ids {
                            return Err(unsupported("unsupported_element","FFV1 quantizer change without keyframe"));
                        }
                        Some(old.states.as_slice())
                    };
                    let job = Job { i,data,bits,area,header:h,old };
                    push(job,std::mem::size_of::<Job<'_>>())?;
                }
                Ok(())
            },
        )?;
        if !covered.iter().all(|&v| v) { return Err(bad("missing slice")); }
        let (picture_structure,sar) = metadata.ok_or_else(|| bad("empty frame"))?;
        let planes = assemble(f,result)?;
        self.history = history;
        if inline.is_some() { self.params = inline; }
        Ok(Frame { format:f,planes,keyframe,picture_structure,sar })
    }
}

struct Job<'a> {
    i: usize,
    data: &'a [u8],
    bits: Reader<'a>,
    area: Rect,
    header: Header,
    old: Option<&'a [State]>,
}

fn decode_part(f: Format, p: &Params, job: Job<'_>) -> R<(Rect,Vec<Plane>,History)> {
    let Job { i,data,mut bits,area,header:h,old } = job;
    let mut state = old.map_or_else(|| states(p,&h.ids), <[State]>::to_vec);
    let mut planes = Vec::new();
    for index in 0..f.plane_count() {
        let s = area.component(f,index);
        planes.push(Plane { w:s.w,h:s.h,data:vec![0;s.w*s.h] });
    }
    let mut tables = Vec::new();
    let mut content = slice(f,p,&h.ids,&mut state,&mut tables);
    if p.coder == 0 {
        let start = if p.version == 3 { bits.sentinel()? } else { bits.offset()-1 };
        let rice = data.get(start..).ok_or_else(|| bad("missing Rice data"))?;
        let used = content.decode_rice(rice,&mut planes)?;
        if p.version == 3 && used != rice.len() { return Err(bad("unused Rice bytes")); }
    } else {
        content.decode_range(&mut bits,&mut planes)?;
        if p.version == 3 && bits.sentinel()? != data.len() {
            return Err(bad(&format!("range termination at slice {i}")));
        }
    }
    transform(f,&mut planes,true)?;
    Ok((area,planes,History { rect:h.rect, ids:h.ids, states:state }))
}

fn assemble(f: Format, slices: Vec<(Rect,Vec<Plane>)>) -> R<Vec<Vec<u16>>> {
    let mut planes = Vec::new();
    let mut filled = Vec::new();
    for i in 0..f.plane_count() {
        let (w,h) = f.plane_size(i)?;
        planes.push(vec![0;w*h]);
        filled.push(vec![false;w*h]);
    }
    for (area,local) in slices {
        for (i,p) in local.into_iter().enumerate() {
            let s = area.component(f,i);
            let stride = f.plane_size(i)?.0;
            for (y,row) in p.data.chunks_exact(s.w).enumerate() {
                for (x,&v) in row.iter().enumerate() {
                    if v < 0 || v >= 1 << f.depth { return Err(bad("sample out of range after RCT")); }
                    let pos = (s.y+y)*stride+s.x+x;
                    if filled[i][pos] && planes[i][pos] != v as u16 {
                        return Err(bad("disagreeing subsampled slices"));
                    }
                    filled[i][pos] = true;
                    planes[i][pos] = v as u16;
                }
            }
        }
    }
    if filled.iter().flatten().any(|&v| !v) { return Err(bad("missing chroma samples")); }
    Ok(planes)
}
