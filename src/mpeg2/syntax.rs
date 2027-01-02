//! Sequence and picture syntax (§6.2).
use super::{Bits,invalid,feature,unit,R,decode::extension,tables::{INTRA,ZIG}};
use crate::h264::ColorInfo;

#[derive(Clone)]
pub struct Sequence {
    pub width: usize,
    pub height: usize,
    pub chroma: usize,
    pub progressive: bool,
    pub profile_level: usize,
    pub low_delay: bool,
    /// The colours and the part of the pictures that is meant for the screen, if the stream
    /// states them (§6.3.6).
    pub color: ColorInfo,
    display: Option<(usize,usize)>,
    aspect: usize,
    pub(super) weights: [[u8;64];4],
}

impl Sequence {
    pub(super) fn matrices(&mut self, b: &mut Bits, extension: bool) -> R<()> {
        for i in 0..if extension {4} else {2} {
            if b.bit()? {
                for k in ZIG {
                    let v=b.get(8)? as u8;
                    if v==0 || (i%2==0 && k==0 && v!=8) {
                        return Err(invalid(&format!("matrix {i} coefficient {k} is {v}")));
                    }
                    self.weights[i][k]=v;
                }
                if i<2 { self.weights[i+2]=self.weights[i]; }
            }
        }
        b.padding()
    }

    /// Reads the header with this payload, and the extensions behind it.
    pub fn read(header: &[u8], data: &mut &[u8]) -> R<Self> {
        let is_extended=unit(&mut &**data).is_ok_and(|(code,body)| code==0xb5 && body.first().is_some_and(|x| x>>4==1));
        if !is_extended { return Err(feature("a sequence header without an extension, which is MPEG-1")); }
        let mut s=Self::parse(header,extension(data)?)?;
        while !data.is_empty() {
            let mut rest=*data;
            match unit(&mut rest)? {
                (0xb5,body) => match body.first().map(|x| x>>4) {
                    Some(2) => s.display(&mut Bits { data:body,pos:4 })?,
                    Some(5) => return Err(feature("scalable video")),
                    // What is reserved is to be passed over (§6.3.1).
                    _ => (),
                },
                (0xb2,_) => (),
                _ => break,
            }
            *data=rest;
        }
        Ok(s)
    }

    fn display(&mut self, b: &mut Bits) -> R<()> {
        b.get(3)?;
        if b.bit()? {
            let mut value=|| Ok(Some(b.get(8)? as u8));
            self.color=ColorInfo { colour_primaries:value()?,transfer_characteristics:value()?,
                matrix_coefficients:value()?,..ColorInfo::default() };
        }
        let width=b.get(14)?;
        b.expect(1,1)?;
        self.display=Some((width,b.get(14)?)).filter(|size| size.0>0 && size.1>0);
        Ok(())
    }

    /// The header states the shape of the screen, which the part for it fills (§6.3.3).
    pub fn sample_aspect(&self) -> Option<(u16,u16)> {
        let (w,h)=self.display.unwrap_or((self.width,self.height));
        let (across,down)=match self.aspect { 2 => (4*h,3*w), 3 => (16*h,9*w), 4 => (221*h,100*w), _ => (1,1) };
        let (mut a,mut b)=(across,down);
        while b!=0 { (a,b)=(b,a%b); }
        let (mut across,mut down)=(across/a,down/a);
        // No usual size needs more than 16 bits.
        while across.max(down)>65535 { (across,down)=(across/2,down/2); }
        Some((across as u16,down as u16))
    }

    pub fn parse(header: &[u8], extension: &[u8]) -> R<Self> {
        let mut b=Bits { data:header,pos:0 };
        let mut s=Self { width:b.get(12)?,height:b.get(12)?,chroma:0,progressive:false,
            profile_level:0,low_delay:false,color:ColorInfo::default(),display:None,aspect:b.get(4)?,
            weights:[INTRA,[16;64],INTRA,[16;64]] };
        if !(1..=4).contains(&s.aspect) { return Err(invalid("aspect ratio at bit 24")); }
        if !(1..=8).contains(&b.get(4)?) { return Err(invalid("frame rate at bit 28")); }
        let rate=b.get(18)?;
        b.expect(1,1)?;
        let vbv=b.get(10)?;
        b.expect(1,0)?;
        s.matrices(&mut b,false)?;
        let mut b=Bits { data:extension,pos:0 };
        b.expect(4,1)?;
        s.profile_level=b.get(8)?;
        s.progressive=b.bit()?;
        s.chroma=b.get(2)?;
        s.width+=b.get(2)?<<12;
        s.height+=b.get(2)?<<12;
        if b.get(12)?==0 && rate==0 { return Err(invalid("zero sequence bit rate")); }
        b.expect(1,1)?;
        if b.get(8)?==0 && vbv==0 { return Err(invalid("zero VBV size")); }
        s.low_delay=b.bit()?;
        b.get(7)?;
        b.padding()?;
        s.validate()?;
        Ok(s)
    }

