//! One RTP source, bounded by packet distance and playout time.
use super::{bad,no,report,word,Media,Media::*,Rtp,R};
use std::collections::BTreeMap;

#[derive(Clone,Debug,PartialEq)]
pub struct Unit {
    pub timestamp:u32,pub marker:bool,pub data:Vec<u8>,
}

#[derive(Default,Clone,Debug,PartialEq)]
pub struct Stats {
    pub packets:u64,pub octets:u64,pub duplicates:u64,pub reordered:u64,
    pub late:u64,pub missing:u64,pub discarded:u64,pub highest:u32,pub jitter:u32,
}

#[derive(Clone,Debug,PartialEq)]
pub enum Feedback {
    Sender { source:u32,ntp:u64,timestamp:u32,packets:u32,octets:u32 },
    Reception { reporter:u32,source:u32,fraction:u8,lost:i32,highest:u32,jitter:u32,lsr:u32,delay:u32 },
    Bye(u32),
}

pub fn parse_rtcp(mut data:&[u8]) -> R<Vec<Feedback>> {
    if data.len()<4 || data.len()>65535 { return Err(bad("RTCP datagram length")); }
    let mut result = Vec::new();
    while !data.is_empty() {
        if data.len()<4 || data[0]>>6!=2 { return Err(bad("invalid RTCP header")); }
        let count = usize::from(data[0]&31);
        let len = 4*(usize::from(u16::from_be_bytes([data[2],data[3]]))+1);
        let mut p = data.get(..len).ok_or_else(|| bad("short RTCP packet"))?;
        data = &data[len..];
        if p[0]&32!=0 {
            let n = p[len-1] as usize;
            if n==0 || n>len-4 || !data.is_empty() { return Err(bad("invalid RTCP padding")); }
            p = &p[..len-n];
        }
        match p[1] {
            200|201 => {
                let begin = if p[1]==200 { 28 } else { 8 };
                if p.len()<begin+24*count { return Err(bad("short RTCP report")); }
                let reporter = word(&p[4..]);
                if begin==28 {
                    result.push(Feedback::Sender { source:reporter,ntp:(u64::from(word(&p[8..]))<<32)|u64::from(word(&p[12..])),
                        timestamp:word(&p[16..]),packets:word(&p[20..]),octets:word(&p[24..]) });
                }
                for r in p[begin..].chunks_exact(24).take(count) {
                    result.push(Feedback::Reception { reporter,source:word(r),fraction:r[4],lost:(word(&r[4..])<<8) as i32>>8,
                        highest:word(&r[8..]),jitter:word(&r[12..]),lsr:word(&r[16..]),delay:word(&r[20..]) });
                }
            },
            203 => {
                if p.len()<4+4*count { return Err(bad("short RTCP BYE")); }
                for item in p[4..].chunks_exact(4).take(count) { result.push(Feedback::Bye(word(item))); }
            },
            _ => (),
        }
    }
    Ok(result)
}

pub fn sender_report(source:u32,name:&str,ntp:u64,timestamp:u32,packets:u32,octets:u32) -> R<Vec<u8>> {
    let mut result = vec![128,200,0,6];
    for n in [source,(ntp>>32) as u32,ntp as u32,timestamp,packets,octets] { result.extend(n.to_be_bytes()); }
    result.extend(&report(source,name)?[8..]);
    Ok(result)
}

/// Arrival times are monotonic microseconds. Set the initial sequence from
/// RTP-Info when available. Otherwise the first packet sets the origin.
pub struct Receiver {
    media:Media,pt:u8,clock:u32,step:u32,source:Option<u32>,
    next:Option<u64>,origin:u64,highest:u64,window:u64,hold_us:u64,
    queue:BTreeMap<u64,(u64,Vec<u8>)>,recent:[Option<u64>;1024],
    parts:Vec<Vec<u8>>,size:usize,partial:Option<u32>,
    transit:Option<u32>,jitter16:u64,last_sr:Option<(u32,u64)>,
    expected_prior:u64,received_prior:u64,stats:Stats,
}

