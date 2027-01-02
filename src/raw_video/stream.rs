//! YUV4MPEG2. Field dominance describes time. The spatial row order
//! in each stored plane stays top to bottom even in bottom-first frames.
use super::{R,bad,no,pixels};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Interlace { Unknown,Progressive,TopFirst,BottomFirst,Mixed }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum FieldOrder { Top,Bottom,Progressive }

/// Mixed-mode Ixyz. A repeat adds one field for interlaced presentation
/// and one complete frame for progressive presentation.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Presentation {
    pub order:FieldOrder,pub repeats:u8,pub interlaced:bool,pub field_chroma:Option<bool>,
}

impl Presentation {
    fn parse(s:&str) -> R<Self> {
        use FieldOrder::*;
        let [x,y,z] = *s.as_bytes() else { return Err(bad("expected three frame I parameters")); };
        let (order,repeats) = match x {
            b't' => (Top,0),b'T' => (Top,1),b'b' => (Bottom,0),b'B' => (Bottom,1),
            b'1'..=b'3' => (Progressive,x-b'1'),
            _ => return Err(bad("invalid Y4M presentation")),
        };
        let interlaced = match y {
            b'i' => true,b'p' => false,_ => return Err(bad("invalid Y4M temporal sampling")),
        };
        let field_chroma = match z {
            b'i' => Some(true),b'p' => Some(false),b'?' => None,_ => return Err(bad("invalid Y4M chroma sampling")),
        };
        Ok(Self { order,repeats,interlaced,field_chroma })
    }
    fn code(self) -> R<[u8;3]> {
        use FieldOrder::*;
        let x = match (self.order,self.repeats) {
            (Top,0) => b't',(Top,1) => b'T',(Bottom,0) => b'b',(Bottom,1) => b'B',
            (Progressive,n @ 0..=2) => b'1'+n,_ => return Err(bad("invalid Y4M repeat count")),
        };
        Ok([x,if self.interlaced { b'i' } else { b'p' },
            match self.field_chroma { Some(true)=>b'i',Some(false)=>b'p',None=>b'?' }])
    }
}

#[derive(Debug,PartialEq,Eq,Clone)]
pub struct Y4mHeader<'a> {
    pub width:usize,pub height:usize,
    /// The ratio 0:0 denotes an unknown frame rate or sample aspect ratio.
    pub fps:(u32,u32),pub aspect:(u32,u32),pub interlace:Interlace,
    /// The C token without its initial C, including any depth suffix.
    pub chroma:&'a str,
    /// All X tokens, with their initial X, in file order.
    pub extensions:Vec<&'a str>,
}

#[derive(Debug,PartialEq,Eq)]
pub struct Y4mFrame<'a> {
    pub presentation:Option<Presentation>,pub extensions:Vec<&'a str>,pub data:&'a [u8],
}

#[derive(Clone,Copy,Debug)]
pub struct PlaneView<'a> {
    pub width:usize,pub height:usize,pub depth:u8,pub bytes:&'a [u8],
}

impl<'a> PlaneView<'a> {
    pub fn rows(self) -> impl Iterator<Item=&'a [u8]> {
        self.bytes.chunks_exact((self.bytes.len()/self.height.max(1)).max(1))
    }
    /// Spatial parity. Apply to field-subsampled chroma only when its
    /// sampling flag indicates that chroma was sampled by field.
    pub fn field(self,bottom:bool) -> impl Iterator<Item=&'a [u8]> {
        self.rows().skip(usize::from(bottom)).step_by(2)
    }
}

pub struct Y4mReader<'a> { header:Y4mHeader<'a>,rest:&'a [u8],length:usize }

fn line<'a>(p:&mut &'a [u8]) -> R<&'a str> {
    let n = p.iter().take(65536).position(|&x| x==10).ok_or_else(|| bad("Y4M header not terminated within 64 KiB"))?;
    let s = &p[..n];
    if !s.iter().all(|x| (32..=126).contains(x)) { return Err(bad("invalid Y4M header character")); }
    *p = &p[n+1..];
    std::str::from_utf8(s).map_err(|_| bad("non-ASCII Y4M header"))
}

fn number(s:&str) -> R<u32> {
    if !s.bytes().all(|b| b.is_ascii_digit()) { return Err(bad("invalid Y4M decimal")); }
    s.parse().map_err(|_| bad("bad Y4M integer"))
}

