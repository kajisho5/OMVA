//! OP1a and OP-Atom. Header metadata and index structures follow ST 377-1.
//! Each picture starts an edit unit. Only the index survives between units.
use super::{adts,annex_b,bad,bytes,config,io,limit,offset,Packet};
use crate::h264::{rbsp,BitReader};
use crate::md5::Md5;
use crate::movie::{Movie,Track};
use crate::mxf::pcm::{batch,klv,pack,rate,Id,Line,Root,Set,Wave,AUDIO,INDEX,SOUND,TC,WAVE};
use crate::mxf::Pattern;
use crate::R;
use std::io::{Seek,SeekFrom,Write};

const PICTURE:Id = 0x060e2b34_04010101_01030202_01000000u128.to_be_bytes();
const MULTI:Id = 0x060e2b34_04010103_0d010301_027f0100u128.to_be_bytes();
const MAX_UNITS:usize = 4_000_000;
const PROPERTIES:&[(u16,u128)] = &[
    (0x3201,0x060e2b34_01010102_04010601_00000000),
    (0x3202,0x060e2b34_01010101_04010502_01000000),
    (0x3203,0x060e2b34_01010101_04010502_02000000),
    (0x3204,0x060e2b34_01010101_04010501_07000000),
    (0x3205,0x060e2b34_01010101_04010501_08000000),
    (0x3208,0x060e2b34_01010101_04010501_0b000000),
    (0x3209,0x060e2b34_01010101_04010501_0c000000),
    (0x320c,0x060e2b34_01010101_04010301_04000000),
    (0x320d,0x060e2b34_01010102_04010302_05000000),
    (0x320e,0x060e2b34_01010101_04010101_01000000),
    (0x3301,0x060e2b34_01010102_04010503_0a000000),
    (0x3302,0x060e2b34_01010101_04010501_05000000),
    (0x3308,0x060e2b34_01010102_04010501_10000000),
    (0x3d06,0x060e2b34_01010102_04020402_00000000),
    (0x3f01,0x060e2b34_01010104_06010104_060b0000),
    (0x8000,0x060e2b34_01010109_06010104_06100000),
    (0x8001,0x060e2b34_0101010e_04010606_010e0000),
    (0x8002,0x060e2b34_0101010e_04010606_020e0000),
];

#[derive(Clone,Copy)]
struct Rate { n:u32, d:u32 }

impl Rate {
    fn new(n:u64,d:u64) -> R<Self> {
        if n==0 || d==0 { return Err(bad("MXF requires a positive rational")); }
        let (mut g,mut r) = (n,d);
        while r!=0 { (g,r) = (r,g%r); }
        if n.max(d)/g>i32::MAX as u64 { return Err(limit("MXF rational exceeds 32 bits")); }
        Ok(Self { n:(n/g) as u32,d:(d/g) as u32 })
    }

    fn bytes(self) -> [u8;8] { ((u64::from(self.n)<<32)|u64::from(self.d)).to_be_bytes() }
}

fn label(version:u8,mapping:u8,variant:u8,wrapping:u8) -> Id {
    [6,14,43,52,4,1,1,version,13,1,3,1,2,mapping,variant,wrapping]
}

fn key(sound:bool,clip:bool) -> Id {
    [6,14,43,52,1,2,1,1,13,1,3,1,if sound {22} else {21},1,if clip {6} else {5},1]
}

struct Video {
    track:usize,
    delta:i64,
    delay:u8,
    rate:Rate,
    count:u64,
    width:u32,
    height:u32,
    aspect:Rate,
    depth:u32,
    chroma:u32,
    hevc:bool,
    coding:Id,
    container:Id,
}

