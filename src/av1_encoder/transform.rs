//! Square DCT_DCT for lossy blocks. AV1 §§7.12 and 7.13.

// Dc_Qlookup and Ac_Qlookup at 8 and 10 bits (§7.12.2).
const DC:[[i32;256];2]=[
    [
        4,8,8,9,10,11,12,12,13,14,15,16,17,18,19,19,
        20,21,22,23,24,25,26,26,27,28,29,30,31,32,32,33,
        34,35,36,37,38,38,39,40,41,42,43,43,44,45,46,47,
        48,48,49,50,51,52,53,53,54,55,56,57,57,58,59,60,
        61,62,62,63,64,65,66,66,67,68,69,70,70,71,72,73,
        74,74,75,76,77,78,78,79,80,81,81,82,83,84,85,85,
        87,88,90,92,93,95,96,98,99,101,102,104,105,107,108,110,
        111,113,114,116,117,118,120,121,123,125,127,129,131,134,136,138,
        140,142,144,146,148,150,152,154,156,158,161,164,166,169,172,174,
        177,180,182,185,187,190,192,195,199,202,205,208,211,214,217,220,
        223,226,230,233,237,240,243,247,250,253,257,261,265,269,272,276,
        280,284,288,292,296,300,304,309,313,317,322,326,330,335,340,344,
        349,354,359,364,369,374,379,384,389,395,400,406,411,417,423,429,
        435,441,447,454,461,467,475,482,489,497,505,513,522,530,539,549,
        559,569,579,590,602,614,626,640,654,668,684,700,717,736,755,775,
        796,819,843,869,896,925,955,988,1022,1058,1098,1139,1184,1232,1282,1336,
    ],
    [
        4,9,10,13,15,17,20,22,25,28,31,34,37,40,43,47,
        50,53,57,60,64,68,71,75,78,82,86,90,93,97,101,105,
        109,113,116,120,124,128,132,136,140,143,147,151,155,159,163,166,
        170,174,178,182,185,189,193,197,200,204,208,212,215,219,223,226,
        230,233,237,241,244,248,251,255,259,262,266,269,273,276,280,283,
        287,290,293,297,300,304,307,310,314,317,321,324,327,331,334,337,
        343,350,356,362,369,375,381,387,394,400,406,412,418,424,430,436,
        442,448,454,460,466,472,478,484,490,499,507,516,525,533,542,550,
        559,567,576,584,592,601,609,617,625,634,644,655,666,676,687,698,
        708,718,729,739,749,759,770,782,795,807,819,831,844,856,868,880,
        891,906,920,933,947,961,975,988,1001,1015,1030,1045,1061,1076,1090,1105,
        1120,1137,1153,1170,1186,1202,1218,1236,1253,1271,1288,1306,1323,1342,1361,1379,
        1398,1416,1436,1456,1476,1496,1516,1537,1559,1580,1601,1624,1647,1670,1692,1717,
        1741,1766,1791,1817,1844,1871,1900,1929,1958,1990,2021,2054,2088,2123,2159,2197,
        2236,2276,2319,2363,2410,2458,2508,2561,2616,2675,2737,2802,2871,2944,3020,3102,
        3188,3280,3375,3478,3586,3702,3823,3953,4089,4236,4394,4559,4737,4929,5130,5347,
    ],
];
const AC:[[i32;256];2]=[
    [
        4,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,
        23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,
        39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,
        55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,
        71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,
        87,88,89,90,91,92,93,94,95,96,97,98,99,100,101,102,
        104,106,108,110,112,114,116,118,120,122,124,126,128,130,132,134,
        136,138,140,142,144,146,148,150,152,155,158,161,164,167,170,173,
        176,179,182,185,188,191,194,197,200,203,207,211,215,219,223,227,
        231,235,239,243,247,251,255,260,265,270,275,280,285,290,295,300,
        305,311,317,323,329,335,341,347,353,359,366,373,380,387,394,401,
        408,416,424,432,440,448,456,465,474,483,492,501,510,520,530,540,
        550,560,571,582,593,604,615,627,639,651,663,676,689,702,715,729,
        743,757,771,786,801,816,832,848,864,881,898,915,933,951,969,988,
        1007,1026,1046,1066,1087,1108,1129,1151,1173,1196,1219,1243,1267,1292,1317,1343,
        1369,1396,1423,1451,1479,1508,1537,1567,1597,1628,1660,1692,1725,1759,1793,1828,
    ],
    [
        4,9,11,13,16,18,21,24,27,30,33,37,40,44,48,51,
        55,59,63,67,71,75,79,83,88,92,96,100,105,109,114,118,
        122,127,131,136,140,145,149,154,158,163,168,172,177,181,186,190,
        195,199,204,208,213,217,222,226,231,235,240,244,249,253,258,262,
        267,271,275,280,284,289,293,297,302,306,311,315,319,324,328,332,
        337,341,345,349,354,358,362,367,371,375,379,384,388,392,396,401,
        409,417,425,433,441,449,458,466,474,482,490,498,506,514,523,531,
        539,547,555,563,571,579,588,596,604,616,628,640,652,664,676,688,
        700,713,725,737,749,761,773,785,797,809,825,841,857,873,889,905,
        922,938,954,970,986,1002,1018,1038,1058,1078,1098,1118,1138,1158,1178,1198,
        1218,1242,1266,1290,1314,1338,1362,1386,1411,1435,1463,1491,1519,1547,1575,1603,
        1631,1663,1695,1727,1759,1791,1823,1859,1895,1931,1967,2003,2039,2079,2119,2159,
        2199,2239,2283,2327,2371,2415,2459,2507,2555,2603,2651,2703,2755,2807,2859,2915,
        2971,3027,3083,3143,3203,3263,3327,3391,3455,3523,3591,3659,3731,3803,3876,3952,
        4028,4104,4184,4264,4348,4432,4516,4604,4692,4784,4876,4972,5068,5168,5268,5372,
        5476,5584,5692,5804,5916,6032,6148,6268,6388,6512,6640,6768,6900,7036,7172,7312,
    ],
];

