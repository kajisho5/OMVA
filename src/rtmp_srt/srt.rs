//! SRT live mode. Handshake version 5, caller and listener, timed
//! delivery, loss reports and sender retransmission queue.
use std::collections::{BTreeMap,VecDeque};
use std::io::ErrorKind;
use std::net::{UdpSocket,Ipv4Addr};
use std::time::{Duration,Instant};
use super::{bad,no,input,output,word,keys::Keys,Data,R};

const LOCAL:Ipv4Addr = Ipv4Addr::LOCALHOST;
const MASK:u32 = 0x7fffffff;
const WINDOW:u32 = 8192;
const MAX_MESSAGE:usize = 8<<20;

fn push(b:&mut Vec<u8>,x:u32) { b.extend(x.to_be_bytes()); }

fn ctrl(kind:u16,info:u32,time:u32,dest:u32,body:&[u32]) -> Vec<u8> {
    let mut packet = Vec::new();
    for n in [0x80000000|(u32::from(kind)<<16),info,time,dest] { push(&mut packet,n); }
    for &n in body { push(&mut packet,n); }
    packet
}

fn refused(e:&std::io::Error) -> bool {
    matches!(e.kind(),ErrorKind::ConnectionRefused|ErrorKind::ConnectionReset)
}

fn transmit(socket:&UdpSocket,data:&[u8]) -> R<()> {
    if socket.send(data).map_err(output)?!=data.len() { return Err(bad("short SRT send")); }
    Ok(())
}

/// Application-provided socket ID, random 31-bit initial sequence, and
/// listener cookie. Use fresh values for every connection.
pub struct Config {
    pub id:u32,pub sequence:u32,pub cookie:u32,pub latency_ms:u16,
    pub stream_id:String,pub password:Vec<u8>,pub key_bytes:usize,
}

impl Config {
    fn validate(&self) -> R<()> {
        if self.id==0 || self.sequence>MASK || self.cookie==0 || self.stream_id.len()>512 ||
            self.stream_id.contains('\0') || !(self.password.is_empty() && self.key_bytes==0 ||
            (10..=79).contains(&self.password.len()) && matches!(self.key_bytes,16|24|32)) {
            return Err(bad("invalid SRT ID, sequence, cookie, stream ID or key configuration"));
        }
        Ok(())
    }

