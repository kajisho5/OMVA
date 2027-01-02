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
        "exif"|"gps" => {
            let set = checked(md::Exif::read(&input))?;
            if args.len()==2 {
                println!("{:?}",checked(set.gps())?);
                for (i,d) in set.directories().iter().enumerate() {
                    for field in &d.fields {
                        print!("{i} {:?} 0x{:04x} {} x {}",d.kind,field.tag,field.format,field.count());
                        if field.format==2 { print!(" {:?}",checked(field.ascii())?); }
                        println!();
                    }
                }
            } else if op=="gps" {
                let data = if args.len()==3 { checked(set.remove_gps())? }
                    else { checked(set.set_coordinates(arg(3)?.parse()?,arg(4)?.parse()?))? };
                save(arg(2)?,&data)?;
            } else {
                let value = args.get(5).map(|s| { let mut b = s.as_bytes().to_vec(); b.push(0); b });
                let data = checked(set.edit(arg(2)?.parse()?,u16::from_str_radix(arg(3)?,16)?,value.as_deref().map(|b| (2,b))))?;
                save(arg(4)?,&data)?;
            }
        },
        "icc" => {
            let profile = checked(md::Icc::read(&input))?;
            if args.len()==2 {
                println!("id {:?}",profile.id_matches());
                for tag in profile.tags() {
                    print!("{} {} bytes",String::from_utf8_lossy(&tag.signature),tag.bytes.len());
                    if matches!(&tag.kind(),b"mluc"|b"desc"|b"text") { print!(" {:?}",checked(tag.text())?); }
                    println!();
                }
            } else {
                let name = arg(2)?.as_bytes().try_into()?;
                let data = if args.len()==4 { checked(profile.edit(name,None))? }
                    else { checked(profile.localize(name,arg(4)?.as_bytes().try_into()?,args.get(5).map(String::as_str)))? };
                save(arg(3)?,&data)?;
            }
        },
        "xmp" => {
            let set = checked(md::Xmp::read(&input))?;
            if args.len()==2 {
                for (i,f) in set.fields().iter().enumerate() {
                    println!("{i} {} {:?} {:?}",f.name,f.language,f.value);
                }
            } else {
                let data = checked(set.edit(arg(2)?.parse()?,args.get(4).map(String::as_str)))?;
                save(arg(3)?,&data)?;
            }
        },
        "image"|"extract" => {
            let image = checked(md::ImageMetadata::read(&input))?;
            if args.len()==2 {
                for (i,r) in image.records().iter().enumerate() {
                    println!("{i} {:?} {} bytes",r.kind,r.data.len());
                }
            } else {
                let i:usize = arg(2)?.parse()?;
                if op=="extract" {
                    save(arg(3)?,&image.records().get(i).ok_or("no record")?.data)?;
                } else {
                    let new = args.get(4).map(fs::read).transpose()?;
                    save(arg(3)?,&checked(image.edit(i,new.as_deref()))?)?;
                }
            }
        },
        "stores" => {
            let stores = checked(md::manifest_stores(&input))?;
            if stores.is_empty() { return Err("no embedded manifest store".into()); }
            for store in stores {
                for item in checked(md::Manifest::read(&store))? {
                    if !checked(item.verify_signature())? || !checked(item.assertion_hashes_match())? {
                        return Err("claim signature or assertion hash mismatch".into());
                    }
                    println!("{} claim signature and assertions match",item.label());
                }
            }
            println!("signer trust and asset binding unchecked");
        },
        "movie" => {
            let m = checked(md::MovieMetadata::read(&input))?;
            if args.len()==2 {
                for (i,it) in m.items().iter().enumerate() {
                    match &it.value {
                        md::MovieValue::Title(s) => println!("{i} title {s}"),
                        md::MovieValue::Picture { mime,name,bytes } =>
                            println!("{i} {mime} {} bytes {}",bytes.len(),name.unwrap_or("")),
                    }
                }
            } else {
                let i:usize = arg(2)?.parse()?;
                let value = args.get(4);
                let out = match &m.items().get(i).ok_or("bad item index")?.value {
                    md::MovieValue::Title(_) => checked(m.edit_title(i,value.map(String::as_str)))?,
                    md::MovieValue::Picture { .. } => checked(m.edit_picture(i,value.map(fs::read).transpose()?.as_deref()))?,
                };
                save(arg(3)?,&out)?;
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
