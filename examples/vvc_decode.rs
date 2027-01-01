//! Decode Annex B access units and write display-order planar samples.
use omva::vvc::{Decoder,Frame};
use std::{env,fs,io::{self,Write},path::Path};

fn annex_b<'a>(data: &'a [u8], mut access: impl FnMut(&[&'a [u8]]) -> Result<(),String>) -> Result<(),String> {
    let mut units = Vec::new();
    let mut seen = false;
    let mut start = 0;
    let mut zeros = 0;
    for (i,&c) in data.iter().chain([&1]).enumerate() {
        if c == 1 && zeros >= 2 || i == data.len() {
            if start == 0 {
                if i != zeros || i == data.len() { return Err("expected VVC Annex B start code".into()); }
            } else {
                let u = &data[start..i-zeros];
                if u.len() < 2 { return Err(format!("short VVC NAL unit at byte {start}")); }
                let kind = u[1]>>3;
                let vcl = matches!(kind,0..=3|7..=10);
                // §7.4.2.4. A separate picture header starts the unit,
                // otherwise the first slice carries it. Enhancement
                // pictures can be submitted separately and are discarded.
                if seen && (matches!(kind,12..=17|19|20|23|26|28|29)
                    || vcl && u.get(2).is_some_and(|v| v&128 != 0)) {
                    access(&units)?;
                    units.clear();
                    seen = false;
                }
                units.push(u);
                seen |= vcl;
            }
            start = i+1;
        }
        zeros = if c == 0 { zeros+1 } else { 0 };
    }
    if !units.is_empty() { access(&units)?; }
    Ok(())
}

fn write(out: &mut impl Write, frame: Frame) -> io::Result<()> {
    let mut buffer = [0;8192];
    for (k,plane) in frame.planes.iter().enumerate() {
        let step = 1+(frame.depths[k.min(1)] > 8) as usize;
        for chunk in plane.chunks(buffer.len()/step) {
            for (&v,bytes) in chunk.iter().zip(buffer.chunks_exact_mut(step)) {
                bytes.copy_from_slice(&v.to_le_bytes()[..step]);
            }
            out.write_all(&buffer[..chunk.len()*step])?;
        }
    }
    Ok(())
}

fn run() -> Result<(),String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (input,output) = match args.as_slice() {
        [flag,name] if flag == "--check" => (name,None),
        [name,target] => (name,Some(target)),
        _ => return Err("usage: vvc_decode <in.bit> <out.yuv> or vvc_decode --check <in.bit>".into()),
    };
    let data = fs::read(input).map_err(|e| e.to_string())?;
    let mut decoder = Decoder::new();
    if output.is_none() { decoder.require_hashes(); }
    let mut out = if let Some(path) = output {
        if Path::new(path) == Path::new(input) { return Err("input and output paths coincide".into()); }
        Some(io::BufWriter::new(fs::File::create(path).map_err(|e| e.to_string())?))
    } else { None };
    let mut count = 0usize;
    let mut emit = |frames:Vec<Frame>| {
        for frame in frames {
            if let Some(file) = &mut out { write(file,frame).map_err(|e| e.to_string())?; }
            count += 1;
        }
        Ok::<_,String>(())
    };
    annex_b(&data,|units| emit(decoder.decode(units).map_err(|e| e.message)?))?;
    emit(decoder.finish().map_err(|e| e.message)?)?;
    if count == 0 { return Err("no VVC output pictures".into()); }
    if let Some(file) = &mut out { file.flush().map_err(|e| e.to_string())?; }
    else { println!("VVC picture hashes verified, {count} output pictures"); }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[test]
fn separate_header_multiple_slices_and_inline_header() {
    let bytes = [0,0,0,1,0,153,128,0,0,1,0,1,32,0,0,1,0,1,64,0,0,1,0,193,128,0,0,1,0,1,128,0,0];
    let mut sizes = Vec::new();
    annex_b(&bytes,|u| { sizes.push(u.len()); Ok(()) }).unwrap();
    assert_eq!(sizes,[4,1]);
    for invalid in [&[][..],&[0,0,1,1],&[7,0,0,1,0,1,128]] {
        assert!(annex_b(invalid,|_| Ok(())).is_err());
    }
}