impl Video {
    fn new(movie:&Movie,i:usize,clip:bool) -> R<Self> {
        let t = &movie.tracks[i];
        if !matches!(t.codec.as_str(),"h264"|"hevc") { return Err(limit("MXF picture requires AVC or HEVC")); }
        let delta = offset(movie,i)?;
        let [(_,duration)] = t.samples.durations().runs() else { return Err(limit("MXF requires a constant picture rate")); };
        let rate = Rate::new(t.timescale.into(),(*duration).into())?;
        let count = t.samples.count();
        if count>MAX_UNITS { return Err(limit("MXF exceeds four million pictures")); }
        let dts = delta+t.samples.start;
        if dts>0 || dts%i64::from(*duration)!=0 || -dts/i64::from(*duration)>254 {
            return Err(limit("MXF needs whole-frame decoding delay and a zero presentation origin"));
        }
        let delay = (-dts/i64::from(*duration)) as u8;
        let cfg = config(movie,i)?;
        let desc = movie.describe(i,0)?;
        let (width,height) = (desc.width.unwrap_or(0),desc.height.unwrap_or(0));
        let (x,y) = desc.pixel.unwrap_or((1,1));
        let aspect = Rate::new(u64::from(width)*u64::from(x),u64::from(height)*u64::from(y))?;
        let hevc = t.codec=="hevc";
        let wrap = if clip {2} else {1};
        // ST 381-3 Tables 2-4 and ST 381-5 Tables 2-4. Use byte streams.
        let (profile,depth,chroma,container) = if hevc {
            if cfg.len()<23 { return Err(bad("short MXF HEVC configuration")); }
            let depth = 8+u32::from(cfg[17]&7);
            let chroma = u32::from(cfg[16]&3);
            let profile = match (cfg[1]&31,chroma,depth) {
                (1,1,8)=>0x4110,(2,1,8..=10)=>0x4120,
                (4,1,12)=>0x4130,(4,2,8..=10)=>0x4220,(4,2,12)=>0x4230,
                (4,3,8)=>0x4310,(4,3,10)=>0x4320,(4,3,12)=>0x4330,
                _=>return Err(limit("unmapped MXF HEVC profile")),
            };
            (profile,depth,chroma,label(13,0x20,0x60,wrap))
        } else {
            if cfg.len()<9 || cfg[5]&31==0 { return Err(bad("missing MXF AVC configuration or SPS")); }
            let n = usize::from(u16::from_be_bytes([cfg[6],cfg[7]]));
            let unit = cfg.get(9..8+n).ok_or_else(|| bad("short AVC sequence parameter set"))?;
            let sps = crate::h264::parse_sps(&rbsp(unit))?;
            if !sps.frame_mbs_only_flag { return Err(limit("MXF writer requires progressive AVC")); }
            if sps.bit_depth_luma_minus8>6 || sps.bit_depth_luma_minus8!=sps.bit_depth_chroma_minus8 {
                return Err(limit("MXF requires uniform AVC depth of 8-14 bits"));
            }
            let profile = match (cfg[1],cfg[2]&0x10!=0) {
                (66,_) if cfg[2]&0x40!=0=>0x3111,(66,_)=>0x3110,(77,_)=>0x3120,
                (88,_)=>0x3130,(100,_)=>0x3140,(110,false)=>0x3150,(122,false)=>0x3160,
                (244,false)=>0x3170,(110,true)=>0x3220,(122,true)=>0x3230,(244,true)=>0x3240,
                (44,_)=>0x3250,_=>return Err(limit("unmapped MXF AVC profile")),
            };
            (profile,8+sps.bit_depth_luma_minus8,sps.chroma_format_idc,label(10,0x10,0x60,wrap))
        };
        if !(1..=3).contains(&chroma) { return Err(limit("MXF requires YCbCr pictures")); }
        let coding = [6,14,43,52,4,1,1,if hevc {13} else {10},4,1,2,2,1,(profile>>8) as u8,profile as u8,1];
        Ok(Self { track:i,delta,delay,rate,count:count as u64,width,height,aspect,depth,chroma,hevc,coding,container })
    }

