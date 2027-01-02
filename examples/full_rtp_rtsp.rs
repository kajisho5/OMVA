//! Record or play one RTSP/1.0 session on 127.0.0.1. The archive holds
//! an SDP and timed, depacketized media units. Supply fresh session IDs
//! and optional test credentials in the environment.
use omva::rtp_rtsp::{Auth,Scheme,Session,State,Unit,Track,describe,tracks};
use std::{env,fs::File,io::{Read,Write,BufReader,BufWriter,Seek,SeekFrom},net::TcpListener,time::{Instant,SystemTime,UNIX_EPOCH}};

type Result<T> = std::result::Result<T,Box<dyn std::error::Error>>;
fn checked<T>(value:omva::R<T>) -> Result<T> { value.map_err(|e| e.message.into()) }

fn ntp() -> Result<u64> {
    let d = SystemTime::now().duration_since(UNIX_EPOCH)?;
    Ok((d.as_secs().wrapping_add(2208988800)<<32)|((u64::from(d.subsec_nanos())<<32)/1_000_000_000))
}

fn header(file:&mut impl Read) -> Result<Vec<Track>> {
    let mut bytes = [0;8];
    file.read_exact(&mut bytes)?;
    if &bytes[..4]!=b"RTP2" { return Err("invalid recording signature".into()); }
    let n = u32::from_be_bytes(bytes[4..].try_into()?) as usize;
    if n>65536 { return Err("excessive SDP length".into()); }
    let mut text = vec![0;n];
    file.read_exact(&mut text)?;
    checked(tracks(std::str::from_utf8(&text)?))
}

fn next(file:&mut impl Read) -> Result<Option<(u64,usize,Unit)>> {
    let mut bytes = [0;18];
    if file.read(&mut bytes[..1])?==0 { return Ok(None); }
    file.read_exact(&mut bytes[1..])?;
    let time = u64::from_be_bytes(bytes[..8].try_into()?);
    if time>86400_000_000 || bytes[9]>1 { return Err("invalid unit time or marker".into()); }
    let timestamp = u32::from_be_bytes(bytes[10..14].try_into()?);
    let n = u32::from_be_bytes(bytes[14..].try_into()?) as usize;
    if n==0 || n>1<<23 { return Err("invalid unit length".into()); }
    let mut data = vec![0;n];
    file.read_exact(&mut data)?;
    Ok(Some((time,bytes[8] as usize,Unit { timestamp,marker:bytes[9]!=0,data })))
}

fn create(path:&str,tracks:&[Track]) -> Result<BufWriter<File>> {
    let sdp = checked(describe(tracks))?;
    let mut f = BufWriter::new(File::create_new(path)?);
    f.write_all(b"RTP2")?;
    f.write_all(&(sdp.len() as u32).to_be_bytes())?;
    f.write_all(sdp.as_bytes())?;
    f.write_all(&vec![0;tracks.len()*5])?;
    Ok(f)
}

fn append(f:&mut impl Write,active:u64,i:usize,u:&Unit) -> Result<()> {
    f.write_all(&active.to_be_bytes())?;
    f.write_all(&[i as u8,u.marker as u8])?;
    f.write_all(&u.timestamp.to_be_bytes())?;
    f.write_all(&(u.data.len() as u32).to_be_bytes())?;
    f.write_all(&u.data)?;
    Ok(())
}

