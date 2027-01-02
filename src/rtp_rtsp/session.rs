//! RTSP playback and recording over a caller-accepted loopback connection.
use super::{Auth,Track,tracks,describe,Message,Frame,parse_frame,Rtp,Receiver,Stats,Unit,Feedback,sender_report,Media,bad,no,R};
use std::io::{Read,Write,ErrorKind};
use std::net::{Ipv4Addr,TcpStream,UdpSocket};
use std::time::Duration;

const LOCAL:Ipv4Addr = Ipv4Addr::LOCALHOST;
const PUBLIC:&str = "Public: OPTIONS, DESCRIBE, ANNOUNCE, SETUP, PLAY, PAUSE, RECORD, TEARDOWN, GET_PARAMETER\r\n";

fn io(e:std::io::Error) -> crate::PErr { bad(&format!("loopback RTSP transport failed ({e})")) }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum State { Waiting,Ready,Playing,Recording,Closed }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Transport { Tcp(u8,u8),Udp(u16,u16) }

fn pair(s:&str) -> R<(u16,u16)> {
    let (first,last) = s.split_once('-').ok_or_else(|| bad("missing RTP/RTCP pair"))?;
    let n = |s:&str| s.parse::<u16>().map_err(|_| bad("invalid transport number"));
    let (a,b) = (n(first)?,n(last)?);
    if a==b { return Err(bad("overlapping RTP and RTCP")); }
    Ok((a,b))
}
impl Transport {
    pub fn parse(header:&str) -> R<Self> {
        if header.len()>4096 { return Err(bad("transport header too long")); }
        for option in header.split(',') {
            let mut parts = option.trim().split(';');
            let name = parts.next().unwrap_or("").to_ascii_lowercase();
            let tcp = name=="rtp/avp/tcp";
            if !tcp && name!="rtp/avp/udp" && name!="rtp/avp" { continue; }
            let mut selected = None;
            for p in parts {
                let p = p.trim().to_ascii_lowercase();
                if p=="multicast" || p.starts_with("destination=") { return Err(no("only unicast to local peer")); }
                if let Some(s) = p.strip_prefix(if tcp { "interleaved=" } else { "client_port=" }) {
                    if selected.replace(pair(s)?).is_some() { return Err(bad("duplicate transport pair")); }
                }
            }
            if let Some((a,b)) = selected {
                if tcp && a<=255 && b<=255 { return Ok(Self::Tcp(a as u8,b as u8)); }
                if !tcp && a>=1024 && b>=1024 { return Ok(Self::Udp(a,b)); }
            }
        }
        Err(no("need unicast client ports or interleaved channels"))
    }
    fn overlap(self,other:Self) -> bool {
        match (self,other) {
            (Self::Tcp(a,b),Self::Tcp(c,d)) => [a,b].iter().any(|&p| p==c || p==d),
            (Self::Udp(a,b),Self::Udp(c,d)) => [a,b].iter().any(|&p| p==c || p==d),
            _ => false,
        }
    }
}

fn sockets() -> R<[UdpSocket;2]> {
    for _ in 0..64 {
        let rtp = UdpSocket::bind((LOCAL,0)).map_err(io)?;
        let port = rtp.local_addr().map_err(io)?.port();
        if port%2==0 {
            if let Ok(rtcp) = UdpSocket::bind((LOCAL,port+1)) { return Ok([rtp,rtcp]); }
        }
    }
    Err(bad("could not allocate loopback UDP port pair"))
}

struct Channel {
    transport:Transport,udp:Option<[UdpSocket;2]>,rx:Receiver,
    seq:u16,source:u32,packets:u32,octets:u32,origin:Option<u32>,first_sr:Option<(u64,u32)>,report_us:Option<u64>,
    feedback:Option<Feedback>,
}

fn interleave(socket:&mut TcpStream,channel:u8,packet:&[u8]) -> R<()> {
    if packet.len()>65535 { return Err(bad("interleaved packet too large")); }
    let mut buf = vec![b'$',channel];
    buf.extend((packet.len() as u16).to_be_bytes());
    buf.extend(packet);
    socket.write_all(&buf).map_err(io)
}

