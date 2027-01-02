//! EBU Tech 3264-E Tables 1 and 2. Open subtitles, one group, no comments.
use super::*;

fn dfc(fps:u32) -> R<&'static [u8]> {
    match fps { 25=>Ok(b"STL25.01"),30=>Ok(b"STL30.01"),_=>Err(no("STL requires 25 or 30 fps")) }
}
fn tc(t:u64,fps:u32) -> R<[u8;4]> {
    let n=units(t,fps)?;
    let s=t/CLOCK;
    if s>=86400 { return Err(no("STL clock beyond 23:59:59")); }
    Ok([(s/3600) as u8,(s/60%60) as u8,(s%60) as u8,(n%u64::from(fps)) as u8])
}
fn timestamp(v:&[u8],fps:u32) -> R<u64> {
    if v[0]>=24 || v[1]>=60 || v[2]>=60 || u32::from(v[3])>=fps { return Err(bad("STL time code")); }
    Ok((3600*u64::from(v[0])+60*u64::from(v[1])+u64::from(v[2]))*CLOCK+ticks(u64::from(v[3]),fps)?)
}
fn graphic(b:u8) -> bool { (32..=126).contains(&b) && b!=b'$' }

pub(super) fn write(cues:&[Cue],fps:u32) -> R<Vec<u8>> {
    let mut out=vec![b' ';1024];
    out[..3].copy_from_slice(b"850");
    out[3..11].copy_from_slice(dfc(fps)?);
    out[11..16].copy_from_slice(b"00000");
    out[236..238].copy_from_slice(b"00");
    out[248..256].copy_from_slice(b"00199991");
    out[256..264].copy_from_slice(b"00000000");
    let [h,m,s,f]=tc(cues[0].start,fps)?;
    out[264..272].copy_from_slice(format!("{h:02}{m:02}{s:02}{f:02}").as_bytes());
    out[272..274].copy_from_slice(b"11");
    for (i,c) in cues.iter().enumerate() {
        if i>0 && cues[i-1].start>c.start { return Err(bad("STL times out of order")); }
        if c.text.lines().count()>99 || c.text.lines().any(|l| l.len()>99) { return Err(no("STL display area")); }
        let mut data=vec![];
        for byte in c.text.bytes() {
            if byte==b'\n' { data.push(0x8a); }
            else if graphic(byte) { data.push(byte); }
            else { return Err(no("character outside supported STL Latin subset")); }
        }
        data.push(0x8f);
        let blocks=data.len().div_ceil(112);
        for (j,payload) in data.chunks(112).enumerate() {
            let mut t=[0;128];
            t[1..3].copy_from_slice(&(i as u16).to_le_bytes());
            t[3]=if j+1==blocks {255} else {j as u8};
            t[5..9].copy_from_slice(&tc(c.start,fps)?);
            t[9..13].copy_from_slice(&tc(c.end,fps)?);
            t[14]=2;
            t[16..].fill(0x8f);
            t[16..16+payload.len()].copy_from_slice(payload);
            if out.len()+128>LIMIT { return Err(no("STL file size")); }
            out.extend(t);
        }
    }
    let count=(out.len()-1024)/128;
    out[238..248].copy_from_slice(format!("{count:05}{:05}",cues.len()).as_bytes());
    Ok(out)
}

pub(super) fn read(bytes:&[u8],fps:u32) -> R<Vec<Cue>> {
    let expected=dfc(fps)?;
    if bytes.len()<1152 || !bytes.len().is_multiple_of(128) { return Err(bad("STL file length")); }
    if &bytes[3..11]!=expected || &bytes[11..14]!=b"000" || bytes[255]!=b'1' {
        return Err(no("STL rate, display, character table or time code status"));
    }
    let count=|range| num(std::str::from_utf8(&bytes[range]).map_err(|_| bad("STL count"))?);
    if count(238..243)?!=(bytes.len() as u64-1024)/128 { return Err(bad("STL TTI count")); }
    let mut out:Vec<Cue>=vec![];
    let mut serial=None;
    let mut extension=0;
    let mut text=String::new();
    let (mut start,mut end)=(0,0);
    for t in bytes[1024..].chunks_exact(128) {
        let id=u16::from_le_bytes([t[1],t[2]]);
        if extension==0 {
            if serial.is_some_and(|n:u16| n.checked_add(1)!=Some(id)) { return Err(bad("STL subtitle sequence")); }
            serial=Some(id);
            if t[0]!=0 || t[4]!=0 || t[15]!=0 { return Err(no("STL groups, cumulative text or comments")); }
            start=timestamp(&t[5..9],fps)?;
            end=timestamp(&t[9..13],fps)?;
            if out.last().is_some_and(|c| c.start>start) { return Err(bad("STL times out of order")); }
        }
        if serial!=Some(id) || (t[3]!=255 && (t[3]!=extension || t[3]>239)) { return Err(bad("STL extension sequence")); }
        let mut done=false;
        for &b in &t[16..] {
            if b==0x8f { done=true; }
            else if done { return Err(bad("STL data after termination")); }
            else if b==0x8a { text.push('\n'); }
            else if graphic(b) { text.push(char::from(b)); }
            else { return Err(no("STL control or character not supported")); }
        }
        if t[3]==255 {
            if !done { return Err(bad("STL missing terminator")); }
            out.push(Cue::new(start,end,&text));
            text.clear();
            extension=0;
        } else { extension+=1; }
    }
    if extension!=0 || count(243..248)?!=out.len() as u64 { return Err(bad("STL incomplete subtitle set")); }
    Ok(out)
}