fn pair(s:&str) -> R<(u32,u32)> {
    let (a,b) = s.split_once(':').ok_or_else(|| bad("missing Y4M ratio separator"))?;
    Ok((number(a)?,number(b)?))
}

fn extensions(out:&mut Vec<u8>,tokens:&[&str]) -> R<()> {
    for &token in tokens {
        if !token.starts_with('X') || token.len()>=65536 || !token.bytes().all(|b| b.is_ascii_graphic()) ||
            out.len()+token.len()+2>65536 { return Err(bad("invalid Y4M extension or header length")); }
        out.push(b' ');
        out.extend(token.as_bytes());
    }
    out.push(10);
    Ok(())
}

struct Sampling { x:usize,y:usize,planes:usize,depth:u8 }

impl Y4mHeader<'_> {
    fn sampling(&self) -> R<Sampling> {
        pixels(self.width,self.height)?;
        if [self.fps,self.aspect].iter().any(|&(a,b)| (a==0)!=(b==0)) {
            return Err(bad("invalid unknown Y4M ratio"));
        }
        let (name,depth) = match self.chroma {
            "420"|"420jpeg"|"420paldv"|"420mpeg2"|"411"|"422"|"444"|"444alpha"|"mono" => (self.chroma,8),
            s => {
                let (name,n) = if let Some(n) = s.strip_prefix("mono") { ("mono",n) }
                    else { s.split_once('p').ok_or_else(|| no("unknown Y4M color layout"))? };
                let depth = match n {
                    "9"=>9,"10"=>10,"12"=>12,"14"=>14,"16"=>16,
                    _ => return Err(no("unknown Y4M bit depth")),
                };
                (name,depth)
            },
        };
        let (x,y,planes) = match name {
            "mono" => (1,1,1),"444" => (1,1,3),"444alpha" => (1,1,4),
            "422" => (2,1,3),"411" => (4,1,3),
            "420"|"420jpeg"|"420paldv"|"420mpeg2" => (2,2,3),
            _ => return Err(no("unknown Y4M subsampling")),
        };
        Ok(Sampling { x,y,planes,depth })
    }

    pub fn frame_bytes(&self) -> R<usize> {
        let s = self.sampling()?;
        let c = self.width.div_ceil(s.x)*self.height.div_ceil(s.y);
        Ok((self.width*self.height+c*(s.planes-1))*if s.depth==8 { 1 } else { 2 })
    }

    pub fn planes<'a>(&self,mut data:&'a [u8]) -> R<Vec<PlaneView<'a>>> {
        if data.len()!=self.frame_bytes()? { return Err(bad("wrong Y4M data length")); }
        let s = self.sampling()?;
        let mut planes = Vec::new();
        for i in 0..s.planes {
            let (width,height) = if i==0 { (self.width,self.height) }
                else { (self.width.div_ceil(s.x),self.height.div_ceil(s.y)) };
            let (bytes,rest) = data.split_at(width*height*if s.depth==8 { 1 } else { 2 });
            data = rest;
            planes.push(PlaneView { width,height,depth:s.depth,bytes });
        }
        Ok(planes)
    }

    fn check(&self,p:Option<Presentation>) -> R<()> {
        if p.is_some()!=(self.interlace==Interlace::Mixed) { return Err(bad("Y4M mixed flag and frame I tag disagree")); }
        if p.is_some_and(|v| v.field_chroma.is_none()) && self.sampling()?.y==2 {
            return Err(bad("mixed Y4M 420 needs known chroma sampling"));
        }
        Ok(())
    }

    pub fn encode(&self) -> R<Vec<u8>> {
        use Interlace::*;
        self.sampling()?;
        let scan = match self.interlace {
            Unknown=>'?',Progressive=>'p',TopFirst=>'t',BottomFirst=>'b',Mixed=>'m',
        };
        let mut out = format!("YUV4MPEG2 W{} H{} F{}:{} I{} A{}:{} C{}",self.width,self.height,
            self.fps.0,self.fps.1,scan,self.aspect.0,self.aspect.1,self.chroma).into_bytes();
        extensions(&mut out,&self.extensions)?;
        Ok(out)
    }

    pub fn append(&self,frame:&Y4mFrame<'_>,out:&mut Vec<u8>) -> R<()> {
        if frame.data.len()!=self.frame_bytes()? { return Err(bad("wrong Y4M frame length")); }
        self.check(frame.presentation)?;
        let mut prefix = b"FRAME".to_vec();
        if let Some(p) = frame.presentation { prefix.extend(b" I"); prefix.extend(p.code()?); }
        extensions(&mut prefix,&frame.extensions)?;
        out.try_reserve(prefix.len()+frame.data.len()).map_err(|_| no("Y4M output too large"))?;
        out.extend(prefix);
        out.extend(frame.data);
        Ok(())
    }
}

