//! HLS and DASH packaging. The original single-rendition API uses milliseconds.
use crate::{corrupt,unsupported,PErr,R};
fn bad(s:&str) -> PErr { corrupt("invalid_bitstream",s) }
fn no(s:&str) -> PErr { unsupported("unsupported_format",s) }
fn uri(s:&str) -> R<()> {
    if s.is_empty() || s.len()>256 || !s.bytes().all(|x| x.is_ascii_alphanumeric() || b"._-/".contains(&x))
        || s.starts_with('/') || s.split('/').any(|x| x==".." || x.is_empty()) {
        return Err(no("need simple relative URI without traversal"));
    }
    Ok(())
}
fn seconds(ms:u64) -> String { format!("{}.{:03}",ms/1000,ms%1000) }
fn millis(s:&str) -> R<u32> {
    let (a,b) = s.split_once('.').unwrap_or((s,""));
    if b.len()>3 || a.is_empty() || a.len()>7 || !a.bytes().chain(b.bytes()).all(|d| d.is_ascii_digit()) {
        return Err(no("need decimal seconds to millisecond precision"));
    }
    format!("{a}{b:0<3}").parse().map_err(|_| bad("duration overflow"))
}
#[derive(Debug,PartialEq)]
pub struct Hls { pub init:String,pub segments:Vec<(u32,String)> }
impl Hls {
    pub fn write(&self) -> R<String> {
        uri(&self.init)?;
        if self.segments.is_empty() || self.segments.len()>10000 { return Err(no("need 1..10000 HLS segments")); }
        let max = self.segments.iter().map(|x| x.0).max().unwrap_or(0).div_ceil(1000);
        let mut out = format!("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{max}\n#EXT-X-MAP:URI=\"{}\"\n",self.init);
        for (ms,name) in &self.segments {
            uri(name)?;
            if *ms==0 { return Err(bad("zero HLS duration")); }
            out.push_str(&format!("#EXTINF:{},\n{name}\n",seconds(*ms as u64)));
        }
        out.push_str("#EXT-X-ENDLIST\n");
        Ok(out)
    }
    pub fn read(text:&str) -> R<Self> {
        if text.len()>4<<20 { return Err(no("playlist above 4 MiB")); }
        let mut lines = text.lines();
        if lines.next()!=Some("#EXTM3U") || lines.next()!=Some("#EXT-X-VERSION:7") {
            return Err(no("expected version 7 HLS media playlist"));
        }
        let target = lines.next().and_then(|x| x.strip_prefix("#EXT-X-TARGETDURATION:"))
            .filter(|x| (1..=20).contains(&x.len()) && x.bytes().all(|d| d.is_ascii_digit()))
            .and_then(|x| x.parse::<u64>().ok()).ok_or_else(|| bad("missing HLS target"))?;
        let init = lines.next().and_then(|x| x.strip_prefix("#EXT-X-MAP:URI=\""))
            .and_then(|x| x.strip_suffix('"')).ok_or_else(|| no("need one initialization map"))?;
        uri(init)?;
        let mut segments = Vec::new();
        loop {
            let tag = lines.next().ok_or_else(|| bad("missing end tag"))?;
            if tag=="#EXT-X-ENDLIST" { break; }
            let ms = millis(tag.strip_prefix("#EXTINF:").and_then(|x| x.strip_suffix(','))
                .ok_or_else(|| no("expected untitled EXTINF"))?)?;
            if target==0 || ms==0 || (ms as u64+500)/1000>target { return Err(bad("invalid HLS duration")); }
            let name = lines.next().ok_or_else(|| bad("missing media URI"))?;
            uri(name)?;
            if segments.len()==10000 { return Err(no("too many HLS entries")); }
            segments.push((ms,name.to_owned()));
        }
        if lines.next().is_some() || segments.is_empty() { return Err(bad("empty or trailing HLS data")); }
        Ok(Self{init:init.to_owned(),segments})
    }
}

