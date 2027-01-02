//! ITU-T H.263 (01/2005), I and P pictures with half-sample prediction.
mod block;
mod vlc;

use crate::{corrupt, unsupported, PErr, R};

#[derive(Debug)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// Unpadded Y, Cb and Cr in 8-bit 4:2:0.
    pub planes: [Vec<u8>;3],
}

fn bad(reason: &str) -> PErr { corrupt("invalid_bitstream",reason) }
fn limit(reason: &str) -> PErr { unsupported("unsupported_profile",reason) }

#[derive(Clone,Copy)]
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self { Self { data,pos:0 } }

    fn read(&mut self,n: usize) -> R<usize> {
        if self.pos+n > self.data.len()*8 { return Err(bad("H.263 truncated bit field")); }
        if n == 1 {
            let bit = (self.data[self.pos/8]>>(7-self.pos%8))&1;
            self.pos += 1;
            return Ok(usize::from(bit));
        }
        let mut x = 0;
        for _ in 0..n {
            x = x<<1 | usize::from((self.data[self.pos/8]>>(7-self.pos%8))&1);
            self.pos += 1;
        }
        Ok(x)
    }

    fn has(mut self,n: usize,value: usize) -> bool { self.read(n).ok() == Some(value) }

    fn align(&mut self) -> R<()> {
        if self.read((8-self.pos%8)%8)? != 0 { return Err(bad("H.263 nonzero stuffing bits")); }
        Ok(())
    }

    fn quant(&mut self) -> R<usize> {
        let q = self.read(5)?;
        if q == 0 { return Err(bad("H.263 zero quantizer")); }
        Ok(q)
    }

    fn stuffing(&mut self,intra: bool) {
        let n = if intra { 9 } else { 10 };
        while self.has(n,1) { self.pos += n; }
    }

    fn group(&mut self,gn: usize,quant: &mut usize,id: &mut Option<usize>) -> R<bool> {
        let mut test = *self;
        if !test.has(17,1) && (test.align().is_err() || !test.has(17,1)) { return Ok(false); }
        test.read(17)?;
        if test.read(5)? != gn { return Err(bad("H.263 unexpected GOB number")); }
        let gfid = test.read(2)?;
        if id.is_some_and(|prev| prev != gfid) { return Err(bad("H.263 GFID changed inside picture")); }
        *id = Some(gfid);
        *quant = test.quant()?;
        *self = test;
        Ok(true)
    }
}

#[derive(Clone,Copy)]
struct Format { w:usize,h:usize,clock:bool }

fn standard(code: usize) -> R<Format> {
    let (w,h) = match code {
        1 => (128,96), 2 => (176,144), 3 => (352,288), 4 => (704,576), 5 => (1408,1152),
        _ => return Err(bad("H.263 invalid source format")),
    };
    Ok(Format { w,h,clock:false })
}

struct Picture {
    format: Format,
    intra: bool,
    rounding: i32,
    quant: usize,
}

fn header(b: &mut Bits,last: Option<Format>) -> R<Picture> {
    if b.read(22)? != 32 { return Err(bad("H.263 missing picture start code")); }
    b.read(8)?;
    if b.read(2)? != 2 { return Err(bad("H.263 invalid PTYPE marker")); }
    b.read(3)?;
    let source = b.read(3)?;
    let (format,intra,rounding) = if source == 7 {
        let update = b.read(3)?;
        if update > 1 { return Err(bad("H.263 invalid UFEP")); }
        let (code,clock) = if update == 1 {
            let code = b.read(3)?;
            let clock = b.read(1)? != 0;
            if b.read(10)? != 0 { return Err(limit("H.263 optional PLUSPTYPE coding tools")); }
            if b.read(4)? != 8 { return Err(bad("H.263 OPPTYPE marker")); }
            (code,clock)
        } else { (0,false) };
        let kind = b.read(3)?;
        // H.263 §5.1.4.1 requires a full update on every extended I picture.
        if kind == 0 && update == 0 { return Err(bad("H.263 INTRA requires UFEP 001")); }
        if kind > 1 || b.read(2)? != 0 { return Err(limit("H.263 extended picture type or resampling")); }
        let rounding = b.read(1)? as i32;
        if kind == 0 && rounding != 0 { return Err(bad("H.263 I picture with RTYPE")); }
        if b.read(3)? != 1 { return Err(bad("H.263 MPPTYPE marker")); }
        if b.read(1)? != 0 { return Err(limit("H.263 multipoint mode")); }
        let f = if update == 0 {
            last.ok_or_else(|| bad("H.263 missing earlier OPPTYPE"))?
        } else {
            let mut f = if code == 6 {
                let par = b.read(4)?;
                let w = (b.read(9)?+1)*4;
                if b.read(1)? == 0 { return Err(bad("H.263 custom format marker")); }
                let h = b.read(9)?*4;
                if h == 0 || h > 1152 { return Err(bad("H.263 invalid custom height")); }
                if !matches!(par,1..=5|15) { return Err(bad("H.263 invalid custom PAR")); }
                if par == 15 {
                    let (mut x,mut y) = (b.read(8)?,b.read(8)?);
                    if x == 0 || y == 0 { return Err(bad("H.263 zero extended PAR")); }
                    while y != 0 { (x,y) = (y,x%y); }
                    if x != 1 { return Err(bad("H.263 extended PAR not reduced")); }
                }
                Format { w,h,clock }
            } else { standard(code)? };
            f.clock = clock;
            if clock && b.read(8)?&127 == 0 { return Err(bad("H.263 invalid clock divisor")); }
            f
        };
        if f.clock { b.read(2)?; }
        (f,kind==0,rounding)
    } else {
        let f = standard(source)?;
        let intra = b.read(1)? == 0;
        if b.read(4)? != 0 { return Err(limit("H.263 unrestricted motion, SAC, advanced prediction or PB mode")); }
        (f,intra,0)
    };
    let quant = b.quant()?;
    if source != 7 && b.read(1)? != 0 { return Err(limit("H.263 multipoint mode")); }
    while b.read(1)? != 0 { b.read(8)?; }
    Ok(Picture { format,intra,rounding,quant })
}

