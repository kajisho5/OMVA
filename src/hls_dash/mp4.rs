//! ISO BMFF initialization and moof-relative single-track fragments.
use crate::movie::{Movie,Track,Sample};
use super::{bad,no,R,cipher::Aes};

fn word(bytes:&mut Vec<u8>,x:u32) { bytes.extend(x.to_be_bytes()); }
fn start(bytes:&mut Vec<u8>,name:&[u8;4]) -> usize {
    let pos = bytes.len();
    word(bytes,0);
    bytes.extend(name);
    pos
}
fn finish(bytes:&mut [u8],pos:usize) {
    let len = (bytes.len()-pos) as u32;
    bytes[pos..pos+4].copy_from_slice(&len.to_be_bytes());
}
fn full(bytes:&mut Vec<u8>,name:&[u8;4],flags:u32,words:&[u32]) {
    let pos = start(bytes,name);
    word(bytes,flags);
    for &x in words { word(bytes,x); }
    finish(bytes,pos);
}
fn matrix(out:&mut Vec<u8>) {
    for x in [65536,0,0,0,65536,0,0,0,1<<30] { word(out,x); }
}

pub(super) struct Source<'a> {
    pub movie:&'a Movie,pub track:&'a Track,pub samples:Vec<Sample>,
    pub entry:&'a [u8],pub codec:String,pub nal:usize,bias:i64,
}

impl<'a> Source<'a> {
    pub fn read(movie:&'a Movie,t:&'a Track) -> R<Self> {
        if t.entries.len()!=1 || t.timescale==0 || t.samples.count()==0 || t.samples.count()>1_000_000 {
            return Err(no("need a single codec description and 1..1000000 samples per track"));
        }
        let (name,range) = &t.entries[0];
        let entry = movie.moov.get(range.clone()).ok_or_else(|| bad("sample entry outside movie"))?;
        if entry.len()<36 || entry.len()>1<<20 || &entry[4..8]!=name { return Err(bad("invalid sample entry")); }
        let (codec,nal) = match name {
            b"avc1"|b"avc3" => {
                let mut rest = entry.get(86..).ok_or_else(|| bad("short AVC visual entry"))?;
                loop {
                    if rest.len()<8 { return Err(bad("missing AVC configuration")); }
                    let n = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
                    if n<8 || n>rest.len() { return Err(bad("embedded AVC box size")); }
                    if &rest[4..8]==b"avcC" {
                        if n<15 || rest[8]!=1 { return Err(bad("invalid avcC")); }
                        break (format!("avc{}.{:02X}{:02X}{:02X}",name[3] as char,rest[9],rest[10],rest[11]),usize::from(rest[12]&3)+1);
                    }
                    rest = &rest[n..];
                }
            },
            b"mp4a" if t.codec=="aac" => (audio_codec(entry)?,0),
            _ => return Err(no("expected avc1/avc3 video or mp4a AAC")),
        };
        let samples:Vec<_> = t.samples.iter().collect();
        if samples.len()!=t.samples.count() || !samples[0].sync { return Err(bad("missing first sync sample")); }
        for sample in &samples {
            if sample.duration==0 || sample.size==0 || sample.entry!=0 || sample.time<0 ||
                sample.offset.checked_add(u64::from(sample.size)).is_none_or(|v| v>movie.len) {
                return Err(bad("invalid MP4 sample time, offset or size"));
            }
        }
        // A negative ctts minimum implies decode preroll. Move this origin
        // into the edit so a fragment reader knows it before its first trun.
        let bias = samples.iter().map(|s| -i64::from(s.shift)).max().unwrap_or(0).max(0);
        Ok(Self { movie,track:t,samples,entry,codec,nal,bias })
    }

