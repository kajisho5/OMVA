//! Raw Snappy blocks, with an independent history for each Hap chunk.
use super::{R,bad};

fn take<'a>(src:&mut &'a [u8],n:usize) -> R<&'a [u8]> {
    let (prefix,rest) = src.split_at_checked(n).ok_or_else(|| bad("truncated Snappy block"))?;
    *src = rest;
    Ok(prefix)
}

fn number(src:&mut &[u8],n:usize) -> R<usize> {
    Ok(take(src,n)?.iter().rev().fold(0,|a,&x| (a<<8)+usize::from(x)))
}

pub(super) fn expand(mut src:&[u8],out:&mut Vec<u8>,limit:usize) -> R<()> {
    let base = out.len();
    let mut n = 0;
    for shift in [0,7,14,21,28] {
        let b = number(&mut src,1)?;
        if shift==28 && b>15 { return Err(bad("Snappy length exceeds 32 bits")); }
        n |= (b&127)<<shift;
        if b<128 { break; }
    }
    let end = base.checked_add(n).filter(|&v| v<=limit && v>base).ok_or_else(|| bad("Snappy chunk size outside texture"))?;
    while out.len()<end {
        let tag = number(&mut src,1)?;
        let code = tag>>2;
        let (count,back) = match tag&3 {
            0 => {
                let len = if code<60 { code } else { number(&mut src,code-59)? };
                if len>=end-out.len() { return Err(bad("Snappy literal overruns chunk")); }
                out.extend(take(&mut src,len+1)?);
                continue;
            },
            1 => (4+(code&7),((tag&224)<<3)+number(&mut src,1)?),
            2 => (code+1,number(&mut src,2)?),
            _ => (code+1,number(&mut src,4)?),
        };
        if back==0 || back>out.len()-base || count>end-out.len() { return Err(bad("invalid Snappy copy")); }
        for _ in 0..count { out.push(out[out.len()-back]); }
    }
    if !src.is_empty() { return Err(bad("trailing Snappy bytes")); }
    Ok(())
}

fn literal(out:&mut Vec<u8>,data:&[u8]) {
    if data.is_empty() { return; }
    let n = (data.len()-1) as u32;
    if n<60 { out.push((n<<2) as u8); }
    else {
        let bytes = (32-n.leading_zeros()).div_ceil(8) as usize;
        out.push(((59+bytes)<<2) as u8);
        out.extend(&n.to_le_bytes()[..bytes]);
    }
    out.extend(data);
}

fn reference(out:&mut Vec<u8>,back:usize,mut n:usize) {
    while n>0 {
        let len = n.min(64);
        if back<2048 && (4..=11).contains(&len) {
            out.push(1|((len-4)<<2) as u8|((back>>8)<<5) as u8);
            out.push(back as u8);
        } else if back<=65535 {
            out.push(2|((len-1)<<2) as u8);
            out.extend((back as u16).to_le_bytes());
        } else {
            out.push(3|((len-1)<<2) as u8);
            out.extend((back as u32).to_le_bytes());
        }
        n-=len;
    }
}

// Index the most recent occurrence of a four-byte prefix. A collision
// only loses compression, since every proposed match is checked.
pub(super) fn compress(data:&[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut n = data.len();
    while n>=128 { out.push(128|(n&127) as u8); n>>=7; }
    out.push(n as u8);
    let bits = data.len().clamp(16,65536).next_power_of_two().trailing_zeros();
    let mut table = vec![usize::MAX;1<<bits];
    let (mut pos,mut first) = (0,0);
    while pos+4<=data.len() {
        let prefix = u32::from_le_bytes(data[pos..pos+4].try_into().unwrap());
        let slot = prefix.wrapping_mul(2654435761)>>(32-bits);
        let old = std::mem::replace(&mut table[slot as usize],pos);
        if old==usize::MAX || data[old..old+4]!=data[pos..pos+4] { pos+=1; continue; }
        let mut len = 4;
        while pos+len<data.len() && data[old+len]==data[pos+len] { len+=1; }
        if pos-old>65535 && len<7 { pos+=1; continue; }
        literal(&mut out,&data[first..pos]);
        reference(&mut out,pos-old,len);
        pos+=len;
        first = pos;
    }
    literal(&mut out,&data[first..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_copy_widths_and_overlap() {
        let mut out = vec![1,2];
        expand(&[15,8,b'x',b'a',b'b',1,2,14,2,0,15,2,0,0,0],&mut out,17).unwrap();
        assert_eq!(&out[2..],b"xababababababab");
        for invalid in [&[4,1,1][..],&[4,1,0],&[128;5],&[1,252,255,255,255,255],&[1,0,0,0]] {
            assert!(expand(invalid,&mut out,100).is_err());
        }
        for n in [1,59,60,61,256,257,65536,65537] {
            let v:Vec<_> = (0..n).map(|i| i as u8).collect();
            let mut bytes = Vec::new();
            expand(&compress(&v),&mut bytes,n).unwrap();
            assert_eq!(bytes,v);
        }
        assert!(compress(&[28;8192]).len()<512);
    }
}
