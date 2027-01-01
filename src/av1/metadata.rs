//! Metadata syntax (§5.8). Only the boundaries of private data are known.

use super::*;

pub(super) fn read(mut data: &[u8], extended: bool) -> R<()> {
    let kind = leb128(&mut data)?;
    require(!extended || !matches!(kind,1..=3 | 5), "unexpected AV1 metadata layer")?;
    let mut b = Bits::new(data);
    match kind {
        1 => b.skip(32)?,
        2 => b.skip(192)?,
        3 => {
            let mode = b.read(8)?;
            require(mode <= 28,"reserved AV1 scalability mode")?;
            if mode == 14 {
                let n = b.read(2)? as usize+1;
                let dimensions = b.flag()?;
                let description = b.flag()?;
                let groups = b.flag()?;
                require(b.read(3)? == 0,"nonzero reserved AV1 scalability bits")?;
                if dimensions { b.skip(32*n)?; }
                if description { b.skip(8*n)?; }
                if groups {
                    for _ in 0..b.read(8)? {
                        b.skip(5)?;
                        let refs = b.read(3)?;
                        b.skip(8*refs as usize)?;
                    }
                }
            }
        }
        5 => {
            require(b.read(5)? <= 6, "reserved AV1 timecode counting type")?;
            let full = b.flag()?;
            b.skip(11)?;
            for (bits,limit) in [(6,60),(6,60),(5,24)] {
                if !full && !b.flag()? { break; }
                require(b.read(bits)? < limit, "invalid AV1 timecode")?;
            }
            let length = b.read(5)?;
            b.skip(length as usize)?;
        }
        _ => {
            if kind == 4 && b.read(8)? == 255 { b.skip(8)?; }
            return require(data[b.position()/8..].iter().any(|&v| v != 0),
                "missing AV1 metadata trailing bit");
        }
    }
    trailing(&mut b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_and_trailing_bits() {
        for valid in [&[1,0,20,0,10,128][..], &[3,14,8,1,1,2,128], &[4,255,0,128],
                      &[5,4,0,0,0,1], &[2,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,128]] {
            read(valid,false).unwrap();
            assert!(read(&valid[..valid.len()-1],false).is_err());
        }
        for invalid in [&[3,14,1,128][..], &[3,29,128], &[5,4,126,126,0,1,128], &[6,0]] {
            assert!(read(invalid,false).is_err());
        }
        assert!(read(&[3,0,128],true).is_err());
    }
}
