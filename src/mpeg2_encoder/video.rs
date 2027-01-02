use super::{bad,unsupported,Bits,Picture,Rate,R,verify_vbv,BufferReport};
use super::{search::Site,coding::{Slice,Macroblock,Dct}};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Profile { Main,Studio422 }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Scan { Progressive,TopFirst,BottomFirst }

/// Table 6-4, in frame_rate_code order. Interlaced rates count frame pairs
/// of fields, e.g. F30000_1001 signals 60000/1001 fields per second.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum FrameRate { F24000_1001,F24,F25,F30000_1001,F30,F50,F60000_1001,F60 }
pub(super) const RATES:[(u32,u32);8] = [
    (24000,1001),(24,1),(25,1),(30000,1001),(30,1),(50,1),(60000,1001),(60,1),
];

impl FrameRate {
    pub fn fraction(self) -> (u32,u32) { RATES[self as usize] }
    pub fn from_code(code:u8) -> R<Self> {
        use FrameRate::*;
        [F24000_1001,F24,F25,F30000_1001,F30,F50,F60000_1001,F60]
            .get(code.wrapping_sub(1) as usize).copied().ok_or_else(|| bad("reserved MPEG-2 frame rate code"))
    }
}

/// Main accepts planar 4:2:0. Studio422 accepts planar 4:2:2. Supply
/// pictures in display order. The rate is in bits/s, rounded up to 400
/// bit/s units for the upper bound in the sequence header.
#[derive(Clone,Copy)]
pub struct Stream {
    pub width:usize,pub height:usize,pub profile:Profile,pub scan:Scan,
    pub frame_rate:FrameRate,pub rate:Rate,pub quantizer:u8,pub b_frames:bool,
}

pub struct Output {
    pub bytes:Vec<u8>,
    pub vbv:BufferReport,
    pub motion_blocks:usize,
    pub field_predictions:usize,
    pub quantizers:Vec<u8>,
}

#[derive(Clone,Copy)]
pub(super) struct Shape { pub cols:usize,pub rows:usize,pub full:bool,pub interlaced:bool }
pub(super) type Patch = [u8;512];
pub(super) struct Plane { pub data:Vec<u8>,pub width:usize,pub height:usize }
pub(super) type Frame = [Plane;3];

impl Shape {
    pub fn planes(self) -> [(usize,usize,usize);3] {
        let h = if self.full { 16 } else { 8 };
        [(0,16,16),(256,8,h),(256+h*8,8,h)]
    }
    fn blank(self) -> Frame {
        self.planes().map(|(_,w,h)| Plane {
            width:w*self.cols,height:h*self.rows,data:vec![0;w*h*self.rows*self.cols],
        })
    }
    fn store(self,pic:&mut Frame,x:usize,y:usize,pixels:&Patch) {
        for (plane,(start,w,h)) in pic.iter_mut().zip(self.planes()) {
            for j in 0..h {
                let p = (y*h+j)*plane.width+x*w;
                plane.data[p..p+w].copy_from_slice(&pixels[start+j*w..start+j*w+w]);
            }
        }
    }
}

struct Params {
    shape:Shape,level:usize,capacity:usize,rate:usize,delay:usize,
    bytes_per_frame:usize,num:u64,den:u64,
}

struct Trial {
    bits:Bits,frame:Frame,moving:usize,fields:usize,
}

