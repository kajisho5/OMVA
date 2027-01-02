//! Manifest discovery only. References are untrusted URIs. No network,
//! filesystem access, external XML entities or automatic key requests.
use std::collections::BTreeMap;
use super::{bad,no,R};

#[derive(Clone,Debug,PartialEq)]
pub struct Key { pub method:String,pub uri:String,pub iv:Option<u128>,pub format:String }

/// HLS time is in nanoseconds from the first listed segment. DASH time
/// is in Representation.timescale ticks. Byte ranges are (offset,length).
#[derive(Debug,PartialEq)]
pub struct Segment {
    pub number:u64,pub time:u64,pub duration:u64,pub uri:String,pub range:Option<(u64,u64)>,
    pub init:Option<String>,pub init_range:Option<(u64,u64)>,pub init_key:Option<Key>,
    pub key:Option<Key>,pub discontinuity:bool,
}

#[derive(Debug,PartialEq)]
pub struct Audio {
    pub group:String,pub name:String,pub default:bool,pub uri:Option<String>,pub language:Option<String>,
}
#[derive(Debug,PartialEq)]
pub struct Variant {
    pub bandwidth:u64,pub codecs:String,pub resolution:Option<(u32,u32)>,pub audio:Option<String>,pub uri:String,
}
#[derive(Debug,PartialEq)]
pub enum Playlist {
    Master { variants:Vec<Variant>,audio:Vec<Audio> },
    Media { segments:Vec<Segment>,target:u64,ended:bool },
}
#[derive(Debug,PartialEq)]
pub struct Representation {
    pub id:String,pub codecs:String,pub bandwidth:u64,pub mime:String,pub live:bool,
    pub timescale:u64,pub presentation_time_offset:u64,pub period_start_ns:u64,
    pub protection:Option<String>,pub kid:Option<String>,pub segments:Vec<Segment>,
}

fn number(s:&str) -> R<u64> {
    if !s.bytes().all(|b| b.is_ascii_digit()) { return Err(bad("expected unsigned decimal")); }
    s.parse().map_err(|_| bad("invalid decimal or integer overflow"))
}
fn add(x:u64,y:u64) -> R<u64> { x.checked_add(y).ok_or_else(|| bad("manifest value overflow")) }
fn ns(s:&str) -> R<u64> {
    let (whole,frac) = s.split_once('.').unwrap_or((s,""));
    if !frac.bytes().all(|b| b.is_ascii_digit()) { return Err(bad("invalid decimal seconds")); }
    let ticks = number(whole)?.checked_mul(1_000_000_000).ok_or_else(|| bad("duration overflow"))?;
    add(ticks,number(&format!("{:0<9}",&frac[..frac.len().min(9)]))?)
}

type Attr<'a> = BTreeMap<&'a str,&'a str>;
fn required<'a>(a:&Attr<'a>,name:&str) -> R<&'a str> {
    a.get(name).copied().filter(|v| !v.is_empty()).ok_or_else(|| bad(&format!("missing attribute {name}")))
}
fn attrs(mut s:&str) -> R<Attr<'_>> {
    let mut result = Attr::new();
    while !s.is_empty() {
        let (name,value) = s.split_once('=').ok_or_else(|| bad("missing HLS attribute value"))?;
        let (v,rest) = if let Some(t) = value.strip_prefix('"') {
            t.split_once('"').ok_or_else(|| bad("unterminated quoted string"))?
        } else { value.split_at(value.find(',').unwrap_or(value.len())) };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b==b'-')
            || result.len()>=128 || result.insert(name,v).is_some() { return Err(bad("invalid HLS attribute list")); }
        if rest.is_empty() { break; }
        s = rest.strip_prefix(',').filter(|v| !v.is_empty()).ok_or_else(|| bad("invalid HLS separator"))?;
    }
    Ok(result)
}

fn hls_range(text:&str,previous:Option<u64>) -> R<(u64,u64)> {
    let (len,start) = if let Some((n,s)) = text.split_once('@') { (number(n)?,number(s)?) }
        else { (number(text)?,previous.ok_or_else(|| bad("missing previous range for HLS offset"))?) };
    if len==0 { return Err(bad("empty byte range")); }
    add(start,len)?;
    Ok((start,len))
}