pub(super) fn step(depth:usize,q:usize) -> i32 {
    AC[(depth-8)/2][q]
}

fn dc(depth:usize,q:usize) -> i32 {
    DC[(depth-8)/2][q]
}

// B with the sine and cosine from Cos128_Lookup (§7.13.2.1).
// Swapping the outputs makes a symmetric matrix. For the other rotations
// the transpose only changes the sign of the sine.
#[inline]
fn rotate(t:&mut [i32],a:usize,b:usize,c:i64,s:i64,flip:bool) {
    let x=i64::from(t[a]);
    let y=i64::from(t[b]);
    let u=((x*c-y*s+2048)>>12) as i32;
    let v=((x*s+y*c+2048)>>12) as i32;
    (t[a],t[b])=if flip {(v,u)} else {(u,v)};
}

#[inline]
fn hadamard(t:&mut [i32],a:usize,b:usize,limit:i32) {
    let (x,y)=(t[a],t[b]);
    t[a]=(x+y).clamp(-limit,limit-1);
    t[b]=(x-y).clamp(-limit,limit-1);
}

// Group independent butterflies in §7.13.2.3. The forward transform
// transposes these stages in reverse order, without intermediate clipping.
fn dct<const N:usize,const FORWARD:bool>(t:&mut [i32;N],limit:i32) {
    let first=|t:&mut [i32;N]| {
        let sign=if FORWARD {-1} else {1};
        rotate(t,0,1,2896,2896,true);
        rotate(t,2,3,1567,sign*3784,false);
        if N>=8 {
            rotate(t,4,7,799,sign*4017,false);
            rotate(t,5,6,3406,sign*2276,false);
        }
        if N==16 {
            rotate(t,8,15,401,sign*4076,false);
            rotate(t,9,14,3166,sign*2598,false);
            rotate(t,10,13,1931,sign*3612,false);
            rotate(t,11,12,3920,sign*1189,false);
        }
    };
    let second=|t:&mut [i32;N]| {
        hadamard(t,0,3,limit);
        hadamard(t,1,2,limit);
        if N>=8 {
            hadamard(t,4,5,limit);
            hadamard(t,7,6,limit);
        }
        if N==16 {
            hadamard(t,8,9,limit);
            hadamard(t,11,10,limit);
            hadamard(t,12,13,limit);
            hadamard(t,15,14,limit);
        }
    };
    let third=|t:&mut [i32;N]| {
        if N>=8 { rotate(t,6,5,2896,2896,true); }
        if N==16 {
            rotate(t,14,9,1567,3784,true);
            rotate(t,13,10,-3784,1567,true);
        }
    };
    let fourth=|t:&mut [i32;N]| {
        if N>=8 { for i in 0..4 { hadamard(t,i,7-i,limit); } }
        if N==16 {
            hadamard(t,8,11,limit);
            hadamard(t,9,10,limit);
            hadamard(t,15,12,limit);
            hadamard(t,14,13,limit);
        }
    };
    let fifth=|t:&mut [i32;N]| {
        if N==16 {
            rotate(t,13,10,2896,2896,true);
            rotate(t,12,11,2896,2896,true);
        }
    };
    let last=|t:&mut [i32;N]| {
        if N==16 { for i in 0..8 { hadamard(t,i,15-i,limit); } }
    };
    if FORWARD {
        last(t); fifth(t); fourth(t); third(t); second(t); first(t);
    } else {
        first(t); second(t); third(t); fourth(t); fifth(t); last(t);
    }
}