type Motion = [i32;2];

fn motion(b: &mut Bits, row: &[Motion], left:Motion, x:usize, reset:bool) -> R<Motion> {
    let top = if reset { left } else { row[x] };
    let right = if x+1 == row.len() { [0;2] } else if reset { left } else { row[x+1] };
    let mut mv = [0;2];
    for i in 0..2 {
        let (a,c,d) = (left[i],top[i],right[i]);
        let median = a+c+d-a.min(c).min(d)-a.max(c).max(d);
        mv[i] = ((median+vlc::mvd(b)?+32)&63)-32;
    }
    Ok(mv)
}

fn chroma(x:i32) -> i32 { (x>>1) | (x&1) }

fn predict(src:&[u8],stride:usize,offset:usize,mv:Motion,rounding:i32) -> R<[i16;64]> {
    let x = 2*(offset%stride) as i32+mv[0];
    let y = 2*(offset/stride) as i32+mv[1];
    if x < 0 || y < 0 || x+16 > 2*stride as i32 || y+16 > 2*(src.len()/stride) as i32 {
        return Err(bad("H.263 predicted block outside reference"));
    }
    let (dx,dy) = ((x&1) as usize,(y&1) as usize*stride);
    let base = (y as usize/2)*stride+x as usize/2;
    Ok(std::array::from_fn(|i| {
        let p = base+(i/8)*stride+i%8;
        let a = i32::from(src[p]);
        let v = match (dx,dy) {
            (0,0) => a,
            (0,_) | (_,0) => (a+i32::from(src[p+dx+dy])+1-rounding)/2,
            _ => (a+i32::from(src[p+dx])+i32::from(src[p+dy])+i32::from(src[p+dx+dy])+2-rounding)/4,
        };
        v as i16
    }))
}

fn picture(b:&mut Bits,p:&Picture,reference:Option<&Frame>) -> R<Frame> {
    let Format { w,h,.. } = p.format;
    let cols = w.div_ceil(16);
    let rows = h.div_ceil(16);
    let stride = cols*16;
    let area = stride*rows*16;
    if !p.intra && reference.is_none_or(|f| f.width != w || f.height != h) {
        return Err(bad("H.263 P picture lacks matching reference"));
    }
    let mut frame = Frame { width:w,height:h,planes:[vec![0;area],vec![0;area/4],vec![0;area/4]] };
    let mut q = p.quant;
    let mut id = None;
    let mut vectors = vec![[0;2];cols];
    let k = if h <= 400 { 1 } else if h <= 800 { 2 } else { 4 };
    for y in 0..rows {
        b.stuffing(p.intra);
        let reset = y == 0 || y%k == 0 && b.group(y/k,&mut q,&mut id)?;
        let mut left = [0;2];
        for x in 0..cols {
            let (intra,cbp,mv) = loop {
                if !p.intra && b.read(1)? == 1 { break (false,0,[0;2]); }
                let Some((kind,cbpc)) = vlc::mcbpc(b,p.intra)? else { continue; };
                if matches!(kind,2|5) { return Err(limit("H.263 four-vector motion")); }
                let intra = kind >= 3;
                let cbp = vlc::cbpy(b,intra)?<<2 | cbpc;
                if matches!(kind,1|4) {
                    q = (q as i32+[-1,-2,1,2][b.read(2)?]).clamp(1,31) as usize;
                }
                let mv = if intra { [0;2] } else { motion(b,&vectors,left,x,reset)? };
                break (intra,cbp,mv);
            };
            vectors[x] = mv;
            left = mv;
            for i in 0..6 {
                let (c,s,off,m) = if i < 4 {
                    (0,stride,(y*16+i/2*8)*stride+x*16+i%2*8,mv)
                } else { (i-3,stride/2,y*8*(stride/2)+x*8,mv.map(chroma)) };
                let coded = cbp & (32>>i) != 0;
                if !intra && !coded && m == [0;2] {
                    let r = reference.ok_or_else(|| bad("H.263 missing prediction reference"))?;
                    for j in 0..8 {
                        let start = off+j*s;
                        frame.planes[c][start..start+8].copy_from_slice(&r.planes[c][start..start+8]);
                    }
                    continue;
                }
                let mut samples = if intra || coded { block::decode(b,intra,coded,q)? } else { [0;64] };
                if !intra {
                    let r = reference.ok_or_else(|| bad("H.263 missing prediction reference"))?;
                    let predicted = predict(&r.planes[c],s,off,m,p.rounding)?;
                    for (a,v) in samples.iter_mut().zip(predicted) { *a = a.saturating_add(v); }
                }
                for (j,row) in samples.chunks_exact(8).enumerate() {
                    let start = off+j*s;
                    for (dst,&v) in frame.planes[c][start..start+8].iter_mut().zip(row) {
                        *dst = v.clamp(0,255) as u8;
                    }
                }
            }
        }
    }
    b.stuffing(p.intra);
    Ok(frame)
}