fn parse_key(a:&Attr<'_>) -> R<Option<Key>> {
    let method = required(a,"METHOD")?;
    if method=="NONE" { return Ok(None); }
    let iv = a.get("IV").map(|s| {
        let digits = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).ok_or_else(|| bad("IV prefix"))?;
        if digits.len()>32 || !digits.bytes().all(|x| x.is_ascii_hexdigit()) { return Err(bad("invalid HLS IV")); }
        u128::from_str_radix(digits,16).map_err(|_| bad("invalid HLS IV"))
    }).transpose()?;
    Ok(Some(Key { method:method.to_owned(),uri:required(a,"URI")?.to_owned(),iv,
        format:a.get("KEYFORMAT").unwrap_or(&"identity").to_string() }))
}

fn key_size(key:&Option<Key>) -> usize {
    key.as_ref().map_or(0,|k| k.uri.len()+k.method.len()+k.format.len())
}

pub fn read_hls(text:&str) -> R<Playlist> {
    if text.len()>8<<20 { return Err(no("HLS playlist exceeds 8 MiB")); }
    let mut lines = text.lines();
    if lines.next()!=Some("#EXTM3U") { return Err(bad("missing HLS header")); }
    let (mut variants,mut audio,mut segments) = (Vec::new(),Vec::new(),Vec::<Segment>::new());
    let (mut target,mut first,mut elapsed) = (None,None,0);
    let (mut duration,mut variant,mut range) = (None,None,None);
    let (mut key,mut init_key,mut init,mut init_range) = (None,None,None::<String>,None);
    let (mut ended,mut discontinuity,mut budget) = (false,false,32usize<<20);
    let (mut version,mut master,mut media) = (false,false,false);
    for line in lines {
        if line.is_empty() { continue; }
        if line.len()>16384 || line.chars().any(char::is_control) { return Err(bad("invalid HLS line")); }
        if segments.len()+variants.len()+audio.len()>65536 { return Err(no("too many HLS entries")); }
        let (name,v) = line.split_once(':').unwrap_or((line,""));
        // RFC 8216 §§4.3.2–4.3.4. Classify even tags whose
        // attributes we do not return, before discarding them.
        match name {
            "#EXT-X-MEDIA"|"#EXT-X-STREAM-INF"|"#EXT-X-I-FRAME-STREAM-INF"|
            "#EXT-X-SESSION-DATA"|"#EXT-X-SESSION-KEY" => master = true,
            "#EXTINF"|"#EXT-X-BYTERANGE"|"#EXT-X-DISCONTINUITY"|"#EXT-X-KEY"|
            "#EXT-X-MAP"|"#EXT-X-PROGRAM-DATE-TIME"|"#EXT-X-DATERANGE"|
            "#EXT-X-TARGETDURATION"|"#EXT-X-MEDIA-SEQUENCE"|"#EXT-X-DISCONTINUITY-SEQUENCE"|
            "#EXT-X-ENDLIST"|"#EXT-X-PLAYLIST-TYPE"|"#EXT-X-I-FRAMES-ONLY" => media = true,
            _ => (),
        }
        if master && media { return Err(bad("mixed master and media HLS tags")); }
        match name {
            "#EXT-X-VERSION" => {
                if version { return Err(bad("duplicate HLS protocol version")); }
                number(v)?;
                version = true;
            },
            "#EXT-X-STREAM-INF" => {
                if variant.replace(attrs(v)?).is_some() { return Err(bad("missing variant URI")); }
            },
            "#EXT-X-MEDIA" => {
                let a = attrs(v)?;
                if required(&a,"TYPE")?=="AUDIO" {
                    audio.push(Audio { group:required(&a,"GROUP-ID")?.to_owned(),name:required(&a,"NAME")?.to_owned(),
                        default:a.get("DEFAULT")==Some(&"YES"),uri:a.get("URI").map(|x| x.to_string()),
                        language:a.get("LANGUAGE").map(|x| x.to_string()) });
                }
            },
            "#EXT-X-TARGETDURATION" => {
                if target.replace(number(v)?).is_some() { return Err(bad("duplicate target duration")); }
            },
            "#EXT-X-MEDIA-SEQUENCE" => {
                if !segments.is_empty() || first.replace(number(v)?).is_some() { return Err(bad("invalid sequence header")); }
            },
            "#EXT-X-ENDLIST" => ended = true,
            "#EXT-X-DISCONTINUITY" => discontinuity = true,
            "#EXT-X-KEY" => key = parse_key(&attrs(v)?)?,
            "#EXT-X-MAP" => {
                let a = attrs(v)?;
                init = Some(required(&a,"URI")?.to_owned());
                init_range = a.get("BYTERANGE").map(|x| hls_range(x,None)).transpose()?;
                init_key = key.clone();
                if init_key.as_ref().is_some_and(|k| k.method=="AES-128" && k.iv.is_none()) {
                    return Err(bad("AES-128 map needs explicit IV"));
                }
            },
            "#EXT-X-BYTERANGE" => range = Some(v),
            "#EXTINF" => {
                let seconds = v.split_once(',').ok_or_else(|| bad("missing EXTINF comma"))?.0;
                if duration.replace(ns(seconds)?).is_some() { return Err(bad("missing segment URI")); }
            },
            _ if name.starts_with('#') => (),
            _ => {
                if let Some(a) = variant.take() {
                    let resolution = a.get("RESOLUTION").map(|x| -> R<_> {
                        let (w,h) = x.split_once('x').ok_or_else(|| bad("bad HLS resolution"))?;
                        let dim = |v:&str| v.parse::<u32>().map_err(|_| bad("bad HLS dimension"));
                        Ok((dim(w)?,dim(h)?))
                    }).transpose()?;
                    variants.push(Variant { bandwidth:number(required(&a,"BANDWIDTH")?)?,resolution,
                        codecs:a.get("CODECS").unwrap_or(&"").to_string(),audio:a.get("AUDIO").map(|v| v.to_string()),uri:line.to_owned() });
                    continue;
                }
                let duration = duration.take().ok_or_else(|| bad("missing EXTINF"))?;
                let number = add(first.unwrap_or(0),segments.len() as u64)?;
                let previous = segments.last().filter(|s| s.uri==line).and_then(|s| s.range).map(|(s,n)| s+n);
                let range = range.take().map(|s| hls_range(s,previous)).transpose()?;
                budget = budget.checked_sub(key_size(&key)+key_size(&init_key)+init.as_ref().map_or(0,String::len))
                    .ok_or_else(|| no("expanded HLS references exceed 32 MiB"))?;
                let mut current = key.clone();
                if let Some(k) = &mut current {
                    if k.method=="AES-128" && k.iv.is_none() { k.iv = Some(number as u128); }
                }
                segments.push(Segment { number,time:elapsed,duration,uri:line.to_owned(),range,
                    init:init.clone(),init_range,init_key:init_key.clone(),key:current,discontinuity });
                elapsed = add(elapsed,duration)?;
                discontinuity = false;
            }
        }
    }
    if duration.is_some() || variant.is_some() || range.is_some() { return Err(bad("missing HLS URI at EOF")); }
    if !variants.is_empty() || !audio.is_empty() {
        if variants.is_empty() || !segments.is_empty() || target.is_some() || first.is_some() || ended {
            return Err(bad("mixed or incomplete HLS master"));
        }
        return Ok(Playlist::Master { variants,audio });
    }
    let target = target.ok_or_else(|| bad("missing target duration"))?;
    if target==0 || segments.is_empty() || segments.iter().any(|s| s.duration==0 ||
        (s.duration as u128+500_000_000)/1_000_000_000>target as u128) {
        return Err(bad("empty HLS media or invalid segment duration"));
    }
    Ok(Playlist::Media { segments,target,ended })
}