impl Channel {
    fn write(&self,socket:&mut TcpStream,control:bool,packet:&[u8]) -> R<()> {
        match (self.transport,&self.udp) {
            (Transport::Tcp(a,b),_) => interleave(socket,if control { b } else { a },packet),
            (Transport::Udp(..),Some(pair)) => {
                let len = pair[usize::from(control)].send(packet).map_err(io)?;
                if len!=packet.len() { return Err(bad("short UDP send")); }
                Ok(())
            },
            _ => Err(bad("missing UDP transport")),
        }
    }
    fn accept(&mut self,control:bool,packet:&[u8],now:u64,recording:bool) -> R<Vec<Unit>> {
        if control {
            for event in self.rx.feedback(packet,now)? {
                if let Feedback::Sender { ntp,timestamp,.. } = event { self.first_sr.get_or_insert((ntp,timestamp)); }
                self.feedback = Some(event);
            }
        } else if recording { return self.rx.push(packet,now); }
        Ok(Vec::new())
    }
}

/// Drive poll on the application clock. Playback uses send for each NAL,
/// AAC access unit, Opus packet or group of MPEG transport packets.
pub struct Session {
    socket:TcpStream,buffer:Vec<u8>,id:String,seed:u64,auth:Option<Auth>,
    state:State,ingest:bool,tracks:Vec<Track>,channels:Vec<Option<Channel>>,
    base:String,announced:bool,mtu:usize,
    bases:[Option<u32>;16],epoch:Option<u64>,paused:Option<u64>,
}

