//! Ogg pages and lacing, RFC 3533 §6 and Vorbis I Appendix A.
use super::{R,invalid,feature};

pub struct Packet<'a> {
    pub bytes: &'a [u8],
    /// Number in the current logical stream, including headers.
    pub index: usize,
    /// End position of the last completed packet on a page.
    pub granule: Option<u64>,
    pub last: bool,
}

fn crc(data: &[u8]) -> u32 {
    let mut sum=0;
    for (i,&v) in data.iter().enumerate() {
        if !(22..26).contains(&i) { sum^=u32::from(v)<<24; }
        for _ in 0..8 { sum=(sum<<1)^if sum>>31!=0 {0x04c11db7} else {0}; }
    }
    sum
}

fn le(data: &[u8]) -> u32 { u32::from_le_bytes([data[0],data[1],data[2],data[3]]) }

pub fn packets(mut input: &[u8], mut emit: impl FnMut(Packet) -> R<()>) -> R<()> {
    let mut serial=None;
    let mut next=0;
    let mut idx=0;
    let mut buf=Vec::new();
    if input.is_empty() { return Err(invalid("empty Ogg input")); }
    while !input.is_empty() {
        if input.len()<27 || &input[..4]!=b"OggS" { return Err(invalid(&format!("missing Ogg page {next}"))); }
        if input[4]!=0 { return Err(feature(&format!("Ogg version {}",input[4]))); }
        let flags=input[5];
        let id=le(&input[14..]);
        let seq=le(&input[18..]);
        let pos=u64::from(le(&input[6..]))+(u64::from(le(&input[10..]))<<32);
        let start=27+usize::from(input[26]);
        let lace=input.get(27..start).ok_or_else(|| invalid("truncated Ogg lacing table"))?;
        let size=start+lace.iter().map(|&v| usize::from(v)).sum::<usize>();
        let page=input.get(..size).ok_or_else(|| invalid(&format!("truncated page {seq}")))?;
        if le(&page[22..])!=crc(page) { return Err(invalid(&format!("CRC mismatch on page {seq}"))); }
        if serial.is_some_and(|s| s!=id) { return Err(feature("multiplexed Ogg streams")); }
        if flags>7 || (flags&2!=0)!=serial.is_none() || (flags&1==0)!=buf.is_empty() || seq!=next {
            return Err(invalid(&format!("flags {flags} or discontinuity at Ogg page {seq}, expected {next}")));
        }
        if serial.is_none() && lace!=[30] { return Err(invalid("identification page lacing")); }
        serial=Some(id);
        next=seq.wrapping_add(1);
        let last=lace.iter().rposition(|&v| v<255);
        let eos=flags&4!=0;
        if (idx<3 && pos!=0) || (idx>=3 && (pos==u64::MAX)!=last.is_none()) ||
            (eos && (last.is_none() || lace.last()==Some(&255))) {
            return Err(invalid(&format!("invalid granule or lacing on page {seq}")));
        }
        let mut off=start;
        for (i,&v) in lace.iter().enumerate() {
            let end=off+usize::from(v);
            buf.extend_from_slice(&page[off..end]);
            off=end;
            if v==255 { continue; }
            if idx==2 && i+1!=lace.len() { return Err(invalid("audio shares setup page")); }
            let granule=if last==Some(i) {Some(pos)} else {None};
            emit(Packet { bytes:&buf,index:idx,granule,last:eos && last==Some(i) })?;
            buf.clear();
            idx+=1;
        }
        if eos {
            if idx<4 { return Err(invalid("Ogg stream without Vorbis audio")); }
            serial=None;
            next=0;
            idx=0;
        }
        input=&input[size..];
    }
    if serial.is_some() { return Err(invalid("missing final Ogg page")); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polynomial() {
        assert_eq!(crc(b"123456789"),0x89a1897f);
        assert_eq!(crc(&[0;30]),0);
        let mut page=[0;27];
        page[22..26].fill(1);
        assert_eq!(crc(&page),0);
        page[21]=1;
        assert_ne!(crc(&page),0);
        for n in 0..27 { assert!(packets(&vec![0;n],|_| Ok(())).is_err()); }
    }
}
