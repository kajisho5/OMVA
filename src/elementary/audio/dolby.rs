//! ETSI TS 102 366 V1.4.1, §§4, E.1.2.2, E.1.3.1 and Annex F.
use super::*;

#[derive(Debug,Clone,Copy,PartialEq)]
struct Info {
    dependent:bool,
    fscod:u8,
    bsid:u8,
    mode:u8,
    acmod:u8,
    lfe:bool,
    map:u16,
}

// Only the data before bsmod is needed here. The optional mixing metadata
// can change size from frame to frame, even with the same channel layout.
fn metadata(d:&[u8],h:ac3::Header) -> R<Info> {
    let mut info=Info { dependent:h.stream_type==1,fscod:d[4]>>6,bsid:h.bsid as u8,
        mode:0,acmod:h.mode as u8,lfe:h.lfe,map:0 };
    if !h.enhanced() {
        info.mode=d[5]&7;
        return Ok(info);
    }
    let mut b=Bits { d:&d[..h.bytes-2],bit:45 };
    let programmes=if h.mode==0 {2} else {1};
    for _ in 0..programmes {
        b.bit+=5;
        b.optional(8)?;
    }
    if info.dependent {
        if b.flag()? {
            info.map=b.take(16)? as u16;
            // E.1.4 numbers locations from the MSB. Some indicate pairs.
            let pairs=(info.map&0x0674).count_ones();
            if (info.map.count_ones()+pairs) as usize!=h.channels() {
                return Err(invalid("E-AC-3 channel map disagrees with channel count"));
            }
            if info.map&4!=0 {
                return Err(unsupported("E-AC-3 Lts/Rts has no channel location in the dec3 box"));
            }
        }
        return Ok(info);
    }
    if b.flag()? {
        if h.mode>2 { b.bit+=2; }
        if h.mode>2 && h.mode&1!=0 { b.bit+=6; }
        if h.mode&4!=0 { b.bit+=6; }
        if h.lfe { b.optional(5)?; }
        if h.stream_type==0 {
            for _ in 0..=programmes { b.optional(6)?; }
            let size=match b.take(2)? {
                1 => 5,
                2 => 12,
                3 => (b.take(5)?+2)*8,
                _ => 0,
            };
            b.bit+=size;
            if h.mode<2 { for _ in 0..programmes { b.optional(14)?; } }
            if b.flag()? {
                if h.blocks==1 { b.bit+=5; }
                else { for _ in 0..h.blocks { b.optional(5)?; } }
            }
        }
    }
    if b.flag()? { info.mode=b.take(3)? as u8; }
    Ok(info)
}

// One group holds all substreams for the same time interval. IDs restart
// at zero for each independent stream's set of dependent streams.
#[derive(Default)]
struct Groups {
    first:Vec<Info>,
    current:Vec<Info>,
    rate:u32,
    independent:usize,
    dependent:usize,
    blocks:usize,
    bytes:usize,
    peak:u64,
    dac3:Option<Vec<u8>>,
    enhanced:bool,
    // A movie sample contains six blocks from each substream (§F.2).
    held:usize,
    size:usize,
}

impl Groups {
    fn close(&mut self) -> R<Option<usize>> {
        if self.current.is_empty() { return Ok(None); }
        if self.first.is_empty() { self.first.clone_from(&self.current); }
        if self.current!=self.first { return Err(unsupported("E-AC-3 substreams or audio parameters changed")); }
        let rate=self.bytes as u64*8*u64::from(self.rate)/(256000*self.blocks as u64);
        self.peak=self.peak.max(rate);
        self.current.clear();
        self.independent=0;
        self.dependent=0;
        self.held+=self.blocks;
        self.size+=self.bytes;
        self.bytes=0;
        match self.held {
            0..=5 => Ok(None),
            6 => {
                self.held=0;
                Ok(Some(std::mem::take(&mut self.size)))
            }
            _ => Err(invalid("E-AC-3 syncframes cross the six-block sample boundary")),
        }
    }

