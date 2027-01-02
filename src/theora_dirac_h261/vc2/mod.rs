//! VC-2 elementary streams. All four profiles carry intra pictures.
//! Samples are planar unsigned values in Y, C1, C2 order, or G, B, R
//! for an identity matrix. Each coded field is a distinct picture.
use super::{bad,no,word,R};
mod bits;
mod matrices;
mod format;
mod transform;
mod slices;
mod legacy;
mod stream;
use bits::{Input,Output};
use transform::{Plane,Quant};
pub use format::{Format,Header};
pub use transform::Transform;
pub use stream::{Encoder,Decoder};

const MAX_UNIT:usize = 1<<28;
const DEFAULT_LIMIT:usize = 1<<24;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Profile { LowDelay=0,Simple=1,Main=2,HighQuality=3 }
impl Profile {
    fn core(self) -> bool { matches!(self,Self::Simple|Self::Main) }
    fn code(self) -> u8 {
        match self { Self::LowDelay=>0xc8,Self::HighQuality=>0xe8,Self::Main=>8,Self::Simple=>0x48 }
    }
}

#[derive(Clone,Debug)]
pub struct Config {
    pub profile:Profile,pub format:Format,pub transform:Transform,
    pub quantizer:u8,pub matrix:Option<Vec<u8>>,
    pub slices:(usize,usize),pub slice_quantizers:Vec<u8>,
    /// Low Delay bytes per slice as a rational. None fits the largest slice.
    pub low_delay_bytes:Option<(usize,usize)>,
    /// High Quality component length multiplier. Zero selects it automatically.
    pub scaler:usize,pub prefix:Vec<u8>,
    /// Zero emits an unfragmented picture.
    pub fragment_slices:usize,
    /// Legacy subband grids, one pair per level including DC.
    pub codeblocks:Vec<(usize,usize)>,pub differential:bool,
    /// Limit on padded samples across all three components.
    pub max_samples:usize,
}
impl Config {
    pub fn new(profile:Profile,format:Format) -> Self {
        Self { profile,format,transform:Transform::symmetric(1,3),quantizer:0,matrix:None,
            slices:(1,1),slice_quantizers:Vec::new(),low_delay_bytes:None,scaler:0,prefix:Vec::new(),
            fragment_slices:0,codeblocks:Vec::new(),differential:false,max_samples:DEFAULT_LIMIT }
    }
    fn header(&self) -> R<Header> {
        let t = self.transform;
        t.check()?;
        self.format.validate()?;
        let extended = t.asymmetric() || self.fragment_slices>0 || self.format.color.iter().any(|&x| x>3);
        if self.profile.core() {
            if extended || self.matrix.is_some() || !self.slice_quantizers.is_empty() || !self.prefix.is_empty() ||
                self.low_delay_bytes.is_some() || self.scaler!=0 || self.slices!=(1,1) {
                return Err(bad("VC-2 core profile cannot use slice or v3 options"));
            }
            if !self.codeblocks.is_empty() && self.codeblocks.len()!=t.depth+1 {
                return Err(bad("expected a codeblock grid for each level"));
            }
            partition_budget(&self.codeblocks)?;
        } else {
            let count = cells(self.slices)?;
            if !self.codeblocks.is_empty() || self.differential || self.fragment_slices>65535 ||
                self.fragment_slices>0 && self.slices.0.max(self.slices.1)>65536 ||
                !self.slice_quantizers.is_empty() && self.slice_quantizers.len()!=count {
                return Err(bad("invalid VC-2 slice options"));
            }
            if self.profile==Profile::LowDelay {
                if self.quantizer>127 || self.slice_quantizers.iter().any(|&q| q>127) ||
                    self.scaler!=0 || !self.prefix.is_empty() { return Err(bad("invalid Low Delay options")); }
            } else if self.low_delay_bytes.is_some() || self.scaler>MAX_UNIT || self.prefix.len()>MAX_UNIT/count {
                return Err(bad("invalid High Quality options"));
            }
        }
        Ok(Header {format:self.format,profile:self.profile,level:0,minor:0,
            major:if extended {3} else if self.profile==Profile::HighQuality {2} else {1}})
    }
}

