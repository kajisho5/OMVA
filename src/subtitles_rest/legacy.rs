use super::*;
use Format::*;

fn decimal(s:&str) -> R<u64> {
    let (sec,ms) = s.split_once('.').unwrap_or((s,""));
    if ms.len()>3 { return Err(no("MPSub precision beyond milliseconds")); }
    let fraction = if ms.is_empty() {0} else {num(ms)?*10u64.pow(3-ms.len() as u32)};
    num(sec)?.checked_mul(CLOCK).and_then(|n| n.checked_add(fraction*90)).ok_or_else(|| bad("MPSub time overflow"))
}
fn seconds(t:u64) -> R<String> {
    let ms = units(t,1000)?;
    Ok(format!("{}.{:03}",ms/1000,ms%1000))
}

fn pair(s:&str) -> R<(&str,&str)> {
    s.split_once(',').ok_or_else(|| bad("expected comma in subtitle record"))
}

fn escape(text:&str) -> String {
    text.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;").replace('\n',"<br/>")
}
fn unescape(s:&str) -> R<String> {
    let s = s.replace("<br/>","\n");
    if s.contains(['<','>']) { return Err(no("unsupported RealText element")); }
    Ok(s.replace("&lt;","<").replace("&gt;",">").replace("&amp;","&"))
}

pub(super) fn write(cues:&[Cue],format:Format,s:&mut String) -> R<()> {
    match format {
        JacoSub=>s.push_str("#T100\n"),SubViewer1=>s.push_str("[BEGIN]\n******** START SCRIPT ********\n"),
        SubViewer2=>s.push_str("[INFORMATION]\n[DELAY]0\n[END INFORMATION]\n[SUBTITLE]\n"),
        MpSub=>s.push_str("FORMAT=TIME\n\n"),RealText=>s.push_str("<window>\n"),_=>(),
    }
    let mut previous = 0;
    for c in cues {
        let (a,b,t) = (c.start,c.end,c.text.as_str());
        if matches!(format,AqTitle(_)|SubViewer1|VPlayer) && a<previous {
            return Err(no("overlap in a change-event subtitle format"));
        }
        let text = t.replace('\n',"|");
        let line = match format {
            Mpl2=>format!("[{}][{}]{text}",units(a,10)?,units(b,10)?),
            Pjs=>{
                if text.contains('"') { return Err(no("quote in PJS text")); }
                format!("{},{},\"{text}\"",units(a,10)?,units(b,10)?)
            }
            JacoSub=>{
                if t.contains(['{','}','~','\\']) { return Err(no("JACOsub special text")); }
                format!("@{} @{} JL {}",units(a,100)?,units(b,100)?,t.replace('\n',"\\n"))
            }
            SubViewer2=>format!("{},{}\n{}\n",time(a,'.',2)?,time(b,'.',2)?,t.replace('\n',"[br]")),
            SubViewer1=>format!("[{}]\n{text}\n[{}]\n",time(a,'.',0)?,time(b,'.',0)?),
            VPlayer=>format!("{}:{text}\n{}:",time(a,'.',2)?,time(b,'.',2)?),
            AqTitle(fps)=>format!("-->> {:08}\n{t}\n\n-->> {:08}\n\n",units(a,fps)?,units(b,fps)?),
            RealText=>format!("<time begin=\"{}\" end=\"{}\"/>{}",time(a,'.',3)?,time(b,'.',3)?,escape(t)),
            MpSub=>{
                let sign = if a<previous {"-"} else {""};
                format!("{sign}{} {}\n{t}\n",seconds(a.abs_diff(previous))?,seconds(b-a)?)
            }
            _=>return Err(no("subtitle format")),
        };
        s.push_str(&line);
        s.push('\n');
        previous=b;
    }
    match format {
        SubViewer1=>s.push_str("[END]\n******** End Script ********\n"),
        RealText=>s.push_str("</window>\n"),_=>(),
    }
    Ok(())
}

