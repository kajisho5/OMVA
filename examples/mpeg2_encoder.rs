use omva::mpeg2_encoder::{Encoder,Rate,Picture};
use std::io::{self,Write};

fn main() -> omva::R<()> {
    let args:Vec<_> = std::env::args().collect();
    let fields = args.iter().any(|a| a=="fields");
    let fixed = args.iter().any(|a| a=="fixed");
    let rate = if fixed { Rate::Constant(2_000_000) } else { Rate::Variable(2_000_000) };
    let enc = Encoder{width:32,height:32,rate,interlaced:fields,quantizer:2,b_frames:true};
    let y:Vec<_> = (0..1024).map(|i| if fields && i/32%2!=0 { 80 } else { 32 }).collect();
    let y = if args.iter().any(|a| a=="ramp") { (0..1024).map(|i| (i%32*7) as u8).collect() } else { y };
    let p = Picture{y:&y,cb:&[100;512],cr:&[140;512]};
    let q = Picture{y:&[200;1024],..p};
    let r = Picture{y:&[96;1024],..p};
    assert!(enc.encode(&[]).is_err());
    assert!(enc.encode(&[Picture{y:&[],..p}]).is_err());
    let data = enc.encode(&[p,r,q,q,q])?;
    io::stdout().write_all(&data).map_err(|_| omva::PErr::new("io_error","write_failed","cannot write MPEG-2"))
}
