//! Versatile Video Coding. Clause numbers refer to Rec. ITU-T H.266
//! (01/2026), except where another specification is named.

use crate::{bits::BitReader,corrupt,unsupported,PErr,R};

mod nal;
mod params;
mod sequence;
mod picture;
mod header;
mod dpb;
mod contexts;
mod cabac;
mod adaptation;
mod coding;
mod digest;
use picture::Picture;
use sequence::{Sequence,width};
use nal::{Nal,Reader};

fn bad(why: &str) -> PErr { corrupt("invalid_bitstream",why) }
fn missing(why: &str) -> PErr { unsupported("unsupported_codec",why) }
fn check(ok: bool, why: &str) -> R<()> {
    if ok { Ok(()) } else { Err(bad(why)) }
}

use dpb::{Dpb,Order};
use header::{Header,Slice};
use nal::Messages;
use params::Video;

#[derive(Clone)]
pub struct Frame {
    pub source_index: u32,
    pub random_access: bool,
    pub width: u32,
    pub height: u32,
    pub depths: [u32;2],
    pub chroma_format: u32,
    pub planes: Vec<Vec<u16>>,
    pub color: crate::h264::ColorInfo,
    pub sample_aspect: Option<(u16,u16)>,
}

// Prediction and picture hashes use the full coded dimensions. Apply
// the conformance window only to pictures leaving the DPB.
#[derive(Clone)]
struct Stored {
    frame: std::sync::Arc<Frame>, crop: [u32;4], scale: [i32;4],
    motion: std::sync::Arc<coding::MotionField>,
}

pub struct Decoder {
    require_hash: bool,
    index: u32,
    base: Option<u8>,
    videos: [Option<Video>;16],
    sequences: [Option<Sequence>;16],
    pictures: [Option<Picture>;64],
    dpb: Dpb<Stored>,
    aps: adaptation::Adaptation,
}

impl Default for Decoder {
    fn default() -> Self {
        Self { require_hash:false,index:0,base:None,videos:std::array::from_fn(|_| None),
            sequences:std::array::from_fn(|_| None),pictures:std::array::from_fn(|_| None),
            dpb:Dpb::default(),aps:Default::default() }
    }
}

#[derive(Default)]
struct Access {
    header: Option<Header>,
    slices: Vec<Slice>,
    nals: Vec<Nal>,
    messages: Messages,
    next: usize,
    inline: bool,
    eos: bool,
    suffix: Vec<Nal>,
}

// H.266 §7.4.2.4.3. Check retained units before parameter sets or
// other layers can be consumed without leaving a trace in Access.
fn access_order(previous: Option<u8>, kind: u8) -> R<()> {
    check(previous != Some(22),"VVC NAL after end of bitstream")?;
    check(kind != 20 || previous.is_none(),"VVC AUD must be first in access unit")?;
    check(kind != 12 || matches!(previous,None|Some(20)),"misplaced VVC OPI")
}

impl Decoder {
    pub fn new() -> Self { Self::default() }

    /// Require a decoded picture hash SEI for every reconstructed picture.
    pub fn require_hashes(&mut self) { self.require_hash = true; }

