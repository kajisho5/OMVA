//! Inspect and edit metadata without decoding media samples.
use omva::metadata as md;
use std::fs;
use std::io::Write;
use std::error::Error;

type Result<T> = std::result::Result<T,Box<dyn Error>>;
fn checked<T>(r:omva::R<T>) -> Result<T> { r.map_err(|e| e.message.into()) }

fn save(path:&str,data:&[u8]) -> Result<()> {
    fs::File::create_new(path)?.write_all(data)?;
    Ok(())
}

fn main() -> Result<()> {
    let args:Vec<_> = std::env::args().skip(1).collect();
    let op = args.first().ok_or("command and input path required")?.as_str();
    let input = fs::read(args.get(1).ok_or("input path required")?)?;
    let arg = |i:usize| args.get(i).map(String::as_str).ok_or("missing argument");
    match op {
        "manifest" => {
            let asset = args.get(2).map(fs::read).transpose()?;
            for item in checked(md::Manifest::read(&input))? {
                let valid = checked(item.verify_signature())?;
                let hashes = checked(item.assertion_hashes_match())?;
                println!("{} signature={} assertions={} alg={}",item.label(),valid,hashes,item.signature().algorithm());
                println!("{:?}",item.claim());
                for (name,entry) in item.assertions() {
                    println!("{} {} content boxes",name,entry.content.len());
                }
                if !valid || !hashes { return Err("claim signature or assertion hash mismatch".into()); }
                if let Some(data) = &asset {
                    if !checked(item.data_hash_matches("c2pa.hash.data",data))? { return Err("data hash mismatch".into()); }
                    println!("data hash matches the declared ranges");
                }
            }
            println!("signer trust and exclusion policy unchecked");
        },
        "signature" => {
            let envelope = checked(md::ClaimSignature::read(&fs::read(arg(2)?)?))?;
            if !checked(envelope.verify(&input))? { return Err("claim signature mismatch".into()); }
            println!("signature {} matches, trust and asset binding unchecked",envelope.algorithm());
        },
        "sha256" => {
            for b in md::sha256(&input) { print!("{b:02x}"); }
            println!();
        },
        _ => return Err("unknown command".into()),
    }
    Ok(())
}