    fn extensions(&self,reply:bool,latency:u32,km:&[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        for n in [if reply { 0x20003 } else { 0x10003 },0x10500,0x3f,latency] { push(&mut v,n); }
        if !reply && !self.stream_id.is_empty() {
            push(&mut v,0x50000|self.stream_id.len().div_ceil(4) as u32);
            for bytes in self.stream_id.as_bytes().chunks(4) {
                let mut block = [0;4];
                block[..bytes.len()].copy_from_slice(bytes);
                v.extend(block.into_iter().rev());
            }
        }
        if !km.is_empty() {
            push(&mut v,(if reply { 0x40000 } else { 0x30000 })|(km.len()/4) as u32);
            v.extend(km);
        }
        v
    }
    fn flags(&self,reply:bool) -> u32 {
        ((self.key_bytes as u32/8)<<16)|1|if self.key_bytes!=0 { 2 } else { 0 }|
            if !reply && !self.stream_id.is_empty() { 4 } else { 0 }
    }
}

struct Hello<'a> {
    time:u32,dest:u32,version:u32,flags:u32,isn:u32,mtu:u32,window:u32,stage:u32,id:u32,cookie:u32,more:&'a [u8],
}
impl<'a> Hello<'a> {
    fn read(p:&'a [u8]) -> R<Self> {
        if p.len()<64 || p.len()>1500 || !p.len().is_multiple_of(4) || word(p)!=0x80000000 {
            return Err(bad("invalid SRT handshake header"));
        }
        let x = |i:usize| word(&p[4*i..]);
        if x(6)>MASK || !(576..=1500).contains(&x(7)) || !(2..=1<<24).contains(&x(8)) || x(10)==0 {
            return Err(bad("invalid SRT peer parameters"));
        }
        Ok(Self { time:x(2),dest:x(3),version:x(4),flags:x(5),isn:x(6),mtu:x(7),window:x(8),
            stage:x(9),id:x(10),cookie:x(11),more:&p[64..] })
    }
    fn packet(&self) -> Vec<u8> {
        let mut p = ctrl(0,0,self.time,self.dest,&[self.version,self.flags,self.isn,self.mtu,self.window,
            self.stage,self.id,self.cookie,0x0100007f,0,0,0]);
        p.extend(self.more);
        p
    }
    fn parse_extensions(&self,config:&Config,reply:bool) -> R<(u32,String,&'a [u8])> {
        if self.version!=5 || self.stage!=u32::MAX || self.flags&1==0 || self.flags>>16!=config.key_bytes as u32/8 {
            return Err(bad("unexpected SRT version, phase or cipher"));
        }
        let mut latency = None;
        let mut stream = None;
        let mut material = None;
        let mut rest = self.more;
        while !rest.is_empty() {
            let h = word(rest);
            let len = (h&65535) as usize*4;
            let data = rest.get(4..4+len).ok_or_else(|| bad("truncated SRT handshake extension"))?;
            match h>>16 {
                code if code==1+u32::from(reply) && len==12 && latency.is_none() => {
                    let flags = word(&data[4..]);
                    if flags&0x40!=0 || flags&0x24!=0x24 { return Err(no("expected SRT live message mode")); }
                    let delay = word(&data[8..]);
                    let local = u32::from(config.latency_ms);
                    latency = Some((local.max(delay&65535)<<16)|local.max(delay>>16));
                },
                code if code==3+u32::from(reply) && material.is_none() => material = Some(data),
                5 if stream.is_none() && len<=512 => {
                    let b:Vec<_> = data.chunks_exact(4).flat_map(|part| part.iter().rev().copied()).collect();
                    let s = std::str::from_utf8(&b).map_err(|_| bad("invalid SRT stream ID"))?.trim_end_matches('\0');
                    if s.contains('\0') { return Err(bad("embedded zero in SRT stream ID")); }
                    stream = Some(s.to_owned());
                },
                // Congestion algorithm "live" in 32-bit little-endian words.
                6 if data.iter().rev().copied().eq(*b"live") => (),
                _ => return Err(no("unknown or duplicate SRT handshake extension")),
            }
            rest = &rest[4+len..];
        }
        if material.is_some()!=!config.password.is_empty() || (self.flags&2!=0)!=material.is_some() ||
            material.is_some_and(|km| km.get(15).copied()!=Some((config.key_bytes/4) as u8)) {
            return Err(bad("SRT encryption agreement mismatch"));
        }
        let delay = latency.ok_or_else(|| bad("missing SRT handshake extension"))?;
        Ok((delay,stream.unwrap_or_default(),material.unwrap_or_default()))
    }
}

fn elapsed(start:Instant) -> u64 { start.elapsed().as_micros() as u64 }

fn setup(sock:&UdpSocket,config:&Config) -> R<()> {
    config.validate()?;
    if sock.local_addr().map_err(input)?.ip()!=LOCAL { return Err(no("expected UDP socket on 127.0.0.1")); }
    sock.set_read_timeout(Some(Duration::from_millis(200))).map_err(input)?;
    sock.set_write_timeout(Some(Duration::from_secs(2))).map_err(output)
}

fn exchange(sock:&UdpSocket,request:&[u8],id:u32,stage:u32) -> R<Vec<u8>> {
    let mut buf = [0;1501];
    for _ in 0..20 {
        transmit(sock,request)?;
        match sock.recv(&mut buf) {
            Ok(n) => {
                let h = Hello::read(&buf[..n])?;
                if h.dest!=id { continue; }
                if h.stage==stage { return Ok(buf[..n].to_vec()); }
                if (1000..2000).contains(&h.stage) { return Err(bad("SRT connection rejected")); }
            },
            Err(e) if matches!(e.kind(),ErrorKind::WouldBlock|ErrorKind::TimedOut|ErrorKind::Interrupted) => (),
            Err(e) => return Err(input(e)),
        }
    }
    Err(bad("SRT handshake timed out"))
}

#[derive(Default,Clone,Debug)]
pub struct SrtStats {
    pub sent:u64,pub received:u64,pub retransmitted:u64,pub recovered:u64,pub missing:u64,
    pub duplicates:u64,pub delivered:u64,pub late:u64,pub rtt_us:u32,
}

struct Stored { seq:u32,at:u64,packet:Vec<u8> }
struct Received { flags:u32,time:u32,due:u64,payload:Vec<u8> }

pub struct Srt {
    socket:UdpSocket,start:Instant,offset:u32,local:u32,peer:u32,stream:String,delay:u32,
    window:usize,mtu:usize,seq:u32,message:u32,keys:Option<Keys>,incoming_keys:Option<Keys>,password:Vec<u8>,key_bytes:usize,reply:Vec<u8>,
    history:VecDeque<Stored>,queue:BTreeMap<u64,Received>,head:u64,ack:u64,partial:Option<(u32,Vec<u8>)>,
    last_io:u64,last_sent:u64,last_nak:u64,last_ack:u64,ack_number:u32,ack_time:u64,dirty:bool,
    stats:SrtStats,closed:bool,refusal:Option<std::io::Error>,
}

