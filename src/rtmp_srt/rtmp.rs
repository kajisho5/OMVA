//! Adobe RTMP 1.0 sections 5 through 7. Chunk stream IDs and
//! message stream IDs have distinct namespaces and byte orders.
use std::collections::BTreeMap;
use std::io::{BufRead,BufReader,Read,Write};
use std::net::{Ipv4Addr,TcpStream};
use std::time::Duration;
use super::{bad,no,word,input,output,encode_amf,decode_amf,Value,Value::*,R};

#[derive(Debug,PartialEq,Clone)]
pub struct Event {
    pub channel:u32,pub stream:u32,pub kind:u8,pub timestamp:u32,pub payload:Vec<u8>,
}

fn basic(out:&mut Vec<u8>,fmt:u8,id:u32) -> R<()> {
    let head = fmt<<6;
    match id {
        2..=63 => out.push(head|id as u8),
        64..=319 => out.extend([head,(id-64) as u8]),
        320..=65599 => { out.push(head|1); out.extend(((id-64) as u16).to_le_bytes()); },
        _ => return Err(bad("invalid RTMP chunk stream ID")),
    }
    Ok(())
}

impl Event {
    pub fn write(&self,w:&mut impl Write,chunk_size:usize) -> R<()> {
        if self.payload.len()>0xffffff || !(1..=0x7fffffff).contains(&chunk_size) { return Err(bad("invalid RTMP length")); }
        let mut header = Vec::new();
        basic(&mut header,0,self.channel)?;
        header.extend(&self.timestamp.min(0xffffff).to_be_bytes()[1..]);
        header.extend(&(self.payload.len() as u32).to_be_bytes()[1..]);
        header.push(self.kind);
        header.extend(self.stream.to_le_bytes());
        let mut continuation = Vec::new();
        basic(&mut continuation,3,self.channel)?;
        if self.timestamp>=0xffffff {
            header.extend(self.timestamp.to_be_bytes());
            continuation.extend(self.timestamp.to_be_bytes());
        }
        w.write_all(&header).map_err(output)?;
        for (i,p) in self.payload.chunks(chunk_size).enumerate() {
            if i!=0 { w.write_all(&continuation).map_err(output)?; }
            w.write_all(p).map_err(output)?;
        }
        w.flush().map_err(output)
    }
}

#[derive(Default)]
struct Previous {
    length:usize,timestamp:u32,delta:u32,ext:bool,kind:u8,stream:u32,partial:Vec<u8>,
}

pub struct Chunks {
    previous:BTreeMap<u32,Previous>,size:usize,pending:usize,received:u64,
}

fn bytes<const N:usize>(r:&mut impl Read) -> R<[u8;N]> {
    let mut b = [0;N];
    r.read_exact(&mut b).map_err(input)?;
    Ok(b)
}
fn triple(r:&mut impl Read) -> R<u32> {
    let [a,b,c] = bytes(r)?;
    Ok(u32::from_be_bytes([0,a,b,c]))
}

impl Default for Chunks {
    fn default() -> Self { Self { previous:BTreeMap::new(),size:128,pending:0,received:0 } }
}

impl Chunks {
    pub fn received(&self) -> u64 { self.received }

