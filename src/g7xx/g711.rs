//! ITU-T G.711 tables 1a/b and 2a/b. Scale the 13- and 14-bit
//! uniform codes to the high bits of a signed 16-bit sample.

pub(super) fn decode(x:u8,alaw:bool) -> i16 {
    let bits = if alaw { x^0x55 } else { x^0x7f };
    let q = i32::from(bits&15);
    let exp = (bits>>4)&7;
    let magnitude = if alaw {
        if exp == 0 { 16*q+8 } else { (16*q+264) << (exp-1) }
    } else {
        ((8*q+132)<<exp)-132
    };
    if bits&128 == 0 { -magnitude as i16 } else { magnitude as i16 }
}

// Both laws ignore at least the low two bits of signed linear PCM.
// Derive the complete decision table at compile time from the intervals.
pub(super) fn encode(x:i16,alaw:bool) -> u8 {
    static A: [u8;16384] = decisions(true);
    static MU: [u8;16384] = decisions(false);
    let table = if alaw { &A } else { &MU };
    table[(x as u16>>2) as usize]
}

const fn decisions(alaw:bool) -> [u8;16384] {
    let mut table = [0;16384];
    let mut i = 0;
    while i < table.len() {
        table[i] = interval((i<<2) as i16,alaw);
        i += 1;
    }
    table
}

const fn interval(x:i16,alaw:bool) -> u8 {
    let sign = if x < 0 { 0 } else { 128 };
    if alaw {
        let m = if x < 0 { !x } else { x } as u16;
        let exp = (m|255).ilog2()-7;
        let q = (m>>(4+exp.saturating_sub(1)))&15;
        (sign | (exp as u8)<<4 | q as u8)^0x55
    } else {
        let mag = ((x as i32)>>2).unsigned_abs();
        let m = (if mag > 8158 { 8158 } else { mag })+33;
        let exp = m.ilog2()-5;
        let q = (m>>(exp+1))&15;
        (sign | (exp as u8)<<4 | q as u8)^0x7f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_cover_every_sample() {
        for a in [false,true] {
            for x in i16::MIN..=i16::MAX { assert_eq!(encode(x,a),interval(x,a)); }
        }
    }

    #[test]
    fn endpoints_and_silence() {
        for (a,positive,negative,small,large) in [(true,0xd5,0x55,8,32256),(false,255,127,0,32124)] {
            assert_eq!(decode(positive,a),small);
            assert_eq!(decode(negative,a),-small);
            assert_eq!(decode(encode(i16::MAX,a),a),large);
            assert_eq!(decode(encode(i16::MIN,a),a),-large);
        }
    }

    #[test]
    fn every_reconstruction_level_is_stable() {
        for a in [false,true] {
            for code in 0..=255 {
                let x = decode(code,a);
                assert_eq!(encode(x,a),if !a && code == 127 { 255 } else { code });
            }
        }
    }
}
