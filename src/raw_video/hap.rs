//! Hap frame sections as native GPU textures. All lengths exclude the
//! header. Compressed sizes and texture sizes are checked separately.
use super::{R,bad,no,pixels,snappy};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum HapFormat { Hap,Alpha,Q,QAlpha,AlphaOnly,R,HdrUnsigned,HdrSigned }
use HapFormat::*;

impl HapFormat {
    pub fn fourcc(self) -> [u8;4] {
        *match self {
            Hap=>b"Hap1",Alpha=>b"Hap5",Q=>b"HapY",QAlpha=>b"HapM",AlphaOnly=>b"HapA",
            R=>b"Hap7",HdrUnsigned|HdrSigned=>b"HapH",
        }
    }
    fn id(self) -> u8 {
        match self { Hap=>11,Alpha=>14,Q|QAlpha=>15,AlphaOnly=>1,R=>12,HdrUnsigned=>2,HdrSigned=>3 }
    }
    pub(super) fn bytes(self) -> usize { if matches!(self,Hap|AlphaOnly) { 8 } else { 16 } }
}

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum HapCompression {
    None,Snappy,
    /// Each chunk chooses raw or Snappy according to encoded size.
    Chunks { count:usize,offsets:bool },
}

#[derive(Debug,Clone,PartialEq,Eq)]
pub struct HapFrame {
    pub(super) width:usize,pub(super) height:usize,pub(super) format:HapFormat,
    pub(super) texture:Vec<u8>,pub(super) alpha:Vec<u8>,
}

fn le(b:&[u8]) -> usize { u32::from_le_bytes(b[..4].try_into().unwrap()) as usize }

fn section<'a>(src:&mut &'a [u8]) -> R<(u8,&'a [u8])> {
    let (h,mut rest) = src.split_at_checked(4).ok_or_else(|| bad("short Hap section header"))?;
    let mut size = le(h)&0xffffff;
    if size==0 {
        let (long,tail) = rest.split_at_checked(4).ok_or_else(|| bad("short long Hap header"))?;
        size = le(long);
        rest = tail;
    }
    let (body,next) = rest.split_at_checked(size).ok_or_else(|| bad("Hap section outside parent"))?;
    *src = next;
    Ok((h[3],body))
}

fn emit(out:&mut Vec<u8>,kind:u8,bytes:&[u8]) {
    let n = bytes.len() as u32;
    if n==0 || n>=1<<24 { out.extend([0,0,0,kind]); out.extend(n.to_le_bytes()); }
    else { out.extend(&n.to_le_bytes()[..3]); out.push(kind); }
    out.extend(bytes);
}

fn decode_chunk(mode:u8,data:&[u8],out:&mut Vec<u8>,limit:usize) -> R<()> {
    match mode {
        10 if !data.is_empty() && data.len()<=limit-out.len() => out.extend(data),
        10 => return Err(bad("raw Hap chunk size outside texture")),
        11 => snappy::expand(data,out,limit)?,
        _ => return Err(no("unknown Hap chunk compressor")),
    }
    Ok(())
}

fn chunks(mut data:&[u8],out:&mut Vec<u8>,limit:usize) -> R<()> {
    let (id,mut tables) = section(&mut data)?;
    if id!=1 { return Err(bad("missing Hap decode instructions")); }
    let mut entries = [None;3];
    while !tables.is_empty() {
        let (k,b) = section(&mut tables)?;
        if (2..=4).contains(&k) && entries[(k-2) as usize].replace(b).is_some() {
            return Err(bad("duplicate Hap chunk table"));
        }
    }
    let [modes,Some(sizes),offsets] = entries else { return Err(bad("missing Hap chunk sizes")); };
    let n = sizes.len()/4;
    if !sizes.len().is_multiple_of(4) || n==0 || n>limit ||
        modes.is_some_and(|b| b.len()!=n) || offsets.is_some_and(|b| b.len()!=sizes.len()) {
        return Err(bad("inconsistent Hap chunk table lengths"));
    }
    let mut end = 0;
    for (i,entry) in sizes.chunks_exact(4).enumerate() {
        let pos = offsets.map_or(end,|v| le(&v[4*i..]));
        end = pos.checked_add(le(entry)).ok_or_else(|| bad("Hap chunk address overflow"))?;
        let chunk = data.get(pos..end).ok_or_else(|| bad("Hap chunk out of bounds"))?;
        decode_chunk(modes.map_or(10,|v| v[i]),chunk,out,limit)?;
    }
    if offsets.is_none() && end!=data.len() { return Err(bad("unaddressed Hap chunk data")); }
    Ok(())
}

fn texture(kind:u8,p:&[u8],blocks:usize) -> R<(HapFormat,Vec<u8>)> {
    let format = match kind&15 {
        11=>Hap,14=>Alpha,15=>Q,1=>AlphaOnly,12=>R,2=>HdrUnsigned,3=>HdrSigned,
        _=>return Err(no("unknown Hap texture type")),
    };
    let limit = blocks*format.bytes();
    let mut out = Vec::new();
    match kind>>4 {
        12 => chunks(p,&mut out,limit)?,
        mode => decode_chunk(mode,p,&mut out,limit)?,
    }
    if out.len()!=limit { return Err(bad("Hap texture does not cover the grid")); }
    Ok((format,out))
}

