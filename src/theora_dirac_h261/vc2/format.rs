use super::*;

// Annex B base formats and 11.4 source enumerations.
const GEOMETRY:[(usize,usize,usize);23] = [
    (640,480,1),(176,120,9),(176,144,10),(352,240,9),(352,288,10),(704,480,9),(704,576,10),
    (720,480,4),(720,576,3),(1280,720,7),(1280,720,6),(1920,1080,4),(1920,1080,3),
    (1920,1080,7),(1920,1080,6),(2048,1080,2),(4096,2160,2),(3840,2160,7),(3840,2160,6),
    (7680,4320,7),(7680,4320,6),(1920,1080,1),(720,486,4),
];
const FPS:[(usize,usize);17] = [
    (0,0),(24000,1001),(24,1),(25,1),(30000,1001),(30,1),(50,1),(60000,1001),(60,1),
    (15000,1001),(25,2),(48,1),(48000,1001),(96,1),(100,1),(120000,1001),(120,1),
];
const ASPECT:[(usize,usize);7] = [(0,0),(1,1),(10,11),(12,11),(40,33),(16,11),(4,3)];
const RANGE:[[usize;4];9] = [
    [0;4],[0,255,128,255],[16,219,128,224],[64,876,512,896],[256,3504,2048,3584],
    [0,1023,512,1023],[0,4095,2048,4095],[4096,56064,32768,57344],[0,65535,32768,65535],
];
const COLOR:[[usize;3];8] = [[0;3],[1,1,0],[2,1,0],[0;3],[3,2,3],[4,4,0],[4,4,4],[4,4,5]];

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Format {
    pub width:usize,pub height:usize,
    /// 0 is 4:4:4, 1 is 4:2:2, 2 is 4:2:0.
    pub chroma:usize,
    pub interlaced:bool,pub fields:bool,pub top_first:bool,
    pub fps:(usize,usize),pub aspect:(usize,usize),
    /// Clean width, height, left and top offsets.
    pub clean:[usize;4],
    /// Luma offset and excursion followed by chroma offset and excursion.
    pub range:[usize;4],
    /// Primaries, matrix and transfer function.
    pub color:[usize;3],
}
impl Format {
    pub fn preset(i:usize) -> R<Self> {
        let &(width,height,fps) = GEOMETRY.get(i).ok_or_else(|| bad("VC-2 base format"))?;
        let chroma = match i {0..=6=>2,15|16=>0,_=>1};
        let range = RANGE[match i {0..=6=>1,15|16=>4,_=>3}];
        let color = COLOR[match i {1|3|5|7=>1,2|4|6|8=>2,15|16=>4,17..=20=>5,_=>0}];
        Ok(Self { width,height,chroma,interlaced:matches!(i,7|8|11|12|22),fields:false,
            top_first:!matches!(i,0|1|3|5|7|22),fps:FPS[fps],
            aspect:ASPECT[match i {1|3|5|7|22=>2,2|4|6|8=>3,_=>1}],
            clean:if matches!(i,7|8) { [704,height,8,0] } else { [width,height,0,0] },range,color })
    }
    pub fn new(width:usize,height:usize,chroma:usize,depth:u8) -> R<Self> {
        if !(1..=16).contains(&depth) { return Err(no("VC-2 requires samples in 1 to 16 bits")); }
        let max = (1usize<<depth)-1;
        let f = Self { width,height,chroma,clean:[width,height,0,0],range:[0,max,(max+1)/2,max],
            fps:(25,1),..Self::preset(0)? };
        f.validate()?;
        Ok(f)
    }
    pub fn depth(&self,c:usize) -> usize {
        let v = self.range[if c==0 {1} else {3}];
        (usize::BITS-v.leading_zeros()) as usize
    }
    pub fn dimensions(&self,c:usize) -> (usize,usize) {
        (self.width>>usize::from(c!=0 && self.chroma!=0),
            self.height>>(usize::from(self.fields)+usize::from(c!=0 && self.chroma==2)))
    }
    pub fn samples(&self) -> R<usize> {
        self.validate()?;
        let (w,h) = self.dimensions(0);
        let (cw,ch) = self.dimensions(1);
        Ok(w*h+2*cw*ch)
    }
    pub(super) fn validate(&self) -> R<()> {
        if self.width==0 || self.height==0 || self.width>32768 || self.height>32768 || self.chroma>2 ||
            (self.chroma!=0 && self.width%2!=0) ||
            self.height%(1<<(usize::from(self.fields)+usize::from(self.chroma==2)))!=0 {
            return Err(bad("invalid VC-2 frame or component dimensions"));
        }
        if self.color[0]>4 || self.color[1]>4 || self.color[2]>5 ||
            [self.fps.0,self.fps.1,self.aspect.0,self.aspect.1].iter().any(|&v| v==0 || v>u32::MAX as usize) ||
            self.range.iter().any(|&x| x>65535) || self.range[1]==0 || self.range[3]==0 ||
            self.clean.iter().any(|&x| x>u32::MAX as usize) {
            return Err(bad("invalid VC-2 rate, aspect, color or range"));
        }
        Ok(())
    }
}