impl Srt {
    /// Listen for one live caller. Encrypted sessions require the
    /// configured key size and passphrase on both ends.
    pub fn listen(socket:UdpSocket,c:Config) -> R<Self> {
        setup(&socket,&c)?;
        socket.set_read_timeout(Some(Duration::from_secs(10))).map_err(input)?;
        let mut buf = [0;1501];
        let (n,addr) = socket.recv_from(&mut buf).map_err(input)?;
        if addr.ip()!=LOCAL { return Err(no("only loopback SRT callers are accepted")); }
        let hello = Hello::read(&buf[..n])?;
        if hello.version!=4 || hello.flags!=2 || hello.stage!=1 || hello.dest!=0 || hello.cookie!=0 {
            return Err(bad("invalid SRT induction request"));
        }
        let start = Instant::now();
        socket.connect(addr).map_err(input)?;
        socket.set_read_timeout(Some(Duration::from_millis(200))).map_err(input)?;
        let induction = Hello { time:0,dest:hello.id,version:5,flags:(c.key_bytes as u32/8)<<16|0x4a17,
            cookie:c.cookie,window:hello.window.min(WINDOW),more:&[],..hello }.packet();
        // FFmpeg 9.1 uses destination zero until the conclusion reply.
        let raw = exchange(&socket,&induction,0,u32::MAX)?;
        let request = Hello::read(&raw)?;
        if request.cookie!=c.cookie || request.id!=hello.id || request.isn!=hello.isn { return Err(bad("SRT conclusion does not match induction")); }
        let (delay,stream,km) = request.parse_extensions(&c,false)?;
        if !c.stream_id.is_empty() && stream!=c.stream_id { return Err(bad("wrong SRT stream ID")); }
        let keys = if km.is_empty() { None } else { Some(Keys::parse(&c.password,km)?) };
        let ext = c.extensions(true,delay,km);
        let reply = Hello { time:elapsed(start) as u32,dest:request.id,version:5,flags:c.flags(true),isn:hello.isn,
            mtu:hello.mtu.min(request.mtu),window:request.window.min(WINDOW),stage:u32::MAX,id:c.id,cookie:c.cookie,more:&ext }.packet();
        transmit(&socket,&reply)?;
        let mut s = Self::open(socket,c,&request,delay,start,keys);
        s.stream = stream;
        s.reply = reply;
        Ok(s)
    }

    /// The UDP socket must already be connected to the local listener.
    /// For encryption supply a fresh random 16-byte salt and a fresh
    /// stream key with exactly config.key_bytes bytes, from a trusted RNG.
    pub fn connect(socket:UdpSocket,c:Config,material:Option<([u8;16],&[u8])>) -> R<Self> {
        setup(&socket,&c)?;
        if socket.peer_addr().map_err(input)?.ip()!=LOCAL { return Err(no("SRT listener must be on 127.0.0.1")); }
        let km = match material {
            Some((salt,key)) if key.len()==c.key_bytes => Keys::request(&c.password,salt,key,1)?,
            None if c.key_bytes==0 => Vec::new(),
            _ => return Err(bad("missing or mismatched SRT caller key")),
        };
        let keys = if km.is_empty() { None } else { Some(Keys::parse(&c.password,&km)?) };
        let start = Instant::now();
        let request = Hello { time:0,dest:0,version:4,flags:2,isn:c.sequence,mtu:1500,window:WINDOW,
            stage:1,id:c.id,cookie:0,more:&[] };
        let raw = exchange(&socket,&request.packet(),c.id,1)?;
        let induction = Hello::read(&raw)?;
        if induction.flags&65535!=0x4a17 || induction.version!=5 { return Err(bad("invalid SRT induction response")); }
        let ext = c.extensions(false,u32::from(c.latency_ms)*65537,&km);
        let conclusion = Hello { time:elapsed(start) as u32,flags:c.flags(false),version:5,stage:u32::MAX,
            cookie:induction.cookie,more:&ext,..request };
        let raw = exchange(&socket,&conclusion.packet(),c.id,u32::MAX)?;
        let h = Hello::read(&raw)?;
        let (delay,_,echo) = h.parse_extensions(&c,true)?;
        if echo!=km || h.isn!=c.sequence { return Err(bad("SRT confirmation mismatch")); }
        Ok(Self::open(socket,c,&h,delay,start,keys))
    }