fn encode(out:&mut Vec<u8>,format:HapFormat,p:&[u8],mode:HapCompression) -> R<()> {
    let id = format.id();
    match mode {
        HapCompression::None => emit(out,0xa0|id,p),
        HapCompression::Snappy => emit(out,0xb0|id,&snappy::compress(p)),
        HapCompression::Chunks { count,offsets } => {
            let bytes = format.bytes();
            let blocks = p.len()/bytes;
            if count==0 || count>blocks { return Err(bad("need at least one block per Hap chunk")); }
            let mut modes = Vec::new();
            let mut sizes = Vec::new();
            let mut starts = Vec::new();
            let mut payload = Vec::<u8>::new();
            let mut first = 0;
            for i in 0..count {
                let next = first+bytes*(blocks/count+usize::from(i<blocks%count));
                let raw = &p[first..next];
                let compressed = snappy::compress(raw);
                let (kind,b) = if compressed.len()<raw.len() { (11,compressed.as_slice()) } else { (10,raw) };
                modes.push(kind);
                sizes.extend((b.len() as u32).to_le_bytes());
                if offsets { starts.extend((payload.len() as u32).to_le_bytes()); }
                payload.extend(b);
                first = next;
            }
            let mut tables = Vec::new();
            emit(&mut tables,2,&modes);
            emit(&mut tables,3,&sizes);
            if offsets { emit(&mut tables,4,&starts); }
            let mut body = Vec::new();
            emit(&mut body,1,&tables);
            body.extend(payload);
            emit(out,0xc0|id,&body);
        },
    }
    Ok(())
}

fn grid(w:usize,h:usize) -> R<usize> {
    pixels(w,h)?;
    Ok(w.div_ceil(4)*h.div_ceil(4))
}

impl HapFrame {
    pub fn from_blocks(width:usize,height:usize,format:HapFormat,texture:Vec<u8>,alpha:Vec<u8>) -> R<Self> {
        let blocks = grid(width,height)?;
        if texture.len()!=blocks*format.bytes() || alpha.len()!=if format==QAlpha { blocks*8 } else { 0 } {
            return Err(bad("Hap texture length mismatch"));
        }
        Ok(Self { width,height,format,texture,alpha })
    }

    pub fn dimensions(&self) -> (usize,usize) { (self.width,self.height) }
    pub fn format(&self) -> HapFormat { self.format }
    pub fn blocks(&self) -> &[u8] { &self.texture }
    pub fn alpha_blocks(&self) -> &[u8] { &self.alpha }

    pub fn read(width:usize,height:usize,mut packet:&[u8]) -> R<Self> {
        let n = grid(width,height)?;
        let (kind,mut data) = section(&mut packet)?;
        if !packet.is_empty() { return Err(bad("trailing Hap packet data")); }
        let (format,main,alpha) = if kind!=13 {
            let (f,b) = texture(kind,data,n)?;
            (f,b,Vec::new())
        } else {
            let mut first = None;
            let mut second = None;
            while !data.is_empty() {
                let (id,p) = section(&mut data)?;
                if !matches!(id>>4,10..=12) || !matches!(id&15,1..=3|11|12|14|15) { continue; }
                if second.is_some() { return Err(bad("too many Hap images")); }
                let t = texture(id,p,n)?;
                if first.is_none() { first = Some(t); } else { second = Some(t); }
            }
            match (first,second) {
                (Some((f,b)),None) => (f,b,Vec::new()),
                (Some((Q,b)),Some((AlphaOnly,a)))|(Some((AlphaOnly,a)),Some((Q,b))) => (QAlpha,b,a),
                _ => return Err(bad("invalid Hap image combination")),
            }
        };
        Self::from_blocks(width,height,format,main,alpha)
    }

    pub fn write(&self,mode:HapCompression) -> R<Vec<u8>> {
        let mut body = Vec::new();
        encode(&mut body,self.format,&self.texture,mode)?;
        if self.format!=QAlpha { return Ok(body); }
        encode(&mut body,AlphaOnly,&self.alpha,mode)?;
        let mut frame = Vec::new();
        emit(&mut frame,13,&body);
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_packet_type() {
        for f in [Hap,Alpha,Q,AlphaOnly,QAlpha,R,HdrUnsigned,HdrSigned] {
            let mut tex = vec![9;f.bytes()*8];
            for (i,b) in tex.iter_mut().take(16).enumerate() { *b = i as u8; }
            let a = if f==QAlpha { vec![13;64] } else { Vec::new() };
            let frame = HapFrame::from_blocks(13,7,f,tex,a).unwrap();
            for mode in [HapCompression::None,HapCompression::Snappy,HapCompression::Chunks { count:3,offsets:true },
                HapCompression::Chunks { count:4,offsets:false }] {
                let packet = frame.write(mode).unwrap();
                assert_eq!(HapFrame::read(13,7,&packet).unwrap(),frame);
                for end in 0..packet.len() { assert!(HapFrame::read(13,7,&packet[..end]).is_err()); }
            }
        }
    }

    #[test]
    fn reversed_chunks() {
        let mut t = Vec::new();
        emit(&mut t,4,&[3,0,0,0,0,0,0,0]);
        emit(&mut t,3,&[5,0,0,0,3,0,0,0]);
        emit(&mut t,99,&[1,2]);
        emit(&mut t,2,&[10,10]);
        let mut body = Vec::new();
        emit(&mut body,1,&t);
        body.extend(b"fghabcde");
        let mut packet = Vec::new();
        emit(&mut packet,0xcb,&body);
        assert_eq!(HapFrame::read(4,4,&packet).unwrap().blocks(),b"abcdefgh");
    }
}