    fn describe(&self,out:&mut Vec<u8>,root:&Root) {
        let mut d = Set::new(root.id(41));
        d.add(0x3006,1u32.to_be_bytes());
        d.add(0x3001,self.rate.bytes());
        d.add(0x3002,self.count.to_be_bytes());
        d.add(0x3004,self.container);
        d.add(0x3201,self.coding);
        for tag in [0x3202,0x3204,0x3208] {
            d.add(tag,self.height.to_be_bytes());
            d.add(tag+1,self.width.to_be_bytes());
        }
        d.add(0x320c,[0]);
        d.add(0x320d,[2u32,4,0,0].map(u32::to_be_bytes).concat());
        d.add(0x320e,self.aspect.bytes());
        d.add(0x3301,self.depth.to_be_bytes());
        d.add(0x3302,if self.chroma==3 {1u32} else {2}.to_be_bytes());
        d.add(0x3308,if self.chroma==1 {2u32} else {1}.to_be_bytes());
        d.add(0x8000,batch(&[root.id(43)]));
        d.write(out,0x28);
        let mut sub = Set::new(root.id(43));
        sub.add(if self.hevc {0x8002} else {0x8001},[self.delay]);
        if self.hevc {
            klv(out,0x060e2b34_02530101_0d010101_01018101u128.to_be_bytes(),&sub.0);
        } else { sub.write(out,0x6e); }
    }
}

// First slice type in the access unit. AVC syntax is in H.264 §7.3.3,
// HEVC PPS and slice segment syntax in H.265 §§7.3.2.3 and 7.3.6.
#[derive(Default)]
struct Headers { extra:BTreeMap<u32,u32> }
use std::collections::BTreeMap;

impl Headers {
    fn flags(&mut self,data:&[u8],hevc:bool,sync:bool) -> R<u8> {
        let mut flags = if sync {0x80} else {0};
        let mut rest = data;
        while let Some(start) = rest.windows(3).position(|w| w==[0,0,1]) {
            rest = &rest[start+3..];
            let Some(&b) = rest.first() else { return Err(bad("empty MXF NAL unit")); };
            let kind = if hevc {b>>1&63} else {b&31};
            if kind==if hevc {33} else {7} { flags |= 0x40; }
            let prefix = &rest[..rest.len().min(64)];
            let nal = prefix.windows(3).position(|w| w==[0,0,1]).map_or(prefix,|n| &prefix[..n]);
            if hevc {
                if kind>31 && kind!=34 { continue; }
                let body = nal.get(2..).ok_or_else(|| bad("short HEVC NAL unit"))?;
                let header = rbsp(body);
                let mut r = BitReader::new(&header);
                if kind==34 {
                    let id = r.ue()?;
                    if id>63 { return Err(bad("invalid HEVC PPS identifier")); }
                    r.ue()?;
                    r.bits(2)?;
                    self.extra.insert(id,r.bits(3)?);
                    continue;
                }
                if r.bit()?==0 { return Err(bad("expected first HEVC slice segment")); }
                if (16..=23).contains(&kind) { r.bit()?; }
                let n = *self.extra.get(&r.ue()?).ok_or_else(|| bad("missing HEVC PPS"))?;
                r.bits(n)?;
                let reference = if kind&1!=0 {4} else {0};
                return Ok(flags|match r.ue()? {
                    0=>0x33|reference,1=>0x22|reference,2=>if matches!(kind,19|20) {4} else {0},
                    _=>return Err(bad("invalid HEVC slice type")),
                });
            } else if matches!(kind,1|5) {
                let header = rbsp(nal.get(1..).ok_or_else(|| bad("short AVC NAL unit"))?);
                let mut r = BitReader::new(&header);
                r.ue()?;
                let reference = if b&0x60!=0 {4} else {0};
                return Ok(flags|match r.ue()? {
                    0|5=>0x22|reference,1|6=>0x33|reference,2|7=>if kind==5 {4} else {0},
                    _=>return Err(limit("unsupported AVC slice type in MXF")),
                });
            }
        }
        Err(bad("missing coded slice in MXF access unit"))
    }
}

struct Audio {
    track:usize,
    wave:Wave,
    swap:bool,
    packet:u32,
    container:Id,
    key:Id,
}