    fn open(socket:UdpSocket,c:Config,h:&Hello<'_>,delay:u32,start:Instant,keys:Option<Keys>) -> Self {
        Self { socket,start,offset:h.time.wrapping_sub(elapsed(start) as u32),local:c.id,peer:h.id,
            stream:c.stream_id,delay:delay>>16,window:h.window.min(WINDOW) as usize,mtu:(h.mtu as usize-44).min(1316),
            seq:h.isn,message:1,keys,incoming_keys:None,password:c.password,key_bytes:c.key_bytes,reply:Vec::new(),history:VecDeque::new(),
            queue:BTreeMap::new(),head:u64::from(h.isn),ack:u64::from(h.isn),partial:None,
            last_io:0,last_sent:0,last_nak:0,last_ack:0,ack_number:0,ack_time:0,dirty:false,
            stats:SrtStats { rtt_us:100000,..SrtStats::default() },closed:false,refusal:None }
    }
    pub fn latency_ms(&self) -> u32 { self.delay }
    pub fn stream_id(&self) -> &str { &self.stream }
    pub fn stats(&self) -> &SrtStats { &self.stats }
    pub fn outstanding(&self) -> usize { self.history.len() }
    pub fn closed(&self) -> bool { self.closed }

    fn control(&mut self,kind:u16,info:u32,values:&[u32]) -> R<()> {
        let now = elapsed(self.start);
        if self.refusal.is_some() {
            if kind==5 { return self.drain_on_refusal(); }
            return Ok(());
        }
        let p = ctrl(kind,info,now as u32,self.peer,values);
        match self.socket.send(&p) {
            Err(e) if kind!=5 && refused(&e) => self.refusal = Some(e),
            Err(e) => return Err(output(e)),
            Ok(n) if n!=p.len() => return Err(bad("short SRT control send")),
            Ok(_) => (),
        }
        self.last_sent = now;
        Ok(())
    }
    fn ack(&mut self,now:u64,light:bool) -> R<()> {
        let seq = self.ack as u32&MASK;
        if light { return self.control(2,0,&[seq]); }
        self.ack_number = self.ack_number.wrapping_add(1).max(1);
        let free = self.window.saturating_sub(self.queue.len()).max(2) as u32;
        let pps = (u128::from(self.stats.received)*1_000_000/u128::from(now.max(1))).min(u32::MAX as u128) as u32;
        let rtt = self.stats.rtt_us;
        self.control(2,self.ack_number,&[seq,rtt,rtt/2,free,pps,pps.max(1000),pps.saturating_mul(self.mtu as u32)])?;
        self.last_ack = now;
        self.ack_time = now;
        self.dirty = false;
        Ok(())
    }
    fn advance(&mut self) {
        self.ack = self.ack.max(self.head);
        while self.queue.contains_key(&self.ack) { self.ack+=1; }
    }
    fn timers(&mut self,now:u64) -> R<()> {
        if self.closed { return Ok(()); }
        if now.saturating_sub(self.last_io)>10_000_000 { return Err(bad("SRT peer idle timeout")); }
        if self.dirty && now.saturating_sub(self.last_ack)>=10000 { self.ack(now,false)?; }
        if now.saturating_sub(self.last_nak)>=u64::from(self.stats.rtt_us.clamp(10000,30000)) {
            if let Some((&next,_)) = self.queue.range(self.ack..).next() {
                if next>self.ack {
                    let start = self.ack as u32&MASK;
                    if next==self.ack+1 { self.control(3,0,&[start])?; }
                    else { self.control(3,0,&[start|0x80000000,(next-1) as u32&MASK])?; }
                    self.last_nak = now;
                }
            }
        }
        if now.saturating_sub(self.last_sent)>=1_000_000 { self.control(1,0,&[0])?; }
        Ok(())
    }
    fn retransmit(&mut self,values:&[u8],now:u64) -> R<()> {
        let ranges = loss_list(values,self.window)?;
        let mut sent = 0;
        let Some(first) = self.history.front().map(|s| s.seq) else { return Ok(()); };
        for (start,count) in ranges {
            for n in 0..count {
                let seq = start.wrapping_add(n)&MASK;
                let index = (seq.wrapping_sub(first)&MASK) as usize;
                if let Some(item) = self.history.get(index) {
                    if item.seq!=seq || now.saturating_sub(item.at)>u64::from(self.delay)*1000+1_000_000 { continue; }
                    let mut copy = item.packet.clone();
                    copy[4]|=4;
                    transmit(&self.socket,&copy)?;
                    self.stats.retransmitted+=1;
                    sent+=1;
                    if sent==256 { return Ok(()); }
                }
            }
        }
        Ok(())
    }

