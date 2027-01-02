use crate::{corrupt,unsupported,PErr,R};

fn bad(msg:&str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg:&str) -> PErr { unsupported("unsupported_format",msg) }

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Format { Ass,Ssa,Ttml,Scc,MicroDvd,Lrc,Sami }

/// Times are milliseconds except for MicroDVD frame numbers and SCC
/// transmission frame numbers. Body retains all local style overrides.
#[derive(Debug,Clone,PartialEq,Eq)]
pub struct Cue<'a> {
    pub start:u64,
    pub end:Option<u64>,
    pub style:Option<&'a str>,
    pub body:&'a str,
}

#[derive(Debug)]
pub struct Document<'a> {
    source:&'a str,
    format:Format,
    cues:Vec<Cue<'a>>,
}

fn number(s:&str) -> R<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) { return Err(bad("expected decimal number")); }
    s.parse::<u32>().map(u64::from).map_err(|_| bad("time field overflow"))
}

fn clock(s:&str) -> R<u64> {
    let (time,fraction) = s.split_once('.').unwrap_or((s,""));
    let ms = match fraction.len() {
        0 if !s.contains('.')=>0,
        1=>number(fraction)?*100,2=>number(fraction)?*10,3=>number(fraction)?,
        _=>return Err(limit("expected milliseconds or coarser precision")),
    };
    let (h,rest) = time.split_once(':').ok_or_else(|| bad("missing clock minutes"))?;
    let (m,v) = rest.split_once(':').ok_or_else(|| bad("missing clock seconds"))?;
    let (h,m,v) = (number(h)?,number(m)?,number(v)?);
    if m>=60 || v>=60 { return Err(bad("minutes or seconds out of range")); }
    Ok(((h*60+m)*60+v)*1000+ms)
}

fn ttml_time(s:&str) -> R<u64> {
    if let Some(t) = s.strip_suffix("ms") { number(t) }
    else if let Some(t) = s.strip_suffix('s') {
        let (whole,part) = t.split_once('.').unwrap_or((t,"0"));
        if part.is_empty() || part.len()>3 { return Err(limit("unsupported TTML precision")); }
        Ok(number(whole)?*1000+number(part)?*10u64.pow(3-part.len() as u32))
    } else { clock(s) }
}

fn attribute<'a>(tag:&'a str,key:&str) -> R<Option<&'a str>> {
    let mut input = tag.trim_start();
    let mut found = None;
    while !input.is_empty() {
        let (name,rest) = input.split_once('=').ok_or_else(|| bad("expected attribute value"))?;
        let rest = rest.trim_start();
        let (value,tail) = if rest.starts_with(['\'','"']) {
            rest[1..].split_once(char::from(rest.as_bytes()[0])).ok_or_else(|| bad("unterminated attribute"))?
        } else { rest.split_once(char::is_whitespace).unwrap_or((rest,"")) };
        if name.trim().eq_ignore_ascii_case(key) && found.replace(value).is_some() { return Err(bad("duplicate timing attribute")); }
        input = tail.trim_start();
    }
    Ok(found)
}

fn push<'a>(cues:&mut Vec<Cue<'a>>,cue:Cue<'a>) -> R<()> {
    if cues.len()>=100000 { return Err(limit("subtitle cue limit exceeded")); }
    if cue.end.is_some_and(|end| end<cue.start) { return Err(bad("subtitle ends before start")); }
    cues.push(cue);
    Ok(())
}