impl Audio {
    fn new(movie:&Movie,i:usize,clip:bool) -> R<Self> {
        let t = &movie.tracks[i];
        if offset(movie,i)?+t.samples.start!=0 || t.samples.shifts().runs().iter().any(|&(_,v)| v!=0) {
            return Err(limit("MXF sound must start at zero without preroll"));
        }
        let hz = t.sample_rate.ok_or_else(|| bad("missing audio rate"))?;
        let channels = t.channels.unwrap_or(0);
        if !(1..=8).contains(&channels) || !(8000..=192000).contains(&hz) || hz!=t.timescale {
            return Err(limit("MXF needs 1-8 channels and an 8-192 kHz sample clock"));
        }
        let (bits,packet) = match t.codec.as_str() {
            "pcm_s16le"|"pcm_s16be"=>(16,1),
            "pcm_s24le"|"pcm_s24be"=>(24,1),
            "pcm_s32le"|"pcm_s32be"=>(32,1),
            "aac"=>{
                if config(movie,i)?.first().map(|b| b>>3)!=Some(2) { return Err(limit("MXF requires AAC-LC")); }
                (0,1024)
            }
            "ac3"=>(0,1536),
            _=>return Err(limit("MXF sound requires integer PCM, AAC-LC or AC-3")),
        };
        let channels = channels as u16;
        let align = channels*(bits/8);
        let samples = t.samples.length() as u64;
        let wave = Wave { hz,channels,bits,align,samples };
        if samples==0 { return Err(bad("empty MXF sound track")); }
        let (container,key) = if packet==1 {
            if t.samples.bytes(0..t.samples.count())!=samples.checked_mul(align.into()).ok_or_else(|| limit("MXF PCM too long"))? {
                return Err(bad("PCM byte count disagrees with duration"));
            }
            let (mut container,mut id) = (WAVE,AUDIO);
            if !clip { container[14]=1; id[14]=1; }
            (container,id)
        } else {
            if !t.samples.durations().runs().iter().all(|&(_,n)| n==packet) {
                return Err(limit("MXF requires complete compressed audio packets"));
            }
            let wrap = if clip {2} else {1};
            let label = if packet==1024 { label(13,0x17,wrap,0) } else { label(2,4,0x40,wrap) };
            (label,key(true,clip))
        };
        Ok(Self { track:i,wave,packet,container,key,swap:t.codec.ends_with("be") })
    }

    fn describe(&self,out:&mut Vec<u8>,id:Id,track:u32) {
        if self.packet==1 {
            self.wave.describe(out,id,track,self.container);
            return;
        }
        // ST 381-2 §10.4, ST 381-4 §§6-9 and the SMPTE label for ATSC A/52.
        let mut d = Set::new(id);
        d.add(0x3006,track.to_be_bytes());
        d.add(0x3001,Rate { n:self.wave.hz,d:self.packet }.bytes());
        d.add(0x3002,(self.wave.samples/u64::from(self.packet)).to_be_bytes());
        d.add(0x3004,self.container);
        d.add(0x3d03,rate(self.wave.hz));
        d.add(0x3d07,u32::from(self.wave.channels).to_be_bytes());
        d.add(0x3d01,[0;4]);
        let coding = if self.packet==1024 { 0x060e2b34_0401010d_04020202_04040100u128 }
            else { 0x060e2b34_04010101_04020202_03020100u128 };
        d.add(0x3d06,coding.to_be_bytes());
        d.write(out,0x5e);
    }

    // ST 381-4 Annex A. The packet spanning a video boundary belongs to
    // the unit starting at that boundary. Record its fractional lead.
    fn boundary(&self,clock:Rate,n:u64) -> R<(u64,[u8;8])> {
        let total = u128::from(clock.d)*u128::from(self.wave.hz);
        let divisor = u128::from(clock.n)*u128::from(self.packet);
        let instant = total*u128::from(n);
        let pos = if self.packet==1 { (instant+divisor/2)/divisor } else { instant/divisor };
        let mut fraction = rate(0);
        if self.packet!=1 && !instant.is_multiple_of(divisor) {
            let lead = Rate::new((instant%divisor) as u64,total as u64)?;
            fraction[..4].copy_from_slice(&(-(lead.n as i32)).to_be_bytes());
            fraction[4..].copy_from_slice(&lead.d.to_be_bytes());
        }
        Ok((u64::try_from(pos).map_err(|_| limit("MXF audio position overflow"))?,fraction))
    }
}

