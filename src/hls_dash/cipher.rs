//! FIPS 197 sections 4–5, SP 800-38A section 6.2 and RFC 8216 section 4.3.2.4.
use super::{bad,R};

type Block = [u8;16];

fn double(x:u8) -> u8 { (x<<1)^(0x1b & 0u8.wrapping_sub(x>>7)) }

fn product(mut a:u8,mut b:u8) -> u8 {
    let mut out = 0;
    for _ in 0..8 {
        out^=a&0u8.wrapping_sub(b&1);
        a = double(a);
        b>>=1;
    }
    out
}

// Compute the inverse with a fixed schedule and no secret-indexed tables.
fn sub(a:u8) -> u8 {
    let mut x = a;
    let mut y = 1;
    for _ in 0..7 {
        x = product(x,x);
        y = product(y,x);
    }
    y^y.rotate_left(1)^y.rotate_left(2)^y.rotate_left(3)^y.rotate_left(4)^0x63
}

pub(super) struct Aes { keys:[Block;11] }

impl Aes {
    pub fn new(key:Block) -> Self {
        let mut keys = [[0;16];11];
        keys[0] = key;
        let mut constant = 1;
        for i in 1..=10 {
            let old = keys[i-1];
            let mut word = [old[13],old[14],old[15],old[12]].map(sub);
            word[0]^=constant;
            constant = double(constant);
            for j in 0..16 {
                word[j%4]^=old[j];
                keys[i][j] = word[j%4];
            }
        }
        Self { keys }
    }

    fn block(&self,mut state:Block) -> Block {
        for (s,k) in state.iter_mut().zip(self.keys[0]) { *s^=k; }
        for round in 1..=10 {
            let prev = state;
            for col in 0..4 {
                let mut x = [0,1,2,3].map(|row| sub(prev[((col+row)%4)*4+row]));
                if round!=10 {
                    let total = x.iter().fold(0,|a,b| a^b);
                    x = [0,1,2,3].map(|i| x[i]^total^double(x[i]^x[(i+1)%4]));
                }
                for j in 0..4 { state[col*4+j] = x[j]^self.keys[round][col*4+j]; }
            }
        }
        state
    }

    // SP 800-38A Appendix C, first method.
    pub fn vector(&self,nonce:u128) -> Block { self.block(nonce.to_be_bytes()) }

    fn cbc(&self,data:&mut [u8],mut chain:Block,period:usize) {
        for chunk in data.chunks_exact_mut(16).step_by(period) {
            for (a,&b) in chain.iter_mut().zip(chunk.iter()) { *a^=b; }
            chain = self.block(chain);
            chunk.copy_from_slice(&chain);
        }
    }

    pub fn segment(&self,data:&mut Vec<u8>,iv:Block) {
        let padding = 16-data.len()%16;
        data.resize(data.len()+padding,padding as u8);
        self.cbc(data,iv,1);
    }

    /// Return the clear/protected byte counts for the sample auxiliary
    /// information. The pattern restarts for each protected AVC NAL.
    pub fn sample(&self,data:&mut [u8],iv:Block,length:usize) -> R<Vec<(u16,u32)>> {
        if length==0 {
            self.cbc(data,iv,1);
            return Ok(Vec::new());
        }
        let mut at = 0;
        let mut pairs = Vec::new();
        let mut clear = 0;
        while at<data.len() {
            let mut n = 0usize;
            for &b in data.get(at..at+length).ok_or_else(|| bad("short AVC NAL length"))? {
                n = n*256+b as usize;
            }
            at+=length;
            if n==0 || n>data.len()-at { return Err(bad("AVC NAL exceeds sample")); }
            let protected = matches!(data[at]&31,1|5) && n>48;
            clear+=length+if protected { 32 } else { n };
            while clear>65535 {
                pairs.push((65535,0));
                clear-=65535;
                if pairs.len()>39 { return Err(bad("cbcs sample auxiliary data exceeds saiz")); }
            }
            if protected {
                self.cbc(&mut data[at+32..at+n],iv,10);
                pairs.push((clear as u16,(n-32) as u32));
                clear = 0;
            }
            if pairs.len()>39 { return Err(bad("too many encrypted AVC regions in sample")); }
            at+=n;
        }
        if clear!=0 { pairs.push((clear as u16,0)); }
        Ok(pairs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nist_cbc() {
        let key = 0x2b7e151628aed2a6abf7158809cf4f3cu128.to_be_bytes();
        let iv = std::array::from_fn(|i| i as u8);
        let mut data = [0x6bc1bee22e409f96e93d7e117393172au128,0xae2d8a571e03ac9c9eb76fac45af8e51].map(u128::to_be_bytes).concat();
        Aes::new(key).segment(&mut data,iv);
        assert_eq!(data[..16],0x7649abac8119b246cee98e9b12e9197du128.to_be_bytes());
        assert_eq!(data[16..32],0x5086cb9b507219ee95db113a917678b2u128.to_be_bytes());
        assert_eq!(data.len(),48);
    }
}
