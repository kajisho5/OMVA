use crate::{corrupt,unsupported,PErr,R};

fn bad(msg:&str) -> PErr { corrupt("invalid_bitstream",msg) }
fn limit(msg:&str) -> PErr { unsupported("unsupported_format",msg) }

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Codec { Opus, Flac, Vorbis, Pcm }

#[derive(Debug,Clone,PartialEq,Eq)]
pub struct Packet {
    pub data:Vec<u8>,
    /// Only the last packet completed on a page carries its position.
    pub granule:Option<u64>,
}

#[derive(Debug,Clone,PartialEq,Eq)]
pub struct Stream {
    pub serial:u32,
    pub packets:Vec<Packet>,
}

const MAX_PACKET:usize = 32<<20;
const MAX_PACKETS:usize = 1_000_000;

// RFC 7845 §§5.1–5.2. Check lengths against remaining bytes before
// walking any variable-size table. OpusTags can end with padding.
pub(crate) fn mapping(head:&[u8],tags:&[u8]) -> R<()> {
    let channels = usize::from(head[9]);
    match head[18] {
        0 if channels>2=>return Err(bad("mapping family zero requires mono or stereo")),
        0=>(),
        1 if channels>8=>return Err(bad("mapping family one exceeds eight channels")),
        _=>{
            let map = head.get(21..21+channels).ok_or_else(|| bad("short Ogg channel map"))?;
            let (streams,coupled) = (head[19],head[20]);
            let count = streams.checked_add(coupled).ok_or_else(|| bad("too many decoded channels"))?;
            if streams==0 || coupled>streams || map.iter().any(|&v| v!=255 && v>=count) {
                return Err(bad("invalid Ogg channel map"));
            }
        }
    }
    fn length(p:&mut &[u8]) -> R<usize> {
        let (n,rest) = p.split_first_chunk::<4>().ok_or_else(|| bad("short OpusTags length"))?;
        *p = rest;
        Ok(u32::from_le_bytes(*n) as usize)
    }
    let mut p = &tags[8..];
    let vendor = length(&mut p)?;
    p = p.get(vendor..).ok_or_else(|| bad("truncated OpusTags vendor"))?;
    let count = length(&mut p)?;
    if count>p.len()/4 { return Err(bad("OpusTags count exceeds packet")); }
    for _ in 0..count {
        let n = length(&mut p)?;
        p = p.get(n..).ok_or_else(|| bad("truncated OpusTags comment"))?;
    }
    Ok(())
}

impl Stream {
    pub fn codec(&self) -> R<Codec> {
        let p = &self.packets;
        if p.len()<2 || p[0].granule!=Some(0) { return Err(bad("missing Ogg identification page or headers")); }
        let first = &p[0].data;
        let (kind,n) = if first.starts_with(b"OpusHead") {
            if first.len()<19 || first[9]==0 || !p[1].data.starts_with(b"OpusTags") { return Err(bad("invalid Opus headers")); }
            if first[8]>15 { return Err(limit("unknown Opus version")); }
            mapping(first,&p[1].data)?;
            (Codec::Opus,2)
        } else if first.starts_with(b"PCM     ") {
            if first.len()!=28 || first[8..12]!=[0;4] || first[21]==0 || first[16..20]==[0;4] ||
                first[24..]!=[0;4] || p[1].data.len()<8 { return Err(bad("invalid OggPCM header")); }
            (Codec::Pcm,2)
        } else if first.starts_with(b"\x01vorbis") {
            if first.len()!=30 || !p[1].data.starts_with(b"\x03vorbis") ||
                !p.get(2).is_some_and(|v| v.data.starts_with(b"\x05vorbis")) { return Err(bad("invalid Vorbis headers")); }
            (Codec::Vorbis,3)
        } else if first.starts_with(b"\x7fFLAC") {
            if first.len()!=51 || &first[9..17]!=b"fLaC\0\0\0\x22" { return Err(bad("invalid FLAC STREAMINFO mapping")); }
            if first[5..7]!=[1,0] { return Err(limit("unknown FLAC mapping version")); }
            let expected = usize::from(u16::from_be_bytes([first[7],first[8]]));
            let mut j = 1;
            loop {
                let d = &p.get(j).ok_or_else(|| bad("missing FLAC metadata terminator"))?.data;
                if d.len()<4 || d.len()-4!=u32::from_be_bytes([0,d[1],d[2],d[3]]) as usize {
                    return Err(bad("FLAC metadata packet size mismatch"));
                }
                j += 1;
                if d[0]&128!=0 { break; }
            }
            if expected!=0 && j!=expected+1 { return Err(bad("FLAC header count mismatch")); }
            (Codec::Flac,j)
        } else { return Err(limit("expected Ogg Opus, FLAC or Vorbis")); };
        if p[n-1].granule!=Some(0) || p[..n].iter().any(|v| v.granule.is_some_and(|t| t!=0)) {
            return Err(bad("Ogg header pages must end at zero"));
        }
        let mut last = 0;
        for packet in &p[n..] {
            if packet.data.is_empty() { return Err(bad("empty Ogg audio packet")); }
            if let Some(g) = packet.granule {
                if g<last || g>i64::MAX as u64 { return Err(bad("invalid Ogg granule sequence")); }
                last = g;
            }
        }
        if p.len()==n || p.last().is_none_or(|v| v.granule.is_none()) { return Err(bad("missing final Ogg audio position")); }
        Ok(kind)
    }
}

