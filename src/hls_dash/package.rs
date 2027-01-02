//! Package existing encoded representations. No transcoding or key storage.
use std::collections::BTreeMap;
use crate::movie::Movie;
use super::{bad,no,uri,cuts,R,mp4::Source,cipher::Aes};

#[derive(Clone,Copy,PartialEq,Eq)]
pub enum Delivery {
    /// Clear HLS and DASH share the same fragments.
    Clear,
    /// Whole-segment AES-128 for HLS and separate cbcs fragments for DASH.
    Aes128,
    /// Both HLS SAMPLE-AES and DASH use cbcs.
    SampleAes,
}

/// The caller supplies a fresh key and IV base per presentation and serves
/// key_uri separately. The bundle never contains the key file.
pub struct Protection {
    pub key:[u8;16],pub id:[u8;16],pub iv:[u8;16],pub key_uri:String,
}

#[derive(Clone,Copy)]
pub enum Window<'a> {
    Vod,
    /// First one-based segment number and number of published segments.
    Live { first:usize,count:usize,availability_start:&'a str,published:&'a str },
}

struct Span { start:u64,duration:u64,iv:Option<u128> }

struct Rendition {
    id:String,codec:String,bandwidth:u64,scale:u32,segments:Vec<Span>,
    width:u32,height:u32,channels:u32,sample_rate:u32,
}

impl Rendition {
    fn video(&self) -> bool { self.width!=0 }
    fn target(&self) -> u64 {
        self.segments.iter().map(|s| s.duration).max().unwrap_or(0).div_ceil(self.scale as u64)
    }
    fn duration(&self) -> u64 { self.segments.iter().map(|s| s.duration).sum() }
}

pub struct Bundle {
    pub files:BTreeMap<String,Vec<u8>>,
    tracks:Vec<Rendition>,
    delivery:Delivery,
    key_uri:String,
    kid:u128,
}

fn sec(time:u64,rate:u32) -> String {
    let r = u64::from(rate);
    format!("{}.{:09}",time/r,(time%r)*1_000_000_000/r)
}

fn base_iv(base:u128,track:usize,whole:bool) -> R<u128> {
    base.checked_add(((track*2+usize::from(whole)) as u128)<<32).ok_or_else(|| bad("IV range exhausted"))
}

fn media_time(src:&Source<'_>) -> i128 {
    let mut offset = 0;
    for e in src.track.edits.iter().flatten() {
        if e.media_time>=0 { return offset+i128::from(e.media_time); }
        offset-=i128::from(e.segment_duration)*i128::from(src.track.timescale)/i128::from(src.movie.timescale);
    }
    offset
}

