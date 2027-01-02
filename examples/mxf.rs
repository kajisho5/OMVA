use omva::mxf::{read,write_pcm,Essence,Pattern};

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()==7 {
        let pattern = match a[1].as_str() {
            "op1a"=>Pattern::Op1a, "opatom"=>Pattern::OpAtom,
            _=>return Err("expected op1a or opatom".into()),
        };
        let channels = a[2].parse().map_err(|_| "invalid channel count")?;
        let bits = a[3].parse().map_err(|_| "invalid bit depth")?;
        let mut prefix = [0;15];
        if a[4].len()!=30 || !a[4].is_ascii() { return Err("expected 30 hex digits".into()); }
        for (i,b) in prefix.iter_mut().enumerate() {
            *b = u8::from_str_radix(&a[4][2*i..2*i+2],16).map_err(|_| "invalid UUID prefix")?;
        }
        let src = std::fs::read(&a[5]).map_err(|e| e.to_string())?;
        let out = write_pcm(pattern,prefix,channels,bits,&src).map_err(|e| e.message)?;
        let check = read(&out).map_err(|e| e.message)?;
        let mut audio = check.items().iter().filter(|p| p.essence()==Some(Essence::Sound));
        if check.pattern()!=pattern || audio.next().map(|p| p.value)!=Some(src.as_slice()) || audio.next().is_some() {
            return Err("MXF audio mismatch".into());
        }
        return std::fs::write(&a[6],out).map_err(|e| e.to_string());
    }
    if a.len()!=4 { return Err("usage: mxf copy|silence-pcm INPUT OUTPUT or mxf op1a|opatom CHANNELS BITS UUID_PREFIX PCM OUTPUT".into()); }
    let src = std::fs::read(&a[2]).map_err(|e| e.to_string())?;
    let mut file = read(&src).map_err(|e| e.message)?;
    println!("{:?}",file.pattern());
    let silence;
    if a[1]=="silence-pcm" {
        let sizes:Vec<_> = file.items().iter().enumerate().filter(|(_,p)| p.essence()==Some(Essence::Sound))
            .map(|(i,p)| (i,p.value.len())).collect();
        silence = vec![0;*sizes.iter().map(|(_,n)| n).max().ok_or("no sound essence")?];
        for (i,n) in sizes { file.replace(i,&silence[..n]).map_err(|e| e.message)?; }
    } else if a[1]!="copy" { return Err("unknown operation".into()); }
    let out = file.write().map_err(|e| e.message)?;
    let check = read(&out).map_err(|e| e.message)?;
    if check.pattern()!=file.pattern() || check.items().len()!=file.items().len() { return Err("MXF layout mismatch".into()); }
    std::fs::write(&a[3],out).map_err(|e| e.to_string())
}
