//! Slice reconstruction and picture reordering.
use std::sync::Arc;
use crate::h264::ColorInfo;
use super::{Bits,R,Sequence,invalid,feature,unit,syntax::Picture,
            motion::{Motion,Predictors,Region}};

pub struct Frame {
    pub source_index: u32,
    pub random_access: bool,
    pub width: usize,
    pub height: usize,
    pub chroma: usize,
    pub top_field_first: bool,
    pub repeat_first_field: bool,
    pub progressive: bool,
    pub color: ColorInfo,
    pub sample_aspect: Option<(u16,u16)>,
    /// Y, Cb, Cr in display raster order, without row padding.
    pub planes: [Vec<u8>;3],
}

impl Frame {
    fn new(s: &Sequence, p: Picture, index: u32) -> Self {
        let size=s.width.div_ceil(16)*s.rows()*256;
        let uv=size/(if s.chroma==1 {4} else {2});
        Self { source_index:index,random_access:p.kind==1,width:s.width,height:s.height,chroma:s.chroma,
            top_field_first:if p.structure==3 {p.top} else {p.structure==1},
            repeat_first_field:p.repeat,progressive:p.progressive,
            color:s.color,sample_aspect:s.sample_aspect(),
            planes:[vec![0;size],vec![0;uv],vec![0;uv]] }
    }

    fn display(self: Arc<Self>) -> Self {
        // B pictures have no later users. Drop the right and bottom
        // padding in place when this is the last owner.
        let mut frame=match Arc::try_unwrap(self) {
            Ok(f) => f,
            Err(f) => return Self { planes:f.cropped(),..*f },
        };
        for (c,plane) in frame.planes.iter_mut().enumerate() {
            let w=frame.width.div_ceil(if c==0 {1} else {2});
            let h=frame.height.div_ceil(if c!=0 && frame.chroma==1 {2} else {1});
            let stride=frame.width.div_ceil(16)*if c==0 {16} else {8};
            if w!=stride {
                for y in 1..h { plane.copy_within(y*stride..y*stride+w,y*w); }
            }
            plane.truncate(h*w);
        }
        frame
    }

    /// The samples without the padding of the rows, as numbers of another size too.
    pub fn cropped<T: From<u8>>(&self) -> [Vec<T>;3] {
        std::array::from_fn(|c| {
            let w=self.width.div_ceil(if c==0 {1} else {2});
            let h=self.height.div_ceil(if c!=0 && self.chroma==1 {2} else {1});
            let stride=self.width.div_ceil(16)*if c==0 {16} else {8};
            if stride==w && self.planes[c].len()>=w*h { return self.planes[c][..w*h].iter().copied().map(T::from).collect(); }
            let mut v=Vec::with_capacity(w*h);
            for row in self.planes[c].chunks_exact(stride).take(h) { v.extend(row[..w].iter().map(|&x| T::from(x))); }
            v
        })
    }
}