#[derive(Debug,PartialEq)]
pub struct Dash {
    pub bandwidth:u32,pub width:u16,pub height:u16,pub codecs:String,
    pub duration_ms:u32,pub segment_ms:u32,
}
impl Dash {
    pub fn write(&self) -> R<String> {
        if self.bandwidth==0 || self.width==0 || self.height==0 || self.segment_ms==0 || self.duration_ms==0 ||
            self.codecs.is_empty() || self.codecs.len()>80 || !self.codecs.bytes().all(|x| x.is_ascii_alphanumeric() || x==b'.') {
            return Err(bad("invalid DASH video attributes"));
        }
        Ok(format!(r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" profiles="urn:mpeg:dash:profile:isoff-live:2011" minBufferTime="PT2S" mediaPresentationDuration="PT{}S">
<Period start="PT0S"><AdaptationSet mimeType="video/mp4" segmentAlignment="true" startWithSAP="1">
<SegmentTemplate timescale="1000" duration="{}" startNumber="1" initialization="init.mp4" media="$Number$.m4s"/>
<Representation id="v" bandwidth="{}" width="{}" height="{}" codecs="{}"/>
</AdaptationSet></Period></MPD>"#,seconds(self.duration_ms as u64),self.segment_ms,self.bandwidth,self.width,self.height,self.codecs))
    }
    /// Canonical MPDs only. Never evaluate entities or external references.
    pub fn read(s:&str) -> R<Self> {
        if s.len()>2048 { return Err(no("expected compact single representation MPD")); }
        let attr = |key:&str| s.split_once(key).and_then(|x| x.1.split_once('"')).map(|x| x.0)
            .ok_or_else(|| bad("missing MPD attribute"));
        let err = |_| bad("invalid MPD integer");
        let h = Self{bandwidth:attr(" bandwidth=\"")?.parse().map_err(err)?,
            width:attr(" width=\"")?.parse().map_err(err)?,height:attr(" height=\"")?.parse().map_err(err)?,
            codecs:attr(" codecs=\"")?.to_owned(),segment_ms:attr(" duration=\"")?.parse().map_err(err)?,
            duration_ms:millis(attr(" mediaPresentationDuration=\"PT")?.strip_suffix('S').ok_or_else(|| bad("expected seconds"))?)?};
        if h.write()?!=s { return Err(no("unsupported MPD structure")); }
        Ok(h)
    }
}

/// First random access point at or beyond each target measured from the last cut.
pub fn cuts(samples:&[(u32,bool)],target:u64) -> R<Vec<usize>> {
    if target==0 || samples.len()>1_000_000 || !matches!(samples.first(),Some((_,true))) {
        return Err(bad("need nonzero target, initial sync and at most one million samples"));
    }
    let mut out = vec![0];
    let mut elapsed = 0u64;
    for (i,&(d,sync)) in samples.iter().enumerate() {
        if d==0 { return Err(bad("zero sample duration")); }
        if sync && elapsed>=target { out.push(i); elapsed=0; }
        elapsed+=d as u64;
    }
    out.push(samples.len());
    Ok(out)
}

/// Assemble a single track fragment with caller-authored complete mfhd,
/// tfhd (moof-relative) and tfdt boxes. Samples inherit flags from defaults,
/// with identical presentation and decode timestamps.
pub fn fragment(headers:[&[u8];3],samples:&[(u32,&[u8])]) -> R<Vec<u8>> {
    for (h,id) in headers.iter().zip([b"mfhd",b"tfhd",b"tfdt"]) {
        if !(16..=128).contains(&h.len()) || &h[4..8]!=id || h[..4]!=(h.len() as u32).to_be_bytes() {
            return Err(bad("fragment header type or length mismatch"));
        }
    }
    // ISO/IEC 14496-12, 8.8.2, 8.8.7 and 8.8.12. A truncated
    // optional field must not consume bytes belonging to the next box.
    let [mf,tf,dt] = headers;
    if mf.len()!=16 || mf[8..12]!=[0;4] || dt[8]>1 ||
        dt[9..12]!=[0;3] || dt.len()!=16+4*usize::from(dt[8]) {
        return Err(bad("unsupported mfhd or tfdt version, flags or size"));
    }
    // One nonempty traf, no absolute offset. Each optional tfhd
    // description index, duration, size and sample flags field is 32 bits.
    let flags = u32::from_be_bytes(tf[8..12].try_into().unwrap());
    if flags & !0x02003a != 0 || tf[12..16]==[0;4] ||
        tf.len()!=16+4*(flags&0x3a).count_ones() as usize {
        return Err(no("invalid or unsupported tfhd flags, track or size"));
    }
    if samples.is_empty() || samples.len()>65536 { return Err(no("need 1..65536 samples")); }
    let offset = 8+mf.len()+8+tf.len()+dt.len()+20+8*samples.len()+8;
    let mut size = 0usize;
    for &(d,b) in samples {
        if d==0 || b.is_empty() || b.len()>(64<<20)-size { return Err(bad("empty sample or fragment above 64 MiB")); }
        size+=b.len();
    }
    let mut out = Vec::with_capacity(offset+size);
    out.extend(((offset-8) as u32).to_be_bytes());
    out.extend(b"moof");
    out.extend(mf);
    out.extend(((offset-16-mf.len()) as u32).to_be_bytes());
    out.extend(b"traf");
    out.extend(tf);
    out.extend(dt);
    out.extend(((20+8*samples.len()) as u32).to_be_bytes());
    out.extend(b"trun");
    out.extend([0,0,3,1]);
    out.extend((samples.len() as u32).to_be_bytes());
    out.extend((offset as u32).to_be_bytes());
    for &(d,b) in samples {
        out.extend(d.to_be_bytes());
        out.extend((b.len() as u32).to_be_bytes());
    }
    out.extend((size as u32+8).to_be_bytes());
    out.extend(b"mdat");
    for &(_,b) in samples { out.extend(b); }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_is_a_decimal_integer() {
        let h = Hls{init:"init.mp4".into(),segments:vec![(1499,"1.m4s".into())]};
        let text = h.write().unwrap();
        assert!(text.contains("DURATION:2\n"));
        for s in ["+2","000000000000000000002","18446744073709551616","0","2.0"] {
            assert!(Hls::read(&text.replace("DURATION:2",&format!("DURATION:{s}"))).is_err());
        }
        for s in ["1","18446744073709551615"] {
            assert_eq!(Hls::read(&text.replace("DURATION:2",&format!("DURATION:{s}"))).unwrap(),h);
        }
        assert!(Hls::read(&text.replace("DURATION:2","DURATION:1").replace("1.499","1.500")).is_err());
        assert!(Hls::read(&text.replace("1.m4s","../1.m4s")).is_err());
    }

    #[test]
    fn fragment_sizes_match_header_flags() {
        let mut headers = [[0u8;16];3];
        for (h,id) in headers.iter_mut().zip([b"mfhd",b"tfhd",b"tfdt"]) {
            h[3]=16;
            h[4..8].copy_from_slice(id);
            h[15]=1;
        }
        let sample = [(40,&b"abc"[..]),(30,&b"de"[..])];
        let mut invalid = [0;24];
        invalid[3] = 24;
        invalid[4..8].copy_from_slice(b"tfdt");
        invalid[8] = 2;
        assert!(fragment([&headers[0],&headers[1],&invalid],&sample).is_err());
        let b = fragment(headers.each_ref().map(|h| h.as_slice()),&sample).unwrap();
        assert_eq!(&b[80..84],&108u32.to_be_bytes());
        assert_eq!(&b[104..],b"mdatabcde");
        for (i,k,v) in [(0,8,1),(1,9,1),(1,11,1),(1,11,8),(1,15,0),(2,8,1),(2,8,2)] {
            let mut bad = headers;
            bad[i][k]=v;
            assert!(fragment(bad.each_ref().map(|h| h.as_slice()),&sample).is_err());
        }
    }
}

mod cipher;
mod mp4;
mod package;
mod manifests;
pub use package::{package,Bundle,Delivery,Protection,Window};
pub use manifests::{read_hls,read_dash,Playlist,Representation,Segment,Key,Variant,Audio};