    fn frame(&mut self,format:Format,d:&[u8]) -> R<(usize,Option<usize>)> {
        // A little-endian input is checked in word-swapped order, leaving
        // its physical samples and offsets unchanged (§F.1).
        let mut swapped;
        let d=if d.starts_with(&[0x77,0x0b]) {
            swapped=d[..d.len().min(4096)].to_vec();
            for word in swapped.chunks_exact_mut(2) { word.swap(0,1); }
            &swapped
        } else {d};
        let h=ac3::inspect(d)?;
        if h.enhanced() && format!=Format::Eac3 { return Err(invalid("E-AC-3 frame in AC-3 stream")); }
        if self.rate!=0 && self.rate!=h.rate as u32 { return Err(unsupported("AC-3 sample rate changed")); }
        self.rate=h.rate as u32;
        self.enhanced|=h.enhanced();
        let info=metadata(d,h)?;
        if format==Format::Ac3 {
            let config=new_entries::ac3(d)?.ok_or_else(||invalid("incomplete AC-3 configuration"))?;
            if self.dac3.as_ref().is_some_and(|prior|*prior!=config) {
                return Err(unsupported("AC-3 configuration changed"));
            }
            self.dac3=Some(config);
            return Ok((h.bytes,Some(h.bytes)));
        }
        let mut done=None;
        if info.dependent {
            if self.independent==0 || self.dependent!=h.substream {
                return Err(invalid("missing or misordered E-AC-3 dependent substream"));
            }
            self.dependent+=1;
        } else {
            if h.substream==0 {
                done=self.close()?;
                self.blocks=h.blocks;
            }
            if self.independent!=h.substream { return Err(invalid("missing or misordered E-AC-3 independent substream")); }
            self.independent+=1;
            self.dependent=0;
        }
        if self.blocks!=h.blocks { return Err(invalid("E-AC-3 substreams have different block counts")); }
        self.current.push(info);
        self.bytes+=h.bytes;
        Ok((h.bytes,done))
    }

    fn finish(&mut self) -> R<Option<usize>> {
        let last=self.close()?;
        if self.held!=0 { return Err(invalid("incomplete six-block E-AC-3 sample")); }
        Ok(last)
    }

    fn entry(&self,format:Format) -> R<Vec<u8>> {
        if format==Format::Ac3 {
            let d=self.dac3.as_deref().ok_or_else(||invalid("missing AC-3 frame"))?;
            return new_entries::sound(b"ac-3",d,self.rate,2,16);
        }
        if !self.enhanced { return Err(invalid("no enhanced syncframe in E-AC-3 stream")); }
        if self.peak>8191 { return Err(unsupported("E-AC-3 data rate exceeds 13-bit dec3 field")); }
        let independent=self.first.iter().filter(|s|!s.dependent).count();
        let mut d=((self.peak as u16)<<3|(independent-1) as u16).to_be_bytes().to_vec();
        let mut streams=self.first.iter().peekable();
        while let Some(s)=streams.next() {
            // Table 4.2 distinguishes mono voice-over from karaoke.
            let associated=matches!(s.mode,2..=6) || (s.mode==7 && s.acmod==1);
            d.extend([s.fscod<<6|s.bsid<<1,u8::from(associated)<<7|s.mode<<4|s.acmod<<1|u8::from(s.lfe)]);
            let (mut count,mut map)=(0u16,0u16);
            while let Some(dep)=streams.next_if(|info|info.dependent) {
                count+=1;
                map|=dep.map;
            }
            if count==0 { d.push(0); }
            else {
                // F.6.1 counts from the LSB. The first eight extra locations
                // are bits 5..12 of chanmap, the last (LFE2) is bit 14.
                let places=((map.reverse_bits()>>5)&255)|((map&2)<<7);
                d.extend((count<<9|places).to_be_bytes());
            }
        }
        new_entries::sound(b"ec-3",&boxed(b"dec3",&d)?,self.rate,2,16)
    }
}

