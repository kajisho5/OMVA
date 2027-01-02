use omva::mpeg_ps::{write,read,Packet};

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()!=4 { return Err("usage: mpeg_ps pack|extract INPUT OUTPUT".into()); }
    let src = std::fs::read(&a[2]).map_err(|e| e.to_string())?;
    let dst = match a[1].as_str() {
        "pack"=>write(&[Packet {id:0xe0,pts:Some(45000),dts:None,data:&src}],25200).map_err(|e| e.message)?,
        "extract"=>read(&src).map_err(|e| e.message)?.packets.iter().filter(|p| p.id==0xe0).flat_map(|p| p.data.iter().copied()).collect(),
        _=>return Err("unknown mode".into()),
    };
    std::fs::write(&a[3],dst).map_err(|e| e.to_string())
}