struct Slice<'a> {
    s: &'a Sequence,
    p: Picture,
    refs: [Option<&'a Frame>;2],
    second: bool,
    dst: [&'a mut [u8];3],
    origin: usize,
    random_access: bool,
    x: usize,
    y: usize,
    pred: Predictors,
    dc: [i32;3],
    dirs: i16,
    scale: i32,
    /// It refers to a picture that is not there.
    is_lacking: bool,
}

impl Slice<'_> {
    fn predict(&mut self, dir: usize, mode: usize, vectors: [Motion;4], average: bool) -> R<()> {
        let frame=self.p.structure==3;
        let field=!frame || mode!=2;
        let split=(frame && field) || (!frame && mode==2);
        let step=if field {2} else {1};
        let mut pixels=[0;256];
        for (part,mv) in vectors.into_iter().enumerate() {
            if (part>=2 && mode!=3) || (part%2!=0 && !split) { continue; }
            let parity=if frame {part%2} else {self.p.structure-1};
            let local=self.second && self.p.kind==2 && mv.parity!=parity;
            if !local && self.second && self.p.kind==2 && self.random_access {
                return Err(invalid("prediction outside initial I field"));
            }
            for c in 0..3 {
                let w=if c==0 {16} else {8};
                let height=if c!=0 && self.s.chroma==1 {8} else {16};
                let h=if split {height/2} else {height};
                let stride=self.s.width.div_ceil(16)*w;
                let x=self.x*w;
                let y=if frame {self.y*h} else {self.y*height+part%2*h};
                let xy=[mv.xy[0]/(16/w as i32),mv.xy[1]/(16/height as i32)];
                let region=Region { x,y,w,h,stride:stride*step,width:stride };
                if !local {
                    let Some(src)=self.refs[dir] else {
                        self.is_lacking=true;
                        return Err(invalid(&format!("missing reference {dir} at MB {},{}",self.x,self.y)));
                    };
                    let start=(y*step+parity-self.origin*height)*stride+x;
                    region.predict(&src.planes[c][mv.parity*stride..],xy,
                        &mut self.dst[c][start..],step*stride,average || part>=2)?;
                    continue;
                }
                // A field can read from the opposite parity of this very
                // frame. Keep a separate block for this overlapping case.
                region.read(&self.dst[c][mv.parity*stride..],xy,&mut pixels)?;
                for j in 0..h {
                    let start=((y+j)*step+parity-self.origin*height)*stride+x;
                    let row=&mut self.dst[c][start..start+w];
                    for (d,&v) in row.iter_mut().zip(&pixels[j*w..]) {
                        *d=if average || part>=2 { (u16::from(*d)+u16::from(v)).div_ceil(2) as u8 } else {v};
                    }
                }
            }
        }
        Ok(())
    }

    fn implicit(&mut self) -> R<()> {
        let frame=self.p.structure==3;
        if self.p.kind==2 {
            self.pred=Predictors::default();
            self.dirs=8;
        } else if self.p.kind!=3 || self.dirs==0 {
            return Err(invalid(&format!("invalid skip at MB {},{}",self.x,self.y)));
        }
        for dir in 0..2 {
            if self.dirs&(8>>dir)==0 { continue; }
            let mv=Motion { xy:self.pred[dir][0],parity:if frame {0} else {self.p.structure-1} };
            self.predict(dir,if frame {2} else {1},[mv;4],dir==1 && self.dirs==12)?;
        }
        self.dc=[128<<self.p.precision;3];
        Ok(())
    }

    fn macroblock(&mut self, b: &mut Bits) -> R<()> {
        let p=self.p;
        let frame=p.structure==3;
        let flags=b.flags(p.kind)?;
        let intra=flags&1!=0;
        self.dirs=flags&12;
        let mode=if self.dirs!=0 && !p.frame_only { b.get(2)? } else if frame {2} else {1};
        if mode==0 { return Err(invalid("motion type zero")); }
        let field_dct=frame && !p.frame_only && flags&3!=0 && b.bit()?;
        if flags&16!=0 { self.scale=b.quant(p.nonlinear)?; }
        if intra {
            if p.conceal {
                b.vectors(p,&mut self.pred[0],0,mode)?;
                b.expect(1,1)?;
            } else { self.pred=Predictors::default(); }
        } else if self.dirs==0 {
            self.implicit()?;
        } else {
            self.dc=[128<<p.precision;3];
            for dir in 0..2 {
                if self.dirs&(8>>dir)==0 { continue; }
                let mv=b.vectors(p,&mut self.pred[dir],dir,mode)?;
                self.predict(dir,mode,mv,dir==1 && self.dirs==12)?;
            }
        }
        let count=if self.s.chroma==1 {6} else {8};
        let mask=if flags&2!=0 {
            let high=b.pattern()? as usize;
            (high<<(count-6))|b.get(count-6)?
        } else {0};
        for i in 0..count {
            if !intra && mask&(1<<(count-1-i))==0 { continue; }
            let c=if i<4 {0} else {1+i%2};
            let data=b.block(self.s,p,&mut self.dc,c,intra,self.scale)?;
            let w=if c==0 {16} else {8};
            let h=if c!=0 && self.s.chroma==1 {8} else {16};
            let stride=self.s.width.div_ceil(16)*w;
            let x=self.x*w+if c==0 {i%2*8} else {0};
            let split=field_dct && h==16;
            let step=if !frame || split {2} else {1};
            let y=(self.y-self.origin)*h*if frame {1} else {2}
                +if frame {0} else {p.structure-1}
                +(i/2%2)*if split {1} else {8*step};
            for j in 0..8 {
                let k=(y+j*step)*stride+x;
                for (d,v) in self.dst[c][k..k+8].iter_mut().zip(&data[8*j..]) {
                    let base=if intra {0} else {i32::from(*d)};
                    // Inverse samples are in -256..=255 (§7.5).
                    *d=base.wrapping_add(*v).clamp(0,255) as u8;
                }
            }
        }
        Ok(())
    }

    fn parse(&mut self, data: &[u8], next: &mut usize) -> R<()> {
        let mut b=Bits { data,pos:0 };
        self.scale=b.quant(self.p.nonlinear)?;
        while b.bit()? { b.get(8)?; }
        let cols=self.s.width.div_ceil(16);
        let mut first=true;
        loop {
            let mut x=self.x;
            loop {
                let inc=b.address()? as usize;
                x+=inc-1;
                if x>=cols { return Err(invalid("macroblock address past row end")); }
                if inc!=34 { break; }
            }
            if first {
                if *next!=self.y*cols+x { return Err(invalid(&format!("expected MB {}, found {},{}",*next,x,self.y))); }
                first=false;
                self.x=x;
            }
            while self.x<x {
                self.implicit()?;
                self.x+=1;
            }
            self.macroblock(&mut b)?;
            self.x+=1;
            if b.end() { break; }
        }
        *next=self.y*cols+self.x;
        Ok(())
    }
}

