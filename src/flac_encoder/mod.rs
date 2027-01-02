//! Native FLAC streams with fixed blocking, as specified by RFC 9639.
mod rice;
mod subframe;

use crate::parallel::{in_order, processors, Helpers};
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

/// The samples of a frame, which all but the last one have.
const BLOCK: usize = 4096;

/// Interleaved signed little-endian PCM in RFC 9639 channel order. Each
/// sample occupies the minimum whole number of bytes, sign extended.
pub fn encode(pcm: &[u8], rate: u32, channels: u8, depth: u8) -> R<Vec<u8>> {
    let stride = usize::from(depth.div_ceil(8))*usize::from(channels);
    let total = if stride == 0 { 0 } else { pcm.len()/stride };
    let mut encoder = Encoder::new(rate,channels,depth,total as u64,None)?;
    let mut out = encoder.head().to_vec();
    let mut store = |f: Vec<u8>| { out.extend_from_slice(&f); Ok(()) };
    encoder.add(pcm,&mut store)?;
    encoder.finish(&mut store)?;
    let head = encoder.head();
    out[..head.len()].copy_from_slice(&head);
    Ok(out)
}

/// The same for sound that comes in parts, so that the memory does not grow with its length.
/// The frames are encoded side by side on all processors.
pub struct Encoder {
    rate: u32,
    channels: u8,
    depth: u8,
    /// The samples of each channel, which have to be known from the beginning.
    total: u64,
    /// The loudspeakers of the channels, like in a WAV file, if they are not the usual ones.
    mask: Option<u32>,
    helpers: Helpers,
    waiting: Vec<u8>,
    frames: u32,
    added: u64,
    smallest: u32,
    largest: u32,
    md5: Md5,
    sum: [u8;16],
}

impl Encoder {
    pub fn new(rate: u32, channels: u8, depth: u8, total: u64, mask: Option<u32>) -> R<Encoder> {
        if !(1..=0xfffff).contains(&rate) || !(1..=8).contains(&channels) || !(4..=32).contains(&depth) {
            return Err(unsupported("unsupported_format","FLAC requires 1..1048575 Hz, 1..8 channels and 4..32 bits"));
        }
        if total >= 1<<36 { return Err(unsupported("unsupported_format","FLAC exceeds 36-bit sample count")); }
        if total == 0 { return Err(corrupt("invalid_bitstream","FLAC input is empty or ends inside a sample group")); }
        let helpers = Helpers::new(processors().min(8)-1);
        Ok(Encoder { rate, channels, depth, total, mask, helpers, waiting: Vec::new(), frames: 0, added: 0,
            smallest: u32::MAX, largest: 0, md5: Md5::default(), sum: [0;16] })
    }

    /// What lies in front of the frames. Its length never changes, and after
    /// [`Encoder::finish`] it also states the sizes of the frames and the checksum.
    pub fn head(&self) -> Vec<u8> {
        let mut out = b"fLaC".to_vec();
        out.extend_from_slice(&[if self.mask.is_none() { 0x80 } else { 0 },0,0,0x22]);
        let block = self.total.clamp(16,BLOCK as u64) as u16;
        out.extend_from_slice(&block.to_be_bytes());
        out.extend_from_slice(&block.to_be_bytes());
        // 0 says that a size is not known.
        for size in [if self.largest == 0 { 0 } else { self.smallest },self.largest] { out.extend_from_slice(&size.to_be_bytes()[1..]); }
        let info = u64::from(self.rate)<<44 | u64::from(self.channels-1)<<41 | u64::from(self.depth-1)<<36 | self.total;
        out.extend_from_slice(&info.to_be_bytes());
        out.extend_from_slice(&self.sum);
        if let Some(mask) = self.mask {
            // §8.6.2. The name of the program that has written the file stays empty.
            let text = format!("WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x{mask:04X}");
            let block = [&[0;4][..],&1u32.to_le_bytes(),&(text.len() as u32).to_le_bytes(),text.as_bytes()].concat();
            out.extend_from_slice(&[0x84]);
            out.extend_from_slice(&(block.len() as u32).to_be_bytes()[1..]);
            out.extend_from_slice(&block);
        }
        out
    }