struct Program {
    video:Option<Video>,
    audio:Option<Audio>,
    clock:Rate,
    count:u64,
    clip:bool,
    containers:Vec<Id>,
    root:Root,
}

impl Program {
    fn new(movie:&Movie,pattern:Pattern) -> R<Self> {
        let clip = pattern==Pattern::OpAtom;
        let mixed = movie.tracks.len()==2;
        if clip && mixed { return Err(limit("OP-Atom requires one essence track, use OP1a to combine sound and pictures")); }
        let (mut video,mut audio) = (None,None);
        for (i,t) in movie.tracks.iter().enumerate() {
            match t.kind {
                "video" if video.is_none()=>video = Some(Video::new(movie,i,clip)?),
                "audio" if audio.is_none()=>audio = Some(Audio::new(movie,i,clip || (!mixed && t.codec.starts_with("pcm_")))?),
                _=>return Err(limit("MXF supports one picture and one sound track")),
            }
        }
        let mut containers = vec![];
        let (clock,count,kind) = if let Some(v) = &video {
            containers.push(v.container);
            (v.rate,v.count,if mixed {13} else {6})
        } else if let Some(a) = &audio {
            let clock = Rate::new(a.wave.hz.into(),a.packet.into())?;
            (clock,a.wave.samples/u64::from(a.packet),if a.wave.channels==1 {8} else {9})
        } else { return Err(bad("MXF movie has no tracks")); };
        let pcm = audio.as_ref().is_some_and(|a| a.packet==1);
        if let Some(a) = &audio {
            // PCM can alternate integer sample counts at fractional picture
            // rates. A compressed stream must end on a packet boundary.
            let (end,fraction) = a.boundary(clock,count)?;
            if end!=a.wave.samples/u64::from(a.packet) || fraction!=rate(0) {
                return Err(limit(&format!("the sound has {} samples and the pictures last {end}, and in MXF both have to end together",a.wave.samples)));
            }
            containers.push(a.container);
        }
        if mixed { containers.push(MULTI); }
        let op = if clip { [6,14,43,52,4,1,1,2,13,1,2,1,16,0,0,0] }
            else { [6,14,43,52,4,1,1,1,13,1,2,1,1,1,if mixed {9} else {1},0] };
        let root = Root { prefix:[0;15],op,kind };
        let clip = clip || video.is_none() && pcm;
        if !(video.is_none() && pcm) && count>MAX_UNITS as u64 { return Err(limit("too many MXF edit units")); }
        Ok(Self {video,audio,clock,count,clip,containers,root})
    }

    fn header(&self,footer:u64) -> R<(Vec<u8>,u64)> {
        let root = &self.root;
        let mut meta = root.preface(&self.containers,PROPERTIES);
        let mut lines = vec![];
        let duration = self.count;
        let rate = self.clock.bytes();
        if self.video.is_some() {
            lines.push(Line {definition:PICTURE,key:key(false,self.clip),rate,duration,timecode:None});
        }
        if let Some(a) = &self.audio {
            lines.push(Line {definition:SOUND,key:a.key,rate,duration,timecode:None});
        }
        let (tc,frames) = if self.video.is_some() { (self.clock,self.count) } else {
            let ticks = u128::from(self.count)*u128::from(self.clock.d);
            let frames = (ticks*25+u128::from(self.clock.n)/2)/u128::from(self.clock.n);
            let frames = frames.max(1) as u64;
            let tc = Rate::new(frames.checked_mul(u64::from(self.clock.n)).ok_or_else(|| limit("MXF timecode overflow"))?,
                u64::try_from(ticks).map_err(|_| limit("MXF timecode overflow"))?)?;
            (tc,frames)
        };
        let rounded = u16::try_from((tc.n+tc.d/2)/tc.d).map_err(|_| limit("MXF timecode rate exceeds 16 bits"))?;
        if rounded==0 { return Err(limit("MXF picture rate below half a frame per second")); }
        lines.push(Line {definition:TC,key:[0;16],rate:tc.bytes(),duration:frames,timecode:Some(rounded)});
        let descriptor = if lines.len()==3 {40} else if self.video.is_some() {41} else {42};
        for material in [true,false] { root.package(&mut meta,material,&lines,descriptor); }
        if descriptor==40 {
            let mut d = Set::new(root.id(40));
            d.add(0x3001,rate);
            d.add(0x3004,MULTI);
            d.add(0x3f01,batch(&[root.id(41),root.id(42)]));
            d.write(&mut meta,0x44);
        }
        if let Some(v) = &self.video { v.describe(&mut meta,root); }
        if let Some(a) = &self.audio { a.describe(&mut meta,root.id(42),1+u32::from(self.video.is_some())); }
        let mut out = vec![];
        root.partition(&mut out,2,[0,0,footer,meta.len() as u64,0],&self.containers);
        out.extend(meta);
        let body = out.len() as u64;
        root.partition(&mut out,3,[body,0,footer,0,0],&self.containers);
        Ok((out,body))
    }
}