    pub fn init(&self,kid:Option<[u8;16]>) -> R<Vec<u8>> {
        let t = self.track;
        let video = self.nal!=0;
        let (w,h) = (t.width.unwrap_or(0),t.height.unwrap_or(0));
        if video && (w==0 || h==0 || w>65535 || h>65535) { return Err(bad("bad AVC dimensions")); }
        let mut b = Vec::new();
        let f = start(&mut b,b"ftyp");
        b.extend(b"iso6\0\0\0\x01iso6isommp41dash");
        finish(&mut b,f);
        let moov = start(&mut b,b"moov");
        let mvhd = start(&mut b,b"mvhd");
        for v in [0,0,0,self.movie.timescale,0,65536,1<<24,0,0] { word(&mut b,v); }
        matrix(&mut b);
        b.extend([0;24]);
        word(&mut b,2);
        finish(&mut b,mvhd);
        let trak = start(&mut b,b"trak");
        let tkhd = start(&mut b,b"tkhd");
        for v in [7,0,0,1,0,0,0,0,0,if video { 0 } else { 1<<24 }] { word(&mut b,v); }
        matrix(&mut b);
        word(&mut b,w<<16);
        word(&mut b,h<<16);
        finish(&mut b,tkhd);
        let edits = t.edits.as_deref().unwrap_or_default();
        if !edits.is_empty() || self.bias!=0 {
            if edits.len()>65535 || edits.iter().any(|e| e.media_rate!=65536) { return Err(no("invalid or non-unit media edits")); }
            let edts = start(&mut b,b"edts");
            let elst = start(&mut b,b"elst");
            word(&mut b,1<<24);
            word(&mut b,edits.len().max(1) as u32);
            if edits.is_empty() {
                let duration = self.samples.iter().map(|s| u128::from(s.duration)).sum::<u128>()*u128::from(self.movie.timescale);
                let ticks = u64::try_from(duration.div_ceil(u128::from(t.timescale))).map_err(|_| bad("edit duration overflow"))?;
                b.extend(ticks.to_be_bytes());
                b.extend(self.bias.to_be_bytes());
                word(&mut b,65536);
            }
            for e in edits {
                b.extend(e.segment_duration.to_be_bytes());
                let time = if e.media_time<0 { e.media_time } else {
                    e.media_time.checked_add(self.bias).ok_or_else(|| bad("edit time overflow"))?
                };
                b.extend(time.to_be_bytes());
                word(&mut b,e.media_rate);
            }
            finish(&mut b,elst);
            finish(&mut b,edts);
        }
        let mdia = start(&mut b,b"mdia");
        full(&mut b,b"mdhd",0,&[0,0,t.timescale,0,0x55c40000]);
        let hdlr = start(&mut b,b"hdlr");
        b.extend([0;8]);
        b.extend(t.handler);
        b.extend([0;12]);
        b.extend(b"OMVA\0");
        finish(&mut b,hdlr);
        let minf = start(&mut b,b"minf");
        if video { full(&mut b,b"vmhd",1,&[0;2]); } else { full(&mut b,b"smhd",0,&[0]); }
        let dinf = start(&mut b,b"dinf");
        let dref = start(&mut b,b"dref");
        word(&mut b,0);
        word(&mut b,1);
        full(&mut b,b"url ",1,&[]);
        finish(&mut b,dref);
        finish(&mut b,dinf);
        let stbl = start(&mut b,b"stbl");
        let stsd = start(&mut b,b"stsd");
        word(&mut b,0);
        word(&mut b,1);
        let entry = b.len();
        b.extend(self.entry);
        b[entry+14..entry+16].copy_from_slice(&1u16.to_be_bytes());
        if let Some(id) = kid {
            b[entry+4..entry+8].copy_from_slice(if video { b"encv" } else { b"enca" });
            let sinf = start(&mut b,b"sinf");
            let frma = start(&mut b,b"frma");
            b.extend(&self.entry[4..8]);
            finish(&mut b,frma);
            full(&mut b,b"schm",0,&[u32::from_be_bytes(*b"cbcs"),65536]);
            let schi = start(&mut b,b"schi");
            let tenc = start(&mut b,b"tenc");
            word(&mut b,1<<24);
            b.extend([0,if video { 0x19 } else { 0 },1,16]);
            b.extend(id);
            for pos in [tenc,schi,sinf,entry] { finish(&mut b,pos); }
        }
        finish(&mut b,stsd);
        for id in [b"stts",b"stsc",b"stsz",b"stco"] {
            full(&mut b,id,0,if id==b"stsz" { &[0,0] } else { &[0] });
        }
        for pos in [stbl,minf,mdia,trak] { finish(&mut b,pos); }
        let mvex = start(&mut b,b"mvex");
        full(&mut b,b"trex",0,&[1,1,0,0,0]);
        finish(&mut b,mvex);
        finish(&mut b,moov);
        Ok(b)
    }