impl Stream {
    fn params(&self) -> R<Params> {
        let (w,h) = (self.width,self.height);
        let full = self.profile==Profile::Studio422;
        let interlaced = self.scan!=Scan::Progressive;
        if w==0 || h==0 || w>1920 || h>1088 || w%2!=0 || (!full && h%2!=0) {
            return Err(bad("H.262 invalid dimensions for chroma sampling, fields or High level"));
        }
        let rate = match self.rate { Rate::Constant(v)|Rate::Variable(v) => v as usize };
        let (n,d) = self.frame_rate.fraction();
        let (num,den) = (u64::from(n),u64::from(d));
        let samples = (w*h) as u64*num;
        if samples>62_668_800*den || rate>if full { 300_000_000 } else { 80_000_000 } {
            return Err(unsupported("unsupported_format","H.262 High level sample rate or bit rate exceeded"));
        }
        if rate==0 || !(1..=31).contains(&self.quantizer) { return Err(bad("invalid MPEG-2 quantizer or rate")); }
        let main = w<=720 && num<=30*den && if full {
            h<=608 && (h<=512 || n==25) && samples<=11_059_200*den && rate<=50_000_000
        } else {
            h<=576 && (h<=480 || n==25) && samples<=10_368_000*den && rate<=15_000_000
        };
        let (level,capacity) = match (full,main) {
            (false,true) => (0x48,112), (false,false) => (0x44,597),
            (true,true) => (0x85,576), (true,false) => (0x82,2880),
        };
        let shape = Shape { cols:w.div_ceil(16),rows:if interlaced { h.div_ceil(32)*2 } else { h.div_ceil(16) },
                            full,interlaced };
        let bytes_per_frame = (rate as u64*den/(8*num)) as usize;
        let delay = match self.rate {
            Rate::Variable(_) => 65535,
            Rate::Constant(_) => (90000*den).div_ceil(num) as usize+1,
        };
        Ok(Params { shape,level,capacity,rate:rate.div_ceil(400),delay,bytes_per_frame,num,den })
    }

    fn sequence(&self,b:&mut Bits,p:&Params) {
        b.start(0xb3);
        b.put(self.width,12);
        b.put(self.height,12);
        b.put(1,4);
        b.put(self.frame_rate as usize+1,4);
        b.put(p.rate,18);
        b.put(1,1);
        b.put(p.capacity,10);
        b.put(0,3);
        b.start(0xb5);
        b.put(1,4);
        b.put(p.level,8);
        b.put(usize::from(!p.shape.interlaced),1);
        b.put(1+usize::from(p.shape.full),2);
        b.put(0,4);
        b.put(p.rate>>18,12);
        b.put(1,1);
        b.put(p.capacity>>10,8);
        b.put(0,8);
    }

    fn header(&self,b:&mut Bits,index:usize,kind:usize,p:&Params) {
        b.start(0);
        b.put(index,10);
        b.put(kind,3);
        b.put(p.delay,16);
        for _ in 1..kind { b.put(7,4); }
        b.put(0,1);
        b.start(0xb5);
        b.put(8,4);
        b.put(if kind==1 { 255 } else { 0x33 },8);
        b.put(if kind==3 { 0x33 } else { 255 },8);
        b.put(3,4);
        b.put(usize::from(self.scan==Scan::TopFirst),1);
        b.put(usize::from(!p.shape.interlaced),1);
        b.put(0,5);
        b.put(usize::from(!p.shape.full && !p.shape.interlaced),1);
        b.put(usize::from(!p.shape.interlaced),1);
        b.put(0,1);
    }

    fn patch(&self,p:Picture<'_>,shape:Shape,x:usize,y:usize) -> Patch {
        let mut out = [0;512];
        for (src,(start,w,h)) in [p.y,p.cb,p.cr].into_iter().zip(shape.planes()) {
            let width = self.width*w/16;
            let height = self.height*h/16;
            let count = (width-x*w).min(w);
            for j in 0..h {
                let line = y*h+j;
                let r = if line<height { line } else if shape.interlaced && height>=2 { height-2+(j+height)%2 } else { height-1 };
                let pos = r*width+x*w;
                let row = &mut out[start+j*w..start+(j+1)*w];
                row[..count].copy_from_slice(&src[pos..pos+count]);
                row[count..].fill(src[pos+count-1]);
            }
        }
        out
    }

