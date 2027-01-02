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

pub(super) fn encode(x:i16,alaw:bool) -> u8 {
    let sign = if x < 0 { 0 } else { 128 };
    if alaw {
        let m = if x < 0 { !x } else { x } as u16;
        let exp = (m|255).ilog2()-7;
        let q = (m>>(4+exp.saturating_sub(1)))&15;
        (sign | (exp as u8)<<4 | q as u8)^0x55
    } else {
        let m = (i32::from(x)>>2).unsigned_abs().min(8158)+33;
        let exp = m.ilog2()-5;
        let q = (m>>(exp+1))&15;
        (sign | (exp as u8)<<4 | q as u8)^0x7f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