// XML 1.0 §§2.5–2.7, 3.1. Keep offsets in the original UTF-8 text.
// Only explicit, parallel, unprefixed TTML paragraph timing is supported.
fn ttml<'a>(src:&'a str,cues:&mut Vec<Cue<'a>>) -> R<()> {
    let mut i = 0;
    let mut root = false;
    let mut closed = false;
    let mut paragraph = None;
    while let Some(k) = src[i..].find('<') {
        let at = i+k;
        let rest = &src[at..];
        let special = [("<!--","-->"),("<![CDATA[","]]>"),("<?","?>")];
        if let Some((prefix,end)) = special.iter().find(|(p,_)| rest.starts_with(p)) {
            let payload = &rest[prefix.len()..];
            let n = payload.find(end).ok_or_else(|| bad("unterminated XML section"))?;
            i = at+prefix.len()+n+end.len();
            continue;
        }
        if rest.starts_with("<!") { return Err(limit("unsupported XML declaration")); }
        let mut quote = None;
        let stop = rest.bytes().position(|b| {
            if let Some(q) = quote {
                if q==b { quote = None; }
            } else if matches!(b,b'\''|b'"') { quote = Some(b); }
            else if b==b'>' { return true; }
            false
        }).ok_or_else(|| bad("unterminated TTML tag"))?;
        let tag = rest[1..stop].trim_end();
        i = at+stop+1;
        let empty = tag.ends_with('/');
        let tag = tag.strip_suffix('/').unwrap_or(tag);
        let (name,attrs) = tag.split_once(char::is_whitespace).unwrap_or((tag,""));
        if closed || !root && name!="tt" { return Err(bad("expected TTML root")); }
        match name {
            "tt" if !root && !empty=>root = true,
            "tt"=>return Err(bad("invalid TTML root")),
            "/tt"=>closed = true,
            "body"|"div"=>{
                for key in ["begin","end","dur"] {
                    if attribute(attrs,key)?.is_some() { return Err(limit("inherited TTML timing")); }
                }
                if attribute(attrs,"timeContainer")?.is_some_and(|v| v!="par") {
                    return Err(limit("non-parallel TTML timing"));
                }
            }
            "p"=>{
                if empty || paragraph.is_some() { return Err(limit("empty or nested TTML paragraph")); }
                let start = ttml_time(attribute(attrs,"begin")?.ok_or_else(|| bad("missing cue start"))?)?;
                let end = match (attribute(attrs,"end")?,attribute(attrs,"dur")?) {
                    (Some(t),None)=>ttml_time(t)?,(None,Some(t))=>start+ttml_time(t)?,
                    _=>return Err(limit("expected explicit TTML end or duration")),
                };
                paragraph = Some((i,start,end,attribute(attrs,"style")?));
            }
            "/p"=>{
                let (from,start,end,style) = paragraph.take().ok_or_else(|| bad("unmatched TTML paragraph close"))?;
                push(cues,Cue {start,end:Some(end),style,body:&src[from..at]})?;
            }
            _=>(),
        }
    }
    if !closed || paragraph.is_some() { return Err(bad("unclosed TTML root or paragraph")); }
    Ok(())
}

fn sami<'a>(src:&'a str,cues:&mut Vec<Cue<'a>>) -> R<()> {
    let lower = src.to_ascii_lowercase();
    let (root,close,name) = ("<sami","</sami>","<sync");
    if !lower.contains(root) || !lower.contains(close) { return Err(bad("missing subtitle document root")); }
    if lower.contains("<!entity") || lower.contains("<!doctype") { return Err(limit("external declarations are unsupported")); }
    let mut i = 0;
    while let Some(k) = lower[i..].find(name) {
        i += k+name.len();
        if !lower[i..].starts_with(char::is_whitespace) { continue; }
        let stop = i+lower[i..].find('>').ok_or_else(|| bad("unterminated cue tag"))?;
        let tag = &src[i..stop];
        i = stop+1;
        let time = attribute(tag,"start")?.ok_or_else(|| bad("missing cue start"))?;
        let start = number(time)?;
        let n = lower[i..].find("<sync").or_else(|| lower[i..].find("</body>")).or_else(|| lower[i..].find(close))
            .ok_or_else(|| bad("missing SAMI terminator"))?;
        let body = src[i..i+n].trim_end();
        if let Some(prev) = cues.last_mut() {
            if prev.start>start { return Err(bad("SAMI times out of order")); }
            prev.end = Some(start);
        }
        push(cues,Cue { start,end:None,style:None,body })?;
        i += n;
    }
    Ok(())
}