    fn incoming(&mut self,p:&[u8],now:u64) -> R<()> {
        if p.len()<16 || p.len()>1500 { return Err(bad("SRT packet size")); }
        let a = word(p);
        let flags = word(&p[4..]);
        let time = word(&p[8..]);
        let dest = word(&p[12..]);
        if a==0x80000000 && dest==0 && !self.reply.is_empty() {
            let h = Hello::read(p)?;
            if h.id==self.peer && h.stage==u32::MAX && h.cookie==word(&self.reply[44..]) {
                transmit(&self.socket,&self.reply)?;
            }
            return Ok(());
        }
        if dest!=self.local { return Err(bad("SRT destination mismatch")); }
        self.last_io = now;
        let body = &p[16..];
        if a>MASK {
            if !body.len().is_multiple_of(4) { return Err(bad("non-word SRT control payload")); }
            match a {
                0x80000000 => { Hello::read(p)?; },
                0x80010000|0x80040000 => (),
                0x80020000 if body.len()>=4 => {
                    let next = word(body);
                    if next>MASK || next.wrapping_sub(self.seq)&MASK<1<<30 && next!=self.seq {
                        return Err(bad("SRT ACK beyond sent data"));
                    }
                    while self.history.front().is_some_and(|s| {
                        let distance = next.wrapping_sub(s.seq)&MASK;
                        distance!=0 && distance<1<<30
                    }) { self.history.pop_front(); }
                    if flags!=0 { self.control(6,flags,&[0])?; }
                },
                0x80030000 => self.retransmit(body,now)?,
                0x80050000 if body.is_empty() || body==[0;4] => self.closed = true,
                0x80060000 => {
                    if flags==self.ack_number && self.ack_time!=0 {
                        let sample = now.saturating_sub(self.ack_time).min(10_000_000) as u32;
                        self.stats.rtt_us = (7*self.stats.rtt_us+sample)/8;
                        self.ack_time = 0;
                    }
                },
                0x80070000 if body.len()==8 => {
                    let last = word(&body[4..]);
                    let distance = last.wrapping_sub(self.head as u32)&MASK;
                    if distance<self.window as u32 {
                        self.head+=u64::from(distance)+1;
                        self.queue = self.queue.split_off(&self.head);
                        self.partial = None;
                        self.advance();
                        self.dirty = true;
                    }
                },
                0xffff0003 if self.keys.is_some() => {
                    if body.get(15).copied()!=Some((self.key_bytes/4) as u8) { return Err(bad("SRT key size changed")); }
                    let next = Keys::parse(&self.password,body)?;
                    // An independent peer transmit key never replaces our send key.
                    self.incoming_keys = Some(next);
                    let mut response = ctrl(0x7fff,0,now as u32,self.peer,&[]);
                    response[3] = 4;
                    response.extend(body);
                    transmit(&self.socket,&response)?;
                },
                _ => return Err(no("unrecognized SRT control packet")),
            }
            return Ok(());
        }
        if body.is_empty() || body.len()>self.mtu { return Err(bad("invalid SRT data payload length")); }
        let gap = a.wrapping_sub(self.head as u32)&MASK;
        self.dirty = true;
        if gap>=1<<30 { self.stats.late+=1; return Ok(()); }
        if gap>=self.window as u32 { return Err(bad("packet exceeds SRT receive window")); }
        let index = self.head+u64::from(gap);
        if self.queue.contains_key(&index) { self.stats.duplicates+=1; return Ok(()); }
        let encryption = (flags>>27)&3;
        let mut payload = body.to_vec();
        if let Some(keys) = self.incoming_keys.as_ref().or(self.keys.as_ref()) {
            if self.stats.sent!=0 { return Err(bad("one media direction per SRT encryption context")); }
            keys.apply(encryption,a,&mut payload)?;
        } else if encryption!=0 { return Err(bad("SRT data encrypted without negotiation")); }
        let relative = time.wrapping_sub((now as u32).wrapping_add(self.offset)) as i32;
        if relative.unsigned_abs()>30_000_000 { return Err(bad("SRT timestamp too far from session clock")); }
        let due = now.saturating_add_signed(i64::from(relative)).saturating_add(u64::from(self.delay)*1000);
        self.queue.insert(index,Received { flags,time,due,payload });
        self.stats.received+=1;
        if flags&0x4000000!=0 { self.stats.recovered+=1; }
        self.advance();
        if self.stats.received.is_multiple_of(64) { self.ack(now,true)?; }
        Ok(())
    }