pub(crate) fn crc(page:&[u8]) -> u32 {
    let mut value = 0u32;
    for (i,&v) in page.iter().enumerate() {
        if !(22..26).contains(&i) { value ^= u32::from(v)<<24; }
        for _ in 0..8 {
            value = (value<<1)^if value>>31!=0 { 0x04c11db7 } else { 0 };
        }
    }
    value
}

fn le<const N:usize>(b:&[u8],offset:usize) -> [u8;N] {
    std::array::from_fn(|i| b[offset+i])
}

/// Read one complete logical stream. Never infer per-packet timestamps.
pub fn read(mut bytes:&[u8]) -> R<Stream> {
    if bytes.len()>512<<20 { return Err(limit("Ogg block exceeds 512 MiB")); }
    let mut result = Stream {serial:0,packets:vec![]};
    let mut sequence = 0;
    let mut partial = Vec::new();
    let mut ended = false;
    while !bytes.is_empty() {
        if ended { return Err(limit("chained Ogg streams")); }
        if bytes.len()<27 || &bytes[..4]!=b"OggS" { return Err(bad("truncated or invalid Ogg header")); }
        if bytes[4]!=0 || bytes[5]&!7!=0 { return Err(limit("unknown Ogg version or header bits")); }
        let flags = bytes[5];
        let serial = u32::from_le_bytes(le(bytes,14));
        if sequence==0 { result.serial = serial; }
        if result.serial!=serial { return Err(limit("multiplexed logical Ogg streams")); }
        if u32::from_le_bytes(le(bytes,18))!=sequence || (flags&2!=0)!=(sequence==0) {
            return Err(bad("Ogg sequence or BOS mismatch"));
        }
        if (flags&1==0)!=partial.is_empty() { return Err(bad("Ogg continuation flag mismatch")); }
        let head = 27+usize::from(bytes[26]);
        let lace = bytes.get(27..head).ok_or_else(|| bad("short Ogg lacing table"))?;
        let end = head+lace.iter().map(|&n| usize::from(n)).sum::<usize>();
        let page = bytes.get(..end).ok_or_else(|| bad("truncated Ogg page body"))?;
        if crc(page)!=u32::from_le_bytes(le(page,22)) { return Err(bad("Ogg page CRC mismatch")); }
        let granule = u64::from_le_bytes(le(page,6));
        let before = result.packets.len();
        let mut at = head;
        for &n in lace {
            let stop = at+usize::from(n);
            if partial.len()+usize::from(n)>MAX_PACKET { return Err(limit("Ogg packet exceeds 32 MiB")); }
            partial.extend_from_slice(&page[at..stop]);
            if n<255 {
                if result.packets.len()>=MAX_PACKETS { return Err(limit("over one million Ogg packets")); }
                result.packets.push(Packet {data:std::mem::take(&mut partial),granule:None});
            }
            at = stop;
        }
        if result.packets.len()!=before {
            let i = result.packets.len()-1;
            result.packets[i].granule = Some(granule);
        } else if granule!=u64::MAX { return Err(bad("unfinished packet has an Ogg granule")); }
        if sequence==0 && (result.packets.len()!=1 || !partial.is_empty()) { return Err(bad("identification must occupy first page alone")); }
        if !partial.is_empty() && (before<2 && result.packets.len()==2 && result.packets[0].data.starts_with(b"OpusHead")
            || before<3 && result.packets.len()==3 && result.packets[0].data.starts_with(b"\x01vorbis")) {
            return Err(bad("audio started on an Ogg header page"));
        }
        sequence += 1;
        ended = flags&4!=0;
        bytes = &bytes[end..];
    }
    if !ended || !partial.is_empty() { return Err(bad("missing EOS or incomplete final Ogg packet")); }
    result.codec()?;
    Ok(result)
}

