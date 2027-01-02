//! FIPS 180-4 sections 4–6. SHA-256 uses the high halves of the
//! SHA-512 initial words and the first 64 round constants.
const INITIAL:[u64;8] = [
    0x6a09e667f3bcc908,0xbb67ae8584caa73b,0x3c6ef372fe94f82b,0xa54ff53a5f1d36f1,
    0x510e527fade682d1,0x9b05688c2b3e6c1f,0x1f83d9abfb41bd6b,0x5be0cd19137e2179,
];
const K:[u64;80] = [
    0x428a2f98d728ae22,0x7137449123ef65cd,0xb5c0fbcfec4d3b2f,0xe9b5dba58189dbbc,
    0x3956c25bf348b538,0x59f111f1b605d019,0x923f82a4af194f9b,0xab1c5ed5da6d8118,
    0xd807aa98a3030242,0x12835b0145706fbe,0x243185be4ee4b28c,0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,0x80deb1fe3b1696b1,0x9bdc06a725c71235,0xc19bf174cf692694,
    0xe49b69c19ef14ad2,0xefbe4786384f25e3,0x0fc19dc68b8cd5b5,0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,0x4a7484aa6ea6e483,0x5cb0a9dcbd41fbd4,0x76f988da831153b5,
    0x983e5152ee66dfab,0xa831c66d2db43210,0xb00327c898fb213f,0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,0xd5a79147930aa725,0x06ca6351e003826f,0x142929670a0e6e70,
    0x27b70a8546d22ffc,0x2e1b21385c26c926,0x4d2c6dfc5ac42aed,0x53380d139d95b3df,
    0x650a73548baf63de,0x766a0abb3c77b2a8,0x81c2c92e47edaee6,0x92722c851482353b,
    0xa2bfe8a14cf10364,0xa81a664bbc423001,0xc24b8b70d0f89791,0xc76c51a30654be30,
    0xd192e819d6ef5218,0xd69906245565a910,0xf40e35855771202a,0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,0x1e376c085141ab53,0x2748774cdf8eeb99,0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,0x4ed8aa4ae3418acb,0x5b9cca4f7763e373,0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,0x78a5636f43172f60,0x84c87814a1f0ab72,0x8cc702081a6439ec,
    0x90befffa23631e28,0xa4506cebde82bde9,0xbef9a3f7b2c67915,0xc67178f2e372532b,
    0xca273eceea26619c,0xd186b8c721c0c207,0xeada7dd6cde0eb1e,0xf57d4f7fee6ed178,
    0x06f067aa72176fba,0x0a637dc5a2c898a6,0x113f9804bef90dae,0x1b710b35131c471b,
    0x28db77f523047d84,0x32caab7b40c72493,0x3c9ebe0a15c9bebc,0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,0x597f299cfc657e2a,0x5fcb6fab3ad6faec,0x6c44198c4a475817,
];

macro_rules! digest {
    ($name:ident,$word:ty,$bytes:literal,$rounds:literal,$shift:literal,
     $p:literal,$q:literal,$r:literal,$s:literal,$t:literal,$u:literal,
     $j:literal,$k:literal,$l:literal,$m:literal,$n:literal,$o:literal) => {
        pub(super) fn $name(parts:&[&[u8]]) -> [u8;8*$bytes] {
            const BLOCK:usize = 16*$bytes;
            let mut h = INITIAL.map(|x| (x>>$shift) as $word);
            let mut compress = |block:&[u8]| {
                let mut w = [0 as $word;$rounds];
                for (x,b) in w.iter_mut().zip(block.chunks_exact($bytes)) {
                    *x = <$word>::from_be_bytes(b.try_into().unwrap());
                }
                for i in 16..$rounds {
                    let x = w[i-15];
                    let y = w[i-2];
                    let a = x.rotate_right($p)^x.rotate_right($q)^(x>>$r);
                    let b = y.rotate_right($s)^y.rotate_right($t)^(y>>$u);
                    w[i] = w[i-16].wrapping_add(a).wrapping_add(w[i-7]).wrapping_add(b);
                }
                let mut state = h;
                for (v,c) in w.into_iter().zip(K) {
                    let [a,b,c0,d,e,f,g,z] = state;
                    let s0 = a.rotate_right($j)^a.rotate_right($k)^a.rotate_right($l);
                    let s1 = e.rotate_right($m)^e.rotate_right($n)^e.rotate_right($o);
                    let first = z.wrapping_add(s1).wrapping_add((e&f)^(!e&g))
                        .wrapping_add((c>>$shift) as $word).wrapping_add(v);
                    let second = s0.wrapping_add((a&b)^(b&c0)^(a&c0));
                    state = [first.wrapping_add(second),a,b,c0,d.wrapping_add(first),e,f,g];
                }
                for (v,x) in h.iter_mut().zip(state) { *v = v.wrapping_add(x); }
            };
            let mut tail = [0u8;2*BLOCK];
            let mut used = 0;
            let mut bits = 0u128;
            for &mut_part in parts {
                bits+=mut_part.len() as u128*8;
                let mut part = mut_part;
                if used!=0 {
                    let n = part.len().min(BLOCK-used);
                    tail[used..used+n].copy_from_slice(&part[..n]);
                    used+=n;
                    part = &part[n..];
                    if used<BLOCK { continue; }
                    compress(&tail[..BLOCK]);
                    tail[..BLOCK].fill(0);
                }
                let mut blocks = part.chunks_exact(BLOCK);
                for block in &mut blocks { compress(block); }
                used = blocks.remainder().len();
                tail[..used].copy_from_slice(blocks.remainder());
            }
            tail[used] = 128;
            let end = if used+2*$bytes<BLOCK { BLOCK } else { 2*BLOCK };
            tail[end-2*$bytes..end].copy_from_slice(&bits.to_be_bytes()[16-2*$bytes..]);
            for block in tail[..end].chunks_exact(BLOCK) { compress(block); }
            let mut out = [0;8*$bytes];
            for (p,v) in out.chunks_exact_mut($bytes).zip(h) { p.copy_from_slice(&v.to_be_bytes()); }
            out
        }
    };
}
digest!(hash256,u32,4,64,32,7,18,3,17,19,10,2,13,22,6,11,25);
digest!(hash512,u64,8,80,0,1,8,7,19,61,6,28,34,39,14,18,41);

pub fn sha256(bytes:&[u8]) -> [u8;32] { hash256(&[bytes]) }
