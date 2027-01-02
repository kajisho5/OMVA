use omva::apv::{Frame,decode};
use std::io::{self,Write};

fn main() -> omva::R<()> {
    let mut f = Frame::neutral(256,128,0)?;
    let bytes = f.encode()?;
    let (neutral,rest) = decode(&bytes)?;
    assert!(rest.is_empty());
    assert_eq!(neutral.pixels()?[0],vec![512;32768]);
    assert_eq!(&bytes[4..8],b"aPv1");
    // DC 0 at k=5 is 100000. The 63-zero run at k=0 is 01 00000 1 11110.
    assert_eq!(&bytes[60..62],&[0x81,0x07]);
    for n in 0..bytes.len() { assert!(decode(&bytes[..n]).is_err()); }
    for i in [4,12,15,16,18,25,28,42,59] {
        let mut copy = bytes.clone();
        copy[i] ^= 1;
        assert!(decode(&copy).is_err());
    }
    f.blocks[0][0][0] = -32768;
    f.blocks[0][1][0] = 32767;
    f.blocks[0][0][63] = -32768;
    f.blocks[1][0][1] = 1;
    f.blocks[2][0] = std::array::from_fn(|i| i as i16-32);
    let coded = f.encode()?;
    let (g,_) = decode(&coded)?;
    assert_eq!(g.blocks,f.blocks);
    // Independent FFmpeg 9.1 reconstruction of the signed extremes.
    let planes = g.pixels()?;
    assert_eq!(&planes[0][..8],&[0;8]);
    assert_eq!(&planes[0][8..16],&[1023;8]);
    assert_eq!(&planes[2][..8],&[354,323,550,445,520,474,501,491]);
    assert!(Frame::neutral(usize::MAX,2,0).is_err());
    io::stdout().write_all(&bytes).map_err(|_| omva::PErr::new("io_error","write_failed","cannot write APV"))
}
