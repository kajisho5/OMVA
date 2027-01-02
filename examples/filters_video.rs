//! List filters or stream raw pictures. Each filter starts a new argument
//! group, for example: raw 17 13 10 420 gamma gamma=2 reverse
use omva::filters::{catalog,catalog_json,Chain,Config,Format,Frame,Layout,Timed};
use omva::{PErr,R};
use std::io::{Read,Write};

fn error(message:impl ToString) -> PErr {
    PErr::new("corrupt_file","invalid_bitstream",message.to_string())
}

fn benchmark(name:&str) -> R<()> {
    let spec = catalog().iter().find(|s| s.name==name).ok_or_else(|| error("use catalog to list names"))?;
    let f = Format { width:1920,height:1080,depth:8,layout:Layout::Yuv420 };
    let count = spec.frames.max(1);
    let frame = Frame { format:f,planes:std::array::from_fn(|i| {
        let (w,h) = f.shape(i);
        (0..w*h).map(|j| ((j%w+j/w+37*i)%256) as u16).collect()
    }) };
    let mut sequence = Chain::new(vec![Config::new(name,&[])?])?;
    let mut outputs = 0;
    let mut consume = |v:Timed| { std::hint::black_box(v); outputs += 1; Ok(()) };
    let mut elapsed = std::time::Duration::ZERO;
    for i in 0..count {
        let pts = i as i64*1000;
        let input = (spec.frames>0).then(|| Timed::new(frame.clone(),pts,1000));
        let start = std::time::Instant::now();
        match input {
            Some(v)=>sequence.push(v,&mut consume)?,
            None=>sequence.generate(f,pts,1000,&mut consume)?,
        }
        elapsed += start.elapsed();
    }
    let start = std::time::Instant::now();
    sequence.finish(&mut consume)?;
    elapsed += start.elapsed();
    if outputs==0 { return Err(error("filter produced no output")); }
    println!("{name} {count} {outputs} {:.4}",elapsed.as_secs_f64()*1000./f64::from(outputs));
    Ok(())
}

fn run(args:&[String]) -> R<()> {
    if args.len()==1 && args[0]=="catalog" { println!("{}",catalog_json()); return Ok(()); }
    if args.len()==2 && args[0]=="benchmark" { return benchmark(&args[1]); }
    if args.len()<6 || args[0]!="raw" {
        return Err(error("expected catalog, benchmark NAME or raw WIDTH HEIGHT DEPTH rgb|444|422|420 NAME [ARG=VALUE ...] ..."));
    }
    let format = Format {
        width:args[1].parse().map_err(error)?,height:args[2].parse().map_err(error)?,
        depth:args[3].parse().map_err(error)?,layout:match args[4].as_str() {
            "rgb"=>Layout::Rgb,"444"=>Layout::Yuv444,"422"=>Layout::Yuv422,"420"=>Layout::Yuv420,
            _=>return Err(error("choose rgb, 444, 422 or 420")),
        },
    };
    format.check()?;
    let mut configs = vec![];
    let mut rest = args[5..].iter().peekable();
    while let Some(name) = rest.next() {
        let mut values = vec![];
        while let Some(pair) = rest.peek().and_then(|s| s.split_once('=')) {
            values.push(pair);
            rest.next();
        }
        configs.push(Config::new(name,&values)?);
    }
    let mut chain = Chain::new(configs)?;
    let bytes = (0..3).map(|i| {let (w,h) = format.shape(i); w*h}).sum::<usize>()*usize::from(format.depth.div_ceil(8));
    let mut pts = 0i64;
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let mut emit = |v:Timed| {
        output.write_all(&v.frame.bytes()?).map_err(error)?;
        eprintln!("{} {} {:?} {:?} {:?}",v.pts,v.duration,v.frame.format,v.scan,v.duplicate);
        Ok(())
    };
    let mut data = vec![];
    loop {
        data.clear();
        input.by_ref().take(bytes as u64).read_to_end(&mut data).map_err(error)?;
        if data.is_empty() { break; }
        chain.push(Timed::new(Frame::read(format,&data)?,pts,1000),&mut emit)?;
        pts = pts.checked_add(1000).ok_or_else(|| error("timestamp overflow"))?;
    }
    chain.finish(&mut emit)?;
    output.flush().map_err(error)
}

fn main() -> Result<(),String> {
    run(&std::env::args().skip(1).collect::<Vec<_>>()).map_err(|e| e.message)
}
