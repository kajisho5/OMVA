//! Native FLAC streams with fixed blocking, as specified by RFC 9639.
mod rice;
mod subframe;

use crate::{corrupt, md5::Md5, unsupported, R};

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: usize,
}

impl Bits {
    fn len(&self) -> usize { self.used }

    fn zeros(&mut self, n: usize) {
        self.used += n;
        self.bytes.resize(self.used.div_ceil(8),0);
    }

    fn put(&mut self, value: u64, mut width: u8) {
        while width > 0 {
            let free = 8 - (self.used & 7) as u8;
            if free == 8 { self.bytes.push(0); }
            let take = free.min(width);
            width -= take;
            let mask = (1u64 << take)-1;
            self.bytes[self.used/8] |= (((value >> width)&mask) << (free-take)) as u8;
            self.used += usize::from(take);
        }
    }

    fn append(&mut self, other: &Bits) {
        if self.used & 7 == 0 {
            self.bytes.extend_from_slice(&other.bytes);
            self.used += other.used;
        } else {
            for (i,&b) in other.bytes.iter().enumerate() {
                let n = (other.used - i*8).min(8) as u8;
                self.put(u64::from(b >> (8-n)),n);
            }
        }
    }
}

fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & 128 != 0 { 7 } else { 0 };
        }
    }
    crc
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= u16::from(byte)<<8;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & 32768 != 0 { 0x8005 } else { 0 };
        }
    }
    crc
}

fn number(out: &mut Vec<u8>, n: u32) {
    if n < 128 { out.push(n as u8); return; }
    let mut count = 2;
    while n >= 1<<(5*count+1) { count += 1; }
    out.push((255u8 << (8-count)) | (n >> (6*(count-1))) as u8);
    for i in (0..count-1).rev() {
        out.push(128 | ((n >> (6*i)) & 63) as u8);
    }
}

fn header(index: u32, samples: usize, assignment: u8, rate: u32, depth: u8) -> Vec<u8> {
    let block = match samples {
        4096 => 12,
        1..=256 => 6,
        _ => 7,
    };
    let rates = [0,88200,176400,192000,8000,16000,22050,24000,32000,44100,48000,96000];
    let freq = rates.iter().position(|&v| v == rate).map_or_else(|| {
        if rate.is_multiple_of(1000) && rate <= 255000 { 12 }
        else if rate <= 65535 { 13 }
        else if rate.is_multiple_of(10) && rate <= 655350 { 14 }
        else { 0 }
    }, |i| i as u8);
    let bits = [0,8,12,0,16,20,24,32].iter().position(|&v| v == depth).unwrap_or(0) as u8;
    let mut out = vec![255,248,block<<4 | freq,assignment<<4 | bits<<1];
    number(&mut out,index);
    if block == 6 { out.push((samples-1) as u8); }
    if block == 7 { out.extend_from_slice(&((samples-1) as u16).to_be_bytes()); }
    match freq {
        12 => out.push((rate/1000) as u8),
        13 => out.extend_from_slice(&(rate as u16).to_be_bytes()),
        14 => out.extend_from_slice(&((rate/10) as u16).to_be_bytes()),
        _ => (),
    }
    out.push(crc8(&out));
    out
}

fn sample(b: &[u8]) -> i64 {
    let mut bytes = [if b[b.len()-1] & 128 == 0 { 0 } else { 255 };4];
    bytes[..b.len()].copy_from_slice(b);
    i64::from(i32::from_le_bytes(bytes))
}

fn planes_for(n: usize, channels: u8) -> Vec<Vec<i64>> {
    // Cloning an empty Vec discards its reservation.
    (0..channels).map(|_| Vec::with_capacity(n)).collect()
}

fn frame(pcm: &[u8], rate: u32, channels: u8, depth: u8, index: u32) -> Vec<u8> {
    let bytes = usize::from(depth.div_ceil(8));
    let n = pcm.len()/bytes/usize::from(channels);
    let mut planes = planes_for(n,channels);
    for row in pcm.chunks_exact(usize::from(channels)*bytes) {
        for (p,b) in planes.iter_mut().zip(row.chunks_exact(bytes)) { p.push(sample(b)); }
    }
    let mut parts: Vec<_> = planes.iter().map(|p| subframe::encode(p,depth)).collect();
    let (assignment,indices) = if channels == 2 {
        let mut side = Vec::with_capacity(n);
        let mut mid = Vec::with_capacity(n);
        for (&l,&r) in planes[0].iter().zip(&planes[1]) {
            side.push(l-r);
            mid.push((l+r)>>1);
        }
        parts.push(subframe::encode(&side,depth+1));
        parts.push(subframe::encode(&mid,depth));
        let mut best = (1,vec![0,1]);
        let mut cost = parts[0].len()+parts[1].len();
        for (tag,a,b) in [(8,0,2),(9,2,1),(10,3,2)] {
            let size = parts[a].len()+parts[b].len();
            if size < cost { best = (tag,vec![a,b]); cost = size; }
        }
        best
    } else { (channels-1,(0..parts.len()).collect()) };
    let mut out = header(index,n,assignment,rate,depth);
    let mut data = Bits::default();
    for i in indices { data.append(&parts[i]); }
    out.extend_from_slice(&data.bytes);
    out.extend_from_slice(&crc16(&out).to_be_bytes());
    out
}