pub(super) fn read(s:&str,format:Format) -> R<Vec<Cue>> {
    let mut cues = vec![];
    let mut previous = 0u64;
    let mut pending:Option<(u64,String)> = None;
    let body = match format {
        JacoSub=>s.strip_prefix("#T100\n").ok_or_else(|| no("expected JACOsub #T100"))?,
        SubViewer2=>s.strip_prefix("[INFORMATION]\n[DELAY]0\n[END INFORMATION]\n[SUBTITLE]\n")
            .or_else(|| s.strip_prefix("[SUBTITLE]\n")).unwrap_or(s),
        SubViewer1=>s.trim_end().strip_prefix("[BEGIN]\n******** START SCRIPT ********\n")
            .and_then(|v| v.strip_suffix("[END]\n******** End Script ********")).ok_or_else(|| no("SubViewer 1 script header"))?,
        MpSub=>s.strip_prefix("FORMAT=TIME\n").ok_or_else(|| no("MPSub time mode required"))?,
        RealText=>s.trim_end().strip_prefix("<window>\n").and_then(|v| v.strip_suffix("</window>")).ok_or_else(|| no("RealText window attributes"))?,
        _=>s,
    };
    let mut lines = body.lines().peekable();
    while let Some(line) = lines.next() {
        if line.is_empty() { continue; }
        let multiline = |lines:&mut std::iter::Peekable<std::str::Lines<'_>>| {
            lines.by_ref().take_while(|x| !x.is_empty()).collect::<Vec<_>>().join("\n")
        };
        let (start,end,text) = match format {
            Mpl2=>{
                let (a,rest) = line.strip_prefix('[').and_then(|l| l.split_once("][")).ok_or_else(|| bad("MPL2 start"))?;
                let (b,t) = rest.split_once(']').ok_or_else(|| bad("MPL2 end"))?;
                (ticks(num(a)?,10)?,ticks(num(b)?,10)?,t.replace('|',"\n"))
            }
            Pjs=>{
                let (a,rest) = pair(line)?;
                let (b,quoted) = pair(rest)?;
                let t = quoted.trim().strip_prefix('"').and_then(|v| v.strip_suffix('"')).ok_or_else(|| bad("PJS quotes"))?;
                if t.contains('"') { return Err(no("PJS embedded quotes")); }
                (ticks(num(a.trim())?,10)?,ticks(num(b.trim())?,10)?,t.replace('|',"\n"))
            }
            JacoSub=>{
                let (a,rest) = line.strip_prefix('@').and_then(|l| l.split_once(" @")).ok_or_else(|| no("JACOsub absolute counts"))?;
                let (b,t) = rest.split_once(" JL ").ok_or_else(|| no("JACOsub JL directive required"))?;
                let text = t.replace("\\n","\n");
                if text.contains(['{','}','~','\\']) { return Err(no("JACOsub inline directives")); }
                (ticks(num(a)?,100)?,ticks(num(b)?,100)?,text)
            }
            SubViewer2=>{
                let (a,b)=pair(line)?;
                (stamp(a,'.')?,stamp(b,'.')?,multiline(&mut lines).replace("[br]","\n"))
            }
            MpSub=>{
                let (delta,dur)=line.split_once(' ').ok_or_else(|| bad("MPSub delta and duration"))?;
                let start = if let Some(d) = delta.strip_prefix('-') { previous.checked_sub(decimal(d)?) }
                    else { previous.checked_add(decimal(delta)?) }.ok_or_else(|| bad("MPSub start overflow"))?;
                let end = start.checked_add(decimal(dur.trim())?).ok_or_else(|| bad("MPSub end overflow"))?;
                previous=end;
                (start,end,multiline(&mut lines))
            }
            RealText=>{
                let (a,rest)=line.strip_prefix("<time begin=\"").and_then(|l| l.split_once("\" end=\"")).ok_or_else(|| no("explicit RealText times required"))?;
                let (b,t)=rest.split_once("\"/>").ok_or_else(|| bad("RealText time element"))?;
                (stamp(a,'.')?,stamp(b,'.')?,unescape(t)?)
            }
            SubViewer1|VPlayer|AqTitle(_)=>{
                let (when,t) = if let AqTitle(fps)=format {
                    let f = num(line.strip_prefix("-->> ").ok_or_else(|| bad("AQTitle marker"))?)?;
                    (ticks(f,fps)?,multiline(&mut lines))
                } else if format==VPlayer {
                    let pos = line.match_indices(':').nth(2).ok_or_else(|| bad("VPlayer timestamp"))?.0;
                    (stamp(&line[..pos],'.')?,line[pos+1..].replace('|',"\n"))
                } else {
                    let time = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')).ok_or_else(|| bad("SubViewer timestamp"))?;
                    let t = lines.next().ok_or_else(|| bad("missing SubViewer text"))?;
                    (stamp(time,'.')?,t.replace('|',"\n"))
                };
                if let Some((start,text))=pending.take() { cues.push(Cue::new(start,when,&text)); }
                if !t.is_empty() { pending=Some((when,t)); }
                continue;
            }
            _=>return Err(no("subtitle format")),
        };
        cues.push(Cue::new(start,end,&text));
    }
    if pending.is_some() { return Err(no("final event has no end time")); }
    Ok(cues)
}