    /// Take the next samples, in the form of [`encode`]. `store` gets the frames that are full.
    pub fn add(&mut self, pcm: &[u8], store: &mut impl FnMut(Vec<u8>) -> R<()>) -> R<()> {
        let bytes = usize::from(self.depth.div_ceil(8));
        let stride = bytes*usize::from(self.channels);
        if !pcm.len().is_multiple_of(stride) {
            return Err(corrupt("invalid_bitstream","FLAC input is empty or ends inside a sample group"));
        }
        let bound = 1i64 << (self.depth-1);
        if !self.depth.is_multiple_of(8) && pcm.chunks_exact(bytes).any(|b| !(-bound..bound).contains(&sample(b))) {
            return Err(corrupt("invalid_bitstream","FLAC sample outside declared bit depth"));
        }
        self.md5.update(pcm);
        self.added += (pcm.len()/stride) as u64;
        self.waiting.extend_from_slice(pcm);
        let full = self.waiting.len() - self.waiting.len()%(BLOCK*stride);
        self.store(full,store)
    }

    /// Store the last frame, which can be shorter than the others.
    pub fn finish(&mut self, store: &mut impl FnMut(Vec<u8>) -> R<()>) -> R<()> {
        self.store(self.waiting.len(),store)?;
        if self.added != self.total {
            let message = format!("{} samples were announced for FLAC, and {} have come",self.total,self.added);
            return Err(crate::io_err("backend_failure",&message));
        }
        self.sum = std::mem::take(&mut self.md5).finish();
        Ok(())
    }

    /// The MD5 checksum of all samples, which are then complete.
    pub fn checksum(&self) -> [u8;16] { self.sum }

    fn store(&mut self, length: usize, store: &mut impl FnMut(Vec<u8>) -> R<()>) -> R<()> {
        let size = BLOCK*usize::from(self.depth.div_ceil(8))*usize::from(self.channels);
        let (rate,channels,depth) = (self.rate,self.channels,self.depth);
        let chunks = (self.frames..).zip(self.waiting[..length].chunks(size));
        let (smallest,largest,frames) = (&mut self.smallest,&mut self.largest,&mut self.frames);
        in_order(&self.helpers, |(i,chunk)| frame(chunk,rate,channels,depth,i),
            |f: Vec<u8>| {
                *smallest = (*smallest).min(f.len() as u32);
                *largest = (*largest).max(f.len() as u32);
                *frames += 1;
                store(f)
            }, |push,_| {
                for (i,chunk) in chunks { push((i,chunk),chunk.len())?; }
                Ok(())
            })?;
        self.waiting.drain(..length);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sound_in_parts_gives_the_same_file() {
        let pcm: Vec<u8> = (0..3*2*20001u32).map(|i| (i.wrapping_mul(i)/7919) as u8).collect();
        let whole = super::encode(&pcm,48000,2,24).unwrap();
        for size in [6,6*4096,6*4099] {
            let mut encoder = super::Encoder::new(48000,2,24,20001,None).unwrap();
            let mut frames = Vec::new();
            let mut store = |frame: Vec<u8>| { frames.extend(frame); Ok(()) };
            let stream = [&encoder.head()[..]].concat();
            for part in pcm.chunks(size) { encoder.add(part,&mut store).unwrap(); }
            encoder.finish(&mut store).unwrap();
            assert_eq!(stream.len(),encoder.head().len());
            assert!([encoder.head(),frames].concat()==whole,"{size}");
        }
    }

    #[test]
    fn the_loudspeakers_are_stated() {
        let mut encoder = super::Encoder::new(48000,4,16,1,Some(0x107)).unwrap();
        encoder.add(&[1;8],&mut |_| Ok(())).unwrap();
        encoder.finish(&mut |_| Ok(())).unwrap();
        assert_eq!(crate::flac_file::stated_mask(&encoder.head()[4..],4),Some(0x107));
    }

    #[test]
    fn the_number_of_samples_has_to_be_right() {
        let mut encoder = super::Encoder::new(48000,1,16,3,None).unwrap();
        encoder.add(&[0;4],&mut |_| Ok(())).unwrap();
        assert!(encoder.finish(&mut |_| Ok(())).is_err());
    }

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