    fn pop(&mut self,now:u64) -> R<Option<Data>> {
        while let Some((&index,p)) = self.queue.first_key_value() {
            if p.due>now { break; }
            if index>self.head {
                self.stats.missing+=index-self.head;
                self.partial = None;
                self.dirty = true;
            }
            self.head = index+1;
            let (_,p) = self.queue.pop_first().unwrap();
            self.advance();
            let number = p.flags&0x3ffffff;
            if p.flags>>31!=0 { self.partial = Some((number,Vec::new())); }
            let Some((id,data)) = &mut self.partial else { continue; };
            if *id!=number || data.len()+p.payload.len()>MAX_MESSAGE { return Err(bad("inconsistent SRT message fragments")); }
            data.extend(p.payload);
            if p.flags&0x40000000!=0 {
                let (_,payload) = self.partial.take().unwrap();
                self.stats.delivered+=1;
                return Ok(Some(Data { sequence:index as u32&MASK,message:number,timestamp:p.time,destination:self.local,
                    retransmitted:p.flags&0x4000000!=0,ordered:p.flags&0x20000000!=0,payload }));
            }
        }
        Ok(None)
    }
    // A delayed ICMP error from a control send can precede datagrams
    // already waiting in the kernel. Require an explicit peer shutdown.
    fn drain_on_refusal(&mut self) -> R<()> {
        self.socket.set_nonblocking(true).map_err(input)?;
        let result = (|| {
            let mut buf = [0;1501];
            for _ in 0..=self.window {
                match self.socket.recv(&mut buf) {
                    Ok(n) => self.incoming(&buf[..n],elapsed(self.start))?,
                    Err(e) if e.kind()==ErrorKind::WouldBlock => break,
                    Err(e) if refused(&e) || e.kind()==ErrorKind::Interrupted => continue,
                    Err(e) => return Err(input(e)),
                }
                if self.closed { return Ok(()); }
            }
            Err(input(self.refusal.take().unwrap()))
        })();
        self.socket.set_nonblocking(false).map_err(input)?;
        result
    }
    fn step(&mut self,wait:Duration) -> R<()> {
        self.timers(elapsed(self.start))?;
        if self.closed {
            if !wait.is_zero() { std::thread::sleep(wait); }
            return Ok(());
        }
        if self.refusal.is_some() { return self.drain_on_refusal(); }
        if wait.is_zero() { self.socket.set_nonblocking(true).map_err(input)?; }
        else { self.socket.set_read_timeout(Some(wait)).map_err(input)?; }
        let mut buf = [0;1501];
        let result = self.socket.recv(&mut buf);
        if wait.is_zero() { self.socket.set_nonblocking(false).map_err(input)?; }
        match result {
            Ok(n) => self.incoming(&buf[..n],elapsed(self.start)),
            Err(e) if refused(&e) => {
                self.refusal = Some(e);
                self.drain_on_refusal()
            },
            Err(e) if matches!(e.kind(),ErrorKind::WouldBlock|ErrorKind::TimedOut|ErrorKind::Interrupted) => Ok(()),
            Err(e) => Err(input(e)),
        }
    }
    /// Process ACKs, keepalives and retransmissions while pacing a sender.
    pub fn poll(&mut self,wait:Duration) -> R<()> {
        self.step(wait.min(Duration::from_millis(5)))
    }
    pub fn receive(&mut self) -> R<Option<Data>> {
        loop {
            let now = elapsed(self.start);
            if let Some(p) = self.pop(now)? { return Ok(Some(p)); }
            if self.closed && self.queue.is_empty() { return Ok(None); }
            let delay = self.queue.first_key_value().map_or(5000,|(_,p)| p.due.saturating_sub(now).clamp(1,5000));
            self.step(Duration::from_micros(delay))?;
        }
    }
    pub fn send(&mut self,payload:&[u8]) -> R<()> {
        if payload.is_empty() || payload.len()>MAX_MESSAGE || self.closed { return Err(bad("closed SRT session or invalid message length")); }
        let count = payload.len().div_ceil(self.mtu);
        if self.keys.is_some() && (self.stats.received!=0 || self.stats.sent+count as u64>1<<31) {
            return Err(bad("SRT encryption needs a fresh session key"));
        }
        let timestamp = elapsed(self.start) as u32;
        for (i,part) in payload.chunks(self.mtu).enumerate() {
            self.step(Duration::ZERO)?;
            while self.history.len()>=self.window {
                if self.closed { return Err(bad("SRT peer closed")); }
                let oldest = self.history[0].at;
                if elapsed(self.start).saturating_sub(oldest)>1_000_000+u64::from(self.delay)*1000 {
                    return Err(bad("SRT send window stalled"));
                }
                self.step(Duration::from_millis(2))?;
            }
            if self.closed { return Err(bad("SRT peer closed")); }
            let key = self.keys.as_ref().map_or(0,|k| k.flag);
            let flags = (u32::from(i==0)<<31)|(u32::from(i+1==count)<<30)|(1<<29)|(key<<27)|self.message;
            let mut p = Vec::new();
            for n in [self.seq,flags,timestamp,self.peer] { push(&mut p,n); }
            p.extend(part);
            if let Some(keys) = &self.keys { keys.apply(key,self.seq,&mut p[16..])?; }
            transmit(&self.socket,&p)?;
            self.last_sent = elapsed(self.start);
            self.history.push_back(Stored { seq:self.seq,at:self.last_sent,packet:p });
            self.seq = self.seq.wrapping_add(1)&MASK;
            self.stats.sent+=1;
        }
        self.message = (self.message+1)&0x3ffffff;
        Ok(())
    }
    pub fn finish(&mut self) -> R<()> {
        let stop = elapsed(self.start)+u64::from(self.delay)*1000+1_000_000;
        while !self.closed && !self.history.is_empty() && elapsed(self.start)<stop {
            self.step(Duration::from_millis(2))?;
        }
        if !self.closed {
            self.control(5,0,&[0])?;
            self.closed = true;
        }
        if !self.history.is_empty() { return Err(bad("unacknowledged SRT data at shutdown")); }
        Ok(())
    }
}