pub(super) fn extension<'a>(data: &mut &'a [u8]) -> R<&'a [u8]> {
    let (code,body)=unit(data)?;
    if code!=0xb5 { return Err(invalid(&format!("expected extension, got {code:02x}"))); }
    Ok(body)
}

// H.262 §6.1.2 confines each slice to one row. When there is
// exactly one slice per row, each worker owns disjoint plane slices.
// A second field can refer back into the destination, so field pairs
// and pictures with split rows use the general slice reader.
fn parallel_rows(data: &mut &[u8], s: &Sequence, p: Picture, dst: &mut Frame, refs: [Option<&Frame>;2]) -> R<bool> {
    let workers=std::thread::available_parallelism().map_or(1,|n| n.get().min(4));
    if workers<2 { return Ok(false); }
    let cols=s.width.div_ceil(16);
    let mut rest=*data;
    let mut bodies=Vec::with_capacity(s.rows());
    for i in 1..=s.rows() {
        let Ok((code,body))=unit(&mut rest) else { return Ok(false); };
        if usize::from(code)!=i { return Ok(false); }
        bodies.push(body);
    }
    if !rest.is_empty() && !matches!(unit(&mut &*rest),Ok((0 | 0xb0..=0xff,_))) { return Ok(false); }
    let [luma,cb,cr]=&mut dst.planes;
    let chroma=cols*if s.chroma==1 {64} else {128};
    let jobs=std::sync::Mutex::new(bodies.into_iter().enumerate()
        .zip(luma.chunks_exact_mut(cols*256))
        .zip(cb.chunks_exact_mut(chroma))
        .zip(cr.chunks_exact_mut(chroma)));
    let work=|| -> R<bool> {
        loop {
            // Release the lock before reading any macroblocks.
            let job=jobs.lock().map_err(|_| invalid("row queue unavailable"))?.next();
            let Some(((((y,body),a),b),c))=job else { return Ok(true); };
            let mut next=y*cols;
            let mut slice=Slice { s,p,refs,second:false,random_access:false,origin:y,
                dst:[a,b,c],x:0,y,pred:Predictors::default(),dc:[128<<p.precision;3],
                dirs:0,scale:0,is_lacking:false };
            // Replay an incomplete row in stream order to preserve the
            // earliest error, including missing references in an open GOP.
            if slice.parse(body,&mut next).is_err() || next!=(y+1)*cols { return Ok(false); }
        }
    };
    let complete=std::thread::scope(|scope| {
        let mut handles=Vec::new();
        for _ in 1..workers {
            if let Ok(job)=std::thread::Builder::new().spawn_scoped(scope,work) { handles.push(job); }
        }
        let mut results=vec![work()];
        for h in handles {
            results.push(h.join().unwrap_or_else(|_| Err(invalid("MPEG-2 row worker failed"))));
        }
        results.into_iter().try_fold(true,|ok,result| result.map(|done| ok && done))
    })?;
    if complete { *data=rest; }
    Ok(complete)
}