fn reverse<const N:usize>(i:usize) -> usize {
    i.reverse_bits()>>(usize::BITS-N.ilog2())
}

fn round(x:i32,shift:u32) -> i32 {
    (x+((1<<shift)>>1))>>shift
}

fn quantize(x:i32,q:i32) -> i32 {
    x.signum()*((x.abs()+q/2)/q)
}

fn forward<const N:usize>(diff:&[i32],depth:usize,q:usize) -> Vec<i32> {
    let mut out=vec![0;N*N];
    let dc=dc(depth,q);
    if diff.iter().all(|&v| v==diff[0]) {
        out[0]=quantize(diff[0]*8*N as i32,dc);
        return out;
    }
    // Each 1D basis vector has squared norm N/2. Scale by 16/N
    // overall to undo the inverse's two shifts and both basis norms.
    let mut tmp=[[0;N];N];
    for j in 0..N {
        let mut t=std::array::from_fn(|i| 4*diff[i*N+j]);
        dct::<N,true>(&mut t,i32::MAX);
        for i in 0..N { tmp[i][j]=round(t[reverse::<N>(i)],N.ilog2()-2); }
    }
    let ac=step(depth,q);
    for (i,t) in tmp.iter_mut().enumerate() {
        dct::<N,true>(t,i32::MAX);
        for j in 0..N {
            let scale=if i==0 && j==0 {dc} else {ac};
            let x=t[reverse::<N>(j)];
            // Paying for a first nonzero AC coefficient also moves EOB
            // and signals a sign. Require more than half a step. Preserve
            // DC rounding and the fine quantizers used for near lossless.
            out[i*N+j]=if i+j>0 && q>=8 && 4*x.abs()<3*scale {0}
                else {quantize(x,scale)};
        }
    }
    out
}

pub(super) fn encode(diff:&[i32],n:usize,depth:usize,q:usize) -> Vec<i32> {
    match n {
        4=>forward::<4>(diff,depth,q),
        8=>forward::<8>(diff,depth,q),
        16=>forward::<16>(diff,depth,q),
        _=>unreachable!(),
    }
}