/// Interleaved signed little-endian PCM in RFC 9639 channel order. Each
/// sample occupies the minimum whole number of bytes, sign extended.
pub fn encode(pcm: &[u8], rate: u32, channels: u8, depth: u8) -> R<Vec<u8>> {
    if !(1..=0xfffff).contains(&rate) || !(1..=8).contains(&channels) || !(4..=32).contains(&depth) {
        return Err(unsupported("unsupported_format","FLAC requires 1..1048575 Hz, 1..8 channels and 4..32 bits"));
    }
    let bytes = usize::from(depth.div_ceil(8));
    let stride = bytes*usize::from(channels);
    if pcm.is_empty() || !pcm.len().is_multiple_of(stride) {
        return Err(corrupt("invalid_bitstream","FLAC input is empty or ends inside a sample group"));
    }
    let total = (pcm.len()/stride) as u64;
    if total >= 1<<36 { return Err(unsupported("unsupported_format","FLAC exceeds 36-bit sample count")); }
    let bound = 1i64 << (depth-1);
    if !depth.is_multiple_of(8) && pcm.chunks_exact(bytes).any(|b| !(-bound..bound).contains(&sample(b))) {
        return Err(corrupt("invalid_bitstream","FLAC sample outside declared bit depth"));
    }
    let mut md5 = Md5::default();
    md5.update(pcm);
    let mut out = b"fLaC\x80\0\0\x22".to_vec();
    let block = total.clamp(16,4096) as u16;
    out.extend_from_slice(&block.to_be_bytes());
    out.extend_from_slice(&block.to_be_bytes());
    out.resize(18,0);
    let info = u64::from(rate)<<44 | u64::from(channels-1)<<41 | u64::from(depth-1)<<36 | total;
    out.extend_from_slice(&info.to_be_bytes());
    out.extend_from_slice(&md5.finish());
    let (mut min,mut max) = (u32::MAX,0u32);
    let mut store = |f: Vec<u8>| {
        min = min.min(f.len() as u32);
        max = max.max(f.len() as u32);
        out.extend_from_slice(&f);
        Ok(())
    };
    let chunks = pcm.chunks(4096*stride).enumerate();
    if chunks.len() < 4 {
        for (i,chunk) in chunks {
            store(frame(chunk,rate,channels,depth,i as u32))?;
        }
    } else {
        use crate::parallel::{in_order, processors, Helpers};
        let workers = processors().min(chunks.len()).min(8);
        let helpers = Helpers::new(workers-1);
        in_order(&helpers, |(i,chunk)| frame(chunk,rate,channels,depth,i as u32),
            store, |push,_| {
                for (i,chunk) in chunks { push((i,chunk),chunk.len())?; }
                Ok(())
            })?;
    }
    out[12..15].copy_from_slice(&min.to_be_bytes()[1..]);
    out[15..18].copy_from_slice(&max.to_be_bytes()[1..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_every_channel_before_deinterleaving() {
        let planes = planes_for(4096,8);
        assert_eq!(planes.len(),8);
        assert!(planes.iter().all(|p| p.is_empty() && p.capacity() >= 4096));
    }

    #[test]
    fn one_sample_streaminfo() {
        let file = encode(&[0x80;8],48000,8,8).unwrap();
        assert_eq!(&file[8..12],&[0,16,0,16]);
        let length = ((file.len()-42) as u32).to_be_bytes();
        assert_eq!(&file[12..15],&length[1..]);
        assert_eq!(&file[15..18],&length[1..]);
        let info = u64::from_be_bytes(file[18..26].try_into().unwrap());
        assert_eq!(info >> 44,48000);
        assert_eq!((info >> 41) & 7,7);
        assert_eq!((info >> 36) & 31,7);
        assert_eq!(info & ((1<<36)-1),1);
        assert_eq!(crc16(&file[42..]),0);
    }

    #[test]
    fn coded_number_boundaries() {
        for (n,bytes) in [(127,vec![127]),(128,vec![194,128]),(2047,vec![223,191]),
            (2048,vec![224,160,128]),(65536,vec![240,144,128,128]),
            (0x7fffffff,vec![253,191,191,191,191,191])] {
            let mut out = Vec::new();
            number(&mut out,n);
            assert_eq!(out,bytes);
        }
    }

    #[test]
    fn non_aligned_concatenation() {
        let mut a = Bits::default();
        let mut b = Bits::default();
        a.put(5,3);
        b.put(0xabc,12);
        a.append(&b);
        a.zeros(2);
        a.put(1,1);
        assert_eq!(a.len(),18);
        assert_eq!(a.bytes,[181,120,64]);
    }

    #[test]
    fn documented_crc_polynomials() {
        assert_eq!(crc8(b"123456789"),0xf4);
        assert_eq!(crc16(b"123456789"),0xfee8);
        assert_eq!(crc8(&header(130,17,1,44100,16)),0);
    }

    #[test]
    fn refuse_invalid_pcm() {
        assert!(encode(&[0;9],48000,9,8).is_err());
        assert!(encode(&[0;5],48000,1,33).is_err());
        for (data,rate,ch,bits) in [(&[1u8][..],0,1,8),(&[1],1,9,8),(&[1],1,0,16),
            (&[128],1,1,4),(&[1],1,1,16),(&[],1,1,16),(&[0,0],1,1,33)] {
            assert!(encode(data,rate,ch,bits).is_err());
        }
    }
}
