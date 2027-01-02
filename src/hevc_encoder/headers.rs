//! Single-layer Annex B access units (§7.3).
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

fn order(b: &mut Bits, reorder: bool) {
    b.flag(false);
    b.ue(if reorder {3} else {1});
    b.ue(u32::from(reorder));
    b.ue(0);
}

fn video(f: Format, reorder: bool) -> Bits {
    let mut b = Bits::default();
    b.put(16,0x0c01);
    b.put(16,0xffff);
    profile(&mut b,f);
    order(&mut b,reorder);
    b.put(6,0);
    b.ue(0);
    b.put(2,0);
    b.end();
    b
}

fn sequence(f: Format, reorder: bool) -> Bits {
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
    order(&mut b,reorder);
    if reorder {
        // Minimum CU 16, CTU 32, one transform per coding block.
        for v in [1,1,0,3,0,0] { b.ue(v); }
        b.put(4,2); // SAO, no scaling lists, AMP or PCM.
        b.ue(0);
        b.put(5,0);
        b.end();
        return b;
    }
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

fn picture(lossy: bool) -> Bits {
    let mut b = Bits::default();
    b.ue(0);
    b.ue(0);
    b.put(7,0);
    for _ in 0..3 { b.ue(0); }
    b.put(3,0);
    b.ue(0);
    b.ue(0);
    b.put(7,if lossy {0} else {0b0001000}); // Bypass only in lossless mode.
    b.put(3,0b101); // Deblocking disabled without a slice override.
    b.put(2,0);
    b.ue(0);
    b.put(2,0);
    b.end();
    b
}

pub(super) fn start(out: &mut Vec<u8>, f: Format, poc: u8) -> Bits {
    if poc == 0 {
        video(f,false).nal(out,32);
        sequence(f,false).nal(out,33);
        picture(false).nal(out,34);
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

pub(super) fn lossy(out:&mut Vec<u8>,f:Format,qp:u32,poc:u8,dist:[i32;2]) -> Bits {
    if poc==0 {
        video(f,true).nal(out,32);
        sequence(f,true).nal(out,33);
        picture(true).nal(out,34);
    }
    let mut b=Bits::default();
    b.flag(true);
    if poc==0 { b.flag(false); }
    b.ue(0);
    let bidir=dist[1]<0;
    if poc==0 { b.ue(2); } else {
        b.ue(u32::from(!bidir));
        b.put(8,u32::from(poc));
        b.flag(false);
        b.ue(1+u32::from(dist[1]>0));
        b.ue(u32::from(bidir));
        b.ue((dist[0]-1) as u32);
        b.flag(true);
        if dist[1]!=0 {
            b.ue(if bidir {(-dist[1]-1) as u32} else {(dist[1]-dist[0]-1) as u32});
            b.flag(true);
        }
    }
    b.put(2,2); // Luma SAO only.
    if poc!=0 {
        b.flag(dist[1]>0);
        if dist[1]>0 { b.ue(1); }
        if bidir { b.flag(false); }
        b.ue(4);
    }
    b.ue(if qp>26 {2*(qp-26)-1} else {2*(26-qp)});
    b.end();
    b
}