struct Node<'a> {
    name:&'a str,attr:BTreeMap<&'a str,String>,text:String,children:Vec<Node<'a>>,
}

fn unescape(mut s:&str) -> R<String> {
    let mut result = String::new();
    while let Some((part,tail)) = s.split_once('&') {
        result+=part;
        let (entity,rest) = tail.split_once(';').ok_or_else(|| bad("missing XML entity terminator"))?;
        result.push(match entity {
            "amp" => '&',"lt" => '<',"gt" => '>',"quot" => '"',"apos" => '\'',
            _ => {
                let code = if let Some(x) = entity.strip_prefix("#x") { u32::from_str_radix(x,16).ok() }
                    else { entity.strip_prefix('#').and_then(|x| x.parse().ok()) };
                code.and_then(char::from_u32).filter(|c| !c.is_control()).ok_or_else(|| bad("invalid XML entity"))?
            }
        });
        s = rest;
    }
    result+=s;
    Ok(result)
}

fn xml_name<'a>(s:&mut &'a str) -> R<&'a str> {
    let end = s.bytes().take_while(|b| b.is_ascii_alphanumeric() || b"_.-:".contains(b)).count();
    if end==0 || end>128 { return Err(bad("invalid XML name")); }
    let (name,rest) = s.split_at(end);
    *s = rest;
    Ok(name)
}

