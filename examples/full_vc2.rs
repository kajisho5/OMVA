//! Encode or decode planar VC-2. Values above eight bits use little-endian words.
use omva::theora_dirac_h261::vc2::*;
use std::{error::Error,fs,io::{Read,Write}};

type Result<T> = std::result::Result<T,Box<dyn Error>>;
fn check<T>(r:omva::R<T>) -> Result<T> { r.map_err(|e| e.message.into()) }

fn main() -> Result<()> {
    let args:Vec<_> = std::env::args().skip(1).collect();
    let arg = |i:usize| args.get(i).map(String::as_str).ok_or("missing argument");
    let mut input = fs::File::open(arg(1)?)?;
    let name = arg(2)?;
    if arg(0)?=="decode" {
        let mut bytes = Vec::new();
        input.take((1<<28)+1).read_to_end(&mut bytes)?;
        if bytes.len()>1<<28 { return Err("example stream limit is 256 MiB".into()); }
        let mut dst = fs::File::create_new(name)?;
        let mut first = None;
        for item in Decoder::new(&bytes) {
            let pic = check(item)?;
            println!("{} {:?} {:?} {:?}",pic.number,pic.header,pic.transform,pic.slices);
            let mut data = Vec::new();
            let mut f = pic.header.format;
            let samples = if f.fields {
                if pic.number%2==0 { first = Some(pic.samples); continue; }
                let earlier = first.take().ok_or("VC-2 second field without first")?;
                let frame = check(f.weave(&earlier,&pic.samples))?;
                f.fields = false;
                frame
            } else { pic.samples };
            let mut p = samples.as_slice();
            for c in 0..3 {
                let (w,h) = f.dimensions(c);
                let (comp,rest) = p.split_at(w*h);
                p = rest;
                if f.depth(c)>8 { data.extend(comp.iter().flat_map(|v| v.to_le_bytes())); }
                else { data.extend(comp.iter().map(|&v| v as u8)); }
            }
            dst.write_all(&data)?;
        }
        return Ok(());
    }
    if arg(0)?!="encode" { return Err("expected encode or decode".into()); }
    let profile = match arg(3)? {
        "ld"=>Profile::LowDelay,"hq"=>Profile::HighQuality,"simple"=>Profile::Simple,"main"=>Profile::Main,
        _=>return Err("expected ld, hq, simple or main".into()),
    };
    let chroma = match arg(6)? { "444"=>0,"422"=>1,"420"=>2,_=>return Err("expected 444, 422 or 420".into()) };
    let depth = arg(7)?.parse()?;
    let mut f = check(Format::new(arg(4)?.parse()?,arg(5)?.parse()?,chroma,depth))?;
    f.range = match depth {
        8=>[16,219,128,224],10=>[64,876,512,896],12=>[256,3504,2048,3584],_=>f.range,
    };
    let mut cfg = Config::new(profile,f);
    cfg.transform = Transform::symmetric(arg(8)?.parse()?,arg(9)?.parse()?);
    cfg.quantizer = arg(10)?.parse()?;
    let grid = (arg(11)?.parse()?,arg(12)?.parse()?);
    if cfg.transform.depth>15 { return Err("invalid transform depth".into()); }
    if matches!(profile,Profile::LowDelay|Profile::HighQuality) {
        cfg.slices = grid;
    } else {
        cfg.codeblocks = vec![grid;cfg.transform.depth+1];
    }
    let mut flat = false;
    let mut rate = None;
    for option in args.iter().skip(13) {
        if option=="fields" || option=="bottom" {
            f.fields = true;
            f.interlaced = true;
            f.top_first = option=="fields";
        } else if option=="flat" { flat = true; }
        else if let Some(v) = option.strip_prefix("bps=") { rate = Some(v.parse()?); }
        else if option=="differential" { cfg.differential = true; }
        else if let Some(v) = option.strip_prefix("fragment=") { cfg.fragment_slices = v.parse()?; }
        else if let Some(v) = option.strip_prefix("horizontal=") { cfg.transform.horizontal = v.parse()?; }
        else if let Some(v) = option.strip_prefix("extra=") { cfg.transform.horizontal_only = v.parse()?; }
        else if let Some(v) = option.strip_prefix("prefix=") {
            let n:usize = v.parse()?;
            if n>65535 { return Err("prefix too long".into()); }
            cfg.prefix = vec![0;n];
        } else if let Some(v) = option.strip_prefix("scale=") { cfg.scaler = v.parse()?; }
        else if let Some(v) = option.strip_prefix("bytes=") {
            let (a,b) = v.split_once('/').ok_or("expected numerator/denominator")?;
            cfg.low_delay_bytes = Some((a.parse()?,b.parse()?));
        } else { return Err("unknown encoder option".into()); }
    }
    cfg.format = f;
    if flat {
        if cfg.transform.horizontal_only>15 { return Err("invalid horizontal depth".into()); }
        cfg.matrix = Some(vec![0;1+cfg.transform.horizontal_only+cfg.transform.depth*3]);
    }
    let count = check(f.samples())?;
    if count>cfg.max_samples { return Err("picture exceeds sample limit".into()); }
    let mut enc = check(Encoder::new(cfg,0))?;
    if let Some(bps) = rate { enc = check(enc.with_bitrate(bps))?; }
    let mut buffer = vec![0;count*(1+usize::from(f.fields))*if depth>8 {2} else {1}];
    let length = input.metadata()?.len();
    if length==0 || length%buffer.len() as u64!=0 { return Err("partial or empty picture input".into()); }
    let mut dst = fs::File::create_new(name)?;
    for _ in 0..length/buffer.len() as u64 {
        input.read_exact(&mut buffer)?;
        let samples:Vec<u16> = if depth>8 {
            buffer.chunks_exact(2).map(|p| u16::from_le_bytes([p[0],p[1]])).collect()
        } else { buffer.iter().copied().map(u16::from).collect() };
        if f.fields {
            for field in check(f.split_fields(&samples))? { dst.write_all(&check(enc.encode(&field))?)?; }
        } else { dst.write_all(&check(enc.encode(&samples))?)?; }
    }
    dst.write_all(&check(enc.finish())?)?;
    Ok(())
}
