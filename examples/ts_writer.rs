use omva::ts_writer::{write,extract,Codec,Unit};
fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()!=4 { return Err("usage: ts_writer h264|hevc|aac|ac3 INPUT OUTPUT.ts".into()); }
    let codec = match a[1].as_str() {
        "h264"=>Codec::H264,"hevc"=>Codec::Hevc,"aac"=>Codec::Aac,"ac3"=>Codec::Ac3,
        _=>return Err("unknown codec".into()),
    };
    let data = std::fs::read(&a[2]).map_err(|e| e.to_string())?;
    let u = Unit {track:0,send_at:0,pts:45000,dts:None,data:&data};
    let bytes = write(&[codec],&[u],1504000,18000).map_err(|e| e.message)?;
    if extract(&bytes,&[codec]).map_err(|e| e.message)?!=[data] { return Err("payload differs".into()); }
    std::fs::write(&a[3],bytes).map_err(|e| e.to_string())
}