fn skip_misc(s:&mut &str) -> R<()> {
    loop {
        *s = s.trim_start();
        let end = if s.starts_with("<!--") { "-->" } else if s.starts_with("<?") { "?>" } else { return Ok(()); };
        *s = s.split_once(end).ok_or_else(|| bad("unterminated XML comment or declaration"))?.1;
    }
}

impl<'a> Node<'a> {
    fn parse(s:&mut &'a str,depth:usize,budget:&mut usize) -> R<Self> {
        if depth>20 || *budget==0 { return Err(no("MPD element limit")); }
        *budget-=1;
        *s = s.strip_prefix('<').ok_or_else(|| bad("missing MPD tag"))?;
        let name = xml_name(s)?;
        let mut node = Node { name:name.rsplit(':').next().unwrap_or(name),attr:BTreeMap::new(),text:String::new(),children:Vec::new() };
        loop {
            let rest = s.trim_start();
            if let Some(t) = rest.strip_prefix("/>") { *s = t; return Ok(node); }
            if let Some(t) = rest.strip_prefix('>') { *s = t; break; }
            if rest.len()==s.len() || node.attr.len()>=96 { return Err(bad("invalid MPD attribute list")); }
            *s = rest;
            let key = xml_name(s)?;
            let value = s.trim_start().strip_prefix('=').ok_or_else(|| bad("missing XML equals"))?.trim_start();
            let q = value.chars().next().filter(|&c| c=='"' || c=='\'').ok_or_else(|| bad("expected XML quote"))?;
            let (val,tail) = value[1..].split_once(q).ok_or_else(|| bad("unterminated XML attribute"))?;
            if val.len()>4096 || val.contains('<') || node.attr.insert(key,unescape(val)?).is_some() {
                return Err(bad("invalid or duplicate XML attribute"));
            }
            *s = tail;
        }
        loop {
            skip_misc(s)?;
            if let Some(end) = s.strip_prefix("</") {
                *s = end.strip_prefix(name).and_then(|x| x.trim_start().strip_prefix('>')).ok_or_else(|| bad("mismatched XML end tag"))?;
                return Ok(node);
            }
            if s.starts_with('<') { node.children.push(Self::parse(s,depth+1,budget)?); }
            else {
                let n = s.find('<').ok_or_else(|| bad("truncated MPD"))?;
                node.text+=&unescape(&s[..n])?;
                *s = &s[n..];
            }
        }
    }
    fn get(&self,key:&str) -> Option<&str> { self.attr.get(key).map(String::as_str) }
    fn child(&self,name:&str) -> Option<&Self> { self.children.iter().find(|n| n.name==name) }
    fn need(&self,key:&str) -> R<&str> {
        self.get(key).ok_or_else(|| bad(&format!("missing {key} attribute in {}",self.name)))
    }
}