fn scc_frame(s:&str) -> R<u64> {
    let (t,frames) = s.rsplit_once([':', ';']).ok_or_else(|| bad("invalid SCC timecode"))?;
    let ms = clock(t)?;
    let frames = number(frames)?;
    if frames>=30 || ms%1000!=0 { return Err(bad("invalid SCC frame number")); }
    let minutes = ms/60000;
    let mut n = ms/1000*30+frames;
    if s.contains(';') {
        if minutes%10!=0 && ms%60000==0 && frames<2 { return Err(bad("SCC dropped frame number")); }
        n -= 2*(minutes-minutes/10);
    }
    Ok(n)
}

/// Return CEA-608 pairs with their parity bits removed.
pub fn pairs(line:&str) -> R<Vec<[u8;2]>> {
    let mut words = vec![];
    for s in line.split_ascii_whitespace() {
        if s.len()!=4 || !s.bytes().all(|c| c.is_ascii_hexdigit()) { return Err(bad("invalid SCC word")); }
        let pair = u16::from_str_radix(s,16).map_err(|_| bad("invalid caption pair"))?.to_be_bytes();
        if pair.iter().any(|v| v.count_ones()%2==0) { return Err(bad("CEA-608 odd parity mismatch")); }
        words.push(pair.map(|v| v&127));
    }
    if words.is_empty() { return Err(bad("empty SCC event")); }
    Ok(words)
}

pub fn encode_pairs(words:&[[u8;2]]) -> R<String> {
    use std::fmt::Write;
    if words.is_empty() || words.len()>200000 { return Err(limit("invalid caption pair count")); }
    let mut out = String::new();
    for pair in words {
        if !out.is_empty() { out.push(' '); }
        for &v in pair {
            if v>127 { return Err(bad("expected seven-bit CEA-608 input")); }
            let parity = if v.count_ones()%2==0 {128} else {0};
            write!(&mut out,"{:02x}",v|parity).map_err(|_| bad("caption formatting failed"))?;
        }
    }
    Ok(out)
}

pub fn read<'a>(format:Format,source:&'a str) -> R<Document<'a>> {
    use Format::*;
    if source.len()>16<<20 { return Err(limit("subtitle document exceeds 16 MiB")); }
    if source.contains('\0') { return Err(bad("NUL in subtitle document")); }
    let mut cues = vec![];
    let src = source.trim_start_matches('\u{feff}');
    if format==Ttml { ttml(src,&mut cues)?; }
    else if format==Sami { sami(src,&mut cues)?; }
    else {
        if format==Scc && src.lines().next()!=Some("Scenarist_SCC V1.0") { return Err(bad("missing SCC signature")); }
        let mut events = false;
        for (line_no,line) in src.lines().enumerate() {
            if line.trim().is_empty() { continue; }
            let mut style = None;
            let (start,end,body) = match format {
                Ass|Ssa=>{
                    if line.starts_with('[') { events = line.eq_ignore_ascii_case("[events]"); continue; }
                    if !events { continue; }
                    if let Some(fields) = line.strip_prefix("Format:") {
                        let f = fields.split(',').map(str::trim).take(11).collect::<Vec<_>>();
                        if f.len()!=10 || f[1..4]!=["Start","End","Style"] || f[9]!="Text" { return Err(limit("nonstandard ASS event columns")); }
                        continue;
                    }
                    let Some(text) = line.strip_prefix("Dialogue:") else { continue; };
                    let fields:Vec<_> = text.splitn(10,',').collect();
                    if fields.len()!=10 { return Err(bad("short ASS dialogue")); }
                    style = Some(fields[3]);
                    (clock(fields[1].trim())?,Some(clock(fields[2].trim())?),fields[9])
                }
                MicroDvd=>{
                    let field = |s:&'a str| s.strip_prefix('{').and_then(|v| v.split_once('}')).ok_or_else(|| bad("missing MicroDVD frame field"));
                    let (first,t) = field(line)?;
                    let (last,body) = field(t)?;
                    (number(first)?,Some(number(last)?),body)
                }
                Lrc=>{
                    let (time,body) = line.strip_prefix('[').and_then(|s| s.split_once(']')).ok_or_else(|| bad("invalid LRC line"))?;
                    if time.starts_with(|c:char| c.is_ascii_alphabetic()) { continue; }
                    if body.starts_with('[') { return Err(limit("multiple timestamps per LRC line")); }
                    let (m,s) = time.split_once(':').ok_or_else(|| bad("invalid LRC time"))?;
                    (number(m)?*60000+clock(&format!("0:0:{s}"))?,None,body)
                }
                Scc=>{
                    if line_no==0 { continue; }
                    let (time,body) = line.split_once(char::is_whitespace).ok_or_else(|| bad("missing SCC pairs"))?;
                    pairs(body)?;
                    (scc_frame(time)?,None,body)
                }
                _=>return Err(limit("unknown subtitle format")),
            };
            push(&mut cues,Cue {start,end,style,body})?;
        }
    }
    if cues.is_empty() { return Err(bad("no timed subtitle records")); }
    Ok(Document {source,format,cues})
}

