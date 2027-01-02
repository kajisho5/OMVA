use super::*;

/// Sample bit cells at known centers after clock recovery. Endpoints
/// are exclusive. Require an unambiguous black or white level.
fn cells<const N:usize>(line:&[u16],start:usize,end:usize,black:u16,white:u16) -> R<[u8;N]> {
    if start>end || end>line.len() || end-start<N || end-start>MAX || black>=white {
        return Err(bad("line signal extent or levels"));
    }
    let mut bits = [0;N];
    for (i,v) in bits.iter_mut().enumerate() {
        let s = line[start+(2*i+1)*(end-start)/(2*N)];
        *v=if s<=black {0} else if s>=white {1} else {return Err(bad("ambiguous line bit"));};
    }
    Ok(bits)
}

/// The supplied interval contains the two characters after the start bits.
pub fn readeia608(line:&[u16],start:usize,end:usize,black:u16,white:u16) -> R<[u8;2]> {
    let bits = cells::<16>(line,start,end,black,white)?;
    let mut bytes = [0u8;2];
    for (i,&b) in bits.iter().enumerate() { bytes[i/8]|=b<<(i%8); }
    if bytes.iter().any(|b| b.count_ones()%2==0) { return Err(bad("caption parity")); }
    Ok(bytes)
}

#[derive(Debug,PartialEq)]
pub struct Timecode {
    pub hours:u8,pub minutes:u8,pub seconds:u8,pub frames:u8,pub drop:bool,
}

pub fn readvitc(line:&[u16],start:usize,end:usize,black:u16,white:u16,fps:u8) -> R<Timecode> {
    let bits = cells::<90>(line,start,end,black,white)?;
    if !matches!(fps,24|25|30) || bits.chunks_exact(10).any(|b| b[..2]!=[1,0]) { return Err(bad("VITC rate or sync")); }
    for n in 0..8 {
        if bits.iter().skip(n).step_by(8).fold(0,|a,b| a^b)!=0 { return Err(bad("VITC checksum")); }
    }
    let digit = |i:usize,count:usize| (0..count).fold(0,|x,k| x|(bits[i+k]<<k));
    let pair = |i,mask| {
        let units = digit(i,4);
        if units>9 { return Err(bad("VITC BCD")); }
        Ok(units+10*digit(i+10,mask))
    };
    let t = Timecode { frames:pair(2,2)?,seconds:pair(22,3)?,minutes:pair(42,3)?,hours:pair(62,2)?,drop:bits[14]!=0 };
    if t.frames>=fps || t.seconds>=60 || t.minutes>=60 || t.hours>=24 ||
        (t.drop && (fps!=30 || (!t.minutes.is_multiple_of(10) && t.seconds==0 && t.frames<2))) { return Err(bad("VITC time")); }
    Ok(t)
}