impl Session {
    /// Empty tracks accept ANNOUNCE/RECORD. Nonempty tracks serve
    /// DESCRIBE/PLAY. Supply an unpredictable, non-reused session ID.
    pub fn new(socket:TcpStream,tracks:Vec<Track>,auth:Option<Auth>,id:u64) -> R<Self> {
        if socket.peer_addr().map_err(io)?.ip()!=LOCAL || socket.local_addr().map_err(io)?.ip()!=LOCAL {
            return Err(no("session is restricted to 127.0.0.1"));
        }
        socket.set_nodelay(true).map_err(io)?;
        socket.set_read_timeout(Some(Duration::from_millis(1))).map_err(io)?;
        socket.set_write_timeout(Some(Duration::from_secs(5))).map_err(io)?;
        let ingest = tracks.is_empty();
        if !ingest { describe(&tracks)?; }
        let channels = (0..tracks.len()).map(|_| None).collect();
        Ok(Self { socket,buffer:Vec::new(),id:format!("{id:016x}"),seed:id,auth,state:State::Waiting,
            ingest,tracks,channels,base:String::new(),announced:false,mtu:1200,bases:[None;16],epoch:None,paused:None })
    }
    pub fn state(&self) -> State { self.state }
    pub fn tracks(&self) -> &[Track] { &self.tracks }
    pub fn transport(&self,index:usize) -> Option<Transport> {
        self.channels.get(index)?.as_ref().map(|c| c.transport)
    }
    /// Counts as transmitted in an RTCP sender report, modulo 2^32.
    pub fn sent(&self,index:usize) -> Option<(u32,u32)> {
        let c = self.channels.get(index)?.as_ref()?;
        Some((c.packets,c.octets))
    }
    pub fn stats(&self,index:usize) -> Option<&Stats> { Some(self.channels.get(index)?.as_ref()?.rx.stats()) }
    pub fn feedback(&self,index:usize) -> Option<&Feedback> { self.channels.get(index)?.as_ref()?.feedback.as_ref() }
    pub fn first_sender_clock(&self,index:usize) -> Option<(u64,u32)> {
        self.channels.get(index)?.as_ref()?.first_sr
    }
    /// RTP timestamp at the common start of playback, one per clock.
    pub fn set_origin(&mut self,index:usize,timestamp:u32) -> R<()> {
        if self.ingest || self.state!=State::Waiting || index>=self.tracks.len() {
            return Err(bad("set playback origins before SETUP"));
        }
        self.bases[index] = Some(timestamp);
        Ok(())
    }
    pub fn set_mtu(&mut self,bytes:usize) -> R<()> {
        if !(17..=65507).contains(&bytes) { return Err(bad("MTU outside 17..65507")); }
        self.mtu = bytes;
        Ok(())
    }
    fn reply(&mut self,seq:u32,code:&str,headers:&str,body:&str) -> R<()> {
        let mut text = format!("RTSP/1.0 {code}\r\nCSeq: {seq}\r\nServer: OMVA\r\n{headers}");
        if self.channels.iter().any(Option::is_some) && code=="200 OK" {
            text+=&format!("Session: {};timeout=90\r\n",self.id);
        }
        if !body.is_empty() { text+=&format!("Content-Type: application/sdp\r\nContent-Length: {}\r\n",body.len()); }
        text+="\r\n";
        text+=body;
        self.socket.write_all(text.as_bytes()).map_err(io)
    }
    fn setup(&mut self,msg:&Message,url:&str) -> R<()> {
        let seq = msg.seq;
        let Some(index) = self.tracks.iter().position(|t|
            url==t.control || url.strip_suffix(&t.control).is_some_and(|p| p.ends_with('/'))) else {
            return self.reply(seq,"404 Not Found","","");
        };
        let Ok(transport) = Transport::parse(msg.get("transport").unwrap_or_default()) else {
            return self.reply(seq,"461 Unsupported Transport","","");
        };
        if self.channels.iter().enumerate().any(|(i,c)| i!=index && c.as_ref().is_some_and(|c| transport.overlap(c.transport))) {
            return self.reply(seq,"461 Unsupported Transport","","");
        }
        let (header,udp) = match transport {
            Transport::Tcp(a,b) => (format!("RTP/AVP/TCP;unicast;interleaved={a}-{b}"),None),
            Transport::Udp(a,b) => {
                let pair = sockets()?;
                for (sock,port) in pair.iter().zip([a,b]) {
                    sock.connect((LOCAL,port)).map_err(io)?;
                    sock.set_nonblocking(true).map_err(io)?;
                }
                let port = pair[0].local_addr().map_err(io)?.port();
                (format!("RTP/AVP/UDP;unicast;client_port={a}-{b};server_port={port}-{}",port+1),Some(pair))
            },
        };
        let t = &self.tracks[index];
        let mut rx = Receiver::new(t.media,t.pt,t.clock,None,64,100000)?;
        rx.set_au_duration(t.duration()?)?;
        let source = (self.seed as u32).wrapping_add(index as u32);
        self.channels[index] = Some(Channel { transport,udp,rx,source,seq:(self.seed>>32) as u16,
            packets:0,octets:0,origin:self.bases[index],first_sr:None,report_us:None,feedback:None });
        self.state = State::Ready;
        let suffix = if self.ingest { ";mode=record".to_string() } else { format!(";ssrc={source:08X}") };
        self.reply(seq,"200 OK",&format!("Transport: {header}{suffix}\r\n"),"")
    }
    fn control(&mut self,msg:Message) -> R<()> {
        let seq = msg.seq;
        let mut line = msg.line.split(' ');
        let method = line.next().unwrap_or_default();
        let url = line.next().unwrap_or_default();
        if line.next()!=Some("RTSP/1.0") || line.next().is_some() || !(url.starts_with("rtsp://") || url=="*") {
            return self.reply(seq,"400 Bad Request","","");
        }
        if let Some(auth) = &mut self.auth {
            if !auth.verify(method,url,msg.get("authorization").unwrap_or_default()) {
                let challenge = format!("WWW-Authenticate: {}\r\n",auth.challenge());
                return self.reply(seq,"401 Unauthorized",&challenge,"");
            }
        }
        let session = msg.get("session").and_then(|s| s.split(';').next());
        if session.is_some_and(|id| id!=self.id) ||
            session.is_none() && matches!(method,"PLAY"|"PAUSE"|"RECORD"|"TEARDOWN") && self.state!=State::Waiting {
            return self.reply(seq,"454 Session Not Found","","");
        }
        match method {
            "OPTIONS" => self.reply(seq,"200 OK",PUBLIC,""),
            "GET_PARAMETER" => self.reply(seq,"200 OK","",""),
            "DESCRIBE" if !self.ingest => {
                self.base = format!("{}/",url.trim_end_matches('/'));
                self.reply(seq,"200 OK",&format!("Content-Base: {}\r\n",self.base),&describe(&self.tracks)?)
            },
            "ANNOUNCE" if self.ingest && self.state==State::Waiting => {
                let Ok(list) = tracks(&msg.body) else { return self.reply(seq,"415 Unsupported Media Type","",""); };
                self.tracks = list;
                self.channels = (0..self.tracks.len()).map(|_| None).collect();
                self.announced = true;
                self.reply(seq,"200 OK","","")
            },
            "SETUP" if matches!(self.state,State::Waiting|State::Ready) => self.setup(&msg,url),
            "PLAY" if !self.ingest && matches!(self.state,State::Ready|State::Playing) => {
                if let Some(range) = msg.get("range") {
                    if !matches!(range,"npt=now-"|"npt=0-"|"npt=0.000-"|"npt=0.0-") {
                        return self.reply(seq,"457 Invalid Range","","");
                    }
                }
                self.state = State::Playing;
                let mut info = Vec::new();
                for (t,c) in self.tracks.iter().zip(&self.channels) {
                    if let Some(c) = c {
                        let prefix = if t.control.starts_with("rtsp://") { "" } else { &self.base };
                        let ts = c.origin.filter(|_| self.epoch.is_none()).map_or(String::new(),|v| format!(";rtptime={v}"));
                        info.push(format!("url={prefix}{};seq={}{ts}",t.control,c.seq));
                    }
                }
                self.reply(seq,"200 OK",&format!("RTP-Info: {}\r\n",info.join(",")),"")
            },
            "RECORD" if self.announced && matches!(self.state,State::Ready|State::Recording) => {
                self.state = State::Recording;
                self.reply(seq,"200 OK","","")
            },
            "PAUSE" if matches!(self.state,State::Playing|State::Recording) => {
                self.state = State::Ready;
                self.reply(seq,"200 OK","","")
            },
            "TEARDOWN" => {
                self.state = State::Closed;
                self.reply(seq,"200 OK","","")
            },
            "ANNOUNCE"|"SETUP"|"PLAY"|"PAUSE"|"RECORD"|"DESCRIBE" => self.reply(seq,"455 Method Not Valid in This State","",""),
            _ => self.reply(seq,"501 Not Implemented",PUBLIC,""),
        }
    }

