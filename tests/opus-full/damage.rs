//! Corrupt packet bodies after framing, including transition flags.
use omva::opus::{celt,Decoder,Encoder};
fn main() {
    let mut enc = Encoder::new(8000).unwrap();
    let source = enc.encode(&[5000;160]).unwrap().packet;
    let mut d = Decoder::high_rejection();
    d.decode(&source).unwrap();
    let mut state = 6716u32;
    let mut next = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state>>16) as usize
    };
    let mut ok = 0;
    for i in 0..4096 {
        let mut p = source.clone();
        let pos = 1+next()%(p.len()-1);
        p[pos] ^= 1<<(next()%8);
        match i%4 {
            0 => p.truncate(1+next()%(p.len()-1)),
            1 => p.extend((0..next()%96+2).map(|_| next() as u8)),
            2 => p[0] = (next() as u8)&252,
            _ => (),
        }
        let _ = celt::redundancy(&p);
        if let Ok(a) = d.decode(&p) {
            assert!(a.samples.len()<=5760*a.channels);
            ok += 1;
        }
        if i%17==0 { assert!(d.conceal(120).is_ok()); }
    }
    println!("{ok} accepted mutations, {} rejected",4096-ok);
}
