//! Mono G.711 and G.726 at 8 kHz and G.722 at 16 kHz.
//! Each call starts from the recommendation's initial state.
mod g711;
mod g722;
mod g726;

use crate::{corrupt, unsupported, R};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Codec {
    Alaw,
    Mulaw,
    /// Six, seven or eight audio bits in the high bits of each octet.
    G722(u8),
    /// Two to five bits, packed most significant bit first.
    G726(u8),
}

impl Codec {
    pub fn parse(name:&str) -> R<Self> {
        match name {
            "alaw" => Ok(Self::Alaw),
            "mulaw" => Ok(Self::Mulaw),
            "g722-6" => Ok(Self::G722(6)),
            "g722-7" => Ok(Self::G722(7)),
            "g722-8" => Ok(Self::G722(8)),
            "g726-2" => Ok(Self::G726(2)),
            "g726-3" => Ok(Self::G726(3)),
            "g726-4" => Ok(Self::G726(4)),
            "g726-5" => Ok(Self::G726(5)),
            _ => Err(unsupported("unsupported_codec","expected alaw, mulaw, g722-6..8 or g726-2..5")),
        }
    }
}

fn check(bits:u8, count:usize,encode:bool) -> R<()> {
    if !(2..=5).contains(&bits) {
        return Err(unsupported("unsupported_format","G.726 requires two to five bits per code"));
    }
    let valid = if encode { count%8*usize::from(bits)%8 == 0 }
        else { count%usize::from(bits)*8%usize::from(bits) == 0 };
    if !valid { return Err(corrupt("invalid_bitstream","G.726 incomplete group of packed codes")); }
    Ok(())
}

fn pack(codes:&[u8],bits:u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pending = 0u16;
    let mut n = 0;
    for &v in codes {
        pending = pending<<bits | u16::from(v);
        n += bits;
        if n >= 8 {
            n -= 8;
            out.push((pending>>n) as u8);
        }
    }
    out
}

fn unpack(data:&[u8],bits:u8) -> Vec<u8> {
    let mut codes = Vec::new();
    let mut pending = 0u16;
    let mut n = 0;
    for &v in data {
        pending = pending<<8 | u16::from(v);
        n += 8;
        while n >= bits {
            n -= bits;
            codes.push(((pending>>n)&((1<<bits)-1)) as u8);
        }
    }
    codes
}

/// Encode signed linear PCM. No padding samples are added.
pub fn encode(pcm:&[i16],codec:Codec) -> R<Vec<u8>> {
    Ok(match codec {
        Codec::Alaw | Codec::Mulaw =>
            pcm.iter().map(|&x| g711::encode(x,codec==Codec::Alaw)).collect(),
        Codec::G722(bits @ 6..=8) => {
            if pcm.len()%2 != 0 {
                return Err(corrupt("invalid_bitstream","G.722 requires complete PCM pairs"));
            }
            let mut data = g722::encode(pcm,bits);
            for v in &mut data { *v <<= 8-bits; }
            data
        }
        Codec::G722(_) => return Err(unsupported("unsupported_format","G.722 requires six to eight bits per code")),
        Codec::G726(bits) => {
            check(bits,pcm.len(),true)?;
            pack(&g726::encode(pcm,bits),bits)
        }
    })
}

/// Decode to signed linear PCM. Unused G.722 low bits carry no audio.
pub fn decode(data:&[u8],codec:Codec) -> R<Vec<i16>> {
    Ok(match codec {
        Codec::Alaw | Codec::Mulaw =>
            data.iter().map(|&x| g711::decode(x,codec==Codec::Alaw)).collect(),
        Codec::G722(bits @ 6..=8) => {
            if bits == 8 { g722::decode(data,bits) } else {
                let codes:Vec<_> = data.iter().map(|x| x>>(8-bits)).collect();
                g722::decode(&codes,bits)
            }
        }
        Codec::G722(_) => return Err(unsupported("unsupported_format","G.722 requires six to eight bits per code")),
        Codec::G726(bits) => {
            check(bits,data.len(),false)?;
            g726::decode(&unpack(data,bits),bits)
        }
    })
}

/// Decode G.726 to an A-law or µ-law stream with synchronous coding
/// adjustment. Linear PCM output does not use this adjustment.
pub fn decode_law(data:&[u8],bits:u8,law:Codec) -> R<Vec<u8>> {
    check(bits,data.len(),false)?;
    if !matches!(law,Codec::Alaw|Codec::Mulaw) {
        return Err(unsupported("unsupported_format","G.726 companded output requires a G.711 law"));
    }
    Ok(g726::decode_law(&unpack(data,bits),bits,law==Codec::Alaw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codeword_boundaries() {
        assert_eq!(pack(&[1,2,3,0],2),[0x6c]);
        assert_eq!(unpack(&[0x12,0x34],4),[1,2,3,4]);
        for bits in 2..=5 {
            let codes:Vec<_> = (0..=255).map(|v| v&((1<<bits)-1)).collect();
            assert_eq!(unpack(&pack(&codes,bits),bits),codes);
        }
    }

    #[test]
    fn incomplete_input_and_unknown_rates() {
        assert!(decode(&[0],Codec::G726(3)).is_err());
        assert!(encode(&[0],Codec::G722(8)).is_err());
        for codec in [Codec::G726(0),Codec::G726(6),Codec::G722(5),Codec::G722(255)] {
            assert!(encode(&[0;8],codec).is_err());
            assert!(decode(&[0;8],codec).is_err());
        }
    }

    #[test]
    fn auxiliary_bits_do_not_change_audio() {
        for bits in [6,7] {
            let codec = Codec::G722(bits);
            let mut data = encode(&[123;80],codec).unwrap();
            let expected = decode(&data,codec).unwrap();
            for b in &mut data { *b |= (1<<(8-bits))-1; }
            assert_eq!(decode(&data,codec).unwrap(),expected);
        }
    }
}