/// Supply one movie per quality. Include one or more AAC tracks on the
/// first movie. Later movies may be video-only.
pub fn package(movies:&[Movie],segment_ms:u32,delivery:Delivery,protection:Option<&Protection>) -> R<Bundle> {
    if movies.is_empty() || movies.len()>32 || segment_ms==0 { return Err(bad("invalid number of inputs or target duration")); }
    if (delivery==Delivery::Clear)!=protection.is_none() { return Err(bad("encryption and key configuration disagree")); }
    if let Some(p) = protection { uri(&p.key_uri)?; }
    let mut sources = Vec::new();
    let mut remaining = 2_000_000usize;
    for (i,movie) in movies.iter().enumerate() {
        for t in movie.tracks.iter().filter(|t| t.kind=="video" || i==0 && t.kind=="audio") {
            remaining = remaining.checked_sub(t.samples.count()).ok_or_else(|| no("more than two million samples"))?;
        }
    }
    for movie in movies {
        if movie.timescale==0 { return Err(bad("MP4 has zero timescale")); }
        let mut video = movie.tracks.iter().filter(|t| t.kind=="video");
        let track = video.next().ok_or_else(|| bad("movie has no video"))?;
        if video.next().is_some() { return Err(no("use one video per quality input")); }
        sources.push(Source::read(movie,track)?);
    }
    for t in movies[0].tracks.iter().filter(|t| t.kind=="audio") {
        if sources.len()>=64 { return Err(no("too many renditions")); }
        sources.push(Source::read(&movies[0],t)?);
    }
    let mut bundle = Bundle { files:BTreeMap::new(),tracks:Vec::new(),delivery,
        key_uri:protection.map_or_else(String::new,|p| p.key_uri.clone()),kid:protection.map_or(0,|p| u128::from_be_bytes(p.id)) };
    let aes = protection.map(|p| Aes::new(p.key));
    let iv = protection.map_or(0,|p| u128::from_be_bytes(p.iv));
    let mut total = 0u64;
    let mut remaining_spans = 65536usize;
    let mut audio_cuts:Vec<(i128,u32)> = Vec::new();
    for (index,src) in sources.iter().enumerate() {
        let t = src.track;
        let video = src.nal!=0;
        let id = if video { format!("v{index}") } else { format!("a{}",index-movies.len()) };
        let scale = t.timescale;
        let target = (u64::from(scale)*u64::from(segment_ms)).div_ceil(1000);
        let points = if video {
            cuts(&src.samples.iter().map(|s| (s.duration,s.sync)).collect::<Vec<_>>(),target)?
        } else {
            let mut result = vec![0];
            let edit = media_time(src);
            for &(time,r) in &audio_cuts {
                let limit = edit.checked_mul(i128::from(r)).and_then(|e|
                    time.checked_mul(i128::from(scale))?.checked_add(e)).ok_or_else(|| bad("audio timeline overflow"))?;
                let cut = src.samples.partition_point(|s| i128::from(s.time)*i128::from(r)<limit);
                if cut>result[result.len()-1] && cut<src.samples.len() { result.push(cut); }
            }
            result.push(src.samples.len());
            result
        };
        if points.len()>10001 { return Err(no("more than 10000 segments per track")); }
        remaining_spans = remaining_spans.checked_sub(points.len()-1).ok_or_else(|| no("more than 65536 segments"))?;
        if index==0 {
            let edit = media_time(src);
            for &i in &points[1..points.len()-1] {
                let s = &src.samples[i];
                audio_cuts.push((i128::from(s.time)+i128::from(s.shift)-edit,scale));
            }
        }
        let init = src.init(protection.map(|p| p.id))?;
        bundle.files.insert(format!("{id}-init.mp4"),init);
        if delivery==Delivery::Aes128 { bundle.files.insert(format!("h{id}-init.mp4"),src.init(None)?); }
        let mut segments = Vec::new();
        let mut bandwidth = 0;
        for (i,range) in points.windows(2).enumerate() {
            let seq = (i+1) as u32;
            let span = range[0]..range[1];
            let time = src.samples[range[0]].time as u64;
            let duration = src.samples[span.clone()].iter().map(|s| u64::from(s.duration)).sum::<u64>();
            let base = base_iv(iv,index,false)?;
            let data = src.media(span.clone(),seq,aes.as_ref().map(|a| (a,base)))?;
            total+=data.len() as u64;
            let peak = (data.len() as u128*8*u128::from(scale)).div_ceil(u128::from(duration));
            bandwidth = bandwidth.max(u64::try_from(peak).map_err(|_| bad("bandwidth overflow"))?);
            bundle.files.insert(format!("{id}-{seq}.m4s"),data);
            let mut seg_iv = None;
            if let (Delivery::Aes128,Some(cipher)) = (delivery,&aes) {
                let vector = base_iv(iv,index,true)?.checked_add(u128::from(seq)).ok_or_else(|| bad("segment IV overflow"))?;
                let mut bytes = src.media(span,seq,None)?;
                let iv = cipher.vector(vector);
                cipher.segment(&mut bytes,iv);
                total+=bytes.len() as u64;
                bundle.files.insert(format!("h{id}-{seq}.m4s"),bytes);
                seg_iv = Some(u128::from_be_bytes(iv));
            }
            if total>512<<20 { return Err(no("in-memory segment bundle exceeds 512 MiB")); }
            segments.push(Span { start:time,duration,iv:seg_iv });
        }
        bundle.tracks.push(Rendition { id,codec:src.codec.clone(),bandwidth,scale,segments,
            width:t.width.unwrap_or(0),height:t.height.unwrap_or(0),channels:t.channels.unwrap_or(0),
            sample_rate:t.sample_rate.unwrap_or(scale) });
    }
    if bundle.files.contains_key(&bundle.key_uri) || matches!(bundle.key_uri.as_str(),"master.m3u8"|"manifest.mpd") ||
        bundle.tracks.iter().any(|t| bundle.key_uri==format!("{}.m3u8",t.id)) {
        return Err(bad("key URI collides with media"));
    }
    bundle.update(Window::Vod)?;
    Ok(bundle)
}

