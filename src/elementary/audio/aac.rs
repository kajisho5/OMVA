//! ISO/IEC 13818-7:2006 §§6.2, 8.1.3.2 and Tables 5–10, 25, 36.
//! For MPEG-4 use OMVA's transport and AudioSpecificConfig conventions.
use super::*;
use sample_entry::AAC_RATES;

#[derive(Clone,Copy,Debug,PartialEq)]
struct Config {
    mpeg2:bool,
    profile:u8,
    index:u8,
    layout:u8,
}

impl Config {
    fn check(self) -> R<Self> {
        if self.index as usize>=AAC_RATES.len() || (self.mpeg2 && (self.profile==3 || self.index==12)) {
            return Err(invalid("reserved ADTS profile or sample rate"));
        }
        Ok(self)
    }

    fn header(self,bytes:usize) -> R<[u8;7]> {
        if !(1..=8184).contains(&bytes) { return Err(unsupported("ADTS needs 1 to 8184 bytes per raw AAC block")); }
        let len=bytes+7;
        // No padding, no CRC, one raw block. Fullness 0x7ff declares VBR.
        Ok([0xff,if self.mpeg2 {0xf9} else {0xf1},
            (self.profile<<6)|(self.index<<2)|(self.layout>>2),
            (self.layout<<6)|(len>>11) as u8,(len>>3) as u8,(len<<5) as u8|0x1f,0xfc])
    }

    fn movie(self,program:Option<&[u8]>) -> R<(Vec<u8>,u32)> {
        let mut asc=vec![(self.profile+1)<<3|self.index>>1,self.index<<7|self.layout<<3];
        let channels=match self.layout {
            0 => {
                let d=program.ok_or_else(||unsupported("ADTS needs a leading program config for layout 0"))?;
                let (config,n)=self.program(d,true)?;
                asc.extend(config);
                n
            }
            7 => 8,
            n => u16::from(n),
        };
        let rate=AAC_RATES[self.index as usize];
        let oti=if self.mpeg2 {0x66+self.profile} else {0x40};
        let entry=new_entries::sound(b"mp4a",&new_entries::esds(oti,true,&asc)?,rate,channels,16)?;
        Ok((entry,rate))
    }

    // A program_config_element starts after a three-bit ID in ADTS and at
    // a byte boundary in the ASC. Re-align before the comment, not after it.
    fn program(self,d:&[u8],to_movie:bool) -> R<(Vec<u8>,u16)> {
        let mut bits=Bits { d,bit:0 };
        if to_movie && bits.take(3)?!=5 { return Err(unsupported("missing leading AAC program config")); }
        let first=bits.bit;
        bits.bit+=4;
        if bits.take(2)?!=self.profile as usize || bits.take(4)?!=self.index as usize {
            return Err(invalid("AAC program and header disagree on profile or rate"));
        }
        let elements=bits.take(4)?+bits.take(4)?+bits.take(4)?;
        let lfe=bits.take(2)?;
        let associated=bits.take(3)?;
        let coupling=bits.take(4)?;
        for n in [4,4,3] { bits.optional(n)?; }
        let mut count=elements+lfe;
        for _ in 0..elements {
            count+=bits.take(1)?;
            bits.bit+=4;
        }
        if count==0 { return Err(invalid("AAC program has no channels")); }
        bits.bit+=(lfe+associated)*4+coupling*5;
        let end=bits.bit;
        let comment=end.div_ceil(8);
        let n=usize::from(*d.get(comment).ok_or_else(||invalid("incomplete AAC program configuration"))?);
        let tail=d.get(comment..comment+1+n).ok_or_else(||invalid("truncated AAC program comment"))?;
        let start=if to_movie {0} else {3};
        let mut result=vec![0;(end-first+start).div_ceil(8)];
        if !to_movie { result[0]=5<<5; }
        for i in first..end {
            let j=start+i-first;
            result[j/8]|=((d[i/8]>>(7-i%8))&1)<<(7-j%8);
        }
        result.extend(tail);
        Ok((result,count as u16))
    }