fn crop(frame:&mut Frame) {
    for (i,plane) in frame.planes.iter_mut().enumerate() {
        let div = if i == 0 { 1 } else { 2 };
        let w = frame.width/div;
        let h = frame.height/div;
        let stride = frame.width.next_multiple_of(16)/div;
        if w != stride {
            for y in 1..h { plane.copy_within(y*stride..y*stride+w,y*w); }
        }
        plane.truncate(w*h);
    }
}

pub fn decode(data:&[u8]) -> R<Vec<Frame>> {
    if data.is_empty() || data.len() > usize::MAX/8 { return Err(bad("H.263 empty or oversized input")); }
    let mut b = Bits::new(data);
    let mut frames = Vec::new();
    let mut last = None;
    let mut bytes = 0usize;
    let mut after_end = false;
    while b.pos < data.len()*8 {
        let p = header(&mut b,last)?;
        if after_end && !p.intra { return Err(bad("H.263 prediction after end of sequence")); }
        bytes += p.format.w.next_multiple_of(16)*p.format.h.next_multiple_of(16)*3/2;
        if bytes > 256<<20 { return Err(limit("H.263 decoded pictures exceed 256 MiB")); }
        let f = picture(&mut b,&p,frames.last())?;
        last = Some(p.format);
        frames.push(f);
        after_end = b.has(22,63);
        if after_end { b.read(22)?; }
        b.align()?;
        if !after_end && b.has(22,63) { b.read(22)?; b.align()?; after_end = true; }
        if after_end { last = None; }
    }
    for frame in &mut frames { crop(frame); }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gobs_share_a_picture_identifier() {
        let mut id = None;
        let mut quant = 1;
        for (expected,byte) in [(true,0x85),(false,0x8a)] {
            let data = [0,0,byte,0x38];
            let mut b = Bits::new(&data);
            assert_eq!(b.group(if expected {1} else {2},&mut quant,&mut id).is_ok(),expected);
        }
        assert_eq!(quant,7);
    }

    #[test]
    fn chroma_and_half_sample_rounding() {
        assert_eq!([-3,-2,-1,0,1,2,3].map(chroma),[-1,-1,-1,0,1,1,1]);
        let p = std::array::from_fn::<_,81,_>(|i| i as u8);
        assert_eq!(predict(&p,9,0,[1,0],0).unwrap()[0],1);
        assert_eq!(predict(&p,9,0,[1,0],1).unwrap()[0],0);
        assert_eq!(predict(&p,9,0,[1,1],0).unwrap()[0],5);
        assert!(predict(&p,9,0,[-1,0],0).is_err());
    }
}

#[cfg(test)]
mod extended {
    use super::*;

    #[test]
    fn intra_cannot_reuse_an_earlier_extended_format() {
        for kind in [0,1] {
            // PSC, TR, extended PTYPE, UFEP=000, MPPTYPE, CPM, QUANT, PEI.
            let binary = format!("{:022b}{:08b}10000111000{kind:03b}00000100010100000000",32,0);
            let bytes:Vec<_> = binary.as_bytes().chunks_exact(8).map(|b|
                b.iter().fold(0u8,|x,c| (x<<1)|(c-b'0'))).collect();
            let picture = header(&mut Bits::new(&bytes),Some(standard(2).unwrap()));
            assert_eq!(picture.is_ok(),kind == 1);
            assert!(header(&mut Bits::new(&bytes),None).is_err());
        }
    }

    #[test]
    fn custom_header_checks_rounding_and_pixel_aspect() {
        for (round,par,pair,valid) in [(0,1,0,true),(1,1,0,false),(0,0,0,false),(0,14,0,false),
            (0,15,0x0304,true),(0,15,0x0204,false),(0,15,1,false)] {
            let mut binary = format!("{:022b}{:08b}1000011100111000000000000100000000{round}0010{par:04b}{:09b}1{:09b}",32,0,31,24);
            if par == 15 { binary.push_str(&format!("{pair:016b}")); }
            binary.push_str("00101000000000");
            let bytes:Vec<_> = binary.as_bytes().chunks_exact(8).map(|b|
                b.iter().fold(0u8,|x,c| (x<<1)|(c-b'0'))).collect();
            let result = header(&mut Bits::new(&bytes),None);
            assert_eq!(result.is_ok(),valid,"{binary}");
        }
    }
}