    /// Read at most one TCP block and a bounded UDP batch per call.
    /// Supply a monotonic arrival time and the corresponding NTP timestamp.
    pub fn poll(&mut self,now:u64,ntp:u64) -> R<Vec<(usize,Unit)>> {
        if self.state==State::Closed { return Ok(Vec::new()); }
        let mut output = Vec::new();
        let mut block = [0u8;65536];
        match self.socket.read(&mut block) {
            Ok(0) => {
                if !self.buffer.is_empty() { return Err(bad("truncated RTSP stream")); }
                self.state = State::Closed;
            },
            Ok(n) => self.buffer.extend(&block[..n]),
            Err(e) if matches!(e.kind(),ErrorKind::WouldBlock|ErrorKind::TimedOut|ErrorKind::Interrupted) => (),
            Err(e) => return Err(io(e)),
        }
        let mut offset = 0;
        while let Some((frame,len)) = parse_frame(&self.buffer[offset..])? {
            offset+=len;
            match frame {
                Frame::Message(msg) => {
                    let previous = self.state;
                    self.control(msg)?;
                    if previous==State::Playing && self.state==State::Ready { self.paused = Some(ntp); }
                    if self.state==State::Playing {
                        let epoch = self.epoch.get_or_insert(ntp);
                        if let Some(pause) = self.paused.take() { *epoch = epoch.wrapping_add(ntp.wrapping_sub(pause)); }
                    }
                },
                Frame::Packet(id,packet) => {
                    for (i,channel) in self.channels.iter_mut().enumerate() {
                        let Some(c) = channel else { continue; };
                        if let Transport::Tcp(a,b) = c.transport {
                            if a==id || b==id {
                                let units = c.accept(id==b,&packet,now,self.state==State::Recording)?;
                                output.extend(units.into_iter().map(|u| (i,u)));
                                break;
                            }
                        }
                    }
                },
            }
            if self.state==State::Closed { break; }
        }
        self.buffer.drain(..offset);
        for (i,channel) in self.channels.iter_mut().enumerate() {
            let Some(c) = channel else { continue; };
            if c.udp.is_some() {
                for j in 0..2 {
                    for _ in 0..64 {
                        let Some(pair) = &c.udp else { break; };
                        match pair[j].recv(&mut block) {
                            Ok(n) => {
                                let accept = self.ingest && matches!(self.state,State::Recording|State::Closed);
                                let units = c.accept(j==1,&block[..n],now,accept)?;
                                output.extend(units.into_iter().map(|u| (i,u)));
                            },
                            Err(e) if matches!(e.kind(),ErrorKind::WouldBlock|ErrorKind::Interrupted) => break,
                            Err(e) => return Err(io(e)),
                        }
                    }
                }
            }
            if self.ingest {
                let units = c.rx.drain(now,self.state==State::Closed)?;
                output.extend(units.into_iter().map(|u| (i,u)));
            }
            if c.report_us.is_none_or(|v| now.saturating_sub(v)>=5_000_000) {
                let packet = if self.state==State::Recording && c.rx.stats().packets!=0 {
                    c.rx.receiver_report(c.source,"omva",now)?
                } else if self.state==State::Playing && (c.packets!=0 || c.origin.is_some()) {
                    // RFC 3550 section 6.4.1. The wall clock advances
                    // independently of B-picture order and packet bursts.
                    let elapsed = ntp.wrapping_sub(self.epoch.unwrap_or(ntp));
                    let clock = self.tracks[i].clock;
                    let rtp = c.origin.unwrap_or(0).wrapping_add(((u128::from(elapsed)*u128::from(clock))>>32) as u32);
                    sender_report(c.source,"omva",ntp,rtp,c.packets,c.octets)?
                } else { continue; };
                c.write(&mut self.socket,true,&packet)?;
                c.report_us = Some(now);
            }
        }
        Ok(output)
    }