    /// Encode a complete, bounded elementary stream and verify Annex C on the
    /// emitted bytes before returning it. Quantizers can rise to fit the VBV.
    pub fn encode(&self,pictures:&[Picture<'_>]) -> R<Output> {
        let p = self.params()?;
        let shape = p.shape;
        let y_size = self.width*self.height;
        let c_size = y_size/if shape.full { 2 } else { 4 };
        if pictures.is_empty() || pictures.iter().any(|pic| pic.y.len()!=y_size ||
            pic.cb.len()!=c_size || pic.cr.len()!=c_size) {
            return Err(bad("H.262 missing picture or wrong plane lengths for selected profile"));
        }
        let cap = 512*1024*1024;
        if p.delay!=65535 && pictures.len()>cap/p.bytes_per_frame.max(1) {
            return Err(unsupported("unsupported_format","MPEG-2 CBR output exceeds 512 MiB"));
        }
        let mut b = Bits::default();
        self.sequence(&mut b,&p);
        let mut past = None;
        let mut future = None;
        let dct = Dct::new();
        let mut quantizers = Vec::new();
        let (mut moving,mut fields) = (0,0);
        let mut anchor = 0;
        let mut next_b = 0;
        let capacity = p.capacity as u64*16384*p.num;
        let mut fullness = capacity;
        for ordinal in 0..pictures.len() {
            let (index,kind) = if ordinal==0 { (0,1) } else if next_b<anchor {
                next_b+=1;
                (next_b-1,3)
            } else {
                next_b = anchor+1;
                anchor = (anchor+if self.b_frames { 3 } else { 1 }).min(pictures.len()-1);
                past = future.take();
                (anchor,2)
            };
            let prefix = if ordinal==0 { 22 } else { 0 };
            let suffix = if ordinal+1==pictures.len() { 4 } else { 0 };
            let budget = if p.delay==65535 {
                (fullness/(8*p.num)).saturating_sub(prefix+suffix) as usize
            } else { p.bytes_per_frame };
            if budget<16 { return Err(bad("H.262 rate too low to hold picture headers")); }
            let mut q = self.quantizer;
            let trial = loop {
                let mut t = Trial { bits:Bits::default(),frame:shape.blank(),moving:0,fields:0 };
                self.header(&mut t.bits,index,kind,&p);
                let mut fits = true;
                'rows: for y in 0..shape.rows {
                    t.bits.start((y+1) as u8);
                    t.bits.put(q as usize,5);
                    t.bits.put(0,1);
                    let mut slice = Slice::new();
                    for x in 0..shape.cols {
                        let src = self.patch(pictures[index],shape,x,y);
                        let site = Site { x,y,shape,src:&src,q:q.into() };
                        let (mode,pred) = site.choose([past.as_ref(),future.as_ref()],slice.prev);
                        let block = Macroblock::new(&src,pred,mode,shape,q,&dct);
                        let length = slice.write(&mut t.bits,&block,kind,shape,x);
                        if t.bits.data.len()>budget || (!shape.full && length>4608) {
                            fits = false;
                            break 'rows;
                        }
                        shape.store(&mut t.frame,x,y,&block.pixels);
                        t.fields+=usize::from(mode.fields);
                        t.moving+=usize::from([mode.forward,mode.backward].into_iter().flatten()
                            .flatten().any(|v| v.x!=0 || v.y!=0));
                    }
                }
                if fits { break t; }
                if q==31 { return Err(bad("H.262 picture cannot meet the bit budget at the coarsest quantizer")); }
                q = (q+q.div_ceil(3)).min(31);
            };
            quantizers.push(q);
            let size = if p.delay==65535 { trial.bits.data.len() } else { budget };
            if b.data.len()+size+4>cap { return Err(unsupported("unsupported_format","MPEG-2 output exceeds 512 MiB")); }
            let end = b.data.len()+size;
            b.data.extend(trial.bits.data);
            b.data.resize(end,0);
            if p.delay==65535 {
                fullness-=(size as u64+prefix+suffix)*8*p.num;
                fullness = capacity.min(fullness+p.rate as u64*400*p.den);
            }
            if kind!=3 { future = Some(trial.frame); }
            fields+=trial.fields;
            moving+=trial.moving;
        }
        b.start(0xb7);
        let vbv = verify_vbv(&b.data)?;
        if vbv.pictures!=pictures.len() { return Err(bad("H.262 output picture count mismatch")); }
        Ok(Output { bytes:b.data,vbv,motion_blocks:moving,field_predictions:fields,quantizers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Stream {
        Stream { width:18,height:18,profile:Profile::Main,scan:Scan::TopFirst,
            frame_rate:FrameRate::F30000_1001,rate:Rate::Constant(1_234_567),quantizer:4,b_frames:true }
    }

    #[test]
    fn rates_levels_and_timing() {
        let mut s = config();
        assert!(FrameRate::from_code(0).is_err());
        assert!(FrameRate::from_code(9).is_err());
        for code in 1..=8 {
            s.frame_rate = FrameRate::from_code(code).unwrap();
            s.width = 1920;
            s.height = 1080;
            assert_eq!(s.params().is_ok(),code<=5);
            s.width = 1280;
            s.height = 720;
            assert_eq!(s.params().unwrap().level,0x44);
        }
        s.profile = Profile::Studio422;
        assert_eq!(s.params().unwrap().level,0x82);
        s.width = usize::MAX;
        assert!(s.params().is_err());
    }


    #[test]
    fn vbv_requires_the_signalled_fixed_header_layout() {
        let flat = [128;324];
        let p = Picture { y:&flat,cb:&flat[..81],cr:&flat[..81] };
        let sequence = config().encode(&[p;2]).unwrap().bytes;
        for (byte,mask) in [(10,32),(19,1),(11,4),(11,2),(11,1)] {
            let mut broken = sequence.clone();
            broken[byte] ^= mask;
            assert!(verify_vbv(&broken).is_err(),"byte {byte} mask {mask}");
        }
    }

    #[test]
    fn damaged_headers_and_planes() {
        let mut s = config();
        let flat = [128;325];
        let p = Picture { y:&flat[..324],cb:&flat[..81],cr:&flat[..81] };
        let out = s.encode(&[p;5]).unwrap();
        assert!(out.vbv.constant);
        assert_eq!(out.bytes.len(),26+5*(1_234_567u64*1001/240000) as usize);
        let mut seed = 503u32;
        for k in 0..4096 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let mut broken = p;
            let a = match k%3 { 0 => &mut broken.y, 1 => &mut broken.cb, _ => &mut broken.cr };
            *a = &flat[..if k%7==0 { a.len()+1 } else { seed as usize%a.len() }];
            assert!(s.encode(&[p,broken]).is_err());
            let mut wire = out.bytes.clone();
            let index = seed as usize%wire.len();
            wire[index]^=1<<(k%8);
            if k%2==0 { wire.truncate(index); }
            let result = verify_vbv(&wire);
            if k%2==0 { assert!(result.is_err()); }
        }
        let mut missing = out.bytes.clone();
        missing.drain(40..45);
        assert!(verify_vbv(&missing).is_err());
        let mut delay = out.bytes;
        delay[27]&=0xf8;
        delay[28..30].fill(0);
        assert!(verify_vbv(&delay).is_err());
        s.rate = Rate::Variable(12_000_000);
        let mut vbr = s.encode(&[p;7]).unwrap().bytes;
        vbr[10]&=0xe0;
        vbr[11]&=7;
        assert!(verify_vbv(&vbr).is_err());
    }

    #[test]
    fn buffer_limits() {
        let mut s = config();
        s.rate = Rate::Constant(80);
        let p = Picture { y:&[120;324],cb:&[20;81],cr:&[210;81] };
        assert!(s.encode(&[p]).is_err());
        s.rate = Rate::Variable(4_000_000);
        let out = s.encode(&[p;4]).unwrap();
        assert_eq!(out.vbv.pictures,4);
        assert!(!out.vbv.constant);
        assert_eq!(out.vbv.peak_bits,8*out.bytes.len() as u64);
        assert_eq!(out.vbv.minimum_after_removal_bits,0);
    }
}
