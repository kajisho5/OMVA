//! Xiph.Org Theora specification, 2017-06-03.
//! https://www.theora.org/doc/Theora.pdf
use crate::{PErr,R};

mod headers;
mod frame;
mod recon;
pub use headers::{laced,unlaced,Comments,Info};
use headers::Setup;

fn invalid(message:&str) -> PErr {
    PErr::new("corrupt_file","invalid_bitstream",message)
}

fn unsupported(message:&str) -> PErr {
    crate::unsupported("unsupported_format",message)
}

struct Bits<'a> {
    data:&'a [u8],
    pos:usize,
}

impl<'a> Bits<'a> {
    fn new(data:&'a [u8]) -> Self { Self {data,pos:0} }

    fn read(&mut self,n:usize) -> R<u32> {
        if n>32 || self.pos.saturating_add(n)>self.data.len().saturating_mul(8) {
            return Err(invalid(&format!("Theora packet needs {n} bits at bit {}",self.pos)));
        }
        let mut v=0;
        let mut left=n;
        while left!=0 {
            let avail=8-self.pos%8;
            let take=left.min(avail);
            let bits=self.data[self.pos/8]>>(avail-take);
            v=(v<<take)|u32::from(bits&(255u8>>(8-take)));
            self.pos+=take;
            left-=take;
        }
        Ok(v)
    }
}

impl Info {
    // Coded plane dimensions, including padding.
    fn dims(&self,p:usize) -> (usize,usize) {
        (self.width>>usize::from(p!=0 && self.pf!=3),
         self.height>>usize::from(p!=0 && self.pf==0))
    }
}

// Raster order within each plane, starting at the bottom left.
// COEFFS is in zigzag order. qi is the actual quantizer index.
#[derive(Clone)]
struct Block {
    coded:bool,
    mode:u8,
    mv:[i32;2],
    qi:usize,
    coeffs:[i16;64],
    ncoeffs:u8,
}

impl Default for Block {
    fn default() -> Self {
        Self {coded:false,mode:0,mv:[0;2],qi:0,coeffs:[0;64],ncoeffs:0}
    }
}

struct Frame {
    intra:bool,
    qi:usize,
    planes:[Vec<Block>;3],
}

type Planes=[Vec<u8>;3];

pub mod ogg;
use std::sync::Arc;

impl Info {
    /// Origin and extent within a coded plane, measured from the lower
    /// left. With an odd origin an even extent may touch an extra sample
    /// on the far edge (§4.4.4, Figure 4.7).
    pub fn region(&self,p:usize) -> Option<[usize;4]> {
        if p>2 { return None; }
        let sx=if p!=0 && self.pf!=3 {2} else {1};
        let sy=if p!=0 && self.pf==0 {2} else {1};
        let x=self.pic_x/sx;
        let y=self.pic_y/sy;
        Some([x,y,(self.pic_x+self.pic_width).div_ceil(sx)-x,
                  (self.pic_y+self.pic_height).div_ceil(sy)-y])
    }
}

pub struct Picture<'a> {
    pub info:&'a Info,
    pub comments:&'a Comments,
    pub index:u64,
    pub key:bool,
    pub repeated:bool,
    pub granule:u64,
    pixels:&'a Planes,
}

impl Picture<'_> {
    /// Top to bottom, without stride padding. Plane numbers 0,1,2
    /// select Y, Cb and Cr. References always keep the full coded area.
    pub fn rows(&self,p:usize,crop:bool) -> R<impl Iterator<Item=&[u8]>> {
        let region=self.info.region(p).ok_or_else(||invalid("invalid Theora plane number"))?;
        let (stride,h)=self.info.dims(p);
        let [x,y,w,h]=if crop {region} else {[0,0,stride,h]};
        let data=&self.pixels[p][y*stride..(y+h)*stride];
        Ok(data.chunks_exact(stride).rev().map(move |row|&row[x..x+w]))
    }
}

/// Packet decoder. A failed packet leaves both reference pictures,
/// the presentation counter and the keyframe position unchanged.
pub struct Decoder {
    info:Info,
    comments:Comments,
    setup:Setup,
    previous:Option<Arc<Planes>>,
    golden:Option<Arc<Planes>>,
    index:u64,
    key_index:u64,
}

impl Decoder {
    pub fn new(id:&[u8],comments:&[u8],setup:&[u8]) -> R<Self> {
        let (info,comments,setup)=headers::parse(id,comments,setup)?;
        let decoder=Self {info,comments,setup,previous:None,golden:None,index:0,key_index:0};
        if decoder.samples()>32<<20 {
            return Err(unsupported("Theora frame exceeds 32 Mi coded samples across planes"));
        }
        Ok(decoder)
    }

    /// What the first header says.
    pub fn info(&self) -> &Info { &self.info }

    fn samples(&self) -> u64 {
        (0..3).map(|p|{
            let (w,h)=self.info.dims(p);
            w as u64*h as u64
        }).sum()
    }

    pub fn decode(&mut self,packet:&[u8]) -> R<Picture<'_>> {
        if self.previous.is_none() && packet.first().is_none_or(|&v|v&0xc0!=0) {
            return Err(invalid("first Theora data packet must be an intra frame"));
        }
        if packet.len()>64<<20 { return Err(unsupported("Theora packet exceeds 64 MiB")); }
        let index=self.index;
        let next=index.checked_add(1).ok_or_else(||unsupported("Theora frame counter overflow"))?;
        let key=packet.first().is_some_and(|v|v&0xc0==0);
        let key_index=if key {index} else {self.key_index};
        // Appendix A.2.3 changed the origin from zero to one in 3.2.1.
        let base=key_index+u64::from(self.info.version[2]!=0);
        let shift=self.info.shift;
        let offset=index-key_index;
        if offset>=1<<shift || base>(i64::MAX as u64)>>shift {
            return Err(invalid(&format!("Theora frame {index} cannot fit the declared granule shift {shift}")));
        }
        let granule=(base<<shift)|offset;
        // §7.11. An empty packet has no coded blocks and filters no
        // edges. It still consumes exactly one presentation interval.
        if !packet.is_empty() {
            let frame=frame::decode(packet,&self.info,&self.setup)?;
            let pixels=Arc::new(recon::reconstruct(&self.info,&self.setup,&frame,
                self.previous.as_deref(),self.golden.as_deref())?);
            if frame.intra { self.golden=Some(Arc::clone(&pixels)); }
            self.previous=Some(pixels);
        }
        let pixels=self.previous.as_deref().ok_or_else(||invalid("missing Theora reference"))?;
        self.index=next;
        self.key_index=key_index;
        Ok(Picture {info:&self.info,comments:&self.comments,index,key,
            repeated:packet.is_empty(),granule,pixels})
    }
}