    pub fn media(&self,range:std::ops::Range<usize>,seq:u32,crypt:Option<(&Aes,u128)>) -> R<Vec<u8>> {
        let first = range.start;
        let samples = &self.samples[range];
        if samples.is_empty() || samples.len()>65536 { return Err(no("empty or oversized media fragment")); }
        let size = samples.iter().map(|s| u64::from(s.size)).sum::<u64>();
        if size>64<<20 { return Err(no("media fragment exceeds 64 MiB")); }
        let mut b = Vec::new();
        let moof = start(&mut b,b"moof");
        full(&mut b,b"mfhd",0,&[seq]);
        let traf = start(&mut b,b"traf");
        full(&mut b,b"tfhd",0x20000,&[1]);
        let dts = samples[0].time as u64;
        full(&mut b,b"tfdt",1<<24,&[(dts>>32) as u32,dts as u32]);
        let trun = start(&mut b,b"trun");
        word(&mut b,0xf01);
        word(&mut b,samples.len() as u32);
        let offset = b.len();
        word(&mut b,0);
        let mut aux = Vec::new();
        let mut sizes = Vec::new();
        let mut data = Vec::with_capacity(size as usize);
        for (i,s) in samples.iter().enumerate() {
            word(&mut b,s.duration);
            word(&mut b,s.size);
            word(&mut b,if s.sync { 0x02000000 } else { 0x01010000 });
            word(&mut b,(i64::from(s.shift)+self.bias) as u32);
            let start = data.len();
            data.resize(start+s.size as usize,0);
            self.movie.read(s.offset,&mut data[start..])?;
            if let Some((aes,base)) = crypt {
                let nonce = base.checked_add((first+i) as u128).ok_or_else(|| bad("sample IV overflow"))?;
                let iv = aes.vector(nonce);
                let before = aux.len();
                aux.extend(iv);
                let pairs = aes.sample(&mut data[start..],iv,self.nal)?;
                if self.nal!=0 {
                    aux.extend((pairs.len() as u16).to_be_bytes());
                    for (clear,encrypted) in pairs { aux.extend(clear.to_be_bytes()); aux.extend(encrypted.to_be_bytes()); }
                }
                sizes.push(u8::try_from(aux.len()-before).map_err(|_| bad("cbcs record too long"))?);
            }
        }
        finish(&mut b,trun);
        if crypt.is_some() {
            let saiz = start(&mut b,b"saiz");
            b.extend([0;5]);
            word(&mut b,samples.len() as u32);
            b.extend(sizes);
            finish(&mut b,saiz);
            let aux_at = b.len()+20+16;
            full(&mut b,b"saio",0,&[1,aux_at as u32]);
            let senc = start(&mut b,b"senc");
            word(&mut b,if self.nal==0 { 0 } else { 2 });
            word(&mut b,samples.len() as u32);
            b.extend(aux);
            finish(&mut b,senc);
        }
        finish(&mut b,traf);
        finish(&mut b,moof);
        let rel = (b.len()+8) as u32;
        b[offset..offset+4].copy_from_slice(&rel.to_be_bytes());
        let mdat = start(&mut b,b"mdat");
        b.extend(data);
        finish(&mut b,mdat);
        Ok(b)
    }
}

fn descriptor(data:&[u8],tag:u8) -> R<&[u8]> {
    if data.first()!=Some(&tag) { return Err(bad("unexpected MPEG-4 descriptor tag in esds")); }
    let mut len = 0usize;
    for (i,&byte) in data.iter().enumerate().skip(1).take(4) {
        len = len*128+usize::from(byte&127);
        if byte&128==0 {
            return data.get(i+1..i+1+len).ok_or_else(|| bad("esds descriptor exceeds container"));
        }
    }
    Err(bad("invalid esds descriptor length"))
}

fn audio_codec(entry:&[u8]) -> R<String> {
    // ISO/IEC 14496-1 ES_Descriptor and RFC 6381 section 3.3.
    let offset = match u16::from_be_bytes([entry[16],entry[17]]) {
        0 => 36,1 => 52,2 => 72,_ => return Err(no("unknown audio sample entry version")),
    };
    let mut data = entry.get(offset..).ok_or_else(|| bad("short audio entry"))?;
    let mut wave = false;
    while data.len()>=8 {
        let len = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
        if len<8 || len>data.len() { return Err(bad("audio child box exceeds sample entry")); }
        if &data[4..8]==b"wave" && !wave {
            wave = true;
            data = &data[8..len];
            continue;
        }
        if &data[4..8]==b"esds" && len>=12 {
            let es = descriptor(&data[12..len],3)?;
            let flags = *es.get(2).ok_or_else(|| bad("short ES descriptor"))?;
            let mut at = if flags&128==0 { 3 } else { 5 };
            if flags&64!=0 { at+=1+usize::from(*es.get(at).ok_or_else(|| bad("short ES URL"))?); }
            if flags&32!=0 { at+=2; }
            let config = descriptor(es.get(at..).ok_or_else(|| bad("short ES fields"))?,4)?;
            if config.len()<13 { return Err(bad("short decoder configuration")); }
            if matches!(config[0],0x66..=0x68) { return Ok(format!("mp4a.{:02X}",config[0])); }
            if config[0]!=0x40 { return Err(no("expected MPEG-4 audio")); }
            let asc = descriptor(&config[13..],5)?;
            if asc.len()<2 { return Err(bad("short AudioSpecificConfig")); }
            let mut obj = asc[0]>>3;
            if obj==31 { obj = 32+((asc[0]&7)<<3)+(asc[1]>>5); }
            if obj==0 { return Err(bad("reserved audio object type")); }
            return Ok(format!("mp4a.40.{obj}"));
        }
        data = &data[len..];
    }
    Err(bad("AAC configuration missing from sample entry"))
}