#[derive(Default)]
struct Row {
    start:u64,
    slice:u32,
    temporal:Option<i8>,
    key:i8,
    flags:u8,
    position:[u8;8],
}

fn index<W:Write>(program:&Program,rows:&[Row],out:&mut W) -> R<()> {
    let slice = program.video.is_some() && program.audio.is_some();
    let pos = slice && program.audio.as_ref().is_some_and(|a| a.packet!=1);
    let stride = 11+u32::from(slice)*4+u32::from(pos)*8;
    let reordered = rows.iter().any(|r| r.temporal!=Some(0));
    let mut delta = (1+u32::from(slice)).to_be_bytes().to_vec();
    delta.extend(6u32.to_be_bytes());
    delta.extend([if reordered {255} else {0},0,0,0,0,0]);
    if slice { delta.extend([u8::from(pos),1,0,0,0,0]); }
    // Local lengths have 16 bits. Keep even the longest row array below
    // that limit, and give successive segments distinct instance IDs.
    for (segment,part) in rows.chunks(2500).enumerate() {
        let mut id = program.root.id(6);
        id[11] ^= 1;
        id[12..].copy_from_slice(&(segment as u32).to_be_bytes());
        let mut set = Set::new(id);
        set.add(0x3f0b,program.clock.bytes());
        set.add(0x3f0c,((segment*2500) as u64).to_be_bytes());
        set.add(0x3f0d,(part.len() as u64).to_be_bytes());
        set.add(0x3f05,[0;4]);
        set.add(0x3f06,2u32.to_be_bytes());
        set.add(0x3f07,1u32.to_be_bytes());
        set.add(0x3f08,[u8::from(slice)]);
        set.add(0x3f0e,[u8::from(pos)]);
        set.add(0x3f09,&delta);
        let mut entries = (part.len() as u32).to_be_bytes().to_vec();
        entries.extend(stride.to_be_bytes());
        for r in part {
            let temporal = r.temporal.ok_or_else(|| bad("gap in MXF presentation times"))?;
            entries.extend([temporal as u8,r.key as u8,r.flags]);
            entries.extend(r.start.to_be_bytes());
            if slice { entries.extend(r.slice.to_be_bytes()); }
            if pos { entries.extend(r.position); }
        }
        set.add(0x3f0a,entries);
        let mut bytes = vec![];
        klv(&mut bytes,INDEX,&set.0);
        out.write_all(&bytes).map_err(io)?;
    }
    Ok(())
}

struct Body<'a,W> {
    out:&'a mut W,
    digest:Md5,
    length:u64,
}

impl<W:Write> Body<'_,W> {
    fn append(&mut self,data:&[u8]) -> R<()> {
        self.length = self.length.checked_add(data.len() as u64).filter(|&n| n<1<<56)
            .ok_or_else(|| limit("MXF essence exceeds seven-byte length"))?;
        self.digest.update(data);
        self.out.write_all(data).map_err(io)
    }

    fn frame(&mut self,key:Id,data:&[u8]) -> R<()> {
        if data.len()>=1<<24 { return Err(limit("MXF frame exceeds three-byte length")); }
        self.append(&key)?;
        self.append(&(0x83000000|data.len() as u32).to_be_bytes())?;
        self.append(data)
    }
}

