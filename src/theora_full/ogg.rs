//! Theora Appendix A and RFC 3533 §6. Dispatch complete video packets
//! in physical order. A logical bitstream keeps its own reference state.
use super::{invalid,unsupported,Decoder,Picture,R};
use crate::input::Source;
use std::collections::BTreeMap;

const CRC:[u32;256]={
    let mut t=[0;256];
    let mut i=0;
    while i<256 {
        let mut n=(i as u32)<<24;
        let mut j=0;
        while j<8 {
            n=(n<<1)^if n>>31==1 {0x04c11db7} else {0};
            j+=1;
        }
        t[i]=n;
        i+=1;
    }
    t
};

struct Page {
    flags:u8,
    granule:u64,
    serial:u32,
    seq:u32,
    lace:Vec<u8>,
    body:Vec<u8>,
}

fn page(src:&impl Source,pos:&mut u64) -> R<Page> {
    let at=*pos;
    let mut h=[0;27];
    src.read_at(at,&mut h)?;
    if &h[..4]!=b"OggS" { return Err(invalid(&format!("missing Ogg capture at byte {at}"))); }
    if h[4]!=0 || h[5]&!7!=0 { return Err(unsupported(&format!("unknown Ogg version or flag at byte {at}"))); }
    let n=usize::from(h[26]);
    let mut lace=vec![0;n];
    src.read_at(at+27,&mut lace)?;
    let size:usize=lace.iter().map(|&x|usize::from(x)).sum();
    let mut body=vec![0;size];
    src.read_at(at+27+n as u64,&mut body)?;
    let word=|p|u32::from_le_bytes([h[p],h[p+1],h[p+2],h[p+3]]);
    let expected=word(22);
    let serial=word(14);
    let seq=word(18);
    let granule=u64::from(word(6))|(u64::from(word(10))<<32);
    h[22..26].fill(0);
    let crc=h.iter().chain(&lace).chain(&body).fold(0u32,|v,&x|
        (v<<8)^CRC[((v>>24) as u8^x) as usize]);
    if crc!=expected { return Err(invalid(&format!("Ogg CRC mismatch at byte {at}"))); }
    *pos+=27+(size+n) as u64;
    Ok(Page {flags:h[5],granule,serial,seq,lace,body})
}

#[derive(Default)]
struct Video {
    seq:u32,
    packet:Vec<u8>,
    headers:Vec<Vec<u8>>,
    decoder:Option<Decoder>,
}

impl Video {
    fn used(&self) -> u64 {
        let headers:usize=self.headers.iter().map(Vec::len).sum();
        (self.packet.len()+headers) as u64+self.decoder.as_ref().map_or(0,|d|
            2*d.samples()+d.comments.vendor.len() as u64+
            d.comments.comments.iter().map(|s|(s.len()+24) as u64).sum::<u64>())
    }

    fn header(&mut self,data:Vec<u8>) -> R<()> {
        if data.get(1..7)!=Some(b"theora") { return Err(invalid("invalid Theora header signature")); }
        if data[0]>=0x83 { return Ok(()); } // §6.1 reserved
        if self.decoder.is_some() || data[0]!=128+self.headers.len() as u8 {
            return Err(invalid("unexpected Theora header type or order"));
        }
        self.headers.push(data);
        if let [id,comments,setup]=self.headers.as_slice() {
            self.decoder=Some(Decoder::new(id,comments,setup)?);
            self.headers.clear();
        }
        Ok(())
    }

    fn accept(&mut self,p:&Page,other:u64,emit:&mut impl FnMut(u32,Picture<'_>)->R<()>) -> R<bool> {
        if p.seq!=self.seq || (p.flags&1!=0)==self.packet.is_empty() {
            return Err(invalid("Theora page sequence or continuation mismatch"));
        }
        self.seq=self.seq.wrapping_add(1);
        if p.flags&2!=0 && (p.lace.last().is_none_or(|&v|v==255) ||
            p.lace.iter().filter(|&&v|v<255).count()!=1) {
            return Err(invalid("Theora identification needs a page of its own"));
        }
        let mut pos=0;
        let mut header=false;
        let mut last=None;
        for &size in &p.lace {
            let end=pos+usize::from(size);
            if self.packet.len()+usize::from(size)>64<<20 {
                return Err(unsupported("Theora packet exceeds 64 MiB"));
            }
            self.packet.extend_from_slice(&p.body[pos..end]);
            pos=end;
            if size==255 { continue; }
            let packet=std::mem::take(&mut self.packet);
            if packet.first().is_some_and(|v|v&128!=0) {
                if self.decoder.as_ref().is_some_and(|d|d.index!=0) {
                    return Err(invalid("Theora header after video data"));
                }
                self.header(packet)?;
                header=true;
            } else {
                if header { return Err(invalid("first Theora frame begins on a header page")); }
                let d=self.decoder.as_mut().ok_or_else(||invalid("missing Theora headers"))?;
                let picture=d.decode(&packet)?;
                last=Some(picture.granule);
                emit(p.serial,picture)?;
            }
        }
        if header && (p.granule!=0 || self.packet.first().is_some_and(|v|v&128==0)) {
            return Err(invalid("invalid Theora header page boundary or granule"));
        }
        // Some early streams do not give a position even when a
        // packet ends here. The frame count still determines time.
        if let Some(g)=last {
            if p.granule!=u64::MAX && g!=p.granule {
                return Err(invalid(&format!("Theora page {} has granule {}, expected {g}",p.seq,p.granule)));
            }
        }
        if other+self.used()>160<<20 {
            return Err(unsupported("multiplexed Theora stream state exceeds 160 MiB"));
        }
        if p.flags&4!=0 && (!self.packet.is_empty() || self.decoder.as_ref().is_none_or(|d|d.index==0)) {
            return Err(invalid("incomplete final Theora packet or missing frame"));
        }
        Ok(p.flags&4!=0)
    }
}

/// Decode every Theora stream, ignoring other payloads such as Skeleton
/// and audio. The callback receives the serial and one displayed frame.
/// Callers writing a file must discard provisional output on any error.
pub fn decode(src:&impl Source,mut emit:impl FnMut(u32,Picture<'_>)->R<()>) -> R<()> {
    let mut videos=BTreeMap::<u32,Video>::new();
    let mut at=0;
    let mut found=false;
    let mut used=0;
    while at<src.length() {
        let p=page(src,&mut at)?;
        if p.flags&2!=0 {
            if videos.contains_key(&p.serial) { return Err(invalid("duplicate active Theora serial")); }
            if !p.body.starts_with(b"\x80theora") { continue; }
            if videos.len()>=32 { return Err(unsupported("over 32 simultaneous Theora streams")); }
            found=true;
            videos.insert(p.serial,Video::default());
        }
        if let Some(v)=videos.get_mut(&p.serial) {
            used-=v.used();
            let ended=v.accept(&p,used,&mut emit).map_err(|mut e|{
                e.message=format!("Ogg serial {} page {} at frame {}: {}",p.serial,p.seq,
                    v.decoder.as_ref().map_or(0,|d|d.index),e.message);
                e
            })?;
            if ended { videos.remove(&p.serial); }
            else { used+=v.used(); }
        }
    }
    if !found { return Err(unsupported("no Theora stream in Ogg input")); }
    if !videos.is_empty() { return Err(invalid("missing final Theora page")); }
    Ok(())
}
