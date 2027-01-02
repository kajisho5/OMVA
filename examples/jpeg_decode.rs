//! Decode one JPEG or an elementary Motion JPEG stream into native planes.
use omva::jpeg::Decoder;
use std::{fs, io::Write};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 3 { return Err("usage: jpeg_decode INPUT RAW".into()); }
    let bytes = fs::read(&args[1])?;
    let mut data = bytes.as_slice();
    let mut decoder = Decoder::default();
    let mut output = None;
    let mut count = 0;
    loop {
        let (frame, used) = decoder.next_frame(data)
            .map_err(|e| format!("frame {count} {} {} {}", e.category, e.code, e.message))?;
        let factors: Vec<_> = frame.planes.iter().map(|p| (p.h, p.v)).collect();
        let geometry = (frame.width, frame.height, factors);
        if output.is_none() {
            output = Some((geometry.clone(), fs::File::create_new(&args[2])?));
        }
        if let Some((first, file)) = &mut output {
            if *first != geometry {
                return Err(format!("frame {count} unsupported_format: geometry changed").into());
            }
            for p in frame.planes { file.write_all(&p.data)?; }
        }
        count += 1;
        data = &data[used..];
        if data.is_empty() {
            println!("{}x{} {:?} frames={count}", frame.width, frame.height, geometry.2);
            return Ok(());
        }
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("jpeg_decode: {e}");
        std::process::exit(1);
    }
}