    fn validate(&self) -> R<()> {
        if self.width==0 || self.height==0 || self.chroma==0 { return Err(invalid("zero dimension or chroma format")); }
        let (w,h)=match self.profile_level {
            0x82|0x14|0x44 => (1920,1088),
            0x16|0x46 => (1440,1088),
            0x85 => (720,608),
            0x18|0x48|0x58 => (720,576),
            0x4a => (352,288),
            v => return Err(feature(&format!("profile and level {v:02x}"))),
        };
        if self.width>w || self.height>h {
            return Err(invalid(&format!("{}x{} exceeds {w}x{h} level limit",self.width,self.height)));
        }
        if self.chroma==3 { return Err(feature("4:4:4 video")); }
        if self.chroma==2 && matches!(self.profile_level>>4,4|5) { return Err(invalid("4:2:2 in Main or Simple profile")); }
        Ok(())
    }

    pub(super) fn rows(&self) -> usize {
        if self.progressive { self.height.div_ceil(16) } else { self.height.div_ceil(32)*2 }
    }
}

#[derive(Clone,Copy)]
pub(super) struct Picture {
    pub temporal: usize,
    pub kind: usize,
    pub f: [[usize;2];2],
    pub precision: usize,
    pub structure: usize,
    pub top: bool,
    pub frame_only: bool,
    pub conceal: bool,
    pub nonlinear: bool,
    pub intra_vlc: bool,
    pub alternate: bool,
    pub repeat: bool,
    pub progressive: bool,
}

impl Picture {
    pub fn read(data: &[u8], extension: &[u8], s: &Sequence) -> R<Self> {
        let mut b=Bits { data,pos:0 };
        let temporal=b.get(10)?;
        let kind=b.get(3)?;
        if !(1..=3).contains(&kind) { return Err(invalid(&format!("picture type {kind}"))); }
        if kind==3 && s.low_delay { return Err(invalid("B-picture with low_delay")); }
        b.get(16)?;
        for _ in 1..kind { b.expect(4,7)?; }
        while b.bit()? { b.get(8)?; }
        b.padding()?;
        let mut b=Bits { data:extension,pos:0 };
        b.expect(4,8)?;
        let mut f=[[0;2];2];
        for row in &mut f {
            for v in row {
                *v=b.get(4)?;
                if !matches!(*v,1..=9|15) { return Err(invalid("reserved motion f_code")); }
            }
        }
        let mut p=Self {
            temporal,kind,f,precision:b.get(2)?,structure:b.get(2)?,top:b.bit()?,
            frame_only:b.bit()?,conceal:b.bit()?,nonlinear:b.bit()?,intra_vlc:b.bit()?,
            alternate:b.bit()?,repeat:b.bit()?,progressive:false,
        };
        let chroma_flag=b.bit()?;
        p.progressive=b.bit()?;
        if chroma_flag!=(s.chroma==1 && p.progressive) || (p.repeat && !p.progressive) ||
            (s.progressive && p.top && !p.repeat) || (p.structure!=3 && p.top) {
            return Err(invalid("inconsistent chroma or field flags"));
        }
        if (p.kind==1 && !p.conceal && f[0]!=[15;2]) || (p.kind!=3 && f[1]!=[15;2]) {
            return Err(invalid("non-reserved f_code in an unused direction"));
        }
        if b.bit()? { b.get(20)?; }
        b.padding()?;
        if p.structure==0 || (p.structure!=3 && (p.frame_only || p.progressive || p.repeat))
            || (s.progressive && (!p.progressive || !p.frame_only)) {
            return Err(invalid("inconsistent picture structure flags"));
        }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans() {
        for mut order in [ZIG,super::super::tables::ALTERNATE] {
            order.sort_unstable();
            assert_eq!(order,std::array::from_fn(|i| i));
        }
        assert_eq!(ZIG[..6],[0,1,8,16,9,2]);
    }

    #[test]
    fn dimensions() {
        let mut s=Sequence { width:1920,height:1088,chroma:1,progressive:true,profile_level:0x44,
            low_delay:false,color:ColorInfo::default(),display:None,aspect:1,weights:[[0;64];4] };
        s.validate().unwrap();
        s.height+=1;
        assert!(s.validate().is_err());
        s.profile_level=0x48;
        s.height=576;
        assert!(s.validate().is_err());
        s.width=721;
        assert!(s.validate().is_err());
        s.width=720;
        s.validate().unwrap();
        s.height=33;
        assert_eq!(s.rows(),3);
        s.progressive=false;
        assert_eq!(s.rows(),4);
    }

    /// Known shapes of television: those of the whole picture, and those of the part of it
    /// that fills the screen.
    #[test]
    fn samples_have_the_shape_that_fills_the_screen() {
        for (width,height,display,aspect,expected) in [
            (720,576,None,1,(1,1)),(720,576,None,2,(16,15)),(720,576,None,3,(64,45)),
            (720,480,None,2,(8,9)),(720,480,Some((704,480)),2,(10,11)),(720,480,Some((704,480)),3,(40,33)),
            (1440,1088,Some((1440,1080)),3,(4,3)),(1920,1088,Some((1920,1080)),3,(1,1)),
            (1000,1000,None,4,(221,100)),
        ] {
            let s=Sequence { width,height,chroma:1,progressive:true,profile_level:0x44,low_delay:false,
                color:ColorInfo::default(),display,aspect,weights:[[0;64];4] };
            assert_eq!(s.sample_aspect(),Some(expected),"{width}x{height} {display:?} {aspect}");
        }
    }
}