/// `false` if it refers to a picture that is not there, and `may_lack` allows that.
fn reconstruct(data: &mut &[u8], s: &mut Sequence, p: Picture, dst: &mut Frame,
               refs: [Option<&Frame>;2], second: bool, may_lack: bool) -> R<bool> {
    let rows=s.rows()/if p.structure==3 {1} else {2};
    let mut next=0;
    while !data.is_empty() {
        let mut rest=*data;
        let (code,body)=unit(&mut rest)?;
        match code {
            1..=0xaf => {
                if next==0 && p.structure==3 && s.width*s.height>=256*1024 &&
                    parallel_rows(data,s,p,dst,refs)? { return Ok(true); }
                let y=usize::from(code-1);
                if y>=rows { return Err(invalid(&format!("slice row {y} exceeds {rows} rows"))); }
                let mut slice=Slice { s,p,refs,second,random_access:dst.random_access,origin:0,
                    dst:dst.planes.each_mut().map(Vec::as_mut_slice),x:0,y,pred:Predictors::default(),
                    dc:[128<<p.precision;3],dirs:0,scale:0,is_lacking:false };
                match slice.parse(body,&mut next) {
                    Err(_) if slice.is_lacking && may_lack => return Ok(false),
                    result => result?,
                }
            }
            0xb5 if next==0 => {
                let mut b=Bits { data:body,pos:0 };
                match b.get(4)? {
                    3 => s.matrices(&mut b,true)?,
                    9 | 10 => return Err(feature("scalable video")),
                    // Display offsets and copyrights do not affect reconstructed samples, and
                    // what is reserved is to be passed over (§6.3.1).
                    _ => (),
                }
            }
            0xb2 if next==0 => (),
            _ => break,
        }
        *data=rest;
    }
    let count=rows*s.width.div_ceil(16);
    if next!=count { return Err(invalid(&format!("picture {} ends after {next} of {count} MBs",p.temporal))); }
    Ok(true)
}

/// What a part of the stream is.
enum Part {
    /// A picture, and whether others can refer to it.
    Picture(Arc<Frame>,bool),
    /// A picture whose references are not in the stream.
    Missing,
    End,
    Header,
}

/// Decodes the pictures of a stream one after the other, in the order of the stream.
#[derive(Default)]
pub struct Decoder {
    sequence: Option<Sequence>,
    past: Option<Arc<Frame>>,
    future: Option<Arc<Frame>>,
    /// The header of a group stands in front of the next picture: whether its first B pictures
    /// refer to nothing in front of it, and whether that is missing.
    group: (bool,bool),
    is_closed: bool,
    index: u32,
}

impl Decoder {
    pub fn new() -> Self { Self::default() }