fn iso_duration(text:&str) -> R<u64> {
    let mut rest = text.strip_prefix("PT").ok_or_else(|| bad("expected MPD time duration"))?;
    let mut time = 0;
    for (letter,scale) in [('H',3600),('M',60),('S',1)] {
        if let Some((val,next)) = rest.split_once(letter) {
            time = add(time,ns(val)?.checked_mul(scale).ok_or_else(|| bad("MPD duration overflow"))?)?;
            rest = next;
        }
    }
    if !rest.is_empty() || text=="PT" { return Err(bad("invalid MPD duration")); }
    Ok(time)
}

fn resolve(base:&str,path:&str) -> R<String> {
    if path.len()+base.len()>8192 || path.chars().any(char::is_control) { return Err(bad("invalid MPD URI")); }
    if base.is_empty() || path.starts_with("//") || path.split('/').next().is_some_and(|x| x.contains(':')) { return Ok(path.to_owned()); }
    if path.is_empty() { return Ok(base.to_owned()); }
    let authority = base.find("://").map_or(0,|i| i+3);
    let mut dir = base;
    if path.starts_with('/') {
        if authority==0 { return Ok(path.to_owned()); }
        dir = &base[..authority+base[authority..].find('/').unwrap_or(base.len()-authority)];
        return Ok(format!("{dir}{path}"));
    }
    if authority!=0 && !base[authority..].contains('/') { return Ok(format!("{base}/{path}")); }
    dir = &dir[..dir.rfind('/').map_or(0,|i| i+1)];
    Ok(format!("{dir}{path}"))
}

fn template(mut text:&str,id:&str,rate:u64,seq:u64,time:u64) -> R<String> {
    let mut out = String::new();
    while let Some((part,rest)) = text.split_once('$') {
        out+=part;
        let (name,tail) = rest.split_once('$').ok_or_else(|| bad("unclosed DASH template field"))?;
        match name {
            "" => out.push('$'),
            "RepresentationID" => out+=id,
            _ => {
                let (field,width) = if let Some((key,spec)) = name.split_once("%0") {
                    let d = spec.strip_suffix('d').ok_or_else(|| bad("DASH numeric format"))?;
                    let n = number(d)?;
                    if n>20 { return Err(bad("DASH field too wide")); }
                    (key,n as usize)
                } else { (name,0) };
                let value = match field {
                    "Bandwidth" => rate,"Number" => seq,"Time" => time,
                    _ => return Err(no("unknown DASH template field")),
                };
                out+=&format!("{value:0width$}");
            }
        }
        if out.len()>4096 { return Err(no("expanded DASH template length")); }
        text = tail;
    }
    out+=text;
    Ok(out)
}

fn dash_range(text:&str) -> R<(u64,u64)> {
    let (a,b) = text.split_once('-').ok_or_else(|| bad("invalid DASH range"))?;
    let start = number(a)?;
    let end = add(number(b)?,1)?;
    if end<=start { return Err(bad("reversed DASH range")); }
    Ok((start,end-start))
}

fn timeline(node:Option<&Node<'_>>,duration:Option<&str>,end:Option<u64>,list:Option<usize>,limit:usize) -> R<Vec<(u64,u64)>> {
    let mut spans = Vec::new();
    let mut at = 0;
    let mut emit = |start:u64,d:u64,n:u64| -> R<u64> {
        if n==0 || n>(limit-spans.len()) as u64 { return Err(no("invalid or excessive DASH segment count")); }
        let mut t = start;
        for _ in 0..n {
            spans.push((t,d));
            t = add(t,d)?;
        }
        Ok(t)
    };
    let count = |at:u64,d:u64,end:Option<u64>| -> R<u64> {
        let length = end.and_then(|e| e.checked_sub(at)).ok_or_else(|| bad("unbounded or reversed DASH timeline"))?;
        Ok(length.div_ceil(d))
    };
    if let Some(s) = node {
        for (i,item) in s.children.iter().enumerate() {
            if item.name!="S" { return Err(bad("expected S in SegmentTimeline")); }
            let d = number(item.need("d")?)?;
            if d==0 { return Err(bad("zero DASH duration")); }
            at = item.get("t").map(number).transpose()?.unwrap_or(at);
            let repeat = item.get("r").unwrap_or("0");
            let n = if repeat=="-1" {
                let stop = if let Some(next) = s.children.get(i+1) { Some(number(next.need("t")?)?) } else { end };
                count(at,d,stop)?
            } else { add(number(repeat)?,1)? };
            at = emit(at,d,n)?;
        }
    } else {
        let d = number(duration.ok_or_else(|| bad("missing MPD duration"))?)?;
        if d==0 { return Err(bad("zero DASH duration")); }
        emit(0,d,if let Some(len) = list { len as u64 } else { count(0,d,end)? })?;
    }
    if spans.is_empty() || list.is_some_and(|n| n!=spans.len()) { return Err(bad("empty or inconsistent segment list")); }
    Ok(spans)
}

