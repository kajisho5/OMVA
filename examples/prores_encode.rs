//! Encode planar raw pictures as concatenated ProRes frames.
use omva::prores::{Encoder,Format};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};

fn main() -> Result<(),String> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 10 {
        return Err("prores_encode WIDTH HEIGHT DEPTH CHROMA(2,3) ALPHA(0,8,16) INTERLACE(0,1,2) Q in.yuv out.prores".into());
    }
    let depth = args[3].parse().map_err(|_| "bad depth")?;
    let format = Format {
        width: args[1].parse().map_err(|_| "bad width")?,
        height: args[2].parse().map_err(|_| "bad height")?,
        chroma: args[4].parse().map_err(|_| "bad chroma")?,
        alpha: args[5].parse().map_err(|_| "bad alpha")?,
        interlace: args[6].parse().map_err(|_| "bad field order")?,
    };
    let q = args[7].parse().map_err(|_| "bad quantizer")?;
    let enc = Encoder::new(format,depth,q).map_err(|e| format!("{e:?}"))?;
    let io = |e:std::io::Error| e.to_string();
    let mut input = BufReader::new(File::open(&args[8]).map_err(io)?);
    let mut out = BufWriter::new(File::options().create_new(true).write(true).open(&args[9]).map_err(io)?);
    let mut data = Vec::new();
    let sizes = enc.sizes();
    let bytes = sizes.iter().sum::<usize>() * if depth == 8 { 1 } else { 2 };
    let mut count = 0u64;
    loop {
        data.clear();
        input.by_ref().take(bytes as u64).read_to_end(&mut data).map_err(io)?;
        if data.is_empty() { break; }
        if data.len() != bytes { return Err(format!("short frame {count}")); }
        let samples: Vec<_> = if depth == 8 {
            data.iter().copied().map(u16::from).collect()
        } else {
            data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0],b[1]])).collect()
        };
        let mut offset = 0;
        let mut planes = Vec::new();
        for &n in &sizes {
            planes.push(&samples[offset..offset+n]);
            offset += n;
        }
        let frame = enc.encode(&planes).map_err(|e| format!("frame {count}: {e:?}"))?;
        out.write_all(&frame).map_err(io)?;
        count += 1;
    }
    if count == 0 { return Err("no input pictures".into()); }
    out.flush().map_err(io)
}