    /// Consume one chunk. Complete messages can arrive on another
    /// channel while this one is still being assembled.
    pub fn read(&mut self,r:&mut impl Read) -> R<Option<Event>> {
        let [b] = bytes(r)?;
        let fmt = b>>6;
        let (channel,header) = match b&63 {
            0 => (64+u32::from(bytes::<1>(r)?[0]),2),
            1 => (64+u32::from(u16::from_le_bytes(bytes(r)?)),3),
            v => (u32::from(v),1),
        };
        if !self.previous.contains_key(&channel) {
            if fmt!=0 { return Err(bad("compressed RTMP header has no predecessor")); }
            if self.previous.len()>=1024 { return Err(no("too many simultaneous RTMP channels")); }
        }
        let state = self.previous.entry(channel).or_default();
        let continuation = !state.partial.is_empty();
        if continuation && fmt!=3 { return Err(bad("new RTMP message before end of previous one")); }
        if fmt!=3 {
            let time = triple(r)?;
            if fmt<=1 {
                state.length = triple(r)? as usize;
                state.kind = bytes::<1>(r)?[0];
            }
            if fmt==0 { state.stream = u32::from_le_bytes(bytes(r)?); }
            state.ext = time==0xffffff;
            state.delta = if state.ext { u32::from_be_bytes(bytes(r)?) } else { time };
            state.timestamp = if fmt==0 { state.delta } else { state.timestamp.wrapping_add(state.delta) };
        } else {
            if state.ext {
                let repeat = u32::from_be_bytes(bytes(r)?);
                if repeat!=state.delta { return Err(bad("inconsistent RTMP type 3 extended timestamp")); }
            }
            if !continuation { state.timestamp = state.timestamp.wrapping_add(state.delta); }
        }
        let n = (state.length-state.partial.len()).min(self.size);
        if self.pending+n>32<<20 { return Err(no("RTMP pending data exceeds 32 MiB")); }
        let mut buf = [0;8192];
        let mut left = n;
        while left>0 {
            let len = left.min(buf.len());
            r.read_exact(&mut buf[..len]).map_err(input)?;
            state.partial.extend(&buf[..len]);
            left-=len;
            self.pending+=len;
        }
        self.received = self.received.wrapping_add((header+[11,7,3,0][fmt as usize]+4*usize::from(state.ext)+n) as u64);
        if state.partial.len()!=state.length { return Ok(None); }
        self.pending-=state.length;
        let event = Event { channel,kind:state.kind,timestamp:state.timestamp,stream:state.stream,payload:std::mem::take(&mut state.partial) };
        if matches!(event.kind,1|2) {
            if event.payload.len()!=4 || channel!=2 || event.stream!=0 { return Err(bad("invalid RTMP chunk control")); }
            let value = word(&event.payload);
            if event.kind==1 {
                if !(1..=0x7fffffff).contains(&value) { return Err(bad("invalid negotiated RTMP chunk size")); }
                self.size = value as usize;
            } else if let Some(old) = self.previous.get_mut(&value) {
                self.pending-=old.partial.len();
                old.partial = Vec::new();
            }
        }
        Ok(Some(event))
    }
}

fn text(s:&str) -> Value { Text(s.to_owned()) }
fn fields(p:&[(&str,Value)]) -> Value { Object(p.iter().map(|(k,v)| (k.to_string(),v.clone())).collect()) }
fn control(kind:u8,payload:Vec<u8>) -> Event { Event { kind,payload,stream:0,channel:2,timestamp:0 } }

#[derive(Clone,Copy,Debug,PartialEq)]
pub enum Phase { Initial,Connected,Created,Publishing,Playing,Paused,Ended }

pub struct Rtmp {
    reader:BufReader<TcpStream>,writer:TcpStream,rx:Chunks,tx:usize,
    window:u32,acked:u64,phase:Phase,app:String,name:String,stream:u32,server:bool,
}

impl Rtmp {
    pub fn phase(&self) -> Phase { self.phase }
    pub fn app(&self) -> &str { &self.app }
    pub fn name(&self) -> &str { &self.name }
    pub fn stream(&self) -> u32 { self.stream }

    fn start(mut socket:TcpStream,server:bool,nonce:&[u8;1528],clock:impl FnMut()->u32) -> R<Self> {
        if socket.local_addr().map_err(input)?.ip()!=Ipv4Addr::LOCALHOST || socket.peer_addr().map_err(input)?.ip()!=Ipv4Addr::LOCALHOST {
            return Err(no("RTMP endpoint must be on 127.0.0.1"));
        }
        socket.set_nodelay(true).map_err(input)?;
        socket.set_read_timeout(Some(Duration::from_secs(10))).map_err(input)?;
        socket.set_write_timeout(Some(Duration::from_secs(10))).map_err(output)?;
        super::handshake(&mut socket,!server,nonce,clock)?;
        Ok(Self { reader:BufReader::new(socket.try_clone().map_err(input)?),writer:socket,rx:Chunks::default(),
            tx:128,window:0,acked:0,phase:Phase::Initial,app:String::new(),name:String::new(),stream:0,server })
    }

