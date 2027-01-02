//! Use the elementary reader and writer without connecting any programs.
#[path="../src/elementary/mod.rs"]
mod elementary;
use elementary::{Format,read,write};
use omva::input::{Input,Source};
use omva::movie::Movie;
use omva::output::{Temporary,differs_from,write_failed};
use omva::{R,PErr};
use std::io::{BufWriter,Write};

fn usage() -> PErr {
    PErr::new("invalid_argument","invalid_request",
        "elementary read FORMAT INPUT MOVIE [NUM/DEN] | write FORMAT MOVIE OUTPUT [TRACK] | inspect MOVIE | reject FORMAT BATCH")
}

fn format(name:&str) -> R<Format> {
    Format::ALL.into_iter().find(|f| f.name()==name).ok_or_else(usage)
}

fn rate(text:&str) -> R<(u32,u32)> {
    let (n,d)=text.split_once('/').ok_or_else(usage)?;
    Ok((n.parse().map_err(|_|usage())?,d.parse().map_err(|_|usage())?))
}

fn reject(name:&str,path:&str) -> R<()> {
    let format=format(name)?;
    let data=Input::open(path)?;
    let mut at=0;
    let mut rejected=0;
    while at<data.length() {
        let n=u32::from_le_bytes(data.bytes(at,4)?.try_into().map_err(|_|usage())?);
        at+=4;
        if n==0 || u64::from(n)>data.length()-at { return Err(usage()); }
        let frame=data.part(at..at+u64::from(n));
        if read(frame,format,None).is_ok() {
            return Err(PErr::new("io_error","backend_failure",format!("bad input {rejected} succeeded")));
        }
        rejected+=1;
        at+=u64::from(n);
    }
    println!("{rejected}");
    Ok(())
}

fn run() -> R<()> {
    let args:Vec<_>=std::env::args().skip(1).collect();
    let (op,name,src,dst,option)=match args.as_slice() {
        [op,name,path] if op=="reject"=>return reject(name,path),
        [op,path] if op=="inspect"=>{
            let movie=Movie::read_any(Input::open(path)?)?;
            for (i,t) in movie.tracks.iter().enumerate() {
                let active=t.edits.as_ref().is_none_or(|edits| edits.iter().any(|e| e.media_time>=0 && e.segment_duration!=0));
                println!("track {i} {} {} {} {active}",t.codec,t.timescale,t.samples.count());
                for sample in t.samples.iter() {
                    println!("{} {} {} {} {}",sample.time,sample.composition(),sample.duration,sample.size,u8::from(sample.sync));
                }
            }
            return Ok(());
        }
        [op,name,src,dst,option @ ..] if option.len()<=1=>(op,name,src,dst,option.first()),
        _=>return Err(usage()),
    };
    let format=format(name)?;
    differs_from(dst,&[src])?;
    let mut temp=Temporary::create(dst)?;
    let mut out=BufWriter::new(&mut temp.file);
    match op.as_str() {
        "read"=>{
            let (movie,foreign)=read(Input::open(src)?,format,option.map(|s| rate(s)).transpose()?)?;
            for loss in foreign.lost() { eprintln!("{loss}"); }
            let mut pos=0;
            while pos<movie.length() {
                let bytes=movie.bytes(pos,1<<18)?;
                pos+=bytes.len() as u64;
                out.write_all(&bytes).map_err(write_failed)?;
            }
        }
        "write"=>{
            let number=option.map(|s| s.parse().map_err(|_|usage())).transpose()?.unwrap_or(0);
            let movie=Movie::read_any(Input::open(src)?)?;
            write(&movie,number,format,&mut out)?;
        }
        _=>return Err(usage()),
    }
    out.flush().map_err(write_failed)?;
    drop(out);
    temp.put_in_place(dst,false)
}

fn main() {
    if let Err(e)=run() {
        eprintln!("{}",omva::err_json(&e));
        std::process::exit(1);
    }
}