    fn sets<'a>(sequences: &'a [Option<Sequence>;16], pictures: &'a [Option<Picture>;64],
        h: &Header) -> R<(&'a Sequence,&'a Picture)> {
        let p = pictures[h.pps].as_ref().ok_or_else(|| bad("missing VVC picture parameters"))?;
        let s = sequences[p.sps].as_ref().ok_or_else(|| bad("missing VVC sequence parameters"))?;
        Ok((s,p))
    }

    fn slice(&self, a: &mut Access, n: Nal) -> R<()> {
        let b = &mut n.bits();
        let inline = b.flag()?;
        check(!a.inline && (!inline || a.header.is_none()),"multiple VVC picture headers in access unit")?;
        if inline {
            a.header = Some(Header::read(b,&self.sequences,&self.pictures)?);
            a.inline = true;
        }
        let h = a.header.as_ref().ok_or_else(|| bad("VVC slice without picture header"))?;
        let (s,p) = Self::sets(&self.sequences,&self.pictures,h)?;
        if n.tid as u32 > s.max {
            return Err(bad(&format!("VVC slice exceeds maximum temporal id ({} > SPS {})",n.tid,s.max)));
        }
        check(a.nals.first().is_none_or(|v| v.tid == n.tid && (p.mixed || v.kind == n.kind)),
            "inconsistent VVC slice NAL types or sublayers")?;
        check(a.slices.len() < s.limits.slices as usize,"too many VVC slices for level")?;
        let sh = Slice::read(b,&n,inline,h,s,p)?;
        let l = &p.layout;
        if l.rect {
            let prior: usize = l.slices[..sh.sub].iter().map(Vec::len).sum();
            let local = a.slices.len().checked_sub(prior).ok_or_else(|| bad("out-of-order VVC subpictures"))?;
            check(l.slices[sh.sub].get(local) == Some(&sh.addrs),"missing or out-of-order VVC slice")?;
        } else {
            check(l.tile(sh.addrs[0]) == a.next,"nonconsecutive raster VVC slices")?;
            a.next = l.tile(*sh.addrs.last().unwrap())+1;
        }
        a.slices.push(sh);
        a.nals.push(n);
        Ok(())
    }

    fn unit(&mut self, a: &mut Access, n: Nal) -> R<()> {
        if n.kind == 14 {
            let v = Video::read(&mut n.bits())?;
            let id = v.id;
            self.base = Some(v.layers[0] as u8);
            self.videos[id] = Some(v);
            return Ok(());
        }
        if n.kind == 15 { self.base.get_or_insert(n.layer); }
        if self.base.is_some_and(|layer| layer != n.layer) && !matches!(n.kind,12|13|20|22) {
            return Ok(());
        }
        // §7.4.2.4.4. A leading suffix SEI cannot be associated
        // with a later picture, even at a random access point.
        if a.slices.is_empty() && matches!(n.kind,18|24|25) {
            return Err(bad(&format!("VVC suffix before first slice (NAL type {})",n.kind)));
        }
        check(a.header.is_none() || !matches!(n.kind,13..=16),"VVC parameter set after picture header")?;
        check(!a.eos || matches!(n.kind,21|22),"misplaced VVC end of sequence")?;
        check(a.slices.is_empty() || !matches!(n.kind,12..=17|19|20|23),"prefix NAL after VVC slice")?;
        let mut b = n.bits();
        match n.kind {
            0..=3|7..=10 => self.slice(a,n)?,
            12 => params::point(&mut b)?,
            13 => params::capability(&mut b)?,
            15 => {
                let s = Sequence::read(&mut b)?;
                if s.vps != 0 {
                    let v = self.videos[s.vps].as_ref().ok_or_else(|| bad("missing VVC VPS for SPS"))?;
                    check(s.max <= v.max,"VVC SPS exceeds VPS sublayers")?;
                    v.limits.capacity(s.w,s.h)?;
                }
                let id = s.id;
                for p in &mut self.pictures {
                    if p.as_ref().is_some_and(|p| p.sps == id) { *p = None; }
                }
                self.sequences[id] = Some(s);
            }
            16 => {
                let p = Picture::read(&mut b,&self.sequences)?;
                let id = p.id;
                self.pictures[id] = Some(p);
            }
            17 => self.aps.read(&mut b)?,
            18 => a.suffix.push(n),
            19 => {
                check(a.header.is_none(),"duplicate VVC picture header")?;
                a.header = Some(Header::read(&mut b,&self.sequences,&self.pictures)?);
                b.end()?;
            }
            20 => { b.skip(4)?; b.end()?; }
            21|22 => a.eos = true,
            23|24 => {
                let messages = n.sei()?;
                if let Some(hash) = messages.hash {
                    check(a.messages.hash.replace(hash).is_none(),"multiple VVC decoded picture hashes")?;
                }
                if messages.bottom.is_some() { a.messages.bottom = messages.bottom; }
            }
            25 => check(n.data.last() == Some(&128) && n.data[..n.data.len()-1].iter().all(|&v| v == 255),
                "invalid VVC filler bytes")?,
            _ => (),
        }
        Ok(())
    }

    /// Decode an access unit without start codes or lengths. Parameter
    /// sets may also arrive separately, before the first access unit.
    pub fn decode(&mut self, units: &[&[u8]]) -> R<Vec<Frame>> {
        let mut a = Access::default();
        let mut previous = None;
        for (i,&unit) in units.iter().enumerate() {
            Nal::read(unit).and_then(|n| {
                let Some(n) = n else { return Ok(()); };
                access_order(previous,n.kind)?;
                previous = Some(n.kind);
                self.unit(&mut a,n)
            })
                .map_err(|mut e| {
                    e.message = format!("VVC access unit {}, NAL {i}: {}",self.index,e.message);
                    e
                })?;
        }
        let mut out = Vec::new();
        if let Some(ref h) = a.header {
            let tid = a.nals.first().ok_or_else(|| bad("VVC picture header without slices"))?.tid;
            let (s,p) = Self::sets(&self.sequences,&self.pictures,h)?;
            check(s.fields == a.messages.bottom.is_some(),"VVC field sequence and frame-field SEI disagree")?;
            let layout = &p.layout;
            let total = layout.stride*layout.height;
            check(a.slices.iter().map(|v| v.addrs.len()).sum::<usize>() == total as usize,
                "incomplete VVC picture")?;
            check(!p.mixed || a.slices.iter().any(|v| v.nal != a.slices[0].nal),"missing mixed VVC slice types")?;
            let index = self.index;
            self.index = index.checked_add(1).ok_or_else(|| bad("too many VVC access units"))?;
            let order = self.dpb.prepare(s,h,&mut a.slices,tid,&mut out,|| Stored::blank(s,p))?;
            if !order.skip {
                if self.require_hash && a.messages.hash.is_none() {
                    return Err(bad(&format!("VVC picture {index} has no decoded picture hash")));
                }
                let frame = reconstruct(&a,s,p,order,index,&self.aps,&self.dpb)?;
                // Starting at a GDR only guarantees identical samples
                // from the recovery point on (§7.4.3.8, Note 3).
                // Keep --check strict even for non-output pictures.
                if let Some(hash) = &a.messages.hash {
                    if self.require_hash || !order.recovering {
                        digest::verify(hash,&frame.frame.planes,p.w as usize,s.format,s.depth,index)?;
                    }
                }
                self.dpb.store(s.buffer,order,tid,!h.non_ref,frame,&mut out)?;
            }
        }
        for n in a.suffix { self.aps.read(&mut n.bits())?; }
        if a.eos { self.dpb.eos(); }
        Ok(out.into_iter().map(Stored::display).collect())
    }

    pub fn finish(&mut self) -> R<Vec<Frame>> {
        let mut out = Vec::new();
        self.dpb.finish(&mut out)?;
        Ok(out.into_iter().map(Stored::display).collect())
    }
}

