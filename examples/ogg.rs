use omva::ogg::{read,write};

fn main() -> Result<(),String> {
    let a:Vec<_> = std::env::args().collect();
    if a.len()!=3 { return Err("usage: ogg INPUT OUTPUT".into()); }
    let input = std::fs::read(&a[1]).map_err(|e| e.to_string())?;
    let mut stream = read(&input).map_err(|e| e.message)?;
    drop(input);
    println!("{:?} {}",stream.codec().map_err(|e| e.message)?,stream.packets.len());
    stream.serial = 42;
    let bytes = write(&stream).map_err(|e| e.message)?;
    if read(&bytes).map_err(|e| e.message)?!=stream { return Err("packet round trip differs".into()); }
    std::fs::write(&a[2],bytes).map_err(|e| e.to_string())
}