    fn from_asc(asc:&[u8],oti:Option<u8>) -> R<(Config,Vec<u8>)> {
        let mut bits=Bits { d:asc,bit:0 };
        let mut object=bits.take(5)?;
        let index=match bits.take(4)? {
            15 => {
                let rate=bits.take(24)? as u32;
                AAC_RATES.iter().position(|&r|r==rate).ok_or_else(||unsupported("AAC frequency has no ADTS index"))?
            }
            n => n,
        };
        let layout=bits.take(4)?;
        if matches!(object,5|29) {
            // SBR / PS. ADTS signals the core coding rate and the core
            // object. The extension data is in the raw blocks.
            if bits.take(4)?==15 { bits.take(24)?; }
            object=bits.take(5)?;
        }
        if !(1..=4).contains(&object) || layout>7 || bits.take(3)?!=0 {
            return Err(unsupported("ADTS needs an AAC core with 1024 samples, no core coder delay and layout 0 to 7"));
        }
        let profile=object as u8-1;
        let mpeg2=matches!(oti,Some(0x66..=0x68));
        if mpeg2 && oti!=Some(0x66+profile) { return Err(invalid("MPEG-2 AAC object and profile disagree")); }
        let config=Config { mpeg2,profile,index:index as u8,layout:layout as u8 }.check()?;
        let program=if layout!=0 { Vec::new() } else {
            if bits.bit%8!=0 { return Err(unsupported("unaligned AAC program configuration in sample entry")); }
            config.program(&asc[bits.bit/8..],false)?.0
        };
        Ok((config,program))
    }
}

fn parse(d:&[u8]) -> R<(Config,usize)> {
    if d.len()<7 || d[0]!=0xff || d[1]&0xf6!=0xf0 { return Err(invalid("missing ADTS header or nonzero layer")); }
    let config=Config { mpeg2:d[1]&8!=0,profile:d[2]>>6,index:(d[2]>>2)&15,layout:(d[2]&1)<<2|d[3]>>6 }.check()?;
    let length=(usize::from(d[3]&3)<<11)|(usize::from(d[4])<<3)|usize::from(d[5]>>5);
    if length<=7 || length>d.len() { return Err(invalid("empty or incomplete ADTS frame")); }
    Ok((config,length))
}

fn blocks(d:&[u8],mut push:impl FnMut(usize,usize)->R<()>) -> R<()> {
    let extra=usize::from(d[6]&3);
    let protected=d[1]&1==0;
    if extra==0 {
        let first=if protected {9} else {7};
        if d.len()<=first { return Err(invalid("ADTS frame has no raw block")); }
        return push(first,d.len()-first);
    }
    if !protected { return Err(unsupported("multiple AAC blocks without ADTS positions require parsing the AAC payload")); }
    // Positions count from the start of the first raw block. Each block
    // has a trailing CRC that must not become part of a movie sample.
    let first=9+2*extra;
    if d.len()<first || checksum(d[..first].iter())!=0 { return Err(invalid("ADTS position header CRC mismatch")); }
    let mut start=first;
    for i in 0..=extra {
        let end=if i==extra {d.len()} else {
            first+usize::from(u16::from_be_bytes([d[7+2*i],d[8+2*i]]))
        };
        if end<=start+2 || end>d.len() { return Err(invalid("invalid ADTS raw block position")); }
        push(start,end-start-2)?;
        start=end;
    }
    Ok(())
}