    fn write(&mut self,event:&Event) -> R<()> { event.write(&mut self.writer,self.tx) }
    fn command(&mut self,stream:u32,cmd:&str,txn:f64,args:&[Value]) -> R<()> {
        let mut values = vec![text(cmd),Number(txn)];
        values.extend_from_slice(args);
        self.write(&Event { channel:3,kind:20,stream,timestamp:0,payload:encode_amf(&values)? })
    }
    fn status(&mut self,code:&str) -> R<()> {
        self.command(self.stream,"onStatus",0.,&[Null,fields(&[("level",text("status")),("code",text(code)),("description",text(code))])])
    }
    fn user(&mut self,id:u16,value:u32) -> R<()> {
        let mut p = id.to_be_bytes().to_vec();
        p.extend(value.to_be_bytes());
        self.write(&control(4,p))
    }
    pub fn set_chunk_size(&mut self,n:u32) -> R<()> {
        if !(1..=0x7fffffff).contains(&n) { return Err(bad("invalid RTMP chunk size")); }
        self.write(&control(1,n.to_be_bytes().to_vec()))?;
        self.tx = n as usize;
        Ok(())
    }
    fn negotiate(&mut self) -> R<()> {
        let window = 2_500_000u32.to_be_bytes();
        self.write(&control(5,window.to_vec()))?;
        let mut p = window.to_vec();
        p.push(2);
        self.write(&control(6,p))?;
        self.set_chunk_size(4096)
    }

    fn request(&mut self,cmd:&str,txn:f64,args:&[Value],id:u32) -> R<()> {
        let name = || args.get(1).and_then(Value::string).filter(|s| !s.is_empty() && s.len()<=4096)
            .ok_or_else(|| bad("RTMP stream name missing"));
        match cmd {
            "connect" if self.phase==Phase::Initial && id==0 => {
                self.app = args.first().and_then(|v| v.get("app")).and_then(Value::string)
                    .filter(|s| s.len()<=4096).ok_or_else(|| bad("missing RTMP application"))?.to_owned();
                self.negotiate()?;
                self.command(0,"_result",txn,&[
                    fields(&[("fmsVer",text("OMVA/1,0,0,0")),("capabilities",Number(31.))]),
                    fields(&[("level",text("status")),("code",text("NetConnection.Connect.Success")),
                        ("description",text("Connected")),("objectEncoding",Number(0.))])])?;
                self.phase = Phase::Connected;
            },
            "releaseStream"|"FCPublish"|"getStreamLength" if self.phase!=Phase::Initial => {
                self.command(0,"_result",txn,&[Null,Number(0.)])?;
            },
            "createStream" if self.phase==Phase::Connected => {
                self.stream = 1;
                self.command(0,"_result",txn,&[Null,Number(1.)])?;
                self.phase = Phase::Created;
            },
            "publish"|"play" if self.phase==Phase::Created && id==self.stream => {
                self.name = name()?.to_owned();
                self.user(0,id)?;
                if cmd=="publish" {
                    self.status("NetStream.Publish.Start")?;
                    self.phase = Phase::Publishing;
                } else {
                    self.status("NetStream.Play.Reset")?;
                    self.status("NetStream.Play.Start")?;
                    self.phase = Phase::Playing;
                }
            },
            "pause" if matches!(self.phase,Phase::Playing|Phase::Paused) => {
                let Some(Boolean(on)) = args.get(1) else { return Err(bad("expected RTMP pause flag")); };
                self.phase = if *on { Phase::Paused } else { Phase::Playing };
                self.status(if *on { "NetStream.Pause.Notify" } else { "NetStream.Unpause.Notify" })?;
            },
            "FCUnpublish"|"deleteStream"|"closeStream" => self.phase = Phase::Ended,
            "_result"|"onBWDone"|"receiveAudio"|"receiveVideo" => (),
            _ => {
                self.command(id,"_error",txn,&[Null,fields(&[("code",text("NetConnection.Call.Failed")),("level",text("error"))])])?;
            },
        }
        Ok(())
    }

