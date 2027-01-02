//! Loopback RTMP ingest to FLV and playback from FLV.
use omva::rtmp_srt::{Event,Rtmp,Phase};
use std::io::{Read,Write,Seek,SeekFrom,BufReader,BufWriter};
use std::net::TcpListener;
use std::time::{Instant,Duration};
use std::fs::File;

type Result<T> = std::result::Result<T,Box<dyn std::error::Error>>;
fn checked<T>(r:omva::R<T>) -> Result<T> { r.map_err(|e| e.message.into()) }

fn integer(b:&[u8]) -> usize { (usize::from(b[0])<<16)|(usize::from(b[1])<<8)|usize::from(b[2]) }

fn read_tag(f:&mut impl Read,stream:u32) -> Result<Option<Event>> {
    let mut h = [0;11];
    if f.read(&mut h[..1])?==0 { return Ok(None); }
    f.read_exact(&mut h[1..])?;
    if !matches!(h[0],8|9|18) || h[8..]!=[0;3] { return Err("invalid FLV tag type or stream".into()); }
    let len = integer(&h[1..]);
    let mut payload = Vec::new();
    f.take(len as u64).read_to_end(&mut payload)?;
    let mut trailer = [0;4];
    f.read_exact(&mut trailer)?;
    if payload.len()!=len || u32::from_be_bytes(trailer) as usize!=11+len { return Err("invalid FLV tag length".into()); }
    let timestamp = u32::from_be_bytes([h[7],h[4],h[5],h[6]]);
    Ok(Some(Event { stream,channel:match h[0] { 8=>4,9=>6,_=>5 },timestamp,kind:h[0],payload }))
}

fn write_tag(f:&mut impl Write,e:&Event) -> Result<()> {
    let mut data = e.payload.as_slice();
    if e.kind==18 { data = data.strip_prefix(b"\x02\x00\x0d@setDataFrame").unwrap_or(data); }
    if !matches!(e.kind,8|9|18) || data.len()>0xffffff { return Err("expected audio, video or AMF0 tag".into()); }
    let [msb,a,b,c] = e.timestamp.to_be_bytes();
    f.write_all(&[e.kind])?;
    f.write_all(&(data.len() as u32).to_be_bytes()[1..])?;
    f.write_all(&[a,b,c,msb,0,0,0])?;
    f.write_all(data)?;
    f.write_all(&(data.len() as u32+11).to_be_bytes())?;
    Ok(())
}

fn rtmp(mode:&str,port:u16,path:&str) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1",port))?;
    println!("ready {}",listener.local_addr()?.port());
    let start = Instant::now();
    let socket = listener.accept()?.0;
    let mut s = checked(Rtmp::accept(socket,&[0x52;1528],|| start.elapsed().as_millis() as u32))?;
    let mut count = 0u64;
    let mut first = None;
    let mut end = 0;
    match (mode,s.phase()) {
        ("record",Phase::Publishing) => {
            let mut out = BufWriter::new(File::create_new(path)?);
            out.write_all(b"FLV\x01\x00\x00\x00\x00\x09\x00\x00\x00\x00")?;
            let mut flags = 0;
            while let Some(e) = checked(s.receive())? {
                write_tag(&mut out,&e)?;
                if e.kind==8 { flags|=4; }
                if e.kind==9 { flags|=1; }
                end = start.elapsed().as_millis();
                first.get_or_insert(end);
                count+=1;
            }
            out.seek(SeekFrom::Start(4))?;
            out.write_all(&[flags])?;
            out.flush()?;
        },
        ("play",Phase::Playing) => {
            let mut input = BufReader::new(File::open(path)?);
            let mut header = [0;9];
            input.read_exact(&mut header)?;
            let offset = u32::from_be_bytes(header[5..].try_into()?);
            if &header[..4]!=b"FLV\x01" || offset<9 { return Err("invalid FLV header".into()); }
            input.seek(SeekFrom::Start(offset as u64))?;
            let mut prev = [0;4];
            input.read_exact(&mut prev)?;
            if prev!=[0;4] { return Err("expected zero first tag offset".into()); }
            let mut last = None;
            let mut time = 0u64;
            let mut origin = Instant::now();
            'stream: while let Some(event) = read_tag(&mut input,s.stream())? {
                // FLV metadata and decoder configuration often have time
                // zero even when the first coded frame uses an extended time.
                let config = event.kind==18 || event.payload.get(1)==Some(&0) &&
                    matches!((event.kind,event.payload.first()),(8,Some(v)) if v>>4==10) ||
                    event.payload.get(1)==Some(&0) && matches!((event.kind,event.payload.first()),(9,Some(v)) if v&15==7);
                let delta = event.timestamp.wrapping_sub(last.unwrap_or(event.timestamp)) as i32;
                if !config && delta>=0 {
                    if delta>60000 { return Err("FLV gap exceeds 60 s".into()); }
                    time = time.checked_add(delta as u64).ok_or("timeline overflow")?;
                    last = Some(event.timestamp);
                }
                loop {
                    let check = Instant::now();
                    match checked(s.poll())? {
                        Phase::Playing if origin.elapsed().as_millis()>=u128::from(time) => break,
                        Phase::Ended => break 'stream,
                        Phase::Paused => {
                            std::thread::sleep(Duration::from_millis(5));
                            origin+=check.elapsed();
                        },
                        _ => std::thread::sleep(Duration::from_millis(1)),
                    }
                }
                checked(s.send(&event))?;
                end = start.elapsed().as_millis();
                first.get_or_insert(end);
                count+=1;
            }
            checked(s.finish())?;
        },
        _ => return Err("unexpected stream direction".into()),
    }
    println!("media_ms {} tags {count} {:?}",end-first.ok_or("no RTMP media")?,s.phase());
    Ok(())
}

