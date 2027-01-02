//! One packet per input file. For FFV1 versions zero and one, CONFIG is empty.
use omva::ffv1::Decoder;
use std::{fs, io::Write};

fn run() -> Result<(),Box<dyn std::error::Error>> {
    let a: Vec<_> = std::env::args().collect();
    if a.len() < 6 { return Err("usage: ffv1_decode WIDTH HEIGHT CONFIG RAW PACKET [PACKET ...]".into()); }
    let mut decoder = Decoder::new(a[1].parse()?,a[2].parse()?,&fs::read(&a[3])?)
        .map_err(|e| format!("{} {} {}",e.category,e.code,e.message))?;
    let mut out = None;
    let mut format = None;
    for (index,name) in a[5..].iter().enumerate() {
        let frame = decoder.decode(&fs::read(name)?)
            .map_err(|e| format!("frame {index} {} {} {}",e.category,e.code,e.message))?;
        if format.replace(frame.format).is_some_and(|f| f != frame.format) {
            return Err("pixel format changed".into());
        }
        if out.is_none() {
            println!("{:?}",frame.format);
            out = Some(fs::File::create_new(&a[4])?);
        }
        if let Some(file) = &mut out {
            for p in frame.planes {
                let bytes: Vec<u8> = if frame.format.depth <= 8 {
                    p.into_iter().map(|v| v as u8).collect()
                } else {
                    p.into_iter().flat_map(u16::to_le_bytes).collect()
                };
                file.write_all(&bytes)?;
            }
        }
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("ffv1_decode: {e}");
        std::process::exit(1);
    }
}