impl Receiver {
    pub fn new(media:Media,pt:u8,clock:u32,initial:Option<u16>,window:u16,hold_us:u64) -> R<Self> {
        if pt>127 || clock==0 || !(1..=512).contains(&window) { return Err(bad("invalid RTP receiver parameters")); }
        let next = initial.map(|n| 65536+u64::from(n));
        Ok(Self { media,pt,clock,step:1024,source:None,next,origin:next.unwrap_or(0),highest:0,
            window:window.into(),hold_us,queue:BTreeMap::new(),recent:[None;1024],parts:Vec::new(),size:0,
            partial:None,transit:None,jitter16:0,last_sr:None,expected_prior:0,received_prior:0,stats:Stats::default() })
    }
    pub fn set_au_duration(&mut self,ticks:u32) -> R<()> {
        if ticks==0 { return Err(bad("zero AAC access unit duration")); }
        self.step = ticks;
        Ok(())
    }
    pub fn stats(&self) -> &Stats { &self.stats }
    pub fn feedback(&mut self,packet:&[u8],now:u64) -> R<Vec<Feedback>> {
        let reports = parse_rtcp(packet)?;
        for item in &reports {
            if let Feedback::Sender { source,ntp,.. } = item {
                if self.source.is_none_or(|s| s==*source) { self.last_sr = Some(((ntp>>16) as u32,now)); }
            }
        }
        Ok(reports)
    }
    pub fn receiver_report(&mut self,local:u32,name:&str,now:u64) -> R<Vec<u8>> {
        let empty = report(local,name)?;
        let Some(source) = self.source else { return Ok(empty); };
        let expected = self.highest.saturating_sub(self.origin)+1;
        let received = self.stats.packets;
        let lost = (i128::from(expected)-i128::from(received)).clamp(-8388608,8388607) as i32;
        let interval = expected-self.expected_prior;
        let gap = interval.saturating_sub(received-self.received_prior);
        let fraction = ((gap as u128*256)/u128::from(interval.max(1))).min(255) as u32;
        self.expected_prior = expected;
        self.received_prior = received;
        let (lsr,delay) = self.last_sr.map_or((0,0),|(lsr,t)| (lsr,((now.saturating_sub(t) as u128*65536)/1_000_000).min(u32::MAX as u128) as u32));
        let mut data = vec![129,201,0,7];
        for n in [local,source,(fraction<<24)|(lost as u32&0xffffff),self.stats.highest,self.stats.jitter,lsr,delay] {
            data.extend(n.to_be_bytes());
        }
        data.extend(&empty[8..]);
        Ok(data)
    }

    fn abandon(&mut self) {
        if self.partial.take().is_some() { self.stats.discarded+=1; }
        self.parts.clear();
        self.size = 0;
    }

    pub fn push(&mut self,packet:&[u8],now:u64) -> R<Vec<Unit>> {
        let (h,p) = Rtp::read(packet)?;
        if h.pt!=self.pt || self.source.is_some_and(|s| s!=h.source) { return Err(bad("unexpected RTP type or source")); }
        let first = 65536+u64::from(h.seq);
        let next = *self.next.get_or_insert(first);
        let diff = h.seq.wrapping_sub(next as u16) as i16;
        let idx = next.checked_add_signed(i64::from(diff)).ok_or_else(|| bad("RTP sequence counter overflow"))?;
        if self.source.is_none() {
            if idx<next { return Err(bad("sequence precedes RTP-Info")); }
            self.origin = next;
            self.source = Some(h.source);
        }
        let stats = &mut self.stats;
        stats.packets+=1;
        stats.octets+=p.len() as u64;
        // RFC 3550 section 6.4.1 defines jitter in arrival order.
        let arrival = (u128::from(now)*u128::from(self.clock)/1_000_000) as u32;
        let transit = arrival.wrapping_sub(h.timestamp);
        if let Some(old) = self.transit.replace(transit) {
            let change = (transit.wrapping_sub(old) as i32).unsigned_abs();
            self.jitter16 = self.jitter16+u64::from(change)-(self.jitter16+8)/16;
            stats.jitter = (self.jitter16/16) as u32;
        }
        let slot = &mut self.recent[idx as usize%1024];
        if *slot==Some(idx) { stats.duplicates+=1; }
        else if idx<next { stats.late+=1; }
        else {
            *slot = Some(idx);
            if idx<self.highest { stats.reordered+=1; }
            self.highest = self.highest.max(idx);
            stats.highest = (self.highest-65536) as u32;
            self.queue.insert(idx,(now,packet.to_vec()));
        }
        self.drain(now,false)
    }
    /// Expire gaps even during silence. At end of stream flush all pending data.
    pub fn drain(&mut self,now:u64,flush:bool) -> R<Vec<Unit>> {
        let mut out = Vec::new();
        while let Some((&idx,_)) = self.queue.first_key_value() {
            let next = self.next.unwrap_or(idx);
            if idx>next {
                if !flush && self.highest-next<self.window &&
                    self.queue.values().all(|(time,_)| now.saturating_sub(*time)<self.hold_us) { break; }
                self.stats.missing+=idx-next;
                self.abandon();
            }
            self.next = Some(idx.checked_add(1).ok_or_else(|| bad("sequence exhausted"))?);
            let (_,packet) = self.queue.pop_first().unwrap().1;
            let (h,p) = Rtp::read(&packet)?;
            if self.partial.is_some_and(|t| t!=h.timestamp) { self.abandon(); }
            if self.unpack(h,p,&packet,&mut out).is_err() {
                self.abandon();
                self.stats.discarded+=1;
            }
        }
        if flush { self.abandon(); }
        Ok(out)
    }