impl<'a> Document<'a> {
    pub fn cues(&self) -> &[Cue<'a>] { &self.cues }

    /// Supply one replacement body per cue in source order. Style sections,
    /// event columns, attributes, whitespace and line endings remain verbatim.
    pub fn write(&self,bodies:&[&str]) -> R<String> {
        if bodies.len()!=self.cues.len() { return Err(bad("replacement count differs from cue count")); }
        let mut result = String::new();
        let mut at = 0;
        for (cue,&body) in self.cues.iter().zip(bodies) {
            let start = (cue.body.as_ptr() as usize).checked_sub(self.source.as_ptr() as usize)
                .filter(|&i| i>=at && i<=self.source.len()).ok_or_else(|| bad("invalid source span"))?;
            if body.len()>16<<20 || result.len()+body.len()+start-at>16<<20 { return Err(limit("output exceeds 16 MiB")); }
            result.push_str(&self.source[at..start]);
            result.push_str(body);
            at = start+cue.body.len();
        }
        result.push_str(&self.source[at..]);
        let check = read(self.format,&result)?;
        if check.cues.len()!=self.cues.len() || check.cues.iter().zip(bodies).any(|(x,y)| x.body!=*y) {
            return Err(bad("replacement alters subtitle record boundaries"));
        }
        Ok(result)
    }
}

fn basic(c:u8) -> R<char> {
    Ok(match c {
        42=>'á',92=>'é',94=>'í',95=>'ó',96=>'ú',123=>'ç',124=>'÷',125=>'Ñ',126=>'ñ',127=>'█',
        32..=122=>char::from(c),
        _=>return Err(limit("unsupported CEA-608 control in pop-on text")),
    })
}

/// Compose one channel-one pop-on event, row 15, column zero.
pub fn pop_on(text:&str) -> R<String> {
    let mut words = vec![[20,46],[20,46],[20,32],[20,32],[20,112],[20,112]];
    let mut data = Vec::new();
    for c in text.chars() {
        if data.len()==32 { return Err(limit("caption exceeds 32 columns")); }
        data.push((32..=127).find(|&n| basic(n).ok()==Some(c)).ok_or_else(|| limit("outside CEA-608 basic set"))?);
    }
    if data.is_empty() { return Err(bad("empty caption")); }
    if data.len()%2!=0 { data.push(0); }
    for pair in data.chunks_exact(2) { words.push([pair[0],pair[1]]); }
    words.extend([[20,47];2]);
    encode_pairs(&words)
}

pub fn pop_on_text(line:&str) -> R<String> {
    let mut text = String::new();
    let mut complete = false;
    for pair in pairs(line)? {
        match pair {
            [20,32|112]=>(),
            [20,46]=>text.clear(),
            [20,47]=>complete = true,
            [a,b] if !complete=>{
                text.push(basic(a)?);
                if b!=0 { text.push(basic(b)?); }
            }
            _=>return Err(limit("multiple captions or unsupported pop-on control")),
        }
    }
    if !complete || text.is_empty() { return Err(bad("incomplete pop-on caption")); }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styled() {
        let input = "[V4+ Styles]\r\nStyle: Base,Mono,18,\u{26}H0000FF00\r\n[Events]\r\nDialogue: 0,0:00:01.20,0:00:02.32,Base,,0,0,0,,{\\pos(1,2)\\b1}A,B\r\n";
        let doc = read(Format::Ass,input).unwrap();
        assert_eq!(doc.cues()[0].style,Some("Base"));
        assert_eq!(doc.cues()[0].start,1200);
        assert_eq!(doc.cues()[0].end,Some(2320));
        let body = doc.cues()[0].body.replace("A,B","C");
        assert_eq!(doc.write(&[&body]).unwrap(),input.replace("A,B","C"));
    }

    #[test]
    fn time_bases() {
        let a = read(Format::Ttml,"<tt><body><p begin='0.5s' dur='2s'>A</p></body></tt>").unwrap();
        assert_eq!(a.cues()[0].end,Some(2500));
        let b = read(Format::MicroDvd,"{12}{34}A|B").unwrap();
        assert_eq!(b.cues()[0].start,12);
        assert!(read(Format::Lrc,"[1:60.12]A").is_err());
        assert_eq!(read(Format::Lrc,"[02:01.23]A").unwrap().cues()[0].start,121230);
        let c = read(Format::Sami,"<SAMI><SYNC Start=10><P>A<SYNC Start=20><P>B</SAMI>").unwrap();
        assert_eq!(c.cues()[0].end,Some(20));
    }

    #[test]
    fn parity() {
        assert_eq!(pop_on_text(&pop_on("AéÑ").unwrap()).unwrap(),"AéÑ");
        let raw = [[20,32],[65,66],[20,47]];
        assert_eq!(encode_pairs(&raw).unwrap(),"9420 c1c2 942f");
        assert_eq!(pairs("9420 c1c2 942f").unwrap(),raw);
        assert!(pairs("9421").is_err());
        assert_eq!(scc_frame("00:01:00;02").unwrap(),1800);
        assert!(scc_frame("00:01:00;00").is_err());
    }
}

#[test]
fn ttml_markup_is_distinct_from_character_data() {
    let prefix = "<tt><!-- 音 <p begin='0s' end='3s'>ghost</p> --><body><div>";
    let suffix = "</div></body></tt>";
    let source = format!("{prefix}<p title='a>b' begin='1s' end='2s'>音<![CDATA[</p>]]>字</p>{suffix}");
    let doc = read(Format::Ttml,&source).unwrap();
    assert_eq!(doc.cues().len(),1);
    assert_eq!(doc.cues()[0].body,"音<![CDATA[</p>]]>字");
    assert_eq!(doc.write(&["edited"]).unwrap(),source.replace("音<![CDATA[</p>]]>字","edited"));
    for xml in ["<tt><!-- <p begin='1s' end='2s'>ghost</p></tt>",
                "<tt><p begin='1s' end='2s'/></p></tt>",
                "<tt><body begin='8s'><p begin='1s' end='2s'>relative</p></body></tt>",
                "<tt><p begin='1s' end='2s'><![CDATA[</p></tt>",
                "<tt><p begin='1s' end='2s'/> <p begin='3s' end='4s'>real</p></tt>"] {
        assert!(read(Format::Ttml,xml).is_err());
    }
}
