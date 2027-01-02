//! TIFF 6.0 §9 and Photoshop RLE. Rows are packed separately.
use super::{bad,R};

pub(super) fn unpack(mut data:&[u8],expected:usize) -> R<Vec<u8>> {
    let mut out = Vec::new();
    while let Some((&tag,rest)) = data.split_first() {
        data = rest;
        if tag==128 { continue; }
        let literal = tag<128;
        let size = if literal {1+tag as usize} else {257-tag as usize};
        if size>expected-out.len() { return Err(bad("TIFF PackBits run exceeds segment")); }
        let (bytes,rest) = data.split_at_checked(if literal {size} else {1})
            .ok_or_else(|| bad("short TIFF PackBits run"))?;
        if literal { out.extend(bytes); } else { out.resize(out.len()+size,bytes[0]); }
        data = rest;
    }
    if out.len()!=expected { return Err(bad("short TIFF PackBits output")); }
    Ok(out)
}

pub(super) fn pack(data:&[u8],stride:usize) -> Vec<u8> {
    let mut out = Vec::new();
    for row in data.chunks_exact(stride) {
        let mut x = 0;
        let run = |i:usize| row[i..].iter().take(128).take_while(|&&b| b==row[i]).count();
        while x<row.len() {
            let n = run(x);
            if n>=3 {
                out.extend([(257-n) as u8,row[x]]);
                x += n;
            } else {
                let begin = x;
                x += n;
                while x<row.len() && x-begin<128 && run(x)<3 { x+=1; }
                out.push((x-begin-1) as u8);
                out.extend(&row[begin..x]);
            }
        }
    }
    out
}
