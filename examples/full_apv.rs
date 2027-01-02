//! Convert raw APV and right-aligned little-endian planar samples on stdin/stdout.
use omva::apv::{read_unit,AccessUnit,Picture,Format,Metadata,Payload,Color};
use std::io::{self,Read,Write};

fn main() -> Result<(),String> {
    let args:Vec<_> = std::env::args().skip(1).collect();
    let mut input = Vec::new();
    io::stdin().take((256<<20)+1).read_to_end(&mut input).map_err(|e| e.to_string())?;
    if input.is_empty() || input.len()>256<<20 { return Err("empty input or over 256 MiB".into()); }
    let mut out = io::BufWriter::new(io::stdout().lock());
    if args.len()==1 && args[0]=="decode" {
        let mut stream = &input[..];
        while !stream.is_empty() {
            let (au,rest) = read_unit(stream).map_err(|e| format!("{e:?}"))?;
            let p = au.picture;
            eprintln!("{}x{} profile {} tiles {} metadata {}",p.width,p.height,p.format.profile,
                      p.tile_qps.len(),au.metadata.len());
            for sample in p.planes.iter().flatten() {
                out.write_all(&sample.to_le_bytes()).map_err(|e| e.to_string())?;
            }
            stream = rest;
        }
    } else if args.len()==8 && args[0]=="encode" {
        let parse = |i:usize| args[i].parse::<usize>().map_err(|e| e.to_string());
        let byte = |i| u8::try_from(parse(i)?).map_err(|e| e.to_string());
        let (w,h) = (parse(1)?,parse(2)?);
        let format = Format::for_profile(byte(3)?).map_err(|e| format!("{e:?}"))?;
        let n = format.components().map_err(|e| format!("{e:?}"))?;
        let qp = byte(4)?;
        let mut planes = Vec::new();
        let mut src = &input[..];
        for c in 0..n {
            let size = w.checked_mul(h).and_then(|k| k.checked_mul(2)).ok_or("sample count overflow")?/format.divisor(c);
            let (plane,rest) = src.split_at_checked(size).ok_or("short APV plane")?;
            planes.push(plane.chunks_exact(2).map(|a| u16::from_le_bytes([a[0],a[1]])).collect());
            src = rest;
        }
        if !src.is_empty() { return Err("extra input samples".into()); }
        let mut picture = Picture::new(w,h,format,planes,qp).map_err(|e| format!("{e:?}"))?;
        picture.set_tiles(parse(5)?,parse(6)?,qp).map_err(|e| format!("{e:?}"))?;
        let mut au = AccessUnit { picture,group:1,include_info:false,metadata:Vec::new() };
        if args[7]=="custom" {
            au.picture.matrices = Some((0..n).map(|c| std::array::from_fn(|i| 16+(i+3*c) as u8%24)).collect());
            au.picture.color = Some(Color { primaries:9,transfer:16,matrix:9,full_range:false });
            au.include_info = true;
            au.metadata.push(Metadata { group:1,payloads:vec![Payload::Light { maximum:1000,average:400 }] });
        } else if args[7]!="default" { return Err("expected default or custom".into()); }
        let bytes = au.encode().map_err(|e| format!("{e:?}"))?;
        out.write_all(&bytes).map_err(|e| e.to_string())?;
    } else { return Err("decode | encode width height profile qp tile_width_mbs tile_height_mbs default|custom".into()); }
    out.flush().map_err(|e| e.to_string())
}
