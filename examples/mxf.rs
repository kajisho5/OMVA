use omva::mxf::{read,Essence};

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()!=4 { return Err("usage: mxf copy|silence-pcm INPUT OUTPUT".into()); }
    let src = std::fs::read(&a[2]).map_err(|e| e.to_string())?;
    let mut file = read(&src).map_err(|e| e.message)?;
    println!("{:?}",file.pattern());
    let silence;
    if a[1]=="silence-pcm" {
        let sizes:Vec<_> = file.items().iter().enumerate().filter(|(_,p)| p.essence()==Some(Essence::Sound))
            .map(|(i,p)| (i,p.value.len())).collect();
        silence = vec![0;*sizes.iter().map(|(_,n)| n).max().ok_or("no sound essence")?];
        for (i,n) in sizes { file.replace(i,&silence[..n]).map_err(|e| e.message)?; }
    } else if a[1]!="copy" { return Err("unknown operation".into()); }
    let out = file.write().map_err(|e| e.message)?;
    let check = read(&out).map_err(|e| e.message)?;
    if check.pattern()!=file.pattern() || check.items().len()!=file.items().len() { return Err("MXF layout mismatch".into()); }
    std::fs::write(&a[3],out).map_err(|e| e.to_string())
}