fn dequantize(x:i32,q:i32,limit:i32) -> i32 {
    let product=i64::from(x)*i64::from(q);
    let magnitude=(product.abs()&0xffffff) as i32;
    (x.signum()*magnitude).clamp(-limit,limit-1)
}

fn inverse<const N:usize>(levels:&[i32],depth:usize,q:usize) -> Vec<i32> {
    let limit=1<<(depth+7);
    let shift=N.ilog2()-2;
    let zero=dequantize(levels[0],dc(depth,q),limit);
    if levels[1..].iter().all(|&v| v==0) {
        let row=round(round(zero*2896,12),shift).clamp(-32768,32767);
        let value=round(round(row*2896,12),4);
        return vec![value;N*N];
    }
    let ac=step(depth,q);
    let mut tmp=[[0;N];N];
    for (i,line) in levels.as_chunks::<N>().0.iter().enumerate() {
        if line.iter().all(|&v| v==0) { continue; }
        let mut t=std::array::from_fn(|j| {
            if i==0 && j==0 {zero} else {dequantize(line[reverse::<N>(j)],ac,limit)}
        });
        dct::<N,false>(&mut t,limit);
        for j in 0..N {
            tmp[j][reverse::<N>(i)]=round(t[j],shift).clamp(-32768,32767);
        }
    }
    let mut out=vec![0;N*N];
    for (j,t) in tmp.iter_mut().enumerate() {
        dct::<N,false>(t,32768);
        for i in 0..N { out[i*N+j]=round(t[i],4); }
    }
    out
}

pub(super) fn decode(levels:&[i32],n:usize,depth:usize,q:usize) -> Vec<i32> {
    match n {
        4=>inverse::<4>(levels,depth,q),
        8=>inverse::<8>(levels,depth,q),
        16=>inverse::<16>(levels,depth,q),
        _=>unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantizers() {
        for (depth,dc128,ac128,dc255,ac255) in [
            (8,140,176,1336,1828),(10,559,700,5347,7312)
        ] {
            assert_eq!((dc(depth,128),step(depth,128)),(dc128,ac128));
            assert_eq!((dc(depth,255),step(depth,255)),(dc255,ac255));
        }
        assert_eq!(dequantize(-4097,4096,32768),-4096);
        assert_eq!(dequantize(100,1828,32768),32767);
        assert_eq!(dequantize(-100,1828,32768),-32768);
    }

    #[test]
    fn constant() {
        for n in [4,8,16] {
            for depth in [8,10] {
                for v in [-45,0,45] {
                    let block=vec![v;n*n];
                    let levels=encode(&block,n,depth,1);
                    assert_eq!(levels[0],v*8*n as i32/if depth==8 {8} else {9});
                    assert!(levels[1..].iter().all(|&x| x==0));
                    assert_eq!(decode(&levels,n,depth,1),block);
                }
            }
        }
    }

    #[test]
    fn first_harmonic() {
        // A single horizontal AC coefficient dequantized to 1024 gives
        // a cosine wave with amplitude 1024 / (4 * N * sqrt(2)).
        for wave in [
            &[42,17,-17,-42][..],
            &[22,19,13,4,-4,-13,-19,-22],
            &[11,11,10,9,7,5,3,1,-1,-3,-5,-7,-9,-10,-11,-11],
        ] {
            let n=wave.len();
            let mut levels=vec![0;n*n];
            levels[1]=128;
            assert_eq!(decode(&levels,n,8,1),wave.repeat(n));
        }
    }

    #[test]
    fn signed_ramp() {
        for n in [4,8,16] {
            for depth in [8,10] {
                let span=1<<depth;
                let diff:Vec<_>=(0..n*n).map(|i| (i as i32*97)%(2*span-1)-span+1).collect();
                let levels=encode(&diff,n,depth,1);
                let reconstructed=decode(&levels,n,depth,1);
                for (x,y) in diff.iter().zip(reconstructed) { assert!(x.abs_diff(y)<=2); }
            }
        }
    }
}
