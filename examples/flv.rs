use omva::flv::{read,write,Kind,Tag};
fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()!=4 { return Err("usage: flv remux|pcm INPUT OUTPUT".into()); }
    let src = std::fs::read(&a[2]).map_err(|e| e.to_string())?;
    let mut pcm = vec![0x3e];
    let tags = match a[1].as_str() {
        "remux"=>read(&src).map_err(|e| e.message)?,
        "pcm" if src.len()%2==0=>{
            pcm.extend(src.iter().copied());
            vec![Tag { kind:Kind::Audio,timestamp:0,body:&pcm }]
        }
        _=>return Err("expected FLV or mono 44100 Hz s16le".into()),
    };
    let out = write(&tags).map_err(|e| e.message)?;
    if read(&out).map_err(|e| e.message)?!=tags { return Err("tag round trip differs".into()); }
    std::fs::write(&a[3],out).map_err(|e| e.to_string())
}