// Receive the static MPEG-TS payload used by the rtp_mpegts muxer.
fn record_ts(port:u16,path:&str,seconds:u64) -> Result<()> {
    use omva::rtp_rtsp::{Media,Receiver};
    let sock = std::net::UdpSocket::bind(("127.0.0.1",port))?;
    sock.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    let mut f = create(path,&[Track::new(Media::Ts,33)])?;
    let mut rx = checked(Receiver::new(Media::Ts,33,90000,None,64,100000))?;
    let mut buf = [0;65536];
    let mut address = None;
    let start = Instant::now();
    let mut first = None;
    let mut end = 0;
    if !(1..=86400).contains(&seconds) { return Err("invalid capture length".into()); }
    println!("ready {}",sock.local_addr()?.port());
    loop {
        let (n,peer) = match sock.recv_from(&mut buf) {
            Ok(pair) => pair,
            Err(e) if matches!(e.kind(),std::io::ErrorKind::WouldBlock|std::io::ErrorKind::TimedOut) => break,
            Err(e) => return Err(e.into()),
        };
        if peer.ip()!=std::net::Ipv4Addr::LOCALHOST || *address.get_or_insert(peer)!=peer { continue; }
        let now = start.elapsed().as_micros() as u64;
        let elapsed = now-*first.get_or_insert(now);
        for u in checked(rx.push(&buf[..n],now))? {
            append(&mut f,elapsed,0,&u)?;
            end = elapsed;
        }
        if elapsed>=seconds*1_000_000 { break; }
    }
    for u in checked(rx.drain(end,true))? { append(&mut f,end,0,&u)?; }
    f.flush()?;
    if end==0 { return Err("no transport stream received".into()); }
    println!("Ts {:?}\nmedia_us {end}",rx.stats());
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let mode = args.next();
    if mode.as_deref()==Some("record-ts") {
        return record_ts(args.next().ok_or("port")?.parse()?,&args.next().ok_or("file")?,args.next().ok_or("seconds")?.parse()?);
    }
    let record = match mode.as_deref() {
        Some("record") => true,Some("play") => false,_ => return Err("expected record or play, port, file".into()),
    };
    let port:u16 = args.next().ok_or("missing port")?.parse()?;
    let path = args.next().ok_or("missing file")?;
    let auth = if let Some(scheme) = args.next() {
        let mode = match scheme.as_str() {
            "basic" => Scheme::Basic,"digest" => Scheme::Digest,_ => return Err("unknown authentication mode".into()),
        };
        Some(checked(Auth::new(mode,&env::var("OMVA_USER")?,&env::var("OMVA_PASSWORD")?,&env::var("OMVA_NONCE")?))?)
    } else { None };
    let id = u64::from_str_radix(&env::var("OMVA_SESSION_ID")?,16)?;
    let mut input = if record { None } else { Some(BufReader::new(File::open(&path)?)) };
    let list = if let Some(f) = &mut input { header(f)? } else { Vec::new() };
    let socket = TcpListener::bind(("127.0.0.1",port))?;
    println!("ready {}",socket.local_addr()?.port());
    let mut session = checked(Session::new(socket.accept()?.0,list,auth,id))?;
    if let Some(f) = &mut input {
        for i in 0..session.tracks().len() {
            let mut origin = [0;5];
            f.read_exact(&mut origin)?;
            if origin[0]==1 { checked(session.set_origin(i,u32::from_be_bytes(origin[1..].try_into()?)))?; }
        }
    }
    let mut output = None;
    let mut pending = None;
    let start = Instant::now();
    let mut active = 0;
    let mut previous = 0;
    let mut last = State::Waiting;
    let mut counts = [0u64;16];
    let mut first = None;
    let mut end = 0;
    loop {
        let now = start.elapsed().as_micros() as u64;
        if matches!(last,State::Playing|State::Recording) { active+=now-previous; }
        previous = now;
        let units = checked(session.poll(now,ntp()?))?;
        if last!=session.state() {
            last = session.state();
            println!("{last:?}");
        }
        if record && output.is_none() && (last==State::Recording || !units.is_empty()) {
            output = Some(create(&path,session.tracks())?);
        }
        if let Some(f) = &mut output {
            for (i,u) in units {
                append(f,active,i,&u)?;
                counts[i]+=1;
                first.get_or_insert(now);
                end = now;
            }
        }
        if let Some(f) = &mut input {
            if last==State::Playing {
                for _ in 0..128 {
                    if pending.is_none() { pending = next(f)?; }
                    let Some((due,i,u)) = pending.as_ref() else { checked(session.finish())?; break; };
                    if *i>=session.tracks().len() { return Err("invalid recording track".into()); }
                    if *due>active { break; }
                    if session.transport(*i).is_some() {
                        checked(session.send(*i,u))?;
                        counts[*i]+=1;
                        first.get_or_insert(now);
                        end = now;
                    }
                    pending = None;
                }
            }
        }
        if session.state()==State::Closed { break; }
        if first.is_none() && now>30_000_000 { return Err("no media within 30 s".into()); }
    }
    if let Some(f) = output.as_mut() {
        let offset = 8+checked(describe(session.tracks()))?.len() as u64;
        f.seek(SeekFrom::Start(offset))?;
        let first_ntp = (0..session.tracks().len()).filter_map(|i| session.first_sender_clock(i).map(|x| x.0)).min();
        for (i,t) in session.tracks().iter().enumerate() {
            if let (Some(epoch),Some((at,timestamp))) = (first_ntp,session.first_sender_clock(i)) {
                let delta = (u128::from(at-epoch)*u128::from(t.clock))>>32;
                f.write_all(&[1])?;
                f.write_all(&timestamp.wrapping_sub(delta as u32).to_be_bytes())?;
            } else { f.write_all(&[0;5])?; }
        }
        f.flush()?;
    }
    for (i,t) in session.tracks().iter().enumerate() {
        println!("{:?} {:?} {} {:?} {:?} {:?}",t.media,session.transport(i),counts[i],session.stats(i),session.sent(i),session.feedback(i));
    }
    println!("media_us {}",end-first.ok_or("no media")?);
    Ok(())
}