fn pcm_reader<'a>(movie:&'a Movie,t:&'a Track,a:&'a Audio) -> impl FnMut(usize)->R<Vec<u8>>+'a {
    let mut extents = t.samples.extents();
    let mut held = 0..0;
    move |count| {
        let mut buf = vec![0;count];
        let mut dest = &mut buf[..];
        while !dest.is_empty() {
            if held.is_empty() { held = extents.next().ok_or_else(|| bad("short MXF PCM track"))?; }
            let n = (held.end-held.start).min(dest.len() as u64) as usize;
            movie.read(held.start,&mut dest[..n])?;
            held.start += n as u64;
            dest = &mut dest[n..];
        }
        if a.swap {
            for word in buf.chunks_exact_mut(usize::from(a.wave.bits/8)) { word.reverse(); }
        }
        Ok(buf)
    }
}

fn write_body<W:Write>(movie:&Movie,p:&Program,body:&mut Body<'_,W>) -> R<Vec<Row>> {
    let mut pcm = p.audio.as_ref().filter(|a| a.packet==1).map(|a| pcm_reader(movie,&movie.tracks[a.track],a));
    if p.video.is_none() {
        if let (Some(read),Some(a)) = (&mut pcm,&p.audio) {
            let mut left = a.wave.samples;
            while left>0 {
                let n = left.min(8192);
                body.append(&read(n as usize*usize::from(a.wave.align))?)?;
                left -= n;
            }
            return Ok(vec![]);
        }
    }
    let mut headers = Headers::default();
    let mut video = p.video.as_ref().map(|v| movie.tracks[v.track].samples.iter());
    let mut rows:Vec<Row> = Vec::new();
    let mut last_key = None;
    for n in 0..p.count as usize {
        if n==rows.len() { rows.push(Row::default()); }
        rows[n].start = body.length;
        if let (Some(v),Some(samples)) = (&p.video,&mut video) {
            let sample = samples.next().ok_or_else(|| bad("short MXF picture track"))?;
            let dts = sample.time+v.delta;
            let pts = dts+i64::from(sample.shift);
            let unit = i64::from(sample.duration);
            if pts<0 || pts%unit!=0 || pts/unit>=p.count as i64 {
                return Err(limit("MXF needs picture PTS on the complete zero-based edit grid"));
            }
            let shown = (pts/unit) as usize;
            let displacement = i8::try_from(n as i64-shown as i64).map_err(|_| limit("MXF temporal displacement exceeds eight bits"))?;
            // The temporal offset is indexed by display order. All other
            // fields in the same row describe the unit in storage order.
            // Grow on actual media. A verified signed offset can require
            // at most another 128 entries, even for an untrusted count.
            if shown>=rows.len() { rows.resize_with(shown+1,Row::default); }
            if rows[shown].temporal.replace(displacement).is_some() { return Err(bad("duplicate MXF picture PTS")); }
            let packet = Packet {track:v.track,sample,dts,pts};
            let data = annex_b(movie,packet,&[])?;
            let flags = headers.flags(&data,v.hevc,sample.sync)?;
            if sample.sync { last_key = Some(n); }
            let back = n-last_key.ok_or_else(|| limit("MXF picture track must begin at random access"))?;
            rows[n].flags = flags | if back>128 {8} else {0};
            rows[n].key = -(back.min(128) as i16) as i8;
            if p.clip { body.append(&data)?; } else { body.frame(key(false,false),&data)?; }
            rows[n].slice = u32::try_from(body.length-rows[n].start).map_err(|_| limit("MXF slice offset overflow"))?;
        } else {
            rows[n].flags = 0x80;
            rows[n].temporal = Some(0);
        }
        if let Some(a) = &p.audio {
            let (start,position) = a.boundary(p.clock,n as u64)?;
            let (end,_) = a.boundary(p.clock,n as u64+1)?;
            let data = if let Some(read) = &mut pcm {
                let size = (end-start).checked_mul(u64::from(a.wave.align)).filter(|&v| v<1<<24)
                    .ok_or_else(|| limit("MXF audio element too large"))?;
                read(size as usize)?
            } else {
                let t = &movie.tracks[a.track];
                let mut data = Vec::new();
                for sample in t.samples.range(start as usize..end as usize) {
                    let packet = Packet { track:a.track,sample,dts:sample.time,pts:sample.time };
                    let coded = if a.packet==1024 { adts(movie,packet)? } else { bytes(movie,sample)? };
                    if data.len()+coded.len()>=1<<24 { return Err(limit("MXF compressed sound element too large")); }
                    data.extend(coded);
                }
                rows[n].position = if start==end { rate(0) } else { position };
                data
            };
            if p.clip { body.append(&data)?; } else { body.frame(a.key,&data)?; }
        }
    }
    Ok(rows)
}

