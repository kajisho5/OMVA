//! cargo run --example full_subtitles -- file.ass time_ms width height font.ttf ... > image.rgba
use std::io::{Read,Write};
use omva::{subtitle_render::Script,text_shaping::Face};

fn read(name:&str,limit:u64) -> Result<Vec<u8>,String> {
    let mut bytes=Vec::new();
    std::fs::File::open(name).and_then(|f| f.take(limit+1).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
    if bytes.len() as u64>limit { return Err("file too large".into()); }
    Ok(bytes)
}

fn run() -> Result<(),String> {
    let args=std::env::args().skip(1).collect::<Vec<_>>();
    if !(5..=68).contains(&args.len()) { return Err("expected script, time, dimensions and fonts".into()); }
    let script=Script::parse(&read(&args[0],8<<20)?).map_err(|e| e.message)?;
    let mut fonts=Vec::new();
    let mut budget=128<<20;
    for arg in &args[4..] {
        let mut parts=arg.split('@');
        let mut coords=Vec::new();
        let file=parts.next().ok_or("missing font path")?;
        for axis in parts {
            let (tag,value)=axis.split_once('=').ok_or("expected axis=value")?;
            coords.push((tag.as_bytes().try_into().map_err(|_| "expected four-byte axis tag")?,
                value.parse().map_err(|_| "invalid design coordinate")?));
        }
        let (path,num)=file.rsplit_once('#').unwrap_or((file,"1"));
        let b=read(path,budget.min(64<<20))?;
        budget-=b.len() as u64;
        fonts.push(Face::instance(b,num.parse().map_err(|_| "invalid font number")?,&coords).map_err(|e| e.message)?);
    }
    let frame=script.frame(&fonts,args[2].parse().map_err(|_| "invalid width")?,
        args[3].parse().map_err(|_| "invalid height")?,args[1].parse().map_err(|_| "invalid time")?)
        .map_err(|e| e.message)?;
    std::io::stdout().lock().write_all(frame.as_flattened()).map_err(|e| e.to_string())
}
fn main() -> Result<(),String> { run() }