/// Return one entry per Representation per Period. All addressing and
/// repeats are resolved before returning. No wall-clock extrapolation.
pub fn read_dash(mut text:&str) -> R<Vec<Representation>> {
    if text.len()>8<<20 { return Err(no("MPD exceeds 8 MiB")); }
    text = text.trim_start_matches('\u{feff}');
    skip_misc(&mut text)?;
    let root = Node::parse(&mut text,0,&mut 80000)?;
    skip_misc(&mut text)?;
    if root.name!="MPD" || !text.is_empty() { return Err(bad("expected a single MPD root")); }
    let live = match root.get("type").unwrap_or("static") {
        "static" => false,"dynamic" => true,_ => return Err(bad("unknown MPD type")),
    };
    let total = root.get("mediaPresentationDuration").map(iso_duration).transpose()?;
    let periods:Vec<_> = root.children.iter().filter(|n| n.name=="Period").collect();
    let mut next = Some(0);
    let mut result = Vec::new();
    let mut remaining = 65536;
    let mut budget = 32usize<<20;
    for (i,&period) in periods.iter().enumerate() {
        let start = period.get("start").map(iso_duration).transpose()?.or(next).ok_or_else(|| bad("indeterminate Period start"))?;
        next = if let Some(length) = period.get("duration") { Some(add(start,iso_duration(length)?)?) }
            else if let Some(p) = periods.get(i+1) { p.get("start").map(iso_duration).transpose()? }
            else { total };
        let length = next.map(|v| v.checked_sub(start).ok_or_else(|| bad("negative Period length"))).transpose()?;
        for set in period.children.iter().filter(|n| n.name=="AdaptationSet") {
            for rep in set.children.iter().filter(|n| n.name=="Representation") {
                if result.len()>=512 { return Err(no("too many DASH representations")); }
                let mut base = String::new();
                let mut addressing = Vec::new();
                let mut protection = None;
                for n in [&root,period,set,rep] {
                    if let Some(b) = n.child("BaseURL") { base = resolve(&base,b.text.trim())?; }
                    if let Some(b) = n.child("SegmentTemplate").or_else(|| n.child("SegmentList")) { addressing.push(b); }
                    if let Some(p) = n.children.iter().find(|p| p.name=="ContentProtection" &&
                        p.get("schemeIdUri")==Some("urn:mpeg:dash:mp4protection:2011")) { protection = Some(p); }
                }
                let address = *addressing.last().ok_or_else(|| no("MPD needs SegmentTemplate or SegmentList"))?;
                addressing.retain(|n| n.name==address.name);
                let get = |name:&str| addressing.iter().rev().find_map(|n| n.get(name));
                let child = |name:&str| addressing.iter().rev().find_map(|n| n.child(name));
                let timescale = number(get("timescale").unwrap_or("1"))?;
                if timescale==0 { return Err(bad("zero MPD timescale")); }
                let offset = number(get("presentationTimeOffset").unwrap_or("0"))?;
                let first = number(get("startNumber").unwrap_or("1"))?;
                let id = rep.need("id")?;
                let bandwidth = number(rep.need("bandwidth")?)?;
                let end = length.map(|ns| {
                    let ticks = (ns as u128*timescale as u128).div_ceil(1_000_000_000);
                    add(offset,u64::try_from(ticks).map_err(|_| bad("DASH period overflow"))?)
                }).transpose()?;
                let init = child("Initialization");
                let init_range = init.and_then(|n| n.get("range")).map(dash_range).transpose()?;
                let init = if let Some(t) = get("initialization") {
                    Some(resolve(&base,&template(t,id,bandwidth,first,0)?)?)
                } else { init.map(|n| resolve(&base,n.get("sourceURL").unwrap_or(""))).transpose()? };
                let urls = if address.name=="SegmentList" {
                    Some(address.children.iter().filter(|n| n.name=="SegmentURL").collect::<Vec<_>>())
                } else { None };
                let spans = timeline(child("SegmentTimeline"),get("duration"),end,urls.as_ref().map(Vec::len),remaining)?;
                remaining-=spans.len();
                let mut segments = Vec::new();
                for (j,(time,duration)) in spans.into_iter().enumerate() {
                    let seq = add(first,j as u64)?;
                    let (uri,range) = if let Some(list) = &urls {
                        let n = list[j];
                        (resolve(&base,n.get("media").unwrap_or(""))?,n.get("mediaRange").map(dash_range).transpose()?)
                    } else {
                        let t = get("media").ok_or_else(|| bad("missing media template"))?;
                        (resolve(&base,&template(t,id,bandwidth,seq,time)?)?,None)
                    };
                    if uri.is_empty() { return Err(bad("empty MPD media URI")); }
                    budget = budget.checked_sub(uri.len()+init.as_ref().map_or(0,String::len))
                        .ok_or_else(|| no("DASH reference expansion exceeds 32 MiB"))?;
                    segments.push(Segment { number:seq,time,duration,uri,range,init:init.clone(),init_range,
                        key:None,init_key:None,discontinuity:false });
                }
                let inherit = |key:&str| rep.get(key).or_else(|| set.get(key)).unwrap_or("").to_owned();
                result.push(Representation { id:id.to_owned(),codecs:inherit("codecs"),mime:inherit("mimeType"),live,
                    bandwidth,timescale,presentation_time_offset:offset,period_start_ns:start,segments,
                    protection:protection.and_then(|n| n.get("value")).map(str::to_owned),
                    kid:protection.and_then(|n| n.get("cenc:default_KID")).map(str::to_owned) });
            }
        }
    }
    if result.is_empty() { return Err(bad("no representations in MPD")); }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HLS:&str = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:17\n#EXT-X-MAP:URI=\"i.mp4\"\n#EXT-X-KEY:METHOD=AES-128,URI=\"key,x\"\n#EXT-X-BYTERANGE:21@2\n#EXTINF:1.125,\na.mp4\n#EXT-X-DISCONTINUITY\n#EXT-X-KEY:METHOD=NONE\n#EXT-X-BYTERANGE:8\n#EXTINF:2,\na.mp4\n";
    const MPD:&str = r#"<MPD type="dynamic"><BaseURL>https://example.invalid/root/</BaseURL><Period duration="PT3S">
<AdaptationSet mimeType="video/mp4"><SegmentTemplate timescale="25" initialization="$RepresentationID$.mp4" media="$Time$-$Number%03d$?a=1&amp;b=2" startNumber="5"><SegmentTimeline>
<S d="10" r="-1"/><S t="30" d="15" r="-1"/></SegmentTimeline></SegmentTemplate>
<Representation id="video" bandwidth="30"/></AdaptationSet></Period></MPD>"#;

    #[test]
    fn key_changes_and_byte_ranges() {
        let Playlist::Media { segments:s,target,ended } = read_hls(HLS).unwrap() else { panic!() };
        assert!(!ended && target==2);
        assert_eq!(s.len(),2);
        assert_eq!(s[0].key.as_ref().unwrap().iv,Some(17));
        assert_eq!(s[0].key.as_ref().unwrap().uri,"key,x");
        assert_eq!(s[1].range,Some((23,8)));
        assert_eq!(s[1].time,1_125_000_000);
        assert!(s[1].key.is_none() && s[1].discontinuity);
        assert!(read_hls(&HLS.replace("17","18446744073709551615")).is_err());
        assert!(read_hls(&HLS.replace("21@2","21")).is_err());
    }

    #[test]
    fn inherited_timeline() {
        let reps = read_dash(MPD).unwrap();
        let v = &reps[0];
        assert!(v.live);
        assert_eq!(v.segments.len(),6);
        assert_eq!(v.segments[5].uri,"https://example.invalid/root/60-010?a=1&b=2");
        assert_eq!(v.segments[0].init.as_deref(),Some("https://example.invalid/root/video.mp4"));
        assert_eq!(v.segments[3].time,30);
        assert_eq!(v.segments[3].duration,15);
        for invalid in [MPD.replace("-1","18446744073709551615"),MPD.replace("PT3S","PT999999999S"),
            MPD.replace("%03d","%0999999d"),MPD.replace("d=\"10\"","d=\"0\""),MPD.replace("&amp;","&external;"),
            format!("<!DOCTYPE MPD>{MPD}"),"<a>".repeat(100000)] {
            assert!(read_dash(&invalid).is_err());
        }
    }

    #[test]
    fn ranges_and_duration() {
        let s = r#"<MPD><Period><AdaptationSet><Representation id="a" bandwidth="1">
<BaseURL>a.mp4</BaseURL><SegmentList duration="80"><Initialization range="0-39"/>
<SegmentURL mediaRange="40-199"/></SegmentList></Representation></AdaptationSet></Period></MPD>"#;
        let reps = read_dash(s).unwrap();
        let part = &reps[0].segments[0];
        assert_eq!(part.uri,"a.mp4");
        assert_eq!(part.range,Some((40,160)));
        assert_eq!(part.init_range,Some((0,40)));
        let text = super::super::Dash { bandwidth:1,width:1,height:1,codecs:"avc1".into(),duration_ms:3001,segment_ms:1000 }.write().unwrap();
        assert_eq!(read_dash(&text).unwrap()[0].segments.len(),4);
    }

    #[test]
    fn damaged_manifests() {
        let mut seed = 5u32;
        for sample in [HLS,MPD] {
            for i in 0..4096 {
                let mut bytes = sample.as_bytes().to_vec();
                for _ in 0..=i%6 {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let j = seed as usize%bytes.len();
                    bytes[j]^=1+(seed>>25) as u8;
                }
                if i%5==0 { bytes.truncate(seed as usize%bytes.len()); }
                let data = String::from_utf8_lossy(&bytes);
                if sample==HLS { let _ = read_hls(&data); } else { let _ = read_dash(&data); }
            }
        }
    }
}