pub fn write<W:Write+Seek>(movie:&Movie,out:&mut W,pattern:Pattern) -> R<()> {
    let mut program = Program::new(movie,pattern)?;
    let (placeholder,body_at) = program.header(0)?;
    out.seek(SeekFrom::Start(0)).map_err(io)?;
    out.write_all(&placeholder).map_err(io)?;
    if program.clip {
        let id = if program.video.is_some() { key(false,true) }
            else { program.audio.as_ref().ok_or_else(|| bad("empty MXF clip"))?.key };
        out.write_all(&id).map_err(io)?;
        out.write_all(&[0;8]).map_err(io)?;
    }
    let mut body = Body {out,digest:Md5::default(),length:0};
    body.digest.update(&placeholder);
    let rows = write_body(movie,&program,&mut body)?;
    let length = body.length;
    // Deterministic UUIDv8 namespace for this material. IDs 1..43 label
    // metadata objects. No wall clock or machine identifier enters the file.
    let mut id = body.digest.finish();
    id[6] = (id[6]&15)|128;
    id[8] = (id[8]&63)|128;
    program.root.prefix.copy_from_slice(&id[..15]);
    let footer = out.stream_position().map_err(io)?;
    let root = &program.root;
    let mut pack_bytes = vec![];
    root.partition(&mut pack_bytes,4,[footer,body_at,footer,0,0],&program.containers);
    out.write_all(&pack_bytes).map_err(io)?;
    let index_at = out.stream_position().map_err(io)?;
    if rows.is_empty() {
        let wave = &program.audio.as_ref().ok_or_else(|| bad("MXF has no index"))?.wave;
        out.write_all(&wave.index(root.id(6))).map_err(io)?;
    } else { index(&program,&rows,out)?; }
    let index_size = out.stream_position().map_err(io)?.checked_sub(index_at).ok_or_else(|| bad("invalid MXF index position"))?;
    let mut rip = vec![];
    for (sid,offset) in [(0u32,0),(1,body_at),(0,footer)] {
        rip.extend(sid.to_be_bytes());
        rip.extend(offset.to_be_bytes());
    }
    rip.extend(60u32.to_be_bytes());
    let mut bytes = vec![];
    klv(&mut bytes,pack(17,1),&rip);
    out.write_all(&bytes).map_err(io)?;
    let end = out.stream_position().map_err(io)?;
    pack_bytes.clear();
    root.partition(&mut pack_bytes,4,[footer,body_at,footer,0,index_size],&program.containers);
    out.seek(SeekFrom::Start(footer)).map_err(io)?;
    out.write_all(&pack_bytes).map_err(io)?;
    let (header,_) = program.header(footer)?;
    if header.len()!=placeholder.len() { return Err(bad("MXF header changed size")); }
    out.seek(SeekFrom::Start(0)).map_err(io)?;
    out.write_all(&header).map_err(io)?;
    if program.clip {
        out.seek(SeekFrom::Current(16)).map_err(io)?;
        out.write_all(&((0x87u64<<56)|length).to_be_bytes()).map_err(io)?;
    }
    out.seek(SeekFrom::Start(end)).map_err(io)?;
    Ok(())
}
