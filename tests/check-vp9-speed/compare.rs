#![allow(dead_code)]
#[path="before/src/vp9/mod.rs"] mod before;
#[path="after/src/vp9/mod.rs"] mod after;
#[path="before/src/bits.rs"] mod bits;
mod h264;
use std::io::Read;
#[derive(Debug)]
struct PErr { category:String,message:String,code:String }
type R<T> = Result<T,PErr>;
fn corrupt(code:&str,s:&str)->PErr { PErr { category:"corrupt_file".into(),message:s.into(),code:code.into() } }
fn main() -> Result<(),String> {
    let mut stream=std::io::stdin().lock();
    let mut a=before::Decoder::new();
    let mut b=after::Decoder::new();
    let mut magic=[0;32];
    stream.read_exact(&mut magic).map_err(|e|e.to_string())?;
    if &magic[..4]!=b"DKIF" || &magic[8..12]!=b"VP90" { return Err("IVF".into()); }
    let mut bytes=0u64;
    let mut pictures=0;
    for n in 0usize.. {
        let mut h=[0;12];
        if stream.read(&mut h[..1]).map_err(|e|e.to_string())?==0 {
            println!("end {n} {pictures} {bytes}");
            return Ok(());
        }
        stream.read_exact(&mut h[1..]).map_err(|e|e.to_string())?;
        let size=u32::from_le_bytes(h[..4].try_into().unwrap()) as usize;
        if size>64<<20 { return Err("oversized packet".into()); }
        let mut data=vec![0;size];
        stream.read_exact(&mut data).map_err(|e|e.to_string())?;
        match (a.decode(&data),b.decode(&data)) {
            (Ok(x),Ok(y))=>{
                if x.len()!=y.len() { return Err(format!("count {n}")); }
                for (f,g) in x.iter().zip(y.iter()) {
                    macro_rules! metadata { ($($field:ident),*) => { $(if f.$field!=g.$field {return Err(format!("{} {n}",stringify!($field)));})* }; }
                    metadata!(width,height,depth,subsampling,source_index,random_access,render_size,color_space,full_range);
                    if f.planes!=g.planes { return Err(format!("samples {n} {pictures}")); }
                    bytes+=f.planes.iter().map(Vec::len).sum::<usize>() as u64*u64::from(f.depth.div_ceil(8));
                    pictures+=1;
                }
            }
            (Err(x),Err(y)) if x.message==y.message && x.code==y.code=>{
                println!("reject {n} {pictures} {bytes} {}",x.message);
                return Ok(());
            }
            _=>return Err(format!("different status {n} {pictures}")),
        }
    }
    unreachable!()
}
