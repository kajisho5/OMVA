//! A single layer, no reordering. One short-term reference.
use super::{bits::Bits,Format};

fn profile(b: &mut Bits, f: Format) {
    // Main 4:4:4 12 or Main 4:4:4 16 Intra, high tier, level 6.2 (Tables A.3–4).
    b.put(8,32+4);
    b.put(32,1<<27);
    b.put(4,0b1011);
    b.put(9,if f.depth <= 12 { 0b100000001 } else { 0b000000100 });
    b.put(32,0);
    b.put(3,0);
    b.put(8,186);
}

fn order(b: &mut Bits) {
    b.flag(false);
    b.ue(1);
    b.ue(0);
    b.ue(0);
}

fn video(f: Format) -> Bits {
    let mut b = Bits::default();
    b.put(16,0x0c01);
    b.put(16,0xffff);
    profile(&mut b,f);
    order(&mut b);
    b.put(6,0);
    b.ue(0);
    b.put(2,0);
    b.end();
    b
}

fn sequence(f: Format) -> Bits {
    let mut b = Bits::default();
    b.put(8,1);
    profile(&mut b,f);
    b.ue(0);
    b.ue(f.chroma_format);
    if f.chroma_format == 3 { b.flag(false); }
    let (w,h) = f.coded();
    b.ue(w);
    b.ue(h);
    let crop = w != f.width || h != f.height;
    b.flag(crop);
    if crop {
        let (sx,sy) = f.sub(1);
        for v in [0,(w-f.width)/sx,0,(h-f.height)/sy] { b.ue(v); }
    }
    b.ue(f.depth-8);
    b.ue(f.depth-8);
    b.ue(4);
    order(&mut b);
    // 32×32 coding units and transform sizes from 4 to 32.
    for v in [2,0,0,3,0,0] { b.ue(v); }
    b.put(3,0);
    b.flag(true);
    b.put(4,f.depth-1);
    b.put(4,f.depth-1);
    b.ue(2);
    b.ue(0);
    b.flag(true);
    b.ue(0);
    b.put(4,0);
    b.flag(true);
    b.put(8,0x80);
    // Common significance context for bypass and implicit residual DPCM.
    b.put(9,0b011000000);
    b.end();
    b
}

fn picture() -> Bits {
    let mut b = Bits::default();
    b.ue(0);
    b.ue(0);
    b.put(7,0);
    for _ in 0..3 { b.ue(0); }
    b.put(3,0);
    b.ue(0);
    b.ue(0);
    b.put(7,0b0001000); // Enable transquant bypass.
    b.put(3,0b101); // Deblocking disabled without a slice override.
    b.put(2,0);
    b.ue(0);
    b.put(2,0);
    b.end();
    b
}

pub(super) fn start(out: &mut Vec<u8>, f: Format, poc: u8) -> Bits {
    if poc == 0 {
        video(f).nal(out,32);
        sequence(f).nal(out,33);
        picture().nal(out,34);
    }
    let mut b = Bits::default();
    b.flag(true);
    if poc == 0 { b.flag(false); }
    b.ue(0);
    if poc == 0 { b.ue(2); }
    else {
        b.ue(1);
        b.put(8,poc as u32);
        b.flag(false);
        // A single negative POC delta of one, used for this picture.
        b.ue(1);
        b.ue(0);
        b.ue(0);
        b.flag(true);
        b.flag(false);
        b.ue(4); // One merge candidate.
    }
    b.ue(0);
    b.end();
    b
}
