//! Output directory, segment milliseconds, one MP4 per quality, optional
//! --aes-128 or --sample-aes followed by key file, URI, hex KID and IV.
use omva::hls_dash::{read_dash,read_hls,Playlist,package,Delivery,Protection,Window};
use omva::movie::Movie;
use std::{fs,io::{Read,Write},path::PathBuf};

use omva::input::{Input,Source};
use omva::hls_dash::Segment;
use std::{path::Path,sync::Arc};

struct Bytes(Vec<u8>);
impl Source for Bytes {
    fn length(&self) -> u64 { self.0.len() as u64 }
    fn read_at(&self,at:u64,into:&mut [u8]) -> omva::R<()> {
        let data = usize::try_from(at).ok().and_then(|n| self.0.get(n..)).and_then(|s| s.get(..into.len()))
            .ok_or_else(|| omva::PErr::new("corrupt_file","invalid_bitstream","read outside local fragment"))?;
        into.copy_from_slice(data);
        Ok(())
    }
}

// Only read explicitly selected local presentations with sibling files.
// No remote requests, symlinks, parent traversal or key fetching.
fn local(dir:&Path,name:&str) -> Result<PathBuf,String> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
        return Err("expected sibling file name".into());
    }
    let path = dir.join(name);
    if !fs::symlink_metadata(&path).map_err(|e| e.to_string())?.is_file() { return Err("expected regular file".into()); }
    Ok(path)
}

fn inspect(dir:&Path,segments:&[Segment],budget:&mut u64) -> Result<(),String> {
    let first = segments.first().ok_or("empty playlist")?;
    let mut bytes = Vec::new();
    let mut append = |name:&str,range:Option<(u64,u64)>| -> Result<(),String> {
        use std::io::{Seek,SeekFrom};
        let mut f = fs::File::open(local(dir,name)?).map_err(|e| e.to_string())?;
        let size = f.metadata().map_err(|e| e.to_string())?.len();
        let (start,len) = range.unwrap_or((0,size));
        if len==0 || len>*budget || start.checked_add(len).is_none_or(|n| n>size) {
            return Err("empty or excessive fragment range".into());
        }
        f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        if f.take(len).read_to_end(&mut bytes).map_err(|e| e.to_string())? as u64!=len {
            return Err("short fragment".into());
        }
        *budget-=len;
        Ok(())
    };
    append(first.init.as_deref().ok_or("expected fMP4 initialization")?,first.init_range)?;
    for segment in segments {
        if segment.key.is_some() || segment.init_key.is_some() || segment.init!=first.init ||
            segment.init_range!=first.init_range || segment.discontinuity {
            return Err("local inspection expects continuous clear fMP4".into());
        }
        append(&segment.uri,segment.range)?;
    }
    let movie = Movie::read_input(Input::made(Arc::new(Bytes(bytes)))).map_err(|e| format!("{e:?}"))?;
    for t in &movie.tracks {
        let mut total = 0u64;
        let mut buffer = [0;8192];
        for sample in t.samples.iter() {
            let mut left = sample.size as u64;
            let mut at = sample.offset;
            if left>movie.len.saturating_sub(total) { return Err("excessive sample extent".into()); }
            total+=left;
            while left>0 {
                let n = left.min(buffer.len() as u64);
                movie.read(at,&mut buffer[..n as usize]).map_err(|e| format!("{e:?}"))?;
                at = at.checked_add(n).ok_or("offset overflow")?;
                left-=n;
            }
        }
        println!("{} {} {total}",t.codec,t.samples.count());
    }
    Ok(())
}

fn manifest(path:&Path) -> Result<String,String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut contents = String::new();
    file.take((8<<20)+1).read_to_string(&mut contents).map_err(|e| e.to_string())?;
    Ok(contents)
}

fn open(path:&Path) -> Result<(),String> {
    let dir = path.parent().ok_or("missing parent")?;
    let text = manifest(path)?;
    let mut budget = 512u64<<20;
    if text.starts_with("#EXTM3U") {
        match read_hls(&text).map_err(|e| format!("{e:?}"))? {
            Playlist::Media { segments,.. } => inspect(dir,&segments,&mut budget)?,
            Playlist::Master { variants,audio } => {
                let files:std::collections::BTreeSet<_> = variants.into_iter().map(|v| v.uri)
                    .chain(audio.into_iter().filter_map(|a| a.uri)).collect();
                if files.len()>64 { return Err("too many media playlists".into()); }
                for name in files {
                    let text = manifest(&local(dir,&name)?)?;
                    let Playlist::Media { segments,.. } = read_hls(&text).map_err(|e| format!("{e:?}"))?
                        else { return Err("nested HLS master".into()); };
                    inspect(dir,&segments,&mut budget)?;
                }
            }
        }
    } else {
        for rep in read_dash(&text).map_err(|e| format!("{e:?}"))? {
            if rep.protection.is_some() { return Err("local inspection expects clear fMP4".into()); }
            inspect(dir,&rep.segments,&mut budget)?;
        }
    }
    Ok(())
}

