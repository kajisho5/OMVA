//! Encode planar raw frames, with little-endian u16 above 8 bits.
//! The new directory holds config and one packet per numbered frame.
use omva::ffv1::{Encoder, Format};
use std::{fs, io::Read, path::Path};

fn run() -> Result<(),Box<dyn std::error::Error>> {
    let a: Vec<_> = std::env::args().collect();
    if a.len() != 8 {
        return Err("usage: ffv1_encode RAW OUTDIR WIDTH HEIGHT FORMAT DEPTH range|rice".into());
    }
    let (width,height,depth) = (a[3].parse()?,a[4].parse()?,a[6].parse()?);
    let (rgb,chroma,hsub,vsub,alpha) = match a[5].as_str() {
        "gray" => (false,false,0,0,false),
        "ya" => (false,false,0,0,true),
        "yuv420p" | "yuva420p" => (false,true,1,1,a[5].contains('a')),
        "yuv422p" | "yuva422p" => (false,true,1,0,a[5].contains('a')),
        "yuv444p" | "yuva444p" => (false,true,0,0,a[5].contains('a')),
        "rgb" | "rgba" => (true,true,0,0,a[5].contains('a')),
        _ => return Err("unknown planar format".into()),
    };
    let rice = match a[7].as_str() {
        "range" => false, "rice" => true, _ => return Err("unknown entropy coder".into()),
    };
    let format = Format { width,height,depth,rgb,chroma,hsub,vsub,alpha };
    let encoder = Encoder::new(format,rice).map_err(|e| format!("{} {} {}",e.category,e.code,e.message))?;
    let mut sizes = Vec::new();
    for i in 0..format.plane_count() {
        let (w,h) = format.plane_size(i).map_err(|e| e.message)?;
        sizes.push(w*h*if depth > 8 { 2 } else { 1 });
    }
    let mut raw = fs::File::open(&a[1])?;
    let len = raw.metadata()?.len();
    let bytes = sizes.iter().sum::<usize>() as u64;
    if len == 0 || !len.is_multiple_of(bytes) { return Err("incomplete raw frame".into()); }
    let out = Path::new(&a[2]);
    fs::create_dir(out)?;
    fs::write(out.join("config"),encoder.configuration())?;
    for i in 0..len/bytes {
        let mut planes = Vec::new();
        for &n in &sizes {
            let mut data = vec![0;n];
            raw.read_exact(&mut data)?;
            planes.push(if depth > 8 {
                data.chunks_exact(2).map(|a| u16::from_le_bytes([a[0],a[1]])).collect()
            } else {
                data.into_iter().map(u16::from).collect()
            });
        }
        let packet = encoder.encode(&planes).map_err(|e| format!("{} {} {}",e.category,e.code,e.message))?;
        fs::write(out.join(format!("{i}.ffv1")),packet)?;
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("ffv1_encode: {e}");
        std::process::exit(1);
    }
}