    /// The picture in an access unit. `None` if it refers to pictures in front of the one
    /// with which the stream begins, or if there are only headers.
    pub fn decode(&mut self, mut data: &[u8]) -> R<Option<Arc<Frame>>> {
        let mut found=None;
        let mut count=0;
        while !data.is_empty() {
            match self.part(&mut data)? {
                Part::Picture(frame,_) => {
                    found=Some(frame);
                    count+=1;
                }
                Part::Missing => count+=1,
                Part::End | Part::Header => {}
            }
            if count>1 { return Err(feature("several pictures in one access unit")); }
            // The zeros behind a picture belong to it.
            if data.iter().all(|&byte| byte==0) { break; }
        }
        Ok(found)
    }

    fn part(&mut self, data: &mut &[u8]) -> R<Part> {
        let (code,body)=unit(data)?;
        match code {
            0xb3 => {
                let s=Sequence::read(body,data)?;
                let form=|s: &Sequence| (s.width,s.height,s.chroma,s.progressive);
                let has_ended=self.sequence.as_ref().is_some_and(|old| form(old)!=form(&s));
                if has_ended {
                    // Another sequence, also if the code for the end of the last one is not
                    // there: movies that were put together do not have it.
                    *self=Self { index:self.index,..Self::default() };
                }
                self.sequence=Some(s);
                if has_ended { return Ok(Part::End); }
            }
            0xb7 => {
                *self=Self { index:self.index,..Self::default() };
                return Ok(Part::End);
            }
            0xb8 if self.sequence.is_some() => {
                let mut b=Bits { data:body,pos:0 };
                b.get(12)?;
                b.expect(1,1)?;
                b.get(12)?;
                self.group=(b.bit()?,b.bit()?);
                b.padding()?;
            }
            0xb2 if self.sequence.is_some() => (),
            0 => return self.picture(body,data),
            0xb5 => return Err(invalid("extension without a header in front of it")),
            _ => return Err(invalid(&format!("unexpected start code {code:02x}"))),
        }
        Ok(Part::Header)
    }

    fn picture(&mut self, body: &[u8], data: &mut &[u8]) -> R<Part> {
        let Self { sequence,past,future,group,is_closed,index }=self;
        let s=sequence.as_mut().ok_or_else(|| invalid("picture before sequence header"))?;
        let p=Picture::read(body,extension(data)?,s)?;
        if p.kind==1 {
            let (closed,broken)=std::mem::take(group);
            *is_closed=closed;
            // What stands in front of it does not count for the B pictures behind it.
            if closed || broken { *future=None; }
        }
        // A B picture in front of which the stream has been cut can do without the picture that
        // is not there. In a closed group all of them have to.
        let may_lack=future.is_none() || !*is_closed;
        let mut is_missing=false;
        let mut dst=Frame::new(s,p,*index);
        let refs=if p.kind==3 { [past.as_deref(),future.as_deref()] } else { [future.as_deref(),None] };
        let mut part=|p: Picture, data: &mut &[u8], s: &mut Sequence, second: bool| {
            is_missing=is_missing || !reconstruct(data,s,p,&mut dst,refs,second,may_lack)?;
            if is_missing { pass(data,s)?; }
            R::Ok(())
        };
        part(p,data,s,false)?;
        if p.structure!=3 {
            let (code,body)=if data.is_empty() { (1,*data) } else { unit(data)? };
            if code!=0 { return Err(invalid("missing second field")); }
            let q=Picture::read(body,extension(data)?,s)?;
            if p.structure+q.structure!=3 || p.temporal!=q.temporal ||
                !(p.kind==q.kind || (p.kind==1 && q.kind==2)) {
                return Err(invalid("inconsistent second field"));
            }
            part(q,data,s,true)?;
        }
        if is_missing { return Ok(Part::Missing); }
        *index=index.checked_add(1).ok_or_else(|| feature("too many frames"))?;
        let frame=Arc::new(dst);
        if p.kind!=3 {
            *past=future.replace(frame.clone());
            if p.kind==2 { *is_closed=false; }
        }
        Ok(Part::Picture(frame,p.kind!=3))
    }
}

