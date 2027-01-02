//! Public signature verification only. Variable-time arithmetic on public
//! inputs. No signing, key generation or trust decisions.
use super::{hash::{hash256,hash512},sha256};

#[derive(Clone,Copy,Debug)]
pub enum PublicKey<'a> {
    /// SEC1 encoded P-256 point.
    Es256(&'a [u8]),
    /// Unsigned big-endian integers, without DER sign octets.
    Ps256 { modulus:&'a [u8],exponent:&'a [u8] },
    Ed25519(&'a [u8]),
}

/// Signature bytes are COSE format (in particular, fixed width r || s).
pub fn verify_signature(key:PublicKey<'_>,message:&[u8],signature:&[u8]) -> bool {
    match key {
        PublicKey::Es256(point) => ecdsa(point,message,signature),
        PublicKey::Ed25519(point) => ed25519(point,message,signature),
        PublicKey::Ps256{modulus,exponent} => pss(modulus,exponent,message,signature),
    }
}

type Words<const N:usize> = [u64;N];
type Num = Words<4>;

fn number<const N:usize>(bytes:&[u8]) -> Words<N> {
    let mut x = [0;N];
    for (i,&b) in bytes.iter().rev().enumerate() { x[i/8]|=u64::from(b)<<(8*(i%8)); }
    x
}
fn le(bytes:&[u8]) -> Num {
    let mut b = [0;32];
    b.copy_from_slice(bytes);
    b.reverse();
    number(&b)
}
fn small<const N:usize>(n:u64) -> Words<N> {
    let mut x = [0;N];
    x[0] = n;
    x
}
fn less<const N:usize>(a:Words<N>,b:Words<N>) -> bool { a.iter().rev().lt(b.iter().rev()) }
fn minus<const N:usize>(mut x:Words<N>,y:Words<N>) -> Words<N> {
    let mut borrow = false;
    for (a,b) in x.iter_mut().zip(y) {
        let (d,r) = a.overflowing_sub(b);
        let (v,s) = d.overflowing_sub(u64::from(borrow));
        borrow = r||s;
        *a = v;
    }
    x
}
fn shift(mut x:Num,count:u32) -> Num {
    for i in 0..4 {
        x[i] = x[i]>>count | (x.get(i+1).copied().unwrap_or(0)<<(64-count));
    }
    x
}
fn bit<const N:usize>(x:&Words<N>,i:usize) -> bool { x[i/64]>>(i%64)&1!=0 }

struct Ring<const N:usize> {
    modulus:Words<N>,factor:u64,width:usize,one:Words<N>,square:Words<N>,
}
impl<const N:usize> Ring<N> {
    fn new(modulus:Words<N>,width:usize) -> Self {
        // Solve m * factor = -1 one bit at a time. All moduli are odd.
        let mut factor = 1u64;
        for i in 1..64 {
            if modulus[0].wrapping_mul(factor)>>i&1==0 { factor|=1<<i; }
        }
        let mut ring = Self { modulus,width,factor,one:small(1),square:small(0) };
        for _ in 0..64*width { ring.one = ring.add(ring.one,ring.one); }
        ring.square = ring.one;
        for _ in 0..64*width { ring.square = ring.add(ring.square,ring.square); }
        ring
    }
    fn add(&self,mut x:Words<N>,y:Words<N>) -> Words<N> {
        let mut carry = 0;
        for i in 0..self.width {
            let v = u128::from(x[i])+u128::from(y[i])+carry;
            x[i] = v as u64;
            carry = v>>64;
        }
        if carry!=0 || !less(x,self.modulus) {
            x = minus(x,self.modulus);
            x[self.width..].fill(0);
        }
        x
    }
    fn sub(&self,x:Words<N>,y:Words<N>) -> Words<N> {
        if less(x,y) { minus(self.modulus,minus(y,x)) } else { minus(x,y) }
    }
    // Handbook of Applied Cryptography, Eq. in Algorithm 14.36, radix 2^64.
    // Split the two products so that each limb and its carry fit u128.
    fn mul(&self,x:Words<N>,y:Words<N>) -> Words<N> {
        let mut a = [0u64;N];
        let mut top = 0u128;
        for &xi in &x[..self.width] {
            let mut c = 0;
            for j in 0..self.width {
                let v = u128::from(xi)*u128::from(y[j])+u128::from(a[j])+c;
                a[j] = v as u64;
                c = v>>64;
            }
            top+=c;
            let u = u128::from(a[0].wrapping_mul(self.factor));
            c = 0;
            for j in 0..self.width {
                let v = u*u128::from(self.modulus[j])+u128::from(a[j])+c;
                if j>0 { a[j-1] = v as u64; }
                c = v>>64;
            }
            top+=c;
            a[self.width-1] = top as u64;
            top>>=64;
        }
        if top!=0 || !less(a,self.modulus) {
            a = minus(a,self.modulus);
            a[self.width..].fill(0);
        }
        a
    }
    fn enter(&self,x:Words<N>) -> Words<N> { self.mul(x,self.square) }
    fn exit(&self,x:Words<N>) -> Words<N> { self.mul(x,small(1)) }
    fn pow(&self,x:Words<N>,n:Num) -> Words<N> {
        let mut a = self.one;
        for i in (0..256).rev().skip_while(|&i| !bit(&n,i)) {
            a = self.mul(a,a);
            if bit(&n,i) { a = self.mul(a,x); }
        }
        a
    }
}

// RFC 8017 sections 8.1.2, 9.1.2 and B.2.1, RFC 8230 section 2.
fn pss(n:&[u8],e:&[u8],message:&[u8],sig:&[u8]) -> bool {
    if !(256..=2048).contains(&n.len()) || sig.len()!=n.len() || n[0]==0 || n[n.len()-1]&1==0 ||
        e.is_empty() || e.len()>32 || e[0]==0 || e[e.len()-1]&1==0 || e==[1] || sig>=n { return false; }
    let bits = n.len()*8-n[0].leading_zeros() as usize;
    if bits<2048 { return false; }
    let field = Ring::<256>::new(number(n),n.len().div_ceil(8));
    let v = field.exit(field.pow(field.enter(number(sig)),number(e)));
    let mut encoded = vec![0;n.len()];
    for (i,b) in encoded.iter_mut().rev().enumerate() { *b = (v[i/8]>>(8*(i%8))) as u8; }
    let len = (bits-1).div_ceil(8);
    let (pad,em) = encoded.split_at(n.len()-len);
    let mask = 255u8>>(len*8-(bits-1));
    if pad.iter().any(|&b| b!=0) || em[len-1]!=0xbc || em[0]&!mask!=0 { return false; }
    let hash = &em[len-33..len-1];
    let mut db = em[..len-33].to_vec();
    for (i,chunk) in db.chunks_mut(32).enumerate() {
        let block = hash256(&[hash,&(i as u32).to_be_bytes()]);
        for (b,v) in chunk.iter_mut().zip(block) { *b^=v; }
    }
    db[0]&=mask;
    let split = db.len()-33;
    db[..split].iter().all(|&x| x==0) && db[split]==1 &&
        hash256(&[&[0;8],&sha256(message),&db[split+1..]])==hash
}

type Field = Ring<4>;
impl Field {
    fn sq(&self,x:Num) -> Num { self.mul(x,x) }
    fn twice(&self,x:Num) -> Num { self.add(x,x) }
    fn triple(&self,x:Num) -> Num { self.add(x,self.twice(x)) }
    fn inv(&self,x:Num) -> Num { self.pow(x,minus(self.modulus,small(2))) }
}

fn multiple<P:Copy>(scalar:Num,point:P,identity:P,add:impl Fn(P,P)->P) -> P {
    let mut value = identity;
    for i in (0..256).rev() {
        value = add(value,value);
        if bit(&scalar,i) { value = add(value,point); }
    }
    value
}

// SP 800-186 section 3.2.1.3. Coordinates follow RFC 6090 section 3.1.
const P:Num = [0xffffffffffffffff,0xffffffff,0,0xffffffff00000001];
const ORDER:Num = [0xf3b9cac2fc632551,0xbce6faada7179e84,0xffffffffffffffff,0xffffffff00000000];
const B:Num = [0x3bce3c3e27d2604b,0x651d06b0cc53b0f6,0xb3ebbd55769886bc,0x5ac635d8aa3a93e7];
const GX:Num = [0xf4a13945d898c296,0x77037d812deb33a0,0xf8bce6e563a440f2,0x6b17d1f2e12c4247];
const GY:Num = [0xcbb6406837bf51f5,0x2bce33576b315ece,0x8ee7eb4a7c0f9e16,0x4fe342e2fe1a7f9b];
const ZERO:Num = [0;4];
#[derive(Clone,Copy)]
struct Point(Num,Num,Num);

fn sum(f:&Field,p:Point,q:Point) -> Point {
    let Point(x,y,z) = p;
    let Point(a,b,c) = q;
    if z==ZERO { return q; }
    if c==ZERO { return p; }
    let u = f.sub(f.mul(b,z),f.mul(y,c));
    let v = f.sub(f.mul(a,z),f.mul(x,c));
    if v==ZERO {
        if u!=ZERO || y==ZERO { return Point(ZERO,f.one,ZERO); }
        let w = f.triple(f.sub(f.sq(x),f.sq(z)));
        let yz = f.mul(y,z);
        let t = f.twice(f.mul(y,yz));
        let w2 = f.sq(w);
        let d = f.twice(yz);
        return Point(f.mul(d,f.sub(w2,f.mul(x,f.twice(f.twice(t))))),
            f.sub(f.mul(f.twice(t),f.sub(f.triple(f.mul(w,x)),t)),f.mul(w2,w)),
            f.mul(d,f.sq(d)));
    }
    let v2 = f.sq(v);
    let v3 = f.mul(v2,v);
    let k = f.mul(f.mul(x,c),v2);
    let l = f.mul(f.mul(z,c),f.sq(u));
    let x3 = f.sub(f.sub(l,f.twice(k)),v3);
    Point(f.mul(v,x3),f.sub(f.mul(u,f.sub(k,x3)),f.mul(f.mul(c,y),v3)),f.mul(f.mul(z,c),v3))
}

// FIPS 186-5 section 6.4.2.
fn ecdsa(point:&[u8],message:&[u8],sig:&[u8]) -> bool {
    if sig.len()!=64 || !matches!((point.first(),point.len()),(Some(4),65)|(Some(2|3),33)) { return false; }
    let r = number(&sig[..32]);
    let s = number(&sig[32..]);
    if r==ZERO || s==ZERO || !less(r,ORDER) || !less(s,ORDER) { return false; }
    let f = Field::new(P,4);
    let x = number(&point[1..33]);
    if !less(x,P) { return false; }
    let x = f.enter(x);
    let rhs = f.add(f.sub(f.mul(f.sq(x),x),f.triple(x)),f.enter(B));
    let y = if point.len()==65 {
        let y = number(&point[33..]);
        if !less(y,P) { return false; }
        f.enter(y)
    } else {
        let root = f.pow(rhs,f.add(shift(P,2),small(1)));
        if (f.exit(root)[0] as u8^point[0])&1!=0 { f.sub(ZERO,root) } else { root }
    };
    if f.sq(y)!=rhs { return false; }
    let order = Field::new(ORDER,4);
    let inverse = order.inv(order.enter(s));
    let scale = |x| order.exit(order.mul(order.enter(if less(x,ORDER) { x } else { minus(x,ORDER) }),inverse));
    let times = |n,p| multiple(n,p,Point(ZERO,f.one,ZERO),|a,b| sum(&f,a,b));
    let a = times(scale(number(&sha256(message))),Point(f.enter(GX),f.enter(GY),f.one));
    let b = times(scale(r),Point(x,y,f.one));
    let Point(x,_,z) = sum(&f,a,b);
    if z==ZERO { return false; }
    let result = f.exit(f.mul(x,f.inv(z)));
    (if less(result,ORDER) { result } else { minus(result,ORDER) })==r
}

// SP 800-186 section 3.2.3.1. RFC 8032 sections 5.1.3, 5.1.4 and 5.1.7.
const ED_P:Num = [0xffffffffffffffed,u64::MAX,u64::MAX,0x7fffffffffffffff];
const L:Num = [0x5812631a5cf5d3ed,0x14def9dea2f79cd6,0,0x1000000000000000];
const D:Num = [0x75eb4dca135978a3,0x00700a4d4141d8ab,0x8cc740797779e898,0x52036cee2b6ffe73];
const BASE_X:Num = [0xc9562d608f25d51a,0x692cc7609525a7b2,0xc0a4e231fdd6dc5c,0x216936d3cd6e53fe];
const BASE_Y:Num = [0x6666666666666658,0x6666666666666666,0x6666666666666666,0x6666666666666666];

#[derive(Clone,Copy)]
struct Edwards(Num,Num,Num,Num);

fn decode(f:&Field,bytes:&[u8]) -> Option<Edwards> {
    let mut y = le(bytes);
    let sign = y[3]>>63;
    y[3]&=u64::MAX>>1;
    if !less(y,ED_P) { return None; }
    let y = f.enter(y);
    let u = f.sub(f.sq(y),f.one);
    let v = f.add(f.mul(f.enter(D),f.sq(y)),f.one);
    let mut x = f.pow(f.mul(u,f.inv(v)),f.add(shift(ED_P,3),small(1)));
    if f.mul(v,f.sq(x))!=u {
        x = f.mul(x,f.pow(f.twice(f.one),shift(ED_P,2)));
        if f.mul(v,f.sq(x))!=u { return None; }
    }
    if x==ZERO && sign==1 { return None; }
    if f.exit(x)[0]&1!=sign { x = f.sub(ZERO,x); }
    Some(Edwards(x,y,f.one,f.mul(x,y)))
}

fn ed25519(key:&[u8],message:&[u8],sig:&[u8]) -> bool {
    if key.len()!=32 || sig.len()!=64 { return false; }
    let s = le(&sig[32..]);
    if !less(s,L) { return false; }
    let f = Field::new(ED_P,4);
    let Some(public) = decode(&f,key) else { return false; };
    let Some(r) = decode(&f,&sig[..32]) else { return false; };
    let d = f.twice(f.enter(D));
    let add = |Edwards(x,y,z,t),Edwards(x2,y2,z2,t2)| {
        let a = f.mul(f.sub(y,x),f.sub(y2,x2));
        let b = f.mul(f.add(y,x),f.add(y2,x2));
        let c = f.mul(f.mul(d,t),t2);
        let twice = f.twice(f.mul(z,z2));
        let (e,g,h,j) = (f.sub(b,a),f.add(twice,c),f.add(b,a),f.sub(twice,c));
        Edwards(f.mul(e,j),f.mul(g,h),f.mul(j,g),f.mul(e,h))
    };
    let neutral = Edwards(ZERO,f.one,f.one,ZERO);
    let times = |n,p| multiple(n,p,neutral,add);
    let equal = |Edwards(x,y,z,_),Edwards(a,b,c,_)| z!=ZERO && c!=ZERO &&
        f.mul(x,c)==f.mul(a,z) && f.mul(y,c)==f.mul(b,z);
    if equal(public,neutral) || !equal(times(L,public),neutral) { return false; }
    let order = Field::new(L,4);
    let mut k = ZERO;
    for byte in hash512(&[&sig[..32],key,message]).into_iter().rev() {
        for _ in 0..8 { k = order.twice(k); }
        k = order.add(k,small(u64::from(byte)));
    }
    let x = f.enter(BASE_X);
    let y = f.enter(BASE_Y);
    equal(times(s,Edwards(x,y,f.one,f.mul(x,y))),add(r,times(k,public)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s:&str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i+2],16).unwrap()).collect()
    }

    #[test]
    fn digest_boundaries() {
        assert_eq!(sha256(b"abc").as_slice(),hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        let bytes = [42;257];
        for n in [0,1,55,56,63,64,65,111,112,127,128,129,257] {
            for i in 0..=n {
                let pieces = [&bytes[..i],&bytes[i..n]];
                assert_eq!(hash256(&pieces),sha256(&bytes[..n]));
                assert_eq!(hash512(&pieces),hash512(&[&bytes[..n]]));
            }
        }
    }

    #[test]
    fn p256_rfc6979_a25() {
        let p = hex(concat!("04","60FED4BA255A9D31C961EB74C6356D68C049B8923B61FA6CE669622E60F29FB6",
            "7903FE1008B8BC99A41AE9E95628BC64F2F1B20C2D7E9F5177A3C294D4462299"));
        let mut sig = hex(concat!("EFD48B2AACB6A8FD1140DD9CD45E81D69D2C877B56AAF991C34D0EA84EAF3716",
            "F7CB1C942D657C41D436C7A1B6E29F65F3E900DBB9AFF4064DC4AB2F843ACDA8"));
        assert!(ecdsa(&p,b"sample",&sig));
        let mut compact = p[..33].to_vec();
        compact[0] = 3;
        assert!(ecdsa(&compact,b"sample",&sig));
        assert!(!ecdsa(&p,b"samples",&sig));
        sig[24]^=1;
        assert!(!ecdsa(&p,b"sample",&sig));
    }

    #[test]
    fn ed_rfc8032_71() {
        let key = hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let sig = hex(concat!("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155",
            "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"));
        assert!(ed25519(&key,b"",&sig));
        assert!(!ed25519(&key,b"X",&sig));
        let mut identity = [0;32];
        identity[0] = 1;
        let mut invalid = [0;64];
        invalid[0] = 1;
        assert!(!ed25519(&identity,b"",&invalid));
        assert!(!ed25519(&key,b"",&[255;64]));
    }
}
