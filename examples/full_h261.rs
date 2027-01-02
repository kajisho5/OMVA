//! Raw elementary video and planar 4:2:0, one byte per sample.
use omva::theora_dirac_h261::h261::*;
use std::{error::Error,fs,io::{Read,Write}};
type Result<T> = std::result::Result<T,Box<dyn Error>>;
fn check<T>(r:omva::R<T>) -> Result<T> { r.map_err(|e| e.message.into()) }
fn main() -> Result<()> {
    let args:Vec<_> = std::env::args().skip(1).collect();
    let arg = |i:usize| args.get(i).map(String::as_str).ok_or("missing argument");
    let mut f = fs::File::open(arg(1)?)?;
    let output = arg(2)?;
    match arg(0)? {
        "decode" => {
            let mut data = Vec::new();
            f.take((1<<28)+1).read_to_end(&mut data)?;
            if data.is_empty() || data.len()>1<<28 { return Err("expected an elementary stream up to 256 MiB".into()); }
            let mut out = fs::File::create_new(output)?;
            for item in Pictures::new(&data) {
                let p = check(item)?;
                println!("{} {} {:?}",if p.cif {352} else {176},p.tr,p.stats);
                out.write_all(&p.pixels)?;
            }
        },
        "encode" => {
            let cif = match arg(3)? { "352"=>true,"176"=>false,_=>return Err("expected 176 or 352".into()) };
            let rate = match arg(4)? {
                "q"=>Rate::Quantizer(arg(5)?.parse()?),
                "bps"=>Rate::Bitrate(arg(5)?.parse()?),
                _=>return Err("expected q or bps".into()),
            };
            let stride:u8 = args.get(6).map_or(Ok(1),|s| s.parse())?;
            if !(1..=32).contains(&stride) { return Err("invalid temporal step".into()); }
            let mut encoder = check(Encoder::new(cif,rate))?;
            let mut frame = vec![0;if cif {152064} else {38016}];
            let bytes = f.metadata()?.len();
            if bytes==0 || bytes%frame.len() as u64!=0 { return Err("partial or empty raw frame".into()); }
            let mut out = fs::File::create_new(output)?;
            let mut preview = args.get(7).map(fs::File::create_new).transpose()?;
            let mut tr = 0;
            for _ in 0..bytes/frame.len() as u64 {
                f.read_exact(&mut frame)?;
                let packet = check(encoder.encode(tr,&frame))?;
                println!("{} {} {:?}",packet.len(),tr,encoder.stats());
                out.write_all(&packet)?;
                if let Some(w) = &mut preview { w.write_all(encoder.reconstructed())?; }
                tr = (tr+stride)%32;
            }
        },
        _=>return Err("expected encode or decode".into()),
    }
    Ok(())
}