fn main() -> Result<(),String> {
    let mut args = std::env::args().skip(1);
    let folder = PathBuf::from(args.next().ok_or("expected new output directory")?);
    if folder.as_os_str()=="--open" {
        return open(Path::new(&args.next().ok_or("missing manifest")?));
    }
    if folder.as_os_str()=="--read" {
        for arg in args {
            let contents = manifest(Path::new(&arg))?;
            if contents.starts_with("#EXTM3U") {
                match read_hls(&contents).map_err(|e| format!("{e:?}"))? {
                    Playlist::Master { variants,audio } => {
                        for v in variants { println!("variant {} {} {}",v.uri,v.bandwidth,v.codecs); }
                        for a in audio { println!("audio {} {}",a.group,a.uri.as_deref().unwrap_or("-")); }
                    },
                    Playlist::Media { segments,ended,.. } => {
                        println!("media {} {ended}",segments.len());
                        for s in segments { println!("{} {} {}",s.number,s.duration,s.uri); }
                    },
                }
            } else {
                for r in read_dash(&contents).map_err(|e| format!("{e:?}"))? {
                    println!("representation {} {} {} {}",r.id,r.timescale,r.segments.len(),r.live);
                    for s in r.segments { println!("{} {} {} {}",s.number,s.time,s.duration,s.uri); }
                }
            }
        }
        return Ok(());
    }
    let ms = args.next().ok_or("missing target")?.parse().map_err(|_| "invalid segment duration")?;
    let mut delivery = Delivery::Clear;
    let mut protection = None;
    let mut movies = Vec::new();
    let mut live = None;
    while let Some(arg) = args.next() {
        if arg=="--aes-128" || arg=="--sample-aes" {
            delivery = if arg=="--aes-128" { Delivery::Aes128 } else { Delivery::SampleAes };
            let file = fs::File::open(args.next().ok_or("missing key file")?).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            file.take(17).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            let key = bytes.try_into().map_err(|_| "expected 16 key bytes")?;
            let key_uri = args.next().ok_or("missing key URI")?;
            let mut hex = || -> Result<[u8;16],String> {
                let text = args.next().ok_or("missing key ID or IV")?;
                if text.len()!=32 { return Err("expected 32 hex digits".into()); }
                Ok(u128::from_str_radix(&text,16).map_err(|_| "invalid hex value")?.to_be_bytes())
            };
            protection = Some(Protection { key,key_uri,id:hex()?,iv:hex()? });
        } else if arg=="--live" {
            let first = args.next().ok_or("first")?.parse().map_err(|_| "invalid start")?;
            let count = args.next().ok_or("count")?.parse().map_err(|_| "invalid count")?;
            live = Some((first,count,args.next().ok_or("start UTC")?,args.next().ok_or("publish UTC")?));
        } else {
            if movies.len()==32 { return Err("too many inputs".into()); }
            movies.push(Movie::open(&arg).map_err(|e| format!("{e:?}"))?);
        }
    }
    let mut bundle = package(&movies,ms,delivery,protection.as_ref()).map_err(|e| format!("{e:?}"))?;
    if let Some((first,count,begin,now)) = live {
        bundle.update(Window::Live { first,count,availability_start:&begin,published:&now }).map_err(|e| format!("{e:?}"))?;
    }
    for (name,bytes) in &bundle.files {
        if name.ends_with(".mpd") || name.ends_with(".m3u8") {
            let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
            if name.ends_with(".mpd") { read_dash(text).map_err(|e| format!("{e:?}"))?; }
            else { read_hls(text).map_err(|e| format!("{e:?}"))?; }
        }
    }
    fs::create_dir(&folder).map_err(|e| e.to_string())?;
    for (name,bytes) in bundle.files {
        fs::File::create_new(folder.join(name)).and_then(|mut f| f.write_all(&bytes)).map_err(|e| e.to_string())?;
    }
    Ok(())
}
