use omva::subtitles_text::{read,Format::*};

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()!=4 && a.len()!=6 { return Err("usage: subtitles_text FORMAT INPUT OUTPUT [FROM TO]".into()); }
    let f = match a[1].as_str() {
        "ass"=>Ass,"ssa"=>Ssa,"ttml"=>Ttml,"scc"=>Scc,"sub"=>MicroDvd,"lrc"=>Lrc,"smi"=>Sami,
        _=>return Err("unknown subtitle format".into()),
    };
    let src = std::fs::read_to_string(&a[2]).map_err(|e| e.to_string())?;
    let doc = read(f,&src).map_err(|e| e.message)?;
    let values:Vec<_> = doc.cues().iter().map(|cue| if a.len()==6 { cue.body.replace(&a[4],&a[5]) } else { cue.body.to_string() }).collect();
    let out = doc.write(&values.iter().map(String::as_str).collect::<Vec<_>>()).map_err(|e| e.message)?;
    std::fs::write(&a[3],out).map_err(|e| e.to_string())
}