fn timestamp(value:&str) -> bool {
    if value.len()!=20 || !value.bytes().zip(b"0000-00-00T00:00:00Z").all(|(a,&b)| if b==b'0' { a.is_ascii_digit() } else { a==b }) { return false; }
    let part = |a,b| value[a..b].parse::<u32>().unwrap_or(0);
    let year = part(0,4);
    let days = match part(5,7) {
        2 => 28+u32::from(year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))),
        4|6|9|11 => 30,1..=12 => 31,_ => return false,
    };
    (1..=days).contains(&part(8,10)) && part(11,13)<24 && part(14,16)<60 && part(17,19)<60
}

impl Bundle {
    /// Refresh playlists without rewriting media. A failed update leaves
    /// the previous manifests in place.
    pub fn update(&mut self,window:Window<'_>) -> R<()> {
        let mut files = BTreeMap::new();
        let mut master = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n");
        let audio = self.tracks.iter().filter(|t| !t.video()).collect::<Vec<_>>();
        for (i,a) in audio.iter().enumerate() {
            master+=&format!("#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"Audio {}\",DEFAULT={},AUTOSELECT={},CHANNELS=\"{}\",URI=\"{}.m3u8\"\n",
                i+1,if i==0 { "YES" } else { "NO" },if i==0 { "YES" } else { "NO" },a.channels,a.id);
        }
        let mut codecs = String::new();
        for a in &audio {
            if !codecs.split(',').any(|s| s==a.codec) { codecs+=&format!(",{}",a.codec); }
        }
        let extra = if audio.is_empty() { "" } else { ",AUDIO=\"audio\"" };
        for v in self.tracks.iter().filter(|t| t.video()) {
            let peak = v.bandwidth.checked_add(audio.iter().map(|a| a.bandwidth).max().unwrap_or(0)).ok_or_else(|| bad("peak bandwidth overflow"))?;
            master+=&format!("#EXT-X-STREAM-INF:BANDWIDTH={peak},RESOLUTION={}x{},CODECS=\"{}{codecs}\"{extra}\n{}.m3u8\n",v.width,v.height,v.codec,v.id);
        }
        files.insert("master.m3u8".to_owned(),master.into_bytes());
        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" xmlns:cenc=\"urn:mpeg:cenc:2013\" profiles=\"urn:mpeg:dash:profile:isoff-live:2011\" minBufferTime=\"PT1S\" ");
        let max = self.tracks.iter().max_by_key(|t| u128::from(t.duration())*1_000_000/u128::from(t.scale)).ok_or_else(|| bad("empty package"))?;
        let live = match window {
            Window::Vod => {
                xml+=&format!("type=\"static\" mediaPresentationDuration=\"PT{}S\">\n",sec(max.duration(),max.scale));
                false
            },
            Window::Live { first,count,availability_start,published } => {
                if first==0 || count==0 || !timestamp(availability_start) || !timestamp(published) || published<availability_start {
                    return Err(bad("invalid live range or UTC timestamps"));
                }
                let depth = self.tracks[0].target().saturating_mul(count as u64);
                xml+=&format!("type=\"dynamic\" availabilityStartTime=\"{availability_start}\" publishTime=\"{published}\" minimumUpdatePeriod=\"PT1S\" timeShiftBufferDepth=\"PT{depth}S\">\n");
                true
            }
        };
        xml+="<Period id=\"0\" start=\"PT0S\">\n";
        for video in [true,false] {
            if !video && audio.is_empty() { continue; }
            let kind = if video { "video" } else { "audio" };
            xml+=&format!("<AdaptationSet id=\"{}\" contentType=\"{kind}\" mimeType=\"{kind}/mp4\">\n",if video { 1 } else { 2 });
            if self.delivery!=Delivery::Clear {
                let k = format!("{:032x}",self.kid);
                let uuid = format!("{}-{}-{}-{}-{}",&k[..8],&k[8..12],&k[12..16],&k[16..20],&k[20..]);
                xml+=&format!("<ContentProtection schemeIdUri=\"urn:mpeg:dash:mp4protection:2011\" value=\"cbcs\" cenc:default_KID=\"{uuid}\"/>\n");
            }
            for t in self.tracks.iter().filter(|t| t.video()==video) {
                let (first,segments) = match window {
                    Window::Vod => (1,t.segments.as_slice()),
                    Window::Live { first,count,.. } => {
                        let range = first-1..(first-1).checked_add(count).ok_or_else(|| bad("live segment overflow"))?;
                        (first,t.segments.get(range).ok_or_else(|| bad("live range exceeds media"))?)
                    }
                };
                let id = &t.id;
                let attrs = if video { format!("width=\"{}\" height=\"{}\"",t.width,t.height) }
                    else { format!("audioSamplingRate=\"{}\"",t.sample_rate) };
                xml+=&format!("<Representation id=\"{id}\" bandwidth=\"{}\" codecs=\"{}\" {attrs}>\n",t.bandwidth,t.codec);
                if !video { xml+=&format!("<AudioChannelConfiguration schemeIdUri=\"urn:mpeg:dash:23003:3:audio_channel_configuration:2011\" value=\"{}\"/>\n",t.channels); }
                xml+=&format!("<SegmentTemplate timescale=\"{}\" startNumber=\"{first}\" initialization=\"{id}-init.mp4\" media=\"{id}-$Number$.m4s\">\n<SegmentTimeline>\n",t.scale);
                let prefix = if self.delivery==Delivery::Aes128 { "h" } else { "" };
                let mut list = format!("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{first}\n",t.target());
                if self.delivery==Delivery::SampleAes { list+=&format!("#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"{}\"\n",self.key_uri); }
                list+=&format!("#EXT-X-MAP:URI=\"{prefix}{id}-init.mp4\"\n");
                for (j,s) in segments.iter().enumerate() {
                    xml+=&format!("<S t=\"{}\" d=\"{}\"/>\n",s.start,s.duration);
                    if let Some(iv) = s.iv { list+=&format!("#EXT-X-KEY:METHOD=AES-128,URI=\"{}\",IV=0x{iv:032x}\n",self.key_uri); }
                    list+=&format!("#EXTINF:{},\n{prefix}{id}-{}.m4s\n",sec(s.duration,t.scale),first+j);
                }
                if !live { list+="#EXT-X-ENDLIST\n"; }
                files.insert(format!("{id}.m3u8"),list.into_bytes());
                xml+="</SegmentTimeline>\n</SegmentTemplate>\n</Representation>\n";
            }
            xml+="</AdaptationSet>\n";
        }
        xml+="</Period>\n</MPD>\n";
        files.insert("manifest.mpd".to_owned(),xml.into_bytes());
        self.files.extend(files);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{read_dash,read_hls,Playlist};