fn loss_list(data:&[u8],limit:usize) -> R<Vec<(u32,u32)>> {
    if data.is_empty() || !data.len().is_multiple_of(4) { return Err(bad("empty or truncated SRT loss list")); }
    let mut rest = data.chunks_exact(4);
    let mut count = 0usize;
    let mut result = Vec::new();
    while let Some(p) = rest.next() {
        let a = word(p);
        let seq = a&MASK;
        let len = if a>MASK {
            let last = word(rest.next().ok_or_else(|| bad("missing SRT range end"))?);
            if last>MASK { return Err(bad("invalid SRT loss range end")); }
            (last.wrapping_sub(seq)&MASK)+1
        } else { 1 };
        if len as usize>limit-count { return Err(bad("SRT loss list exceeds window")); }
        count+=len as usize;
        result.push((seq,len));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(encrypted:bool,latency:u16) -> (Srt,Srt) {
        let a = UdpSocket::bind((LOCAL,0)).unwrap();
        let b = UdpSocket::bind((LOCAL,0)).unwrap();
        b.connect(a.local_addr().unwrap()).unwrap();
        let config = move |id| Config { id,sequence:MASK,cookie:0x12345678,latency_ms:latency,
            stream_id:"test".into(),password:if encrypted { vec![42;20] } else { Vec::new() },
            key_bytes:if encrypted { 24 } else { 0 } };
        let listener = std::thread::spawn(move || Srt::listen(a,config(60)));
        let mut caller = config(61);
        caller.latency_ms = 20;
        let material = encrypted.then_some(([8;16],&[7;24][..]));
        let client = Srt::connect(b,caller,material).unwrap();
        (client,listener.join().unwrap().unwrap())
    }

    #[test]
    fn encrypted_wrap_and_retransmission() {
        let (mut tx,mut rx) = pair(true,300);
        assert_eq!((tx.latency_ms(),rx.latency_ms()),(300,300));
        let payload = vec![0x42;3000];
        tx.send(&payload).unwrap();
        // Drop only the first fragment after it reaches the socket. Deliver
        // the others and let the receiver request the gap across wrap.
        let mut bytes = [0;1500];
        // The caller can repeat its conclusion while the listener is
        // deriving the key. Complete that exchange before dropping data.
        let mut n = rx.socket.recv(&mut bytes).unwrap();
        for _ in 0..20 {
            if word(&bytes)!=0x80000000 { break; }
            let h = Hello::read(&bytes[..n]).unwrap();
            assert_eq!((h.id,h.stage,h.dest),(rx.peer,u32::MAX,0));
            rx.incoming(&bytes[..n],elapsed(rx.start)).unwrap();
            n = rx.socket.recv(&mut bytes).unwrap();
        }
        assert_eq!(word(&bytes),MASK);
        assert_eq!(word(&bytes[4..])>>27&3,1);
        assert_ne!(&bytes[16..n],&payload[..n-16]);
        for _ in 0..2 { rx.poll(Duration::from_millis(5)).unwrap(); }
        assert_eq!(rx.stats().received,2);
        rx.timers(elapsed(rx.start)+40000).unwrap();
        for _ in 0..10 {
            tx.poll(Duration::from_millis(5)).unwrap();
            if tx.stats().retransmitted!=0 { break; }
        }
        assert_eq!(tx.stats().retransmitted,1);
        for _ in 0..5 {
            rx.poll(Duration::from_millis(5)).unwrap();
            if rx.stats().recovered!=0 { break; }
        }
        assert_eq!(rx.stats().recovered,1);
        assert!(rx.pop(0).unwrap().is_none());
        let data = rx.pop(u64::MAX).unwrap().unwrap();
        assert_eq!(data.payload,payload);
        assert_eq!(data.sequence,1);
        assert_eq!(rx.stats().missing,0);
    }

    #[test]
    fn shutdown_queued_before_late_ack() {
        let (mut tx,mut rx) = pair(false,10);
        tx.send(&[9]).unwrap();
        tx.control(5,0,&[0]).unwrap();
        drop(tx);
        // The final ACK can race the peer closing its socket. A connected
        // UDP socket can report the ICMP error before the queued SHUTDOWN.
        rx.control(2,0,&[0]).unwrap();
        assert_eq!(rx.receive().unwrap().unwrap().payload,[9]);
        assert!(rx.receive().unwrap().is_none());
        assert!(rx.closed());
    }

    #[test]
    fn refusal_alone_is_not_shutdown() {
        let (_tx,mut rx) = pair(false,10);
        rx.refusal = Some(ErrorKind::ConnectionRefused.into());
        assert!(rx.receive().is_err());
        assert!(!rx.closed());
    }

    #[test]
    fn loss_expiry_and_control_limits() {
        let (mut tx,mut rx) = pair(false,10);
        tx.send(&[1]).unwrap();
        tx.send(&[2]).unwrap();
        rx.socket.recv(&mut [0;1500]).unwrap();
        rx.poll(Duration::from_millis(5)).unwrap();
        let data = rx.pop(u64::MAX).unwrap().unwrap();
        assert_eq!(data.payload,[2]);
        assert_eq!(rx.stats().missing,1);
        assert!(loss_list(&[255;4],WINDOW as usize).is_err());
        assert!(loss_list(&[128,0,0,0,127,255,255,255],WINDOW as usize).is_err());
        assert_eq!(loss_list(&[255,255,255,255,0,0,0,1],4).unwrap(),[(MASK,3)]);
    }

    #[test]
    fn require_negotiated_key_length() {
        let c = Config { id:2,sequence:1,cookie:3,latency_ms:100,stream_id:String::new(),password:vec![42;20],key_bytes:32 };
        for n in [0,16,24] {
            let km = if n==0 { Vec::new() } else { Keys::request(&c.password,[5;16],&vec![8;n],1).unwrap() };
            let mut ext = c.extensions(false,100*65537,&km);
            if n==0 { push(&mut ext,0x30000); }
            let h = Hello { time:22,dest:0,version:5,flags:c.flags(false),isn:c.sequence,mtu:1500,window:WINDOW,
                stage:u32::MAX,id:c.id,cookie:c.cookie,more:&ext };
            assert!(h.parse_extensions(&c,false).is_err());
        }
    }

    #[test]
    fn damaged_handshakes() {
        let c = Config { id:1,sequence:44,cookie:2,latency_ms:120,stream_id:"clip".into(),password:Vec::new(),key_bytes:0 };
        let ext = c.extensions(false,120*65537,&[]);
        let message = Hello { time:22,dest:0,version:5,flags:c.flags(false),isn:c.sequence,mtu:1500,window:WINDOW,
            stage:u32::MAX,id:c.id,cookie:c.cookie,more:&ext }.packet();
        assert_eq!(Hello::read(&message).unwrap().parse_extensions(&c,false).unwrap().1,"clip");
        let mut seed = 17u32;
        for i in 0..4096 {
            let mut p = message.clone();
            for _ in 0..=i%5 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let pos = seed as usize%p.len();
                p[pos]^=1+(seed>>25) as u8;
            }
            if i%5==0 { p.truncate(seed as usize%p.len()); }
            if let Ok(h) = Hello::read(&p) { let _ = h.parse_extensions(&c,false); }
            let _ = loss_list(&p,8192);
            let _ = super::super::Packet::decode(&p);
        }
    }
}