/// Goes past what belongs to a picture. Its matrices hold for the next ones too (§6.3.11).
fn pass(data: &mut &[u8], s: &mut Sequence) -> R<()> {
    while !data.is_empty() {
        let mut rest=*data;
        match unit(&mut rest)? {
            (0xb5,body) if body.first().is_some_and(|x| x>>4==3) => s.matrices(&mut Bits { data:body,pos:4 },true)?,
            (1..=0xaf | 0xb2 | 0xb5,_) => (),
            _ => break,
        }
        *data=rest;
    }
    Ok(())
}

/// Decode a complete elementary stream. Emit each reconstructed frame once, in the order in
/// which they are shown, leaving field repetition to the caller.
pub fn decode(mut data: &[u8], mut output: impl FnMut(Frame) -> R<()>) -> R<()> {
    let mut decoder=Decoder::new();
    let mut waiting: Option<Arc<Frame>>=None;
    while !data.is_empty() {
        match decoder.part(&mut data)? {
            Part::Picture(frame,false) => output(frame.display())?,
            Part::Picture(frame,true) => if let Some(f)=waiting.replace(frame) { output(f.display())?; },
            Part::Missing => return Err(invalid("missing reference in front of the first I picture")),
            Part::End => if let Some(f)=waiting.take() { output(f.display())?; },
            Part::Header => {}
        }
    }
    if let Some(f)=waiting { output(f.display())?; }
    if decoder.index==0 { return Err(invalid("no pictures")); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit with this code and these fields, each with its number of bits, filled up with zeros.
    fn made(code: u8, fields: &[(u32,usize)]) -> Vec<u8> {
        let bits: String=fields.iter().map(|&(value,width)| format!("{value:0width$b}")).collect();
        let bytes=bits.as_bytes().chunks(8).map(|byte| {
            let byte=std::str::from_utf8(byte).unwrap();
            u8::from_str_radix(&format!("{byte:0<8}"),2).unwrap()
        });
        [0,0,1,code].into_iter().chain(bytes).collect()
    }

    fn sequence(width: u32, height: u32, progressive: u32) -> Vec<u8> {
        let header=made(0xb3,&[(width,12),(height,12),(1,4),(5,4),(1000,18),(1,1),(10,10),(0,3)]);
        [header,made(0xb5,&[(1,4),(0x48,8),(progressive,1),(1,2),(0,16),(1,1),(0,16)])].concat()
    }

    /// The headers of a picture of this kind, a frame (3) or a field (1 and 2).
    fn picture(kind: u32, structure: u32) -> Vec<u8> {
        let vectors: &[(u32,usize)]=if kind==3 { &[(7,4),(7,4)] } else { &[] };
        let header=made(0,&[&[(0,10),(kind,3),(0xffff,16)],vectors,&[(0,1)]].concat());
        let f=if kind==3 { 0x1111 } else { 0xffff };
        let is_frame=u32::from(structure==3);
        let fields=[(8,4),(f,16),(0,2),(structure,2),(0,1),(is_frame,1),(0,5),(is_frame,1),(is_frame,1),(0,1)];
        [header,made(0xb5,&fields)].concat()
    }

    /// An I picture of so many macroblocks side by side. Each block of luma has one coefficient
    /// beside the mean.
    fn inner(count: usize) -> Vec<u8> {
        let block=[(0b100,3),(0b110,3),(0b10,2)];
        let macroblock=[&[(1,1),(1,1)],&block[..],&block,&block,&block,&[(0b0010,4),(0b0010,4)]].concat();
        [picture(1,3),made(1,&[&[(8,5),(0,1)][..],&macroblock.repeat(count)].concat())].concat()
    }

    /// The macroblocks of a B picture that repeat the picture in front of it.
    fn repeated(count: usize, is_field: bool) -> Vec<u8> {
        let field: &[(u32,usize)]=if is_field { &[(1,2),(0,1)] } else { &[] };
        let macroblock=[&[(1,1),(0b0010,4)],field,&[(1,1),(1,1)]].concat();
        made(1,&[&[(8,5),(0,1)][..],&macroblock.repeat(count)].concat())
    }

    #[test]
    fn rows_keep_their_own_predictors_and_raster_errors() {
        // The same residual in every block. Vary the quantizer each
        // row and compare to decoding that row as a picture by itself.
        let cols=33;
        let width=cols*16-2;
        let mut stream=[sequence(width as u32,512,1),picture(1,3)].concat();
        let mut expected: [Vec<u8>;3]=std::array::from_fn(|_| Vec::new());
        let sample=inner(cols);
        let start=picture(1,3).len();
        let mut bad=Vec::new();
        for i in 0..32 {
            let mut row=sample[start..].to_vec();
            row[4]=(row[4]&7)|(((i%31)+1)<<3);
            let single=[sequence(width as u32,16,1),picture(1,3),row.clone()].concat();
            decode(&single,|frame| {
                for (all,plane) in expected.iter_mut().zip(frame.planes) { all.extend(plane); }
                Ok(())
            }).unwrap();
            row[3]=i+1;
            if i==3 || i==19 { bad.push(stream.len()+4); }
            stream.extend(row);
        }
        let mut displayed=0;
        decode(&stream,|frame| {
            displayed+=1;
            assert_eq!(frame.planes,expected);
            Ok(())
        }).unwrap();
        assert_eq!(displayed,1);
        // A bad address comes before a later zero quantizer. Failure
        // order must not depend on which worker reaches its row first.
        stream[bad[0]]&=!2;
        stream[bad[1]]&=7;
        let e=decode(&stream,|_| Ok(())).unwrap_err();
        assert!(e.message.contains("expected MB 99"),"{}",e.message);
    }

    #[test]
    fn nothing_refers_to_a_picture_of_another_size() {
        let second=[sequence(32,16,1),inner(2)].concat();
        let between=[picture(3,3),repeated(2,false)].concat();
        let mut decoder=Decoder::new();
        assert!(decoder.decode(&[sequence(32,16,1),inner(2)].concat()).unwrap().is_some());
        assert!(decoder.decode(&second).unwrap().is_some());
        assert!(decoder.decode(&between).unwrap().is_some());
        let mut decoder=Decoder::new();
        assert!(decoder.decode(&[sequence(16,16,1),inner(1)].concat()).unwrap().is_some());
        assert!(decoder.decode(&second).unwrap().is_some());
        assert!(decoder.decode(&between).unwrap().is_none());
    }

    /// The first B pictures have lost the picture in front of them. What their fields say about
    /// the matrices holds for the next pictures all the same.
    #[test]
    fn matrices_last_even_if_their_picture_is_missing() {
        let weights=|first: &[(u32,usize)]| made(0xb5,&[&[(3,4)],first,&[(0,3)]].concat());
        let new=weights(&[&[(1,1),(8,8)][..],&[(99,8);63]].concat());
        let last=|matrices: [&[u8];2]| {
            let mut decoder=Decoder::new();
            let row=inner(1)[picture(1,3).len()..].to_vec();
            let mut next=row.clone();
            next[3]=2;
            let whole=[picture(1,3),row,next].concat();
            assert!(decoder.decode(&[sequence(16,32,0),whole.clone()].concat()).unwrap().is_some());
            let fields=[picture(3,1),matrices[0].to_vec(),repeated(1,true),picture(3,2),matrices[1].to_vec(),repeated(1,true)];
            assert!(decoder.decode(&fields.concat()).unwrap().is_none());
            decoder.decode(&whole).unwrap().unwrap().cropped::<u8>()
        };
        let [plain,first,second]=[last([&[],&[]]),last([&new,&[]]),last([&[],&new])];
        assert!(plain!=first && first==second);
    }

    #[test]
    fn an_access_unit_has_one_picture() {
        let twice=[sequence(16,16,1),inner(1),inner(1)].concat();
        assert_eq!(Decoder::new().decode(&twice).err().unwrap().code,"unsupported_format");
    }
}
