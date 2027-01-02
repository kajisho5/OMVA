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
        "id3" => {
            let tag = checked(md::Id3Tag::read(&input))?;
            if args.len()==2 {
                for (i,f) in tag.frames().iter().enumerate() {
                    print!("{i} {} ",f.id);
                    match checked(tag.value(i))? {
                        md::Id3Value::Text { encoding,values,.. } => println!("{encoding:?} {values:?}"),
                        md::Id3Value::Picture { mime,kind,data,.. } => println!("{mime} type {kind} {} bytes",data.len()),
                        md::Id3Value::Object { mime,data,.. } => println!("{mime} {} bytes",data.len()),
                        md::Id3Value::Binary(b) => println!("{} opaque bytes",b.len()),
                        other => println!("{other:?}"),
                    }
                }
            } else {
                let index = arg(2)?.parse()?;
                let replacement = if let Some(text) = args.get(4) {
                    let mut value = checked(tag.value(index))?;
                    match &mut value {
                        md::Id3Value::Text { values,.. } => *values = vec![text.clone()],
                        md::Id3Value::Picture { data,.. } => *data = fs::read(text)?,
                        _ => return Err("select a text or image frame".into()),
                    }
                    Some(value)
                } else { None };
                save(arg(3)?,&checked(tag.edit(index,replacement.as_ref()))?)?;
            }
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