    fn unpack(&mut self,h:Rtp,p:&[u8],packet:&[u8],out:&mut Vec<Unit>) -> R<()> {
        let timestamp = h.timestamp;
        let (start,end) = match self.media {
            Avc if p[0]&31==24 => return self.aggregate(h,p,out),
            Hevc if p[0]>>1==48 && p.len()>=2 => return self.aggregate(h,p,out),
            Avc if p[0]&31==28 && p.len()>=2 => (p[1]&128!=0,p[1]&64!=0),
            Hevc if p[0]>>1==49 && p.len()>=3 => (p[2]&128!=0,p[2]&64!=0),
            Aac => {
                if p.len()<5 { return Err(bad("short AAC payload")); }
                if p[..2]!=[0,16] { return self.multiple_au(h,p,out); }
                let len = usize::from(u16::from_be_bytes([p[2],p[3]])>>3);
                if len==0 || len<p.len()-4 { return Err(bad("invalid AAC size")); }
                (self.partial.is_none(),h.marker)
            },
            _ => {
                self.abandon();
                self.media.check(p)?;
                out.push(Unit { timestamp,marker:h.marker,data:p.to_vec() });
                return Ok(());
            },
        };
        if start { self.abandon(); self.partial = Some(timestamp); }
        if self.partial.is_none() || self.parts.len()>=4096 || self.size+packet.len()>9<<20 {
            return Err(bad("orphan or excessive RTP fragments"));
        }
        self.size+=packet.len();
        self.parts.push(packet.to_vec());
        if end {
            let first = Rtp::read(&self.parts[0])?.0;
            let (head,data) = self.media.receive(first.seq,&self.parts)?;
            self.partial = None;
            self.parts.clear();
            self.size = 0;
            out.push(Unit { timestamp,marker:head.marker,data });
        }
        Ok(())
    }
    fn aggregate(&mut self,h:Rtp,payload:&[u8],out:&mut Vec<Unit>) -> R<()> {
        // RFC 6184 §5.7 and RFC 7798 §4.4.2. Validate the
        // complete aggregate before publishing even the first unit.
        let mut p = &payload[if self.media==Hevc {2} else {1}..];
        let (mut layer,mut tid,mut nri) = (63,7,0);
        self.abandon();
        let mut units = Vec::new();
        while !p.is_empty() {
            if p.len()<2 || units.len()>=1024 { return Err(bad("invalid RTP aggregation length")); }
            let n = usize::from(u16::from_be_bytes([p[0],p[1]]));
            let data = p.get(2..2+n).ok_or_else(|| bad("short aggregated NAL"))?;
            self.media.check(data)?;
            if self.media==Hevc {
                layer = layer.min((data[0]&1)<<5 | data[1]>>3);
                tid = tid.min(data[1]&7);
            } else {
                nri = nri.max(data[0]&96);
            }
            p = &p[2+n..];
            units.push(Unit { timestamp:h.timestamp,marker:p.is_empty() && h.marker,data:data.to_vec() });
        }
        if units.is_empty() { return Err(bad("empty aggregation packet")); }
        if self.media==Hevc {
            let outer = (payload[0]&1)<<5 | payload[1]>>3;
            if units.len()<2 || layer!=outer || tid!=payload[1]&7 {
                return Err(bad("inconsistent HEVC aggregation count, layer or temporal id"));
            }
        } else if payload[0]!=24|nri {
            return Err(bad("inconsistent AVC aggregation priority or forbidden bit"));
        }
        out.extend(units);
        Ok(())
    }
    fn multiple_au(&mut self,h:Rtp,p:&[u8],out:&mut Vec<Unit>) -> R<()> {
        self.abandon();
        let bits = usize::from(u16::from_be_bytes([p[0],p[1]]));
        let n = bits/16;
        if !h.marker || !bits.is_multiple_of(16) || n==0 || n>1024 || p.len()<2+2*n {
            return Err(no("invalid AAC-hbr header list"));
        }
        let mut at = 2+2*n;
        let mut units = Vec::new();
        let mut timestamp = h.timestamp;
        for (i,a) in p[2..at].chunks_exact(2).enumerate() {
            let field = u16::from_be_bytes([a[0],a[1]]);
            let len = usize::from(field>>3);
            if len==0 || at+len>p.len() { return Err(bad("inconsistent AAC AU size")); }
            if i!=0 { timestamp = timestamp.wrapping_add(self.step.wrapping_mul(1+u32::from(field&7))); }
            units.push(Unit { timestamp,marker:true,data:p[at..at+len].to_vec() });
            at+=len;
        }
        if at!=p.len() { return Err(bad("trailing AAC payload")); }
        out.extend(units);
        Ok(())
    }
}
