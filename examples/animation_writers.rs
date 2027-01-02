//! Round-trip complete RGBA canvases. A duration list uses units of the
//! supplied time base. Play counts include the first pass, zero means forever.
#[path="../src/animation_writers/mod.rs"]
mod writers;
use writers::{Animation,Format,Frame,apng};
use omva::input::{Input,Source};
use omva::output::{differs_from,Temporary,write_failed};
use omva::{PErr,R};
use std::io::Write;

fn usage() -> PErr {
    PErr::new("invalid_argument","invalid_request",
        "animation_writers encode gif|gif-plain|apng|webp WIDTH HEIGHT TICKS_PER_SECOND PLAYS DURATIONS_CSV IN.rgba OUTPUT | decode FORMAT INPUT OUT.rgba | reject-apng BATCH")
}

fn format(s:&str) -> R<Format> {
    match s {
        "gif"|"gif-plain"=>Ok(Format::Gif {dither:s=="gif"}),
        "webp"=>Ok(Format::Webp),
        "apng"=>Ok(Format::Apng),
        _=>Err(usage()),
    }
}

fn encode(args:&[String]) -> R<()> {
    let [name,w,h,hz,loops,delays,src,dst]=args else {return Err(usage())};
    let format=format(name)?;
    let width=w.parse::<usize>().map_err(|_|usage())?;
    let height=h.parse::<usize>().map_err(|_|usage())?;
    let timescale=hz.parse().map_err(|_|usage())?;
    let plays=loops.parse().map_err(|_|usage())?;
    let size=width.checked_mul(height).and_then(|n|n.checked_mul(4))
        .filter(|&n|n>0 && n<=1<<28).ok_or_else(usage)?;
    differs_from(dst,&[src])?;
    let input=Input::open(src)?;
    let mut frames=Vec::new();
    let mut end=0u64;
    if input.length()>1<<28 { return Err(omva::unsupported("unsupported_format","example accepts up to 64 Mi pixels total")); }
    for delay in delays.split(',') {
        let pos=(frames.len()*size) as u64;
        if frames.len()>=65536 || input.length()-pos<size as u64 { return Err(usage()); }
        let start=end;
        end=end.checked_add(delay.parse().map_err(|_|usage())?).ok_or_else(usage)?;
        frames.push(Frame {start,rgba:input.bytes(pos,size)?});
    }
    if (frames.len()*size) as u64!=input.length() { return Err(usage()); }
    let bytes=Animation {width,height,frames,end,timescale,plays}.encode(format)?;
    Temporary::containing(dst,&bytes)?.put_in_place(dst,false)
}

fn decode(name:&str,src:&str,dst:&str) -> R<()> {
    differs_from(dst,&[src])?;
    let input=Input::open(src)?;
    if input.length()>1<<28 { return Err(omva::unsupported("unsupported_format","example input exceeds 256 MiB")); }
    let bytes=input.read_all()?;
    let mut out=Temporary::create(dst)?;
    match format(name)? {
        Format::Apng=>{
            let image=apng::decode(&bytes)?;
            println!("{} {} {} {}",image.width,image.height,image.depth,image.plays.ok_or_else(usage)?);
            for f in image.frames {
                println!("{}/{}",f.delay[0],if f.delay[1]==0 {100} else {f.delay[1]});
                out.file.write_all(&f.pixels).map_err(write_failed)?;
            }
        }
        Format::Gif {..}=>{
            let image=omva::gif::decode(&bytes)?;
            let plays=match image.loops {None=>1,Some(0)=>0,Some(n)=>u32::from(n)+1};
            println!("{} {} 8 {plays}",image.width,image.height);
            for f in image.frames {
                println!("{}/100",f.delay_cs);
                out.file.write_all(&f.rgba).map_err(write_failed)?;
            }
        }
        Format::Webp=>{
            let image=omva::webp::decode(&bytes)?;
            println!("{} {} 8 {}",image.width,image.height,image.loops.ok_or_else(usage)?);
            for f in image.frames {
                println!("{}/1000",f.duration_ms);
                out.file.write_all(&f.rgba).map_err(write_failed)?;
            }
        }
    }
    out.put_in_place(dst,false)
}

fn reject(src:&str) -> R<()> {
    let input=Input::open(src)?;
    let (mut at,mut n)=(0,0u64);
    while at<input.length() {
        let len=u32::from_le_bytes(input.bytes(at,4)?.try_into().map_err(|_|usage())?) as usize;
        at+=4;
        if len>1<<20 || len as u64>input.length()-at { return Err(usage()); }
        if apng::decode(&input.bytes(at,len)?).is_ok() {
            return Err(PErr::new("io_error","backend_failure",format!("accepted damaged APNG {n}")));
        }
        at+=len as u64;
        n+=1;
    }
    println!("{n}");
    Ok(())
}

fn run() -> R<()> {
    let args:Vec<_>=std::env::args().skip(1).collect();
    match args.as_slice() {
        [op,args @ ..] if op=="encode"=>encode(args),
        [op,name,input,output] if op=="decode"=>decode(name,input,output),
        [op,batch] if op=="reject-apng"=>reject(batch),
        _=>Err(usage()),
    }
}

fn main() {
    if let Err(e)=run() {
        eprintln!("{}",omva::err_json(&e));
        std::process::exit(1);
    }
}