    fn handle(&mut self,event:Event) -> R<Option<Event>> {
        let p = &event.payload;
        match event.kind {
            1|2 => (),
            3 if p.len()==4 => (),
            4 if p.len()>=2 => {
                match u16::from_be_bytes([p[0],p[1]]) {
                    6 if p.len()==6 => self.user(7,word(&p[2..]))?,
                    1 if !self.server && self.phase==Phase::Playing => self.phase = Phase::Ended,
                    6 => return Err(bad("invalid ping request")),
                    _ => (),
                }
            },
            5 if p.len()==4 && word(p)>0 => self.window = word(p),
            6 if p.len()==5 => {
                if self.window!=word(p) { self.write(&control(5,p[..4].to_vec()))?; }
            },
            20|17 => {
                let data = if event.kind==17 { p.strip_prefix(&[0]).ok_or_else(|| no("expected AMF0 command envelope"))? } else { p };
                let values = decode_amf(data)?;
                let [Text(cmd),Number(txn),args @ ..] = values.as_slice() else { return Err(bad("missing RTMP command or transaction")); };
                if !txn.is_finite() { return Err(bad("nonfinite RTMP transaction")); }
                if self.server { self.request(cmd,*txn,args,event.stream)?; }
                else {
                    let status = args.get(1).and_then(|v| v.get("code")).and_then(Value::string);
                    match cmd.as_str() {
                        "_error" => return Err(bad("RTMP peer rejected command")),
                        "_result" if *txn==1. && self.phase==Phase::Initial => {
                            self.phase = Phase::Connected;
                            self.command(0,"createStream",2.,&[Null])?;
                        },
                        "_result" if *txn==2. && self.phase==Phase::Connected => {
                            let Some(Number(n)) = args.get(1) else { return Err(bad("missing stream identifier")); };
                            if *n<1. || f64::from(*n as u32)!=*n { return Err(bad("invalid stream identifier")); }
                            self.stream = *n as u32;
                            self.phase = Phase::Created;
                        },
                        "onStatus" => match status {
                            Some("NetStream.Publish.Start") => self.phase = Phase::Publishing,
                            Some("NetStream.Play.Start") => self.phase = Phase::Playing,
                            Some("NetStream.Play.Stop"|"NetStream.Unpublish.Success"|"NetStream.Play.UnpublishNotify") => self.phase = Phase::Ended,
                            _ if args.get(1).and_then(|v| v.get("level")).and_then(Value::string)==Some("error") =>
                                return Err(bad("RTMP peer reported stream failure")),
                            _ => (),
                        },
                        _ => (),
                    }
                }
            },
            8|9|18|15|22 => {
                if event.stream!=self.stream || !self.receiving() { return Err(bad("media outside active RTMP stream")); }
                return Ok(Some(event));
            },
            _ => return Err(no("unknown RTMP event or bad control length")),
        }
        Ok(None)
    }

