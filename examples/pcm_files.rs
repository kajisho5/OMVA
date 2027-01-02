use omva::pcm_files::{read,write,Audio,Container,Format,Kind};

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()<4 { return Err("usage: pcm_files INPUT OUTPUT read|aiff|aifc|caf|rf64|bw64|au [SAMPLE RATE CHANNELS]".into()); }
    let data = std::fs::read(&a[1]).map_err(|e| e.to_string())?;
    let bytes = if a[3]=="read" {
        let (_,audio) = read(&data).map_err(|e| e.message)?;
        let f = audio.format;
        println!("{} {} {} {:?} {}",f.rate,f.channels,f.bits,f.kind,f.little);
        return std::fs::write(&a[2],audio.data).map_err(|e| e.to_string());
    } else {
        if a.len()!=7 { return Err("missing audio parameters".into()); }
        let kind = match a[4].as_bytes().first() {
            Some(b's')=>Kind::Signed,Some(b'u')=>Kind::Unsigned,Some(b'f')=>Kind::Float,
            _=>return Err("unknown sample type".into()),
        };
        let little = a[4].ends_with("le");
        let token = a[4].strip_suffix(if little { "le" } else { "be" }).ok_or("missing byte order")?;
        let format = Format { kind,little,bits:token[1..].parse().map_err(|_| "invalid bits")?,
            rate:a[5].parse().map_err(|_| "invalid rate")?,channels:a[6].parse().map_err(|_| "invalid channels")? };
        let container = match a[3].as_str() {
            "aiff"=>Container::Aiff,"aifc"=>Container::Aifc,"caf"=>Container::Caf,
            "rf64"=>Container::Rf64,"bw64"=>Container::Bw64,"au"=>Container::Au,
            _=>return Err("unknown format".into()),
        };
        write(container,Audio {format,data:&data}).map_err(|e| e.message)?
    };
    std::fs::write(&a[2],bytes).map_err(|e| e.to_string())
}