pub(super) fn read(data:Input) -> R<Stream> {
    let mut window=Window::default();
    let mut samples=Samples::default();
    let mut fixed=None;
    let mut entry=None;
    let mut protected=false;
    let mut tags=0;
    let mut pos=0;
    while pos<data.length() {
        let d=window.get(&data,pos,8191)?;
        if d.starts_with(b"ID3") || d.starts_with(b"TAG") || d.starts_with(b"APETAGEX") {
            let end=mpeg_audio::tags_end(&data,pos)?;
            if end==pos { return Err(at(pos,invalid("broken tag between ADTS frames"))); }
            tags+=end-pos;
            pos=end;
            continue;
        }
        let (current,length)=parse(d).map_err(|e|at(pos,e))?;
        // The first 28 bits are the fixed header, including protection_absent.
        let head=[d[0],d[1],d[2],d[3]&0xf0];
        if fixed.is_some_and(|prior|prior!=head) { return Err(at(pos,unsupported("ADTS fixed header changed"))); }
        fixed=Some(head);
        protected|=d[1]&1==0;
        blocks(&d[..length],|start,size| {
            if entry.is_none() { entry=Some(current.movie(Some(&d[start..start+size]))?); }
            add(&mut samples,pos+start as u64,size,1024)
        }).map_err(|e|at(pos,e))?;
        pos+=length as u64;
    }
    let (entry,rate)=entry.ok_or_else(||invalid("no ADTS audio frames"))?;
    let mut left_out=vec!["ADTS framing, fullness and identification bits".to_string()];
    if tags!=0 { left_out.push(format!("{tags} bytes of tags around AAC frames")); }
    if protected { left_out.push("ADTS payload checksums (not verified)".to_string()); }
    Ok(stream(data,entry,rate,samples,left_out))
}

pub(super) fn write(movie:&Movie,track:&Track,out:&mut dyn Write) -> R<()> {
    let d=entry(movie,track)?;
    let es=sample_entry::read_esds(d,track.stsd_version,0,d.len());
    let (config,mut program)=Config::from_asc(&es.asc,es.object_type_indication)?;
    for sample in track.samples.iter() {
        if sample.size>8184 { return Err(at(sample.offset,unsupported("AAC block exceeds the ADTS 13-bit frame length"))); }
        let data=packet(movie,&sample)?;
        if !program.is_empty() && data[0]>>5==5 {
            if !data.starts_with(&program) { return Err(at(sample.offset,unsupported("conflicting AAC program configurations"))); }
            program.clear();
        }
        let head=config.header(data.len()+program.len()).map_err(|e|at(sample.offset,e))?;
        out.write_all(&head).map_err(write_failed)?;
        out.write_all(&program).map_err(write_failed)?;
        out.write_all(&data).map_err(write_failed)?;
        program.clear();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lc_headers() {
        let (config,_)=Config::from_asc(&[0x12,0x10],Some(0x40)).unwrap();
        let header=config.header(4).unwrap();
        assert_eq!(header,[0xff,0xf1,0x50,0x80,1,0x7f,0xfc]);
        assert!(config.header(8185).is_err());
        let mut d=header.to_vec();
        d.extend([0;4]);
        let stream=read(memory(d.repeat(3))).unwrap();
        assert_eq!((stream.scale,stream.samples.length()),(44100,3072));
        let offsets:Vec<_>=stream.samples.iter().map(|s|(s.offset,s.size)).collect();
        assert_eq!(offsets,[(7,4),(18,4),(29,4)]);
        for n in 0..d.len() { assert!(read(memory(d[..n].to_vec())).is_err()); }
        let mut changed=d.repeat(2);
        changed[d.len()+2]^=4;
        assert!(read(memory(changed)).is_err());
    }

    #[test]
    fn program_alignment_and_comment() {
        // AAC-LC 44100 Hz. One front channel pair, tag 0, one comment byte.
        let asc=[0x12,0,5,4,0,0,0x20,1,0x61];
        let (config,pce)=Config::from_asc(&asc,Some(0x40)).unwrap();
        assert_eq!(pce,[0xa0,0xa0,0x80,0,4,0,1,0x61]);
        let (entry,_)=config.movie(Some(&pce)).unwrap();
        assert_eq!(sample_entry::read_esds(&entry,0,0,entry.len()).asc,asc);
        for n in 0..pce.len() { assert!(config.movie(Some(&pce[..n])).is_err()); }
    }

    #[test]
    fn two_positions_and_crc() {
        let mut d=vec![0xff,0xf8,0x50,0x80,2,0x3f,0xfd,0,3];
        d.extend(checksum(d.iter()).to_be_bytes());
        d.extend([0;6]);
        let stream=read(memory(d.clone())).unwrap();
        let offsets:Vec<_>=stream.samples.iter().map(|s|(s.offset,s.size)).collect();
        assert_eq!(offsets,[(11,1),(14,1)]);
        d[8]^=1;
        assert!(read(memory(d)).is_err());
    }
}
