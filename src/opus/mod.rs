//! Opus packets, RFC 6716 with the framing corrections of RFC 8251.
use crate::{corrupt, PErr, R};

pub mod celt;
mod tables;
mod lpc;
mod silk;
mod encode;
pub use encode::{Encoder, Encoded, PacketEncoder, RateControl, Coding};
mod synthesis;
mod narrow;
mod loss;
pub use synthesis::{Decoder, Audio};
mod range;

fn invalid(s: &str) -> PErr {
    corrupt("invalid_bitstream",&format!("Opus: {s}"))
}

pub struct Packet<'a> {
    /// Configuration number from RFC 6716 Table 2.
    pub config: u8,
    pub stereo: bool,
    /// Duration per frame in samples at 48 kHz.
    pub duration: usize,
    pub frames: Vec<&'a [u8]>,
}

fn byte(data: &mut &[u8]) -> R<usize> {
    let (&v,rest) = data.split_first().ok_or_else(|| invalid("truncated packet header"))?;
    *data = rest;
    Ok(usize::from(v))
}

/// Parse a single packet with an externally supplied boundary (§3).
pub fn parse(packet: &[u8]) -> R<Packet<'_>> {
    let mut data = packet;
    let toc = byte(&mut data)? as u8;
    let config = toc >> 3;
    let duration = match config {
        0..=11 => [480,960,1920,2880][config as usize % 4],
        12..=15 => 480 << (config & 1),
        _ => 120 << (config & 3),
    };
    let (count,vbr) = match toc & 3 {
        0 => (1,false),
        1 => (2,false),
        2 => (2,true),
        _ => {
            let h = byte(&mut data)?;
            if h & 64 != 0 {
                loop {
                    let v = byte(&mut data)?;
                    let n = data.len().checked_sub(v.min(254))
                        .ok_or_else(|| invalid("padding exceeds packet"))?;
                    data = &data[..n];
                    if v < 255 { break; }
                }
            }
            (h & 63,h & 128 != 0)
        }
    };
    if count == 0 || count*duration > 5760 {
        return Err(invalid(&format!("frame count {count} for configuration {config}")));
    }
    let mut sizes = [0;48];
    if vbr {
        let mut sum = 0;
        for size in &mut sizes[..count-1] {
            let first = byte(&mut data)?;
            *size = if first < 252 { first } else { first + 4*byte(&mut data)? };
            sum += *size;
        }
        sizes[count-1] = data.len().checked_sub(sum).ok_or_else(|| invalid("VBR lengths exceed packet"))?;
    } else {
        if !data.len().is_multiple_of(count) { return Err(invalid("unequal CBR frame lengths")); }
        sizes[..count].fill(data.len()/count);
    }
    let mut frames = Vec::with_capacity(count);
    for &n in &sizes[..count] {
        if n > 1275 { return Err(invalid(&format!("frame {} has {n} bytes",frames.len()))); }
        let (frame,rest) = data.split_at(n);
        frames.push(frame);
        data = rest;
    }
    Ok(Packet { config, stereo: toc & 4 != 0, duration, frames })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths() {
        let p = parse(&[0x7f,0xc2,1,1,25,27,28,0]).unwrap();
        assert_eq!(p.config,15);
        assert!(p.stereo);
        assert_eq!(p.duration,960);
        assert_eq!(p.frames,[&[25][..],&[27,28]]);
        let mut v = vec![2,252,1];
        v.extend([0;257]);
        assert_eq!(parse(&v).unwrap().frames[0].len(),256);
        let mut v = vec![3,65,255,1,9];
        v.extend([42;255]);
        assert_eq!(parse(&v).unwrap().frames,[&[9]]);
    }

    #[test]
    fn packet_limits() {
        for b in [&[][..],&[1,1],&[2,2,0],&[3],&[3,0],&[3,65,255],&[2,252],&[27,3],&[3,130,2,7]] {
            assert!(parse(b).is_err());
        }
        assert!(parse(&[0;1277]).is_err());
        assert_eq!(parse(&[0;1276]).unwrap().frames[0].len(),1275);
        assert_eq!(parse(&[131,48]).unwrap().frames.len(),48);
        assert!(parse(&[131,49]).is_err());
    }
}