impl<'a> Y4mReader<'a> {
    pub fn read(mut src:&'a [u8]) -> R<Self> {
        use Interlace::*;
        let tokens = line(&mut src)?.strip_prefix("YUV4MPEG2 ").ok_or_else(|| bad("expected YUV4MPEG2 signature"))?;
        let mut h = Y4mHeader { width:0,height:0,fps:(0,0),aspect:(0,0),interlace:Unknown,
            chroma:"420jpeg",extensions:Vec::new() };
        let mut seen = [false;128];
        for t in tokens.split_ascii_whitespace() {
            let tag = t.as_bytes()[0];
            let v = &t[1..];
            if tag!=b'X' && std::mem::replace(&mut seen[tag as usize],true) { return Err(bad("duplicate Y4M header field")); }
            match tag {
                b'W' => h.width = number(v)? as usize,
                b'H' => h.height = number(v)? as usize,
                b'F' => h.fps = pair(v)?,
                b'A' => h.aspect = pair(v)?,
                b'C' => h.chroma = v,
                b'I' => h.interlace = match v {
                    "p"=>Progressive,"t"=>TopFirst,"b"=>BottomFirst,"m"=>Mixed,"?"=>Unknown,
                    _=>return Err(bad("invalid Y4M interlacing")),
                },
                b'X' => h.extensions.push(t),
                _ => return Err(no("unknown Y4M stream field")),
            }
        }
        let length = h.frame_bytes()?;
        if src.is_empty() { return Err(bad("empty Y4M input")); }
        Ok(Self { header:h,length,rest:src })
    }

    pub fn header(&self) -> &Y4mHeader<'a> { &self.header }

    fn frame(&mut self) -> R<Y4mFrame<'a>> {
        let header = line(&mut self.rest)?;
        let tokens = if header=="FRAME" { "" } else {
            header.strip_prefix("FRAME ").ok_or_else(|| bad("invalid Y4M frame delimiter"))?
        };
        let mut presentation = None;
        let mut extensions = Vec::new();
        for t in tokens.split_ascii_whitespace() {
            match t.as_bytes()[0] {
                b'I' if presentation.is_none() => presentation = Some(Presentation::parse(&t[1..])?),
                b'X' => extensions.push(t),
                _ => return Err(bad("unexpected Y4M frame tag")),
            }
        }
        self.header.check(presentation)?;
        let (data,rest) = self.rest.split_at_checked(self.length).ok_or_else(|| bad("short Y4M frame payload"))?;
        self.rest = rest;
        Ok(Y4mFrame { presentation,extensions,data })
    }
}

impl<'a> Iterator for Y4mReader<'a> {
    type Item = R<Y4mFrame<'a>>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() { return None; }
        let result = self.frame();
        if result.is_err() { self.rest = &[]; }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_fields() {
        let header = b"YUV4MPEG2 W2 H4 F25:1 Im A0:0 C420mpeg2 Xone Xtwo\n";
        let mut input = header.to_vec();
        for tag in ["tii","bii","Tpi","Bip","1pp","2pp","3pp"] {
            input.extend(format!("FRAME I{tag} Xmeta\n").as_bytes());
            input.extend(0..12);
        }
        let reader = Y4mReader::read(&input).unwrap();
        let h = reader.header().clone();
        let mut out = h.encode().unwrap();
        for f in reader {
            let f = f.unwrap();
            let p = h.planes(f.data).unwrap();
            assert_eq!(p[0].field(true).flatten().copied().collect::<Vec<_>>(),[2,3,6,7]);
            assert_eq!(p[1].field(false).next().unwrap(),[8]);
            h.append(&f,&mut out).unwrap();
        }
        assert_eq!(input,out);
        for tag in [""," Iti?"," I1pp I1pp"," Ib"," I4pp"] {
            let mut bad = header.to_vec();
            bad.extend(format!("FRAME{tag}\n").as_bytes());
            bad.extend([0;12]);
            let mut r = Y4mReader::read(&bad).unwrap();
            assert!(r.next().unwrap().is_err());
            assert!(r.next().is_none());
        }
    }
}