/// Emit one page per group of packets with a known final position.
/// Long packets can continue across arbitrarily many full lacing tables.
pub fn write(stream:&Stream) -> R<Vec<u8>> {
    if stream.packets.len()>MAX_PACKETS { return Err(limit("over one million Ogg packets")); }
    stream.codec()?;
    let mut out = Vec::new();
    let mut seq = 0u32;
    let mut lacing = Vec::new();
    let mut data = Vec::new();
    let mut flags = 2;
    for (i,p) in stream.packets.iter().enumerate() {
        if p.data.len()>MAX_PACKET { return Err(limit("Ogg packet exceeds 32 MiB")); }
        for part in 0..=p.data.len()/255 {
            let start = part*255;
            let n = (p.data.len()-start).min(255);
            lacing.push(n as u8);
            data.extend_from_slice(&p.data[start..start+n]);
            let final_lace = n<255;
            let position = if final_lace { p.granule } else { None };
            if lacing.len()<255 && position.is_none() { continue; }
            if position.is_none() && lacing.iter().any(|&v| v!=255) {
                return Err(limit("page needs an intermediate packet granule"));
            }
            if final_lace && i+1==stream.packets.len() { flags |= 4; }
            let at = out.len();
            if at+27+lacing.len()+data.len()>512<<20 { return Err(limit("Ogg output exceeds 512 MiB")); }
            out.extend(b"OggS");
            out.extend([0,flags]);
            out.extend(position.unwrap_or(u64::MAX).to_le_bytes());
            out.extend(stream.serial.to_le_bytes());
            out.extend(seq.to_le_bytes());
            out.extend([0;4]);
            out.push(lacing.len() as u8);
            out.append(&mut lacing);
            out.append(&mut data);
            let sum = crc(&out[at..]);
            out[at+22..at+26].copy_from_slice(&sum.to_le_bytes());
            flags = u8::from(!final_lace);
            seq += 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet(data:&[u8],time:u64) -> Packet { Packet {data:data.to_vec(),granule:Some(time)} }
    fn opus(n:usize) -> Stream {
        Stream {serial:42,packets:vec![packet(b"OpusHead\x01\x01\0\0\x80\xbb\0\0\0\0\0",0),
            packet(b"OpusTags\0\0\0\0\0\0\0\0",0),packet(&vec![9;n],480)]}
    }
    #[test]
    fn mapping_headers_are_bounded() {
        let mut s = opus(1);
        s.packets[0].data[9] = 3;
        assert!(write(&s).is_err());
        s.packets[0].data[18] = 1;
        assert!(write(&s).is_err());
        s.packets[0].data.extend([2,1,0,2,1]);
        assert!(write(&s).is_ok());
        s.packets[0].data[23] = 3;
        assert!(write(&s).is_err());
    }

    #[test]
    fn comment_lengths_are_bounded() {
        for offset in [8,12] {
            let mut s = opus(1);
            s.packets[1].data[offset..offset+4].fill(255);
            assert!(write(&s).is_err());
        }
        let mut s = opus(1);
        s.packets[1].data[12] = 1;
        s.packets[1].data.extend([5,0,0,0,b'A',b'=',b'B']);
        assert!(write(&s).is_err());
        s.packets[1].data[16] = 3;
        assert!(write(&s).is_ok());
    }

    #[test]
    fn boundaries() {
        for n in [1,254,255,256,65024,65025,65026,130050] {
            let s = opus(n);
            let bytes = write(&s).unwrap();
            assert_eq!(read(&bytes).unwrap(),s);
            if n==255 { assert_eq!(&bytes[bytes.len()-257..bytes.len()-255],&[255,0]); }
        }
    }
    #[test]
    fn damage() {
        assert_eq!(crc(b"OggS\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0"),4270994752);
        let mut data = write(&opus(10)).unwrap();
        for i in 0..data.len() { assert!(read(&data[..i]).is_err()); }
        data[30] ^= 1;
        assert!(read(&data).unwrap_err().message.contains("CRC"));
        let mut s = opus(1);
        s.packets[2].granule = None;
        assert!(write(&s).is_err());
    }
}