#[derive(Debug)]
pub struct Picture {
    pub number:u32,pub header:Header,pub transform:Transform,pub samples:Vec<u16>,
    pub slices:(usize,usize),pub matrix:Vec<u8>,pub quantizers:Vec<u8>,
}

fn cells((x,y):(usize,usize)) -> R<usize> {
    if x==0 || y==0 || x>(1<<19)/y { return Err(bad("invalid or excessive VC-2 partition count")); }
    Ok(x*y)
}

fn partition_budget(blocks:&[(usize,usize)]) -> R<()> {
    let mut count = 0;
    for (j,&g) in blocks.iter().enumerate() {
        count+=cells(g)?*if j==0 {1} else {3};
    }
    if count>1<<20 { return Err(no("excessive VC-2 codeblock count")); }
    Ok(())
}

struct Params {
    t:Transform,grid:(usize,usize),a:usize,b:usize,matrix:Vec<u8>,
    blocks:Vec<(usize,usize)>,differential:bool,quantizers:Vec<u8>,
}
impl Params {
    fn check(&self,h:Header) -> R<()> {
        self.t.check()?;
        if h.profile.core() {
            partition_budget(&self.blocks)?;
        } else {
            let n = cells(self.grid)?;
            if self.matrix.len()!=1+self.t.horizontal_only+3*self.t.depth { return Err(bad("VC-2 matrix length")); }
            if self.b==0 { return Err(bad("zero VC-2 length scale or denominator")); }
            if h.profile==Profile::LowDelay {
                if self.a<self.b || self.a>u32::MAX as usize || self.b>u32::MAX as usize ||
                    n as u64*self.a as u64/self.b as u64>MAX_UNIT as u64 {
                    return Err(bad("invalid Low Delay slice size"));
                }
            } else if self.a>MAX_UNIT/n || self.b>MAX_UNIT { return Err(bad("excessive VC-2 prefix or scale")); }
        }
        Ok(())
    }
    fn read(r:&mut Input<'_>,h:Header) -> R<Self> {
        let mut t = Transform::symmetric(r.uint()?,r.uint()?);
        if h.major>=3 {
            if r.flag()? { t.horizontal = r.uint()?; }
            if r.flag()? { t.horizontal_only = r.uint()?; }
        }
        t.check()?;
        let mut p = Self { t,grid:(1,1),a:0,b:1,matrix:Vec::new(),blocks:Vec::new(),
            differential:false,quantizers:Vec::new() };
        if h.profile.core() {
            if r.flag()? {
                for _ in 0..=t.depth { p.blocks.push((r.uint()?,r.uint()?)); }
                p.differential = match r.uint()? { 0=>false,1=>true,_=>return Err(bad("VC-2 codeblock mode")) };
            } else { p.blocks.resize(t.depth+1,(1,1)); }
        } else {
            p.grid = (r.uint()?,r.uint()?);
            p.a = r.uint()?;
            p.b = r.uint()?;
            if r.flag()? {
                for _ in 0..1+t.horizontal_only+3*t.depth { p.matrix.push(r.uint()?.min(255) as u8); }
            } else { p.matrix.extend(t.default_matrix()?); }
        }
        p.check(h)?;
        r.align()?;
        Ok(p)
    }
    fn write(&self,h:Header,custom:bool) -> Output {
        let mut o = Output::default();
        let t = self.t;
        o.uint(t.vertical);
        o.uint(t.depth);
        if h.major>=3 {
            o.bit(t.horizontal!=t.vertical);
            if t.horizontal!=t.vertical { o.uint(t.horizontal); }
            o.bit(t.horizontal_only!=0);
            if t.horizontal_only!=0 { o.uint(t.horizontal_only); }
        }
        if h.profile.core() {
            let partitioned = self.differential || self.blocks.iter().any(|&g| g!=(1,1));
            o.bit(partitioned);
            if partitioned {
                for &(x,y) in &self.blocks { o.uint(x); o.uint(y); }
                o.uint(usize::from(self.differential));
            }
        } else {
            for v in [self.grid.0,self.grid.1,self.a,self.b] { o.uint(v); }
            o.bit(custom);
            if custom { for &v in &self.matrix { o.uint(v as usize); } }
        }
        o.align();
        o
    }
}

#[cfg(test)]
mod tests;