    #[test]
    fn slide_and_close() {
        let tracks = vec![Rendition { id:"v0".into(),codec:"avc1.64000C".into(),bandwidth:100,scale:1000,
            width:16,height:16,channels:0,sample_rate:0,
            segments:(0..6).map(|i| Span { start:1000*i,duration:1000,iv:None }).collect() }];
        let mut b = Bundle { files:BTreeMap::new(),tracks,delivery:Delivery::Clear,key_uri:String::new(),kid:0 };
        let live = |first,published| Window::Live { first,count:3,availability_start:"2000-02-29T00:00:00Z",published };
        for (first,now) in [(1,"2000-02-29T00:00:03Z"),(2,"2000-02-29T00:00:04Z")] {
            b.update(live(first,now)).unwrap();
            let h = read_hls(std::str::from_utf8(&b.files["v0.m3u8"]).unwrap()).unwrap();
            let Playlist::Media { segments,ended,.. } = h else { panic!() };
            assert!(!ended);
            assert_eq!(segments.len(),3);
            assert_eq!(segments[0].number,first as u64);
            let d = read_dash(std::str::from_utf8(&b.files["manifest.mpd"]).unwrap()).unwrap();
            assert!(d[0].live);
            assert_eq!(d[0].segments[0].time,(first as u64-1)*1000);
            assert_eq!(segments[2].uri,d[0].segments[2].uri);
        }
        let before = b.files.clone();
        assert!(b.update(live(5,"2000-02-29T00:00:06Z")).is_err());
        assert!(b.update(live(1,"2100-02-29T00:00:06Z")).is_err());
        assert_eq!(before,b.files);
        b.update(Window::Vod).unwrap();
        assert!(b.files["v0.m3u8"].ends_with(b"#EXT-X-ENDLIST\n"));
    }
}
