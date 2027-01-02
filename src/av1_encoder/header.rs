use super::Encoder;

#[derive(Default)]
struct Bits(Vec<u8>, u8);

impl Bits {
    fn put(&mut self, v: usize, n: usize) {
        for i in (0..n).rev() {
            if self.1 == 0 { self.0.push(0); }
            let j = self.0.len() - 1;
            self.0[j] |= ((v >> i & 1) as u8) << (7 - self.1);
            self.1 = (self.1 + 1) % 8;
        }
    }
}

fn obu(dst: &mut Vec<u8>, kind: u8, data: &[u8]) {
    dst.push(kind << 3 | 2);
    let mut size = data.len();
    while size >= 128 {
        dst.push(size as u8 | 128);
        size >>= 7;
    }
    dst.push(size as u8);
    dst.extend_from_slice(data);
}

impl Encoder {
    fn sequence(&self,screen:bool) -> Vec<u8> {
        let mut seq = Bits::default();
        let profile = if self.depth == 12 || self.sampling == 2 { 2 }
            else if self.sampling == 3 { 1 } else { 0 };
        seq.put(profile, 3);
        seq.put(0, 21); // one operating point, no timing model
        seq.put(31, 5); // no bitrate or frame rate bound on raw input
        seq.put(0, 1);
        seq.put(255, 8);
        seq.put(self.w - 1, 16);
        seq.put(self.h - 1, 16);
        // In screen mode force palette availability. Keep fractional motion.
        if screen { seq.put(1<<5,16); } else { seq.put(0,14); }
        seq.put((self.depth > 8) as usize, 1);
        if profile == 2 && self.depth > 8 { seq.put((self.depth == 12) as usize, 1); }
        if profile != 1 { seq.put((self.sampling == 0) as usize, 1); }
        seq.put(0, 2); // unspecified color description, limited range
        if self.sampling != 0 {
            if self.depth == 12 {
                seq.put((self.sampling != 3) as usize, 1);
                if self.sampling != 3 { seq.put((self.sampling == 1) as usize, 1); }
            }
            if self.sampling == 1 { seq.put(0, 2); }
            seq.put(0, 1); // no separate chroma deltas
        }
        seq.put(0, 1); // no grain
        seq.put(1, 1);
        seq.0
    }

    pub(super) fn unit(&self, tile: Vec<u8>) -> Vec<u8> {
        let mut frame = Bits::default();
        frame.put(1, 4); // shown key frame
        frame.put(0, 3); // adapt CDFs, same coded and render dimensions
        frame.put(3, 2); // discard final CDFs, uniform tile spacing
        if self.w > 64 { frame.put(0, 1); }
        if self.h > 64 { frame.put(0, 1); }
        frame.put(0, if self.sampling == 0 { 12 } else { 14 }); // lossless, no matrix or segments, full transform set
        frame.0.extend(tile);
        let mut unit = Vec::with_capacity(frame.0.len() + 32);
        obu(&mut unit, 2, &[]);
        obu(&mut unit, 1, &self.sequence(false));
        obu(&mut unit, 6, &frame.0);
        unit
    }
}

#[derive(Clone,Copy)]
pub(super) struct Frame {
    pub key:bool, pub hidden:bool, pub paired:bool,
    pub update:usize, pub slots:[usize;3],
}

impl Encoder {
    pub(super) fn repeat(slot:usize) -> Vec<u8> {
        let mut data=vec![0x12,0];
        obu(&mut data,3,&[0x88|((slot as u8)<<4)]);
        data
    }

    pub(super) fn lossy_unit(&self,tile:Vec<u8>,q:usize,strength:usize,f:Frame,screen:bool) -> Vec<u8> {
        let mut frame=Bits::default();
        if f.key {
            frame.put(1,4);
            frame.put(0,if screen {4} else {3}); // no intra block copy
        } else {
            frame.put(1,3); // inter frame
            frame.put((!f.hidden) as usize,1);
            if f.hidden {frame.put(1,1);}
            frame.put(0,3); // not resilient, adapt, keep dimensions
            frame.put(7,3); // no primary reference
            frame.put(f.update,8);
            let [last,older,future]=f.slots;
            for slot in [last,older,last,last,future,last,last] {frame.put(slot,3);}
            frame.put(0,6); // render, precision, fixed regular filter, simple motion
        }
        frame.put(3,2);
        if self.w>64 { frame.put(0,1); }
        if self.h>64 { frame.put(0,1); }
        frame.put(q,8);
        frame.put(0,6); // no deltas, matrix or segmentation
        frame.put(strength,6);
        frame.put(strength,6);
        if strength!=0 { frame.put(0,12); }
        frame.put(0,4); // no sharpness or reference deltas
        frame.put(0,1); // largest permitted transform
        if !f.key {frame.put(f.paired as usize,1);}
        frame.put(1,1); // reduced transform set
        if !f.key {frame.put(0,7);} // identity global motion
        frame.0.extend(tile);
        let mut unit=Vec::with_capacity(frame.0.len()+32);
        if !f.paired { obu(&mut unit,2,&[]); }
        if f.key { obu(&mut unit,1,&self.sequence(screen)); }
        obu(&mut unit,6,&frame.0);
        unit
    }
}
