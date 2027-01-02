//! Raw f64le on stdin and stdout. Optional secondary f64le from --side PATH.
//! Example: filters_sound raw 44100 2 lowpass hz=3000 resample rate=48000
use omva::filters_sound::{catalog_json,Chain,Config,Format};
use omva::{PErr,R};
use std::io::{Read,Write};

fn err(message:impl ToString) -> PErr {
    PErr::new("corrupt_file","invalid_bitstream",message.to_string())
}

fn run(args:&[String]) -> R<()> {
    if args.len()==1 && args[0]=="catalog" { println!("{}",catalog_json()); return Ok(()); }
    if args.len()<4 || args[0]!="raw" {
        return Err(err("expected catalog or raw RATE CHANNELS [--side PATH] NAME [ARG=VALUE ...] ..."));
    }
    let mut rest = args[3..].iter().peekable();
    let mut other = if args[3]=="--side" {
        rest.next();
        Some(std::io::BufReader::new(std::fs::File::open(rest.next().ok_or_else(|| err("missing side path"))?).map_err(err)?))
    } else { None };
    let mut configs = vec![];
    while let Some(name) = rest.next() {
        let mut params = vec![];
        while let Some(pair) = rest.peek().and_then(|s| s.split_once('=')) {
            params.push(pair);
            rest.next();
        }
        configs.push(Config::new(name,&params)?);
    }
    let mut chain = Chain::new(args[1].parse().map_err(err)?,args[2].parse().map_err(err)?,configs)?;
    let mut stage = None;
    let mut side = |id:usize,_:Format,_:u64,data:&mut [f64]| {
        if *stage.get_or_insert(id)!=id { return Err(err("the example accepts one secondary file")); }
        let file = other.as_mut().ok_or_else(|| err("supply --side PATH for this filter"))?;
        let mut bytes = [0;8];
        for sample in data {
            file.read_exact(&mut bytes).map_err(err)?;
            *sample = f64::from_le_bytes(bytes);
        }
        Ok(())
    };
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    let mut emit = |data:&[f64]| {
        for v in data { output.write_all(&v.to_le_bytes()).map_err(err)?; }
        Ok(())
    };
    let mut input = std::io::stdin().lock();
    let mut bytes = vec![];
    loop {
        bytes.clear();
        input.by_ref().take(8192).read_to_end(&mut bytes).map_err(err)?;
        if bytes.is_empty() { break; }
        if bytes.len()%8!=0 { return Err(err("partial f64le sample")); }
        let values = bytes.chunks_exact(8).map(|v| f64::from_le_bytes(std::array::from_fn(|i| v[i]))).collect::<Vec<_>>();
        chain.push_with(&values,&mut side,&mut emit)?;
    }
    chain.finish_with(&mut side,&mut emit)?;
    if let Some(mut file) = other {
        if file.read(&mut [0]).map_err(err)?!=0 { return Err(err("unused side samples")); }
    }
    output.flush().map_err(err)?;
    eprintln!("{:?} {:?}",chain.output(),chain.readings());
    Ok(())
}

fn main() -> Result<(),String> {
    run(&std::env::args().skip(1).collect::<Vec<_>>()).map_err(|e| e.message)
}