pub(super) fn read(data:Input,format:Format) -> R<Stream> {
    let mut state=Groups::default();
    let mut window=Window::default();
    let mut samples=Samples::default();
    let mut pos=0;
    let mut tags=0;
    while pos<data.length() {
        let d=window.get(&data,pos,4096)?;
        if d.starts_with(b"ID3") || d.starts_with(b"TAG") || d.starts_with(b"APETAGEX") {
            if let Some(n)=state.finish().map_err(|e|at(pos,e))? { add(&mut samples,pos-n as u64,n,1536)?; }
            let end=mpeg_audio::tags_end(&data,pos)?;
            if end==pos { return Err(at(pos,invalid("truncated tag around AC-3 frames"))); }
            tags+=end-pos;
            pos=end;
            continue;
        }
        let (bytes,ready)=state.frame(format,d).map_err(|e|at(pos,e))?;
        if let Some(n)=ready {
            let end=if format==Format::Ac3 {pos+bytes as u64} else {pos};
            add(&mut samples,end-n as u64,n,1536)?;
        }
        pos+=bytes as u64;
    }
    if let Some(n)=state.finish().map_err(|e|at(pos,e))? { add(&mut samples,pos-n as u64,n,1536)?; }
    let mut left_out=Vec::new();
    if tags!=0 { left_out.push(format!("{tags} bytes of tags around AC-3 frames")); }
    Ok(stream(data,state.entry(format)?,state.rate,samples,left_out))
}

pub(super) fn write(movie:&Movie,track:&Track,format:Format,out:&mut dyn Write) -> R<()> {
    let mut state=Groups::default();
    for sample in track.samples.iter() {
        let bytes=packet(movie,&sample)?;
        let mut i=0;
        while i<bytes.len() {
            let (n,_)=state.frame(format,&bytes[i..]).map_err(|e|at(sample.offset+i as u64,e))?;
            i+=n;
        }
        out.write_all(&bytes).map_err(write_failed)?;
    }
    state.finish()?;
    state.entry(format)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // E.1.2 one independent substream, 48 kHz, configurable block code.
    // The payload is just a placeholder. Check packetization and CRC only.
    fn frame(code:u8) -> Vec<u8> {
        let mut d=vec![0x0b,0x77,0,5,code<<4|4,0x80,0,0,0,0];
        // AC-3 uses a zero initial register. Two leading 0xff bytes cancel
        // the MPEG checksum's initial 0xffff with the same polynomial.
        let crc=checksum([0xff,0xff].iter().chain(&d[2..]));
        d.extend(crc.to_be_bytes());
        d
    }

    #[test]
    fn dependent_substream() {
        let mut dep=frame(3);
        dep[2]=0x40;
        // Stereo, dependent stream 0. The two channels are Lrs and Rrs.
        dep[6]=0x10;
        dep[7]=0x20;
        let crc=checksum([0xff,0xff].iter().chain(&dep[2..10]));
        dep[10..].copy_from_slice(&crc.to_be_bytes());
        assert!(read(memory(dep.clone()),Format::Eac3).is_err());
        let sample=[frame(3),dep].concat();
        let s=read(memory(sample.repeat(2)),Format::Eac3).unwrap();
        let d=sample_entry::entry_content(&s.entry,0,true,b"dec3").unwrap();
        assert_eq!(&d[4..],&[2,2]);
        assert_eq!(s.samples.count(),2);
    }

    #[test]
    fn six_block_samples() {
        for (code,n) in [6,3,2,1].into_iter().enumerate() {
            let packet=frame(code as u8).repeat(n);
            let s=read(memory(packet.repeat(2)),Format::Eac3).unwrap();
            assert_eq!((s.samples.count(),s.samples.length()),(2,3072));
            let offsets:Vec<_>=s.samples.iter().map(|x|x.offset).collect();
            assert_eq!(offsets,[0,packet.len() as u64]);
            let mut bad=packet;
            bad[7]^=1;
            assert!(read(memory(bad),Format::Eac3).is_err());
        }
        assert!(read(memory(frame(1)),Format::Eac3).is_err());
    }
}
