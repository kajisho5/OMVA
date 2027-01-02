//! SRT draft section 6. PBKDF2-HMAC-SHA1 is used solely for the
//! protocol's wrapping key. Key material must come from the caller.
use super::{bad,word,R};

fn sha1(data:&[u8]) -> [u8;20] {
    // FIPS 180-4 sections 4.1.1, 4.2.1, 5.3.1, 6.1.2.
    let mut h = [0x67452301u32,0xefcdab89,0x98badcfe,0x10325476,0xc3d2e1f0];
    let mut padded = data.to_vec();
    padded.push(128);
    padded.resize((padded.len()+8).next_multiple_of(64)-8,0);
    padded.extend((data.len() as u64*8).to_be_bytes());
    for block in padded.chunks_exact(64) {
        let mut w = [0u32;80];
        for (out,p) in w.iter_mut().zip(block.chunks_exact(4)) { *out = word(p); }
        for i in 16..80 { w[i] = (w[i-3]^w[i-8]^w[i-14]^w[i-16]).rotate_left(1); }
        let [mut a,mut b,mut c,mut d,mut e] = h;
        for (i,x) in w.into_iter().enumerate() {
            let (f,k) = match i/20 {
                0 => ((b&c)^(!b&d),0x5a827999),
                1 => (b^c^d,0x6ed9eba1),
                2 => ((b&c)^(c&d)^(b&d),0x8f1bbcdc),
                _ => (b^c^d,0xca62c1d6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(x);
            [a,b,c,d,e] = [t,a,b.rotate_left(30),c,d];
        }
        for (s,x) in h.iter_mut().zip([a,b,c,d,e]) { *s = s.wrapping_add(x); }
    }
    let mut digest = [0;20];
    for (p,x) in digest.chunks_exact_mut(4).zip(h) { p.copy_from_slice(&x.to_be_bytes()); }
    digest
}

fn derive(password:&[u8],salt:&[u8],rounds:usize,len:usize) -> Vec<u8> {
    let mut key = [0u8;64];
    if password.len()>64 { key[..20].copy_from_slice(&sha1(password)); }
    else { key[..password.len()].copy_from_slice(password); }
    let hmac = |data:&[u8]| {
        let mut inner = key.map(|x| x^0x36).to_vec();
        inner.extend(data);
        let mut outer = key.map(|x| x^0x5c).to_vec();
        outer.extend(sha1(&inner));
        sha1(&outer)
    };
    let mut result = Vec::new();
    for i in 1..=len.div_ceil(20) {
        let mut first = salt.to_vec();
        first.extend((i as u32).to_be_bytes());
        let mut u = hmac(&first);
        let mut total = u;
        for _ in 1..rounds {
            u = hmac(&u);
            for (a,b) in total.iter_mut().zip(u) { *a^=b; }
        }
        result.extend(total);
    }
    result.truncate(len);
    result
}

type Block = [u8;16];
fn double(x:u8) -> u8 { (x<<1)^(0x1b&0u8.wrapping_sub(x>>7)) }
fn mul(mut a:u8,mut b:u8) -> u8 {
    let mut result = 0;
    for _ in 0..8 {
        result^=a&0u8.wrapping_sub(b&1);
        b>>=1;
        a = double(a);
    }
    result
}
fn inverse(mut x:u8) -> u8 {
    let mut y = 1;
    for _ in 0..7 { x = mul(x,x); y = mul(y,x); }
    y
}
fn sub(x:u8) -> u8 {
    let y = inverse(x);
    y^y.rotate_left(1)^y.rotate_left(2)^y.rotate_left(3)^y.rotate_left(4)^0x63
}
fn un_sub(x:u8) -> u8 {
    inverse(x.rotate_left(1)^x.rotate_left(3)^x.rotate_left(6)^5)
}

// Live TS bursts can exceed the receive deadline if every field
// multiplication is serial. Evaluate the same FIPS 197 SubBytes
// equations on all 16 byte lanes, with no secret-indexed table.
fn substitute(state:Block) -> Block {
    const ONES:u128 = u128::MAX/255;
    fn product(mut x:u128,mut y:u128) -> u128 {
        let mut z = 0;
        for _ in 0..8 {
            z^=x&((y&ONES)*255);
            y = (y>>1)&(ONES*127);
            x = ((x&(ONES*127))<<1)^(((x>>7)&ONES)*0x1b);
        }
        z
    }
    let mut x = u128::from_le_bytes(state);
    let mut y = ONES;
    for _ in 0..7 { x = product(x,x); y = product(y,x); }
    let mut z = y^(ONES*0x63);
    for _ in 0..4 {
        y = ((y&(ONES*127))<<1)|((y>>7)&ONES);
        z^=y;
    }
    z.to_le_bytes()
}

struct Aes { keys:Vec<Block> }
impl Aes {
    fn new(key:&[u8]) -> R<Self> {
        if !matches!(key.len(),16|24|32) { return Err(bad("expected 16, 24 or 32 AES key bytes")); }
        let nk = key.len()/4;
        let mut words = key.chunks_exact(4).map(|v| <[u8;4]>::try_from(v).unwrap()).collect::<Vec<_>>();
        let mut rc = 1;
        for i in nk..4*(nk+7) {
            let mut w = words[i-1];
            if i%nk==0 {
                w.rotate_left(1);
                w = w.map(sub);
                w[0]^=rc;
                rc = double(rc);
            } else if nk==8 && i%8==4 { w = w.map(sub); }
            words.push(std::array::from_fn(|k| w[k]^words[i-nk][k]));
        }
        let keys = words.chunks_exact(4).map(|part| std::array::from_fn(|i| part[i/4][i%4])).collect();
        Ok(Self { keys })
    }
    fn add(&self,state:&mut Block,round:usize) {
        for (a,b) in state.iter_mut().zip(self.keys[round]) { *a^=b; }
    }
    fn mix(state:&mut Block,inv:bool) {
        for col in state.chunks_exact_mut(4) {
            let x = <[u8;4]>::try_from(&*col).unwrap();
            let sum = x[0]^x[1]^x[2]^x[3];
            for i in 0..4 {
                col[i] = if inv {
                    mul(14,x[i])^mul(11,x[(i+1)%4])^mul(13,x[(i+2)%4])^mul(9,x[(i+3)%4])
                } else { sum^x[i]^double(x[i]^x[(i+1)%4]) };
            }
        }
    }
    fn encrypt(&self,mut state:Block) -> Block {
        self.add(&mut state,0);
        for round in 1..self.keys.len() {
            let bytes = substitute(state);
            state = std::array::from_fn(|i| bytes[(i+4*(i%4))%16]);
            if round+1<self.keys.len() { Self::mix(&mut state,false); }
            self.add(&mut state,round);
        }
        state
    }
    fn decrypt(&self,mut state:Block) -> Block {
        self.add(&mut state,self.keys.len()-1);
        for round in (0..self.keys.len()-1).rev() {
            state = std::array::from_fn(|i| un_sub(state[(i+16-4*(i%4))%16]));
            self.add(&mut state,round);
            if round!=0 { Self::mix(&mut state,true); }
        }
        state
    }

    // RFC 3394 sections 2.2.1 and 2.2.2, default integrity check.
    fn wrap(&self,data:&[u8]) -> Vec<u8> {
        let mut a = 0xa6a6a6a6a6a6a6a6u64;
        let mut out = vec![0;8];
        out.extend(data);
        let n = data.len()/8;
        for t in 0..6*n {
            let i = 8+8*(t%n);
            let mut block = [0;16];
            block[..8].copy_from_slice(&a.to_be_bytes());
            block[8..].copy_from_slice(&out[i..i+8]);
            let b = self.encrypt(block);
            a = u64::from_be_bytes(b[..8].try_into().unwrap())^(t as u64+1);
            out[i..i+8].copy_from_slice(&b[8..]);
        }
        out[..8].copy_from_slice(&a.to_be_bytes());
        out
    }
    fn unwrap(&self,data:&[u8]) -> R<Vec<u8>> {
        if !(24..=72).contains(&data.len()) || !data.len().is_multiple_of(8) { return Err(bad("invalid SRT wrapped key length")); }
        let mut a = u64::from_be_bytes(data[..8].try_into().unwrap());
        let mut out = data[8..].to_vec();
        let n = out.len()/8;
        for t in (0..6*n).rev() {
            let i = 8*(t%n);
            let mut block = [0;16];
            block[..8].copy_from_slice(&(a^(t as u64+1)).to_be_bytes());
            block[8..].copy_from_slice(&out[i..i+8]);
            let b = self.decrypt(block);
            a = u64::from_be_bytes(b[..8].try_into().unwrap());
            out[i..i+8].copy_from_slice(&b[8..]);
        }
        if a!=0xa6a6a6a6a6a6a6a6 { return Err(bad("SRT key integrity check failed")); }
        Ok(out)
    }
}

pub(super) struct Keys {
    salt:Block,even:Option<Aes>,odd:Option<Aes>,pub flag:u32,
}

impl Keys {
    pub fn request(password:&[u8],salt:Block,key:&[u8],flag:u8) -> R<Vec<u8>> {
        if !matches!(key.len(),16|24|32) || !matches!(flag,1|2) { return Err(bad("invalid SRT session key")); }
        let mut packet = vec![0x12,0x20,0x29,flag,0,0,0,0,2,0,2,0,0,0,4,(key.len()/4) as u8];
        packet.extend(salt);
        let kek = Aes::new(&derive(password,&salt[8..],2048,key.len()))?;
        packet.extend(kek.wrap(key));
        Ok(packet)
    }

    pub fn parse(password:&[u8],p:&[u8]) -> R<Self> {
        if p.len()<32 || p[..3]!=[0x12,0x20,0x29] || !(1..=3).contains(&p[3]) ||
            p[4..15]!=[0,0,0,0,2,0,2,0,0,0,4] || !matches!(p[15],4|6|8) {
            return Err(bad("invalid SRT key material header"));
        }
        let n = p[15] as usize*4;
        if p.len()!=40+n*p[3].count_ones() as usize { return Err(bad("SRT key material length")); }
        let salt = <Block>::try_from(&p[16..32]).unwrap();
        let kek = Aes::new(&derive(password,&salt[8..],2048,n))?;
        let bytes = kek.unwrap(&p[32..])?;
        let even = if p[3]&1!=0 { Some(Aes::new(&bytes[..n])?) } else { None };
        let odd = if p[3]&2!=0 { Some(Aes::new(&bytes[bytes.len()-n..])?) } else { None };
        Ok(Self { salt,even,odd,flag:if p[3]==2 { 2 } else { 1 } })
    }

    pub fn apply(&self,flag:u32,seq:u32,bytes:&mut [u8]) -> R<()> {
        let key = match flag { 1=>self.even.as_ref(),2=>self.odd.as_ref(),_=>None }
            .ok_or_else(|| bad("SRT packet names an unavailable key"))?;
        // Section 6.1.1 gives the exact bit layout of the block counter.
        let mut counter = self.salt;
        for (a,b) in counter[10..14].iter_mut().zip(seq.to_be_bytes()) { *a^=b; }
        for (i,part) in bytes.chunks_mut(16).enumerate() {
            counter[14..].copy_from_slice(&(i as u16).to_be_bytes());
            for (a,b) in part.iter_mut().zip(key.encrypt(counter)) { *a^=b; }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_lanes() {
        for i in 0..=u8::MAX {
            let b = std::array::from_fn(|j| i.wrapping_add(73u8.wrapping_mul(j as u8)));
            assert_eq!(substitute(b),b.map(sub));
        }
    }

    #[test]
    fn key_vectors() {
        assert_eq!(derive(b"password",b"salt",2,20),
            [0xea,0x6c,1,0x4d,0xc7,0x2d,0x6f,0x8c,0xcd,0x1e,0xd9,0x2a,0xce,0x1d,0x41,0xf0,0xd8,0xde,0x89,0x57]);
        let cipher = Aes::new(&(0..16).collect::<Vec<_>>()).unwrap();
        let data = 0x00112233445566778899aabbccddeeffu128.to_be_bytes();
        let expected = [0x1fa68b0a8112b447u64,0xaef34bd8fb5a7b82,0x9d3e862371d2cfe5].map(u64::to_be_bytes).concat();
        assert_eq!(cipher.wrap(&data),expected);
        assert_eq!(cipher.unwrap(&expected).unwrap(),data);
        let mut damaged = expected;
        damaged[11]^=1;
        assert!(cipher.unwrap(&damaged).is_err());
    }
}