    pub fn send(&mut self,index:usize,unit:&Unit) -> R<()> {
        if self.state!=State::Playing { return Err(bad("RTSP playback is not active")); }
        let c = self.channels.get_mut(index).and_then(Option::as_mut).ok_or_else(|| bad("RTSP track not set up"))?;
        let track = &self.tracks[index];
        let h = Rtp { pt:track.pt,seq:c.seq,timestamp:unit.timestamp,source:c.source,marker:unit.marker };
        if track.media==Media::Avc && !track.fmtp.split(';').any(|s| s.trim().eq_ignore_ascii_case("packetization-mode=1")) &&
            unit.data.len()>self.mtu-12 { return Err(no("NAL exceeds mode 0 packet limit")); }
        for packet in track.media.send(h,&unit.data,self.mtu)? {
            c.write(&mut self.socket,false,&packet)?;
            c.seq = c.seq.wrapping_add(1);
            c.packets = c.packets.wrapping_add(1);
            c.octets = c.octets.wrapping_add((packet.len()-12) as u32);
        }
        c.origin.get_or_insert(h.timestamp);
        Ok(())
    }

    pub fn finish(&mut self) -> R<()> {
        if self.state==State::Closed { return Ok(()); }
        for c in self.channels.iter().flatten() {
            let mut bye = super::report(c.source,"omva")?;
            bye.extend([129,203,0,1]);
            bye.extend(c.source.to_be_bytes());
            c.write(&mut self.socket,true,&bye)?;
        }
        self.state = State::Closed;
        self.socket.shutdown(std::net::Shutdown::Write).map_err(io)
    }
}
