//! Slice reconstruction and picture reordering.
use super::{Bits,R,Sequence,invalid,feature,unit,syntax::Picture,block::{I,P,B},
            tables::{ADDRESS,PATTERN},motion::{Motion,Predictors,Region}};

pub struct Frame {
    pub source_index: u32,
    pub random_access: bool,
    pub width: usize,
    pub height: usize,
    pub chroma: usize,
    pub top_field_first: bool,
    pub repeat_first_field: bool,
    pub progressive: bool,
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
            planes:[vec![0;size],vec![0;uv],vec![0;uv]] }
    }

    fn display(&self) -> Self {
        let planes=std::array::from_fn(|c| {
            let w=self.width.div_ceil(if c==0 {1} else {2});
            let h=self.height.div_ceil(if c!=0 && self.chroma==1 {2} else {1});
            let stride=self.width.div_ceil(16)*if c==0 {16} else {8};
            let mut v=Vec::with_capacity(w*h);
            for row in self.planes[c].chunks_exact(stride).take(h) { v.extend_from_slice(&row[..w]); }
            v
        });
        Self { planes,..*self }
    }
}

struct Slice<'a> {
    s: &'a Sequence,
    p: Picture,
    refs: [Option<&'a Frame>;2],
    second: bool,
    dst: &'a mut Frame,
    x: usize,
    y: usize,
    pred: Predictors,
    dc: [i32;3],
    dirs: i16,
    scale: i32,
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
            if !local && self.second && self.p.kind==2 && self.dst.random_access {
                return Err(invalid("prediction outside initial I field"));
            }
            for c in 0..3 {
                let w=if c==0 {16} else {8};
                let height=if c!=0 && self.s.chroma==1 {8} else {16};
                let h=if split {height/2} else {height};
                let stride=self.s.width.div_ceil(16)*w;
                let x=self.x*w;
                let y=if frame {self.y*h} else {self.y*height+part%2*h};
                let src=if local { &*self.dst } else {
                    self.refs[dir].ok_or_else(|| invalid(&format!("missing reference {dir} at MB {},{}",self.x,self.y)))?
                };
                let xy=[mv.xy[0]/(16/w as i32),mv.xy[1]/(16/height as i32)];
                let region=Region { x,y,w,h,stride:stride*step,width:stride };
                region.read(&src.planes[c][mv.parity*stride..],xy,&mut pixels)?;
                for j in 0..h {
                    let start=((y+j)*step+parity)*stride+x;
                    let row=&mut self.dst.planes[c][start..start+w];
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
        let flags=b.code([I,P,B][p.kind-1])?;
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
            let high=b.code(PATTERN)? as usize;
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
            let y=self.y*h*if frame {1} else {2}
                +if frame {0} else {p.structure-1}
                +(i/2%2)*if split {1} else {8*step};
            for j in 0..8 {
                let k=(y+j*step)*stride+x;
                for (d,v) in self.dst.planes[c][k..k+8].iter_mut().zip(&data[8*j..]) {
                    let base=if intra {0} else {i32::from(*d)};
                    *d=(base+v).clamp(0,255) as u8;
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
                let inc=b.code(ADDRESS)? as usize;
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

fn extension<'a>(data: &mut &'a [u8]) -> R<&'a [u8]> {
    let (code,body)=unit(data)?;
    if code!=0xb5 { return Err(invalid(&format!("expected extension, got {code:02x}"))); }
    Ok(body)
}

fn reconstruct(data: &mut &[u8], s: &mut Sequence, p: Picture, dst: &mut Frame,
               refs: [Option<&Frame>;2], second: bool) -> R<()> {
    let rows=s.rows()/if p.structure==3 {1} else {2};
    let mut next=0;
    while !data.is_empty() {
        let mut rest=*data;
        let (code,body)=unit(&mut rest)?;
        match code {
            1..=0xaf => {
                let y=usize::from(code-1);
                if y>=rows { return Err(invalid(&format!("slice row {y} exceeds {rows} rows"))); }
                let mut slice=Slice { s,p,refs,second,dst,x:0,y,pred:Predictors::default(),
                    dc:[128<<p.precision;3],dirs:0,scale:0 };
                slice.parse(body,&mut next)?;
            }
            0xb5 if next==0 => {
                let mut b=Bits { data:body,pos:0 };
                match b.get(4)? {
                    3 => s.matrices(&mut b,true)?,
                    7 => (), // Display offsets do not affect reconstructed samples.
                    id => return Err(feature(&format!("picture extension {id}"))),
                }
            }
            0xb2 if next==0 => (),
            _ => break,
        }
        *data=rest;
    }
    let count=rows*s.width.div_ceil(16);
    if next!=count { return Err(invalid(&format!("picture {} ends after {next} of {count} MBs",p.temporal))); }
    Ok(())
}

/// Decode a complete elementary stream. Emit each reconstructed frame once,
/// leaving field repetition to the caller.
pub fn decode(mut data: &[u8], mut output: impl FnMut(Frame) -> R<()>) -> R<()> {
    let mut seq: Option<Sequence>=None;
    let (mut past,mut future)=(None,None::<Frame>);
    let mut index=0u32;
    let mut closed=false;
    while !data.is_empty() {
        let (code,body)=unit(&mut data)?;
        match code {
            0xb3 => {
                let s=Sequence::parse(body,extension(&mut data)?)?;
                if let Some(old)=&seq {
                    if (old.width,old.height,old.chroma,old.progressive)!=(s.width,s.height,s.chroma,s.progressive) {
                        return Err(invalid("sequence geometry changed before sequence end"));
                    }
                }
                seq=Some(s);
            }
            0xb7 => {
                if let Some(f)=future.take() { output(f.display())?; }
                past=None;
                seq=None;
            }
            0xb8 if seq.is_some() => {
                let mut b=Bits { data:body,pos:0 };
                b.get(12)?;
                b.expect(1,1)?;
                b.get(12)?;
                closed=b.bit()? | b.bit()?;
                b.padding()?;
            }
            0xb2 if seq.is_some() => (),
            0xb5 if seq.is_some() && body.first().is_some_and(|x| x>>4==2) => (),
            0xb5 => return Err(feature("sequence extension outside supported set")),
            0 => {
                let s=seq.as_mut().ok_or_else(|| invalid("picture before sequence header"))?;
                let p=Picture::read(body,extension(&mut data)?,s)?;
                let mut dst=Frame::new(s,p,index);
                let refs=if p.kind==3 { [past.as_ref(),future.as_ref()] } else { [future.as_ref(),None] };
                reconstruct(&mut data,s,p,&mut dst,refs,false)?;
                if p.structure!=3 {
                    let (code,body)=unit(&mut data)?;
                    if code!=0 { return Err(invalid("missing second field")); }
                    let q=Picture::read(body,extension(&mut data)?,s)?;
                    if p.structure+q.structure!=3 || p.temporal!=q.temporal ||
                        !(p.kind==q.kind || (p.kind==1 && q.kind==2)) {
                        return Err(invalid("inconsistent second field"));
                    }
                    reconstruct(&mut data,s,q,&mut dst,refs,true)?;
                }
                index=index.checked_add(1).ok_or_else(|| feature("too many frames"))?;
                if p.kind==3 {
                    output(dst.display())?;
                } else {
                    past=future.replace(dst);
                    if let Some(f)=&past { output(f.display())?; }
                    if closed { past=None; closed=false; }
                }
            }
            _ => return Err(invalid(&format!("unexpected start code {code:02x}"))),
        }
    }
    if let Some(f)=future { output(f.display())?; }
    if index==0 { return Err(invalid("no pictures")); }
    Ok(())
}