fn ratio(r:&mut Input<'_>,table:&[(usize,usize)]) -> R<(usize,usize)> {
    match r.uint()? {
        0=>Ok((r.uint()?,r.uint()?)),
        i=>table.get(i).copied().ok_or_else(|| bad("unknown VC-2 ratio index")),
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Header { pub major:usize,pub minor:usize,pub profile:Profile,pub level:usize,pub format:Format }
impl Header {
    pub(super) fn parse(data:&[u8]) -> R<Self> {
        let mut r = Input::new(data);
        let major = r.uint()?;
        let minor = r.uint()?;
        let profile = match r.uint()? {
            0=>Profile::LowDelay,1=>Profile::Simple,2=>Profile::Main,3=>Profile::HighQuality,
            _=>return Err(no("unknown VC-2 profile")),
        };
        if !(1..=3).contains(&major) || major==3 && profile.core() { return Err(no("VC-2 syntax version")); }
        let level = r.uint()?;
        let mut f = Format::preset(r.uint()?)?;
        if r.flag()? { f.width = r.uint()?; f.height = r.uint()?; }
        if r.flag()? { f.chroma = r.uint()?; }
        if r.flag()? { f.interlaced = match r.uint()? { 0=>false,1=>true,_=>return Err(bad("VC-2 source sampling")) }; }
        if r.flag()? { f.fps = ratio(&mut r,&FPS)?; }
        if r.flag()? { f.aspect = ratio(&mut r,&ASPECT)?; }
        if r.flag()? { for x in &mut f.clean { *x = r.uint()?; } }
        if r.flag()? {
            let i = r.uint()?;
            if i==0 { for x in &mut f.range { *x = r.uint()?; } }
            else { f.range = *RANGE.get(i).ok_or_else(|| bad("unknown VC-2 range"))?; }
        }
        if r.flag()? {
            let i = r.uint()?;
            f.color = *COLOR.get(i).ok_or_else(|| bad("unknown VC-2 color specification"))?;
            if i==0 { for x in &mut f.color { if r.flag()? { *x = r.uint()?; } } }
        }
        f.fields = match r.uint()? {0=>false,1=>true,_=>return Err(bad("VC-2 picture mode"))};
        r.align()?;
        if r.left()!=0 { return Err(bad("extra VC-2 sequence header bytes")); }
        f.validate()?;
        Ok(Self { major,minor,profile,level,format:f })
    }

    pub(super) fn bytes(self) -> R<Vec<u8>> {
        let f = self.format;
        f.validate()?;
        let mut b = Output::default();
        for n in [self.major,self.minor,self.profile as usize,self.level,if f.top_first {2} else {0}] { b.uint(n); }
        b.bit(true);
        b.uint(f.width);
        b.uint(f.height);
        b.bit(true);
        b.uint(f.chroma);
        b.bit(true);
        b.uint(usize::from(f.interlaced));
        for (v,table) in [(f.fps,&FPS[..12]),(f.aspect,&ASPECT[..])] {
            b.bit(true);
            if let Some(k) = table.iter().position(|&x| x==v) { b.uint(k); }
            else { b.uint(0); b.uint(v.0); b.uint(v.1); }
        }
        b.bit(true);
        for x in f.clean { b.uint(x); }
        b.bit(true);
        if let Some(i) = RANGE[..5].iter().position(|&v| v==f.range) { b.uint(i); }
        else { b.uint(0); for x in f.range { b.uint(x); } }
        b.bit(true);
        b.uint(0);
        for x in f.color { b.bit(true); b.uint(x); }
        b.uint(usize::from(f.fields));
        Ok(b.data)
    }
}

impl Format {
    /// Split a full planar frame into two planar pictures in temporal order.
    pub fn split_fields(&self,frame:&[u16]) -> R<[Vec<u16>;2]> {
        let n = self.samples()?;
        if !self.fields || frame.len()!=2*n { return Err(bad("VC-2 field split dimensions")); }
        let mut pair = [Vec::with_capacity(n),Vec::with_capacity(n)];
        let mut rest = frame;
        for c in 0..3 {
            let (w,h) = self.dimensions(c);
            for y in 0..2*h {
                pair[(y%2)^usize::from(!self.top_first)].extend(&rest[..w]);
                rest = &rest[w..];
            }
        }
        Ok(pair)
    }

    pub fn weave(&self,first:&[u16],second:&[u16]) -> R<Vec<u16>> {
        let n = self.samples()?;
        if !self.fields || first.len()!=n || second.len()!=n { return Err(bad("VC-2 field pair dimensions")); }
        let mut result = Vec::with_capacity(2*n);
        let mut pair = [first,second];
        for c in 0..3 {
            let (w,h) = self.dimensions(c);
            for y in 0..2*h {
                let field = &mut pair[(y%2)^usize::from(!self.top_first)];
                result.extend(&field[..w]);
                *field = &field[w..];
            }
        }
        Ok(result)
    }
}
