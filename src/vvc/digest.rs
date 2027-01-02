//! H.274 §8.8. Hash the reconstructed picture before cropping or
//! reordering, including reference pictures that will never be shown.
use super::*;

pub(super) fn verify(hash: &[u8], planes: &[Vec<u16>], width: usize, format: u32, depth: u32, index: u32) -> R<()> {
    let single = hash[1]&128 != 0;
    check(single == (format == 0),"VVC picture hash component count disagrees with SPS")?;
    let n = [16,2,4][hash[0] as usize];
    for (k,plane) in planes.iter().enumerate() {
        let w = if k == 0 { width } else { width/sequence::subsampling(format).0 as usize };
        let actual = match hash[0] {
            0 => md5(plane,depth).to_vec(),
            1 => crc(plane,depth).to_be_bytes().to_vec(),
            _ => checksum(plane,w,depth).to_be_bytes().to_vec(),
        };
        if actual != hash[2+k*n..2+(k+1)*n] {
            let plane = ["Y","Cb","Cr"][k];
            let expected = &hash[2+k*n..2+(k+1)*n];
            return Err(bad(&format!("VVC picture {index}, plane {plane}: decoded picture hash mismatch at {depth} bits, signalled {expected:02x?}, reconstructed {actual:02x?}")));
        }
    }
    Ok(())
}

fn checksum(data: &[u16], width: usize, depth: u32) -> u32 {
    let mut sum = 0u32;
    for (i,&v) in data.iter().enumerate() {
        let (x,y) = (i%width,i/width);
        let mask = (x^y^(x>>8)^(y>>8)) as u8;
        sum = sum.wrapping_add((v as u8^mask) as u32);
        if depth > 8 { sum = sum.wrapping_add(((v>>8) as u8^mask) as u32); }
    }
    sum
}

fn crc(data: &[u16], depth: u32) -> u16 {
    let mut state = 65535u16;
    for word in data.iter().copied().chain([0]) {
        for &byte in &word.to_le_bytes()[..1+(depth > 8) as usize] {
            for i in (0..8).rev() {
                let feedback = (state>>15)*0x1021;
                state = ((state<<1)|((byte as u16>>i)&1))^feedback;
            }
        }
    }
    if depth == 8 {
        for _ in 0..8 { state = (state<<1)^((state>>15)*0x1021); }
    }
    state
}

// RFC 1321 §3.4, integer parts of 2^32 times |sin(i)|, i = 1..64.
const T: [u32;64] = [
    0xd76aa478,0xe8c7b756,0x242070db,0xc1bdceee,0xf57c0faf,0x4787c62a,0xa8304613,0xfd469501,
    0x698098d8,0x8b44f7af,0xffff5bb1,0x895cd7be,0x6b901122,0xfd987193,0xa679438e,0x49b40821,
    0xf61e2562,0xc040b340,0x265e5a51,0xe9b6c7aa,0xd62f105d,0x02441453,0xd8a1e681,0xe7d3fbc8,
    0x21e1cde6,0xc33707d6,0xf4d50d87,0x455a14ed,0xa9e3e905,0xfcefa3f8,0x676f02d9,0x8d2a4c8a,
    0xfffa3942,0x8771f681,0x6d9d6122,0xfde5380c,0xa4beea44,0x4bdecfa9,0xf6bb4b60,0xbebfbc70,
    0x289b7ec6,0xeaa127fa,0xd4ef3085,0x04881d05,0xd9d4d039,0xe6db99e5,0x1fa27cf8,0xc4ac5665,
    0xf4292244,0x432aff97,0xab9423a7,0xfc93a039,0x655b59c3,0x8f0ccc92,0xffeff47d,0x85845dd1,
    0x6fa87e4f,0xfe2ce6e0,0xa3014314,0x4e0811a1,0xf7537e82,0xbd3af235,0x2ad7d2bb,0xeb86d391,
];

fn block(state: &mut [u32;4], bytes: &[u8;64]) {
    let x = bytes.as_chunks::<4>().0;
    let [mut a,mut b,mut c,mut d] = *state;
    for (i,&t) in T.iter().enumerate() {
        let (f,k,rot) = match i/16 {
            0 => ((b&c)|(!b&d),i,[7,12,17,22]),
            1 => ((b&d)|(c&!d),5*i+1,[5,9,14,20]),
            2 => (b^c^d,3*i+5,[4,11,16,23]),
            _ => (c^(b|!d),7*i,[6,10,15,21]),
        };
        let sum = a.wrapping_add(f).wrapping_add(u32::from_le_bytes(x[k%16])).wrapping_add(t);
        (a,b,c,d) = (d,b.wrapping_add(sum.rotate_left(rot[i%4])),b,c);
    }
    for (v,n) in state.iter_mut().zip([a,b,c,d]) { *v = v.wrapping_add(n); }
}

fn md5(data: &[u16], depth: u32) -> [u8;16] {
    let mut state = [0x67452301,0xefcdab89,0x98badcfe,0x10325476];
    let mut bytes = [0;64];
    let step = 1+(depth > 8) as usize;
    let mut offset = 0;
    for &v in data {
        bytes[offset..offset+step].copy_from_slice(&v.to_le_bytes()[..step]);
        offset += step;
        if offset == 64 { block(&mut state,&bytes); offset = 0; }
    }
    bytes[offset..].fill(0);
    bytes[offset] = 128;
    if offset >= 56 { block(&mut state,&bytes); bytes.fill(0); }
    bytes[56..].copy_from_slice(&(data.len() as u64*step as u64*8).to_le_bytes());
    block(&mut state,&bytes);
    let mut digest = [0;16];
    for (buf,x) in digest.chunks_exact_mut(4).zip(state) { buf.copy_from_slice(&x.to_le_bytes()); }
    digest
}

#[test]
fn component_byte_and_padding_order() {
    assert_eq!(md5(&[97,98,99],8),0x900150983cd24fb0d6963f7d28e17f72u128.to_be_bytes());
    assert_eq!(md5(&[0x6161;28],16),0x3b0c8ac703f828b04c6c197006d17218u128.to_be_bytes());
    assert_eq!(checksum(&[0,1,256,257],2,10),4);
    assert_eq!(crc(&[0;0],8),0x1d0f);
}

#[test]
fn high_depth_mismatch_identifies_samples_before_display() {
    let hash = [1,128,0,0];
    let error = verify(&hash,&[vec![0x1234]],1,0,16,48).unwrap_err();
    assert!(error.message.contains("picture 48, plane Y"));
    assert!(error.message.contains("16 bits, signalled [00, 00], reconstructed"));
}
