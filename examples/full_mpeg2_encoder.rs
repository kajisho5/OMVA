//! Read planar YUV frames from stdin and write an H.262 elementary stream.
use omva::mpeg2_encoder::{Stream,Scan,Profile,Rate,Picture,FrameRate};
use std::io::{self,Read,Write};

fn main() -> Result<(),Box<dyn std::error::Error>> {
    let args:Vec<_> = std::env::args().skip(1).collect();
    if args.len()!=9 { return Err("width height frames 420|422 p|t|b frame_rate_code vRATE|cRATE quantizer b|p".into()); }
    let w:usize = args[0].parse()?;
    let h:usize = args[1].parse()?;
    let n:usize = args[2].parse()?;
    let profile = match args[3].as_str() { "420" => Profile::Main,"422" => Profile::Studio422,_ => return Err("profile".into()) };
    let scan = match args[4].as_str() { "p" => Scan::Progressive,"t" => Scan::TopFirst,"b" => Scan::BottomFirst,_ => return Err("scan".into()) };
    let frame_rate = FrameRate::from_code(args[5].parse()?).map_err(|e| format!("{e:?}"))?;
    let rate = if let Some(v) = args[6].strip_prefix('v') { Rate::Variable(v.parse()?) }
        else { Rate::Constant(args[6].strip_prefix('c').ok_or("rate")?.parse()?) };
    let b_frames = match args[8].as_str() { "b" => true,"p" => false,_ => return Err("picture order".into()) };
    let enc = Stream { width:w,height:h,profile,scan,frame_rate,rate,quantizer:args[7].parse()?,b_frames };
    if w==0 || h==0 || w>1920 || h>1088 || n==0 { return Err("invalid dimensions or count".into()); }
    let y = w*h;
    let c = y/if profile==Profile::Main { 4 } else { 2 };
    let size = y+2*c;
    let len = n.checked_mul(size).filter(|&v| v<=512<<20).ok_or("input exceeds 512 MiB")?;
    let mut data = Vec::new();
    io::stdin().take(len as u64).read_to_end(&mut data)?;
    if data.len()!=len { return Err("truncated picture".into()); }
    let pictures:Vec<_> = data.chunks_exact(size).map(|raw| Picture {
        y:&raw[..y],cb:&raw[y..y+c],cr:&raw[y+c..],
    }).collect();
    let out = enc.encode(&pictures).map_err(|e| format!("{e:?}"))?;
    eprintln!("{:?} moving {} field {} quantizers {:?}",out.vbv,out.motion_blocks,out.field_predictions,out.quantizers);
    io::stdout().write_all(&out.bytes)?;
    Ok(())
}