#[test]
fn version_and_playlist_classes_are_exclusive() {
    let master = "#EXT-X-STREAM-INF:BANDWIDTH=8000\nv.m3u8\n";
    let media = "#EXT-X-TARGETDURATION:1\n#EXTINF:1,\nv.ts\n";
    for body in [master,media] {
        let text = format!("#EXTM3U\n#EXT-X-VERSION:6\n{body}");
        assert!(read_hls(&text).is_ok());
        assert!(read_hls(&format!("{text}#EXT-X-VERSION:6\n")).is_err());
    }
    for tag in ["#EXT-X-MAP:URI=\"init\"", "#EXT-X-KEY:METHOD=NONE", "#EXT-X-DISCONTINUITY",
        "#EXT-X-PROGRAM-DATE-TIME:2020-01-01T00:00:00Z", "#EXT-X-PLAYLIST-TYPE:VOD",
        "#EXT-X-I-FRAMES-ONLY","#EXT-X-DISCONTINUITY-SEQUENCE:1"] {
        assert!(read_hls(&format!("#EXTM3U\n{tag}\n{master}")).is_err(),"{tag}");
    }
    for tag in ["#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"v\",NAME=\"a\"", "#EXT-X-SESSION-DATA:DATA-ID=\"d\",VALUE=\"v\"",
        "#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1,URI=\"a\""] {
        assert!(read_hls(&format!("#EXTM3U\n{media}{tag}\n")).is_err(),"{tag}");
    }
}