    fn step(&mut self) -> R<Option<Event>> {
        if self.reader.fill_buf().map_err(input)?.is_empty() {
            if !matches!(self.phase,Phase::Publishing|Phase::Playing|Phase::Paused) || self.rx.pending>0 {
                return Err(bad("premature RTMP EOF"));
            }
            self.phase = Phase::Ended;
            return Ok(None);
        }
        let event = self.rx.read(&mut self.reader)?;
        let total = self.rx.received();
        if self.window!=0 && total.wrapping_sub(self.acked)>=u64::from(self.window) {
            self.write(&control(3,(total as u32).to_be_bytes().to_vec()))?;
            self.acked = total;
        }
        if let Some(e) = event { self.handle(e) } else { Ok(None) }
    }
    fn wait(&mut self,goal:&[Phase]) -> R<()> {
        for _ in 0..4096 {
            if goal.contains(&self.phase) { return Ok(()); }
            if self.phase==Phase::Ended || self.step()?.is_some() { break; }
        }
        Err(bad("RTMP negotiation ended without expected response"))
    }
    pub fn accept(socket:TcpStream,nonce:&[u8;1528],clock:impl FnMut()->u32) -> R<Self> {
        let mut s = Self::start(socket,true,nonce,clock)?;
        s.wait(&[Phase::Playing,Phase::Publishing])?;
        Ok(s)
    }
    pub fn connect(socket:TcpStream,app:&str,name:&str,publish:bool,nonce:&[u8;1528],clock:impl FnMut()->u32) -> R<Self> {
        if name.is_empty() || name.len()>4096 || app.len()>4096 { return Err(bad("RTMP stream or application length")); }
        let url = format!("rtmp://{}/{app}",socket.peer_addr().map_err(input)?);
        let mut s = Self::start(socket,false,nonce,clock)?;
        s.app = app.to_owned();
        s.name = name.to_owned();
        s.command(0,"connect",1.,&[fields(&[("app",text(app)),("tcUrl",text(&url)),("type",text("nonprivate")),
            ("objectEncoding",Number(0.)),("capabilities",Number(15.)),("audioCodecs",Number(4071.)),("videoCodecs",Number(252.))])])?;
        s.wait(&[Phase::Created])?;
        s.set_chunk_size(4096)?;
        if publish {
            s.command(s.stream,"publish",3.,&[Null,text(name),text("live")])?;
            s.wait(&[Phase::Publishing])?;
        } else {
            s.command(s.stream,"play",3.,&[Null,text(name),Number(-2.)])?;
            s.wait(&[Phase::Playing])?;
        }
        Ok(s)
    }
    fn receiving(&self) -> bool {
        matches!((self.server,self.phase),(true,Phase::Publishing)|(false,Phase::Playing))
    }
    pub fn receive(&mut self) -> R<Option<Event>> {
        if !self.receiving() && self.phase!=Phase::Ended { return Err(bad("not an RTMP receiver")); }
        while self.phase!=Phase::Ended {
            if let Some(e) = self.step()? { return Ok(Some(e)); }
        }
        Ok(None)
    }
    /// Service acknowledgments, ping requests and stream control during playback.
    pub fn poll(&mut self) -> R<Phase> {
        if self.receiving() { return Err(bad("use receive for media input")); }
        for _ in 0..64 {
            if self.phase==Phase::Ended { break; }
            if self.reader.buffer().is_empty() {
                let socket = self.reader.get_ref();
                socket.set_nonblocking(true).map_err(input)?;
                let result = socket.peek(&mut [0]);
                socket.set_nonblocking(false).map_err(input)?;
                match result {
                    Err(e) if e.kind()==std::io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(input(e)),
                    Ok(_) => (),
                }
            }
            self.step()?;
        }
        Ok(self.phase)
    }
    pub fn send(&mut self,event:&Event) -> R<()> {
        if !matches!((self.server,self.phase),(false,Phase::Publishing)|(true,Phase::Playing)) ||
            !matches!(event.kind,8|9|15|18|22) || event.stream!=self.stream || event.channel<3 {
            return Err(bad("invalid outbound RTMP media event or phase"));
        }
        self.write(event)
    }
    pub fn finish(&mut self) -> R<()> {
        if self.phase==Phase::Ended { return Ok(()); }
        if self.server {
            match self.phase {
                Phase::Publishing => self.status("NetStream.Unpublish.Success")?,
                Phase::Playing|Phase::Paused => {
                    self.user(1,self.stream)?;
                    self.status("NetStream.Play.Stop")?;
                },
                _ => (),
            }
        } else {
            self.command(0,"deleteStream",4.,&[Null,Number(f64::from(self.stream))])?;
        }
        self.phase = Phase::Ended;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn interleaved_chunks_and_delta_wrap() {
        let mut state = Chunks::default();
        let mut bytes = Vec::new();
        control(1,3u32.to_be_bytes().to_vec()).write(&mut bytes,128).unwrap();
        let a = Event { channel:65599,stream:0x1020304,kind:9,timestamp:u32::MAX-1,payload:vec![21;4] };
        let b = Event { channel:319,stream:2,kind:8,timestamp:0xffffff,payload:vec![42;2] };
        let mut split = Vec::new();
        a.write(&mut split,3).unwrap();
        assert_eq!(split[..3],[1,255,255]);
        bytes.extend(&split[..21]);
        b.write(&mut bytes,3).unwrap();
        bytes.extend(&split[21..]);
        bytes.extend([0x41,255,255,0,0,2,0,0,1,9,7]);
        bytes.extend([0x81,255,255,0,0,3,8]);
        bytes.extend([0xc1,255,255,9]);
        let mut r = bytes.as_slice();
        assert_eq!(state.read(&mut r).unwrap().unwrap().kind,1);
        assert!(state.read(&mut r).unwrap().is_none());
        assert_eq!(state.read(&mut r).unwrap().unwrap(),b);
        assert_eq!(state.read(&mut r).unwrap().unwrap(),a);
        for (timestamp,payload) in [(0,7),(3,8),(6,9)] {
            let event = state.read(&mut r).unwrap().unwrap();
            assert_eq!((event.timestamp,event.payload),(timestamp,vec![payload]));
        }
        assert_eq!(state.received() as usize,bytes.len());
        assert!(r.is_empty());
    }

    #[test]
    fn both_netstream_directions() {
        for publish in [false,true] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST,0)).unwrap();
            let addr = listener.local_addr().unwrap();
            let e = Event { channel:8,stream:1,kind:9,timestamp:0x1000000,payload:vec![0x52;8193] };
            let expected = e.clone();
            let peer = std::thread::spawn(move || {
                let mut server = Rtmp::accept(listener.accept().unwrap().0,&[1;1528],|| 17).unwrap();
                assert_eq!(server.name(),"clip");
                assert_eq!(server.app(),"live");
                if publish {
                    assert_eq!(server.receive().unwrap().unwrap(),expected);
                    assert!(server.receive().unwrap().is_none());
                } else {
                    server.send(&expected).unwrap();
                    server.finish().unwrap();
                }
                assert_eq!(server.phase(),Phase::Ended);
            });
            let mut client = Rtmp::connect(TcpStream::connect(addr).unwrap(),"live","clip",publish,&[2;1528],|| 38).unwrap();
            if publish {
                client.send(&e).unwrap();
                client.finish().unwrap();
            } else {
                assert_eq!(client.receive().unwrap().unwrap(),e);
                assert!(client.receive().unwrap().is_none());
            }
            assert_eq!(client.phase(),Phase::Ended);
            peer.join().unwrap();
        }
    }

    #[test]
    fn amf_roundtrip_and_damage() {
        let list = vec![text("connect"),Number(1.),fields(&[("app",text("live")),("enabled",Boolean(true))]),
            Map(vec![("value".into(),Array(vec![Null,Undefined,Date(10.,0),Reference(0)]))]),
            Typed("sample".into(),Vec::new()),Xml("<x/>".into())];
        let raw = encode_amf(&list).unwrap();
        assert_eq!(raw[..10],*b"\x02\x00\x07connect");
        assert_eq!(decode_amf(&raw).unwrap(),list);
        assert!(decode_amf(&[10,255,255,255,255]).is_err());
        assert!(decode_amf(&[10,0,0,0,1].repeat(50)).is_err());
        let mut packet = Vec::new();
        Event { channel:3,stream:0,kind:20,timestamp:0xffffff,payload:raw.clone() }.write(&mut packet,128).unwrap();
        let mut seed = 19u32;
        for sample in [raw,packet] {
            for i in 0..2048 {
                let mut p = sample.clone();
                for _ in 0..=i%6 {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let pos = seed as usize%p.len();
                    p[pos]^=1+(seed>>25) as u8;
                }
                if i%5==0 { p.truncate(seed as usize%p.len()); }
                let _ = decode_amf(&p);
                let _ = Chunks::default().read(&mut &p[..]);
            }
        }
    }
}