fn reconstruct(a: &Access, s: &Sequence, p: &Picture, order: Order, index: u32, aps: &adaptation::Adaptation, dpb: &Dpb<Stored>) -> R<Stored> {
    let (planes,motion) = coding::decode(a,s,p,aps,order.poc,dpb)?;
    let mut color = s.display.color;
    if let Some(locations) = s.display.locations {
        let bottom = a.messages.bottom.ok_or_else(|| missing("distinct VVC chroma locations without field indication"))?;
        color.chroma_location = Some(locations[bottom as usize]);
    }
    let frame = Frame { source_index:index,random_access:order.random_access,width:p.w,height:p.h,
        depths:[s.depth;2],chroma_format:s.format,planes,color,sample_aspect:s.display.aspect };
    Ok(Stored { frame:frame.into(),crop:p.crop,scale:p.scale,motion:std::sync::Arc::new(motion) })
}

impl Stored {
    fn blank(s: &Sequence, p: &Picture) -> Self {
        let (sx,sy) = sequence::subsampling(s.format);
        let mid = 1<<(s.depth-1);
        let mut planes = vec![vec![mid;(p.w*p.h) as usize]];
        if s.format != 0 { planes.resize(3,vec![mid;((p.w/sx)*(p.h/sy)) as usize]); }
        let frame = Frame { source_index:0,random_access:false,width:p.w,height:p.h,depths:[s.depth;2],
            chroma_format:s.format,planes,color:s.display.color,sample_aspect:s.display.aspect };
        Self { frame:frame.into(),crop:p.crop,scale:p.scale,motion:Default::default() }
    }

    fn display(self) -> Frame {
        let mut frame = std::sync::Arc::unwrap_or_clone(self.frame);
        let [left,right,top,bottom] = self.crop;
        let width = frame.width-left-right;
        let height = frame.height-top-bottom;
        if self.crop != [0;4] {
            for (k,plane) in frame.planes.iter_mut().enumerate() {
                let (sx,sy) = if k == 0 { (1,1) } else { sequence::subsampling(frame.chroma_format) };
                let stride = (frame.width/sx) as usize;
                let row = (width/sx) as usize;
                let rows = (height/sy) as usize;
                let start = (top/sy) as usize*stride+(left/sx) as usize;
                for y in 0..rows {
                    let at = start+y*stride;
                    plane.copy_within(at..at+row,y*row);
                }
                plane.truncate(row*rows);
            }
        }
        frame.width = width;
        frame.height = height;
        frame
    }
}

#[test]
fn orphan_suffix_does_not_apply_to_the_next_picture() {
    let mut d = Decoder::new();
    match d.decode(&[&[0,193,132,4,1,128,7,9,128]]) {
        Err(e) => assert!(e.message.contains("suffix before first slice (NAL type 24)")),
        Ok(_) => panic!("accepted an orphan decoded picture hash"),
    }
}

#[test]
fn delimiter_must_start_the_access_unit() {
    let aud = [0,161,8];
    let mut d = Decoder::new();
    assert!(d.decode(&[&aud]).is_ok());
    assert!(d.decode(&[&aud,&aud]).is_err());
    // Reserved aud_pic_type values are ignored under §7.4.3.10.
    assert!(d.decode(&[&[0,161,120]]).is_ok());
}

#[test]
fn operating_point_and_end_order() {
    let aud = [0,161,8];
    let opi = [0,97,16];
    let eob = [0,177];
    let mut d = Decoder::new();
    assert!(d.decode(&[&opi]).is_ok());
    assert!(d.decode(&[&aud,&opi,&eob]).is_ok());
    assert!(d.decode(&[&opi,&aud]).is_err());
    assert!(d.decode(&[&opi,&opi]).is_err());
    assert!(d.decode(&[&eob,&eob]).is_err());
    assert!(d.decode(&[&eob,&[0,169]]).is_err());
}

#[test]
fn access_unit_boundary_pairs() {
    for previous in [None,Some(12),Some(15),Some(20),Some(21),Some(22)] {
        for kind in [0,12,15,20,21,22] {
            let allowed = match previous {
                None => true,
                Some(22) => false,
                Some(20) => kind != 20,
                _ => kind != 12 && kind != 20,
            };
            assert_eq!(access_order(previous,kind).is_ok(),allowed,"{previous:?} then {kind}");
        }
    }
}
