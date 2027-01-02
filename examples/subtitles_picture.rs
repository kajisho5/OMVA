use omva::subtitles_picture::{dvd,dvb,pgs,Indexed};

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()!=5 { return Err("usage: subtitles_picture dvd|dvb|pgs write|read INPUT OUTPUT".into()); }
    let bytes = std::fs::read(&a[3]).map_err(|e| e.to_string())?;
    let mut palette = [[0;3];16];
    palette[1] = [255;3];
    let indexed = Indexed {x:0,y:0,width:4,height:2,codes:&bytes};
    let out = match (a[1].as_str(),a[2].as_str()) {
        ("dvd","write")=>indexed.write_dvd(0x3210,0xfff0),
        ("dvb","write")=>indexed.write_dvb(&[[0,0,0,255],[235,128,128,0]]),
        (format,"read")=>{
            let result = match format {
                "dvd"=>dvd(&bytes,&palette),"dvb"=>dvb(&bytes),"pgs"=>pgs(&bytes),
                _=>return Err("unknown format".into()),
            };
            result.map(|p| p.pixels.into_iter().flatten().collect())
        }
        _=>return Err("unknown operation".into()),
    }.map_err(|e| e.message)?;
    std::fs::write(&a[4],out).map_err(|e| e.to_string())
}