fn srt(record:bool,port:u16,path:&str,latency_ms:u16,key_bytes:usize,bitrate:u64) -> Result<()> {
    use omva::rtmp_srt::{Config,Srt};
    use std::env;
    let password = env::var("OMVA_SRT_PASSWORD").unwrap_or_default().into_bytes();
    let config = Config { id:env::var("OMVA_SRT_ID")?.parse()?,sequence:0,cookie:env::var("OMVA_SRT_COOKIE")?.parse()?,
        stream_id:String::new(),latency_ms,password,key_bytes };
    let socket = std::net::UdpSocket::bind(("127.0.0.1",port))?;
    println!("ready {}",socket.local_addr()?.port());
    let mut session = checked(Srt::listen(socket,config))?;
    let mut first = None;
    let mut end = 0;
    let mut bytes = 0u64;
    let start = Instant::now();
    if record {
        let mut out = BufWriter::new(File::create_new(path)?);
        while let Some(data) = checked(session.receive())? {
            out.write_all(&data.payload)?;
            bytes+=data.payload.len() as u64;
            end = start.elapsed().as_millis();
            first.get_or_insert(end);
        }
        out.flush()?;
    } else {
        if bitrate==0 { return Err("supply the input bit rate".into()); }
        let mut f = BufReader::new(File::open(path)?);
        let mut buf = [0;1316];
        loop {
            let mut n = 0;
            while n<buf.len() {
                let read = f.read(&mut buf[n..])?;
                if read==0 { break; }
                n+=read;
            }
            if n==0 { break; }
            let due = u128::from(bytes)*8_000_000/u128::from(bitrate);
            while start.elapsed().as_micros()<due {
                let left = due.saturating_sub(start.elapsed().as_micros()).min(5000) as u64;
                checked(session.poll(Duration::from_micros(left)))?;
                if session.closed() { break; }
            }
            if session.closed() { break; }
            if let Err(e) = session.send(&buf[..n]) {
                if session.closed() { break; }
                return Err(e.message.into());
            }
            bytes+=n as u64;
            end = start.elapsed().as_millis();
            first.get_or_insert(end);
        }
        let finish = end+u128::from(session.latency_ms())+100;
        while start.elapsed().as_millis()<finish && !session.closed() { checked(session.poll(Duration::from_millis(4)))?; }
        if session.closed() {
            println!("peer ended playback with {} unacknowledged packets",session.outstanding());
        } else {
            checked(session.finish())?;
        }
    }
    println!("media_ms {} bytes {bytes} latency {} {:?}",end-first.ok_or("no SRT media")?,session.latency_ms(),session.stats());
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or("mode")?;
    let port = args.next().ok_or("port")?.parse()?;
    let path = args.next().ok_or("file")?;
    if mode=="srt-record" || mode=="srt-play" {
        let latency = args.next().ok_or("latency ms")?.parse()?;
        let size = args.next().ok_or("key bytes")?.parse()?;
        let rate = args.next().unwrap_or_default();
        return srt(mode=="srt-record",port,&path,latency,size,if rate.is_empty() { 0 } else { rate.parse()? });
    }
    rtmp(&mode,port,&path)
}
