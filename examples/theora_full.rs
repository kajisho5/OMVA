//! Decode Ogg Theora to top-down planar Y, Cb, Cr in packet order.
#[path="../src/theora_full/mod.rs"]
mod theora;
use omva::{PErr,R,input::{Input,Source},output::{Temporary,differs_from,write_failed}};
use std::io::{BufWriter,Write};
use theora::{ogg,Picture};

fn usage() -> PErr {
    PErr::new("invalid_argument","invalid_request",
        "theora_full decode|coded INPUT.ogv OUTPUT.yuv | check INPUT.ogv | reject BATCH")
}

fn describe(serial:u32,p:&Picture<'_>) -> R<()> {
    if p.index==0 {
        let i=p.info;
        let [_,_,cw,ch]=i.region(1).ok_or_else(usage)?;
        println!("stream {serial} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
            i.width,i.height,i.pic_width,i.pic_height,i.pic_x,i.pic_y,i.pf,cw,ch,
            i.fps[0],i.fps[1],i.aspect[0],i.aspect[1],i.color_space,
            p.comments.comments.len(),u8::from(p.comments.truncated));
    }
    println!("frame {serial} {} {} {} {}",p.index,p.granule,u8::from(p.key),u8::from(p.repeated));
    Ok(())
}

fn reject(input:Input) -> R<()> {
    let (mut at,mut count)=(0,0u64);
    while at<input.length() {
        let bytes=input.bytes(at,4)?;
        let n=u32::from_le_bytes(bytes.try_into().map_err(|_|usage())?) as usize;
        at+=4;
        if n>1<<20 || input.length()-at<n as u64 { return Err(usage()); }
        if ogg::decode(&input.bytes(at,n)?.as_slice(),|_,_|Ok(())).is_ok() {
            return Err(PErr::new("io_error","backend_failure",format!("accepted broken input {count}")));
        }
        count+=1;
        at+=n as u64;
    }
    println!("{count}");
    Ok(())
}

fn run() -> R<()> {
    let args:Vec<_>=std::env::args().skip(1).collect();
    match args.as_slice() {
        [op,path] if op=="reject"=>reject(Input::open(path)?),
        [op,path] if op=="check"=>ogg::decode(&Input::open(path)?,|s,p|describe(s,&p)),
        [op,path,dst] if op=="coded" || op=="decode"=>{
            differs_from(dst,&[path])?;
            let input=Input::open(path)?;
            let mut out=Temporary::create(dst)?;
            {
                let mut writer=BufWriter::with_capacity(1<<18,&mut out.file);
                ogg::decode(&input,|s,p|{
                    describe(s,&p)?;
                    for k in 0..3 {
                        for row in p.rows(k,op=="decode")? { writer.write_all(row).map_err(write_failed)?; }
                    }
                    Ok(())
                })?;
                writer.flush().map_err(write_failed)?;
            }
            out.put_in_place(dst,false)
        }
        _=>Err(usage()),
    }
}

fn main() {
    if let Err(e)=run() {
        eprintln!("{}",omva::err_json(&e));
        std::process::exit(1);
    }
}
