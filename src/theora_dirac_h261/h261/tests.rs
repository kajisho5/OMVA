use super::*;

fn reference(input:&Block,basis:&[[f64;8];8],lo:i32,hi:i32) -> Block {
    let mut intermediate = [[0.;8];8];
    for i in 0..8 {
        for j in 0..8 {
            for k in 0..8 { intermediate[i][j]+=basis[i][k]*f64::from(input[k*8+j]); }
        }
    }
    let mut out = [0;64];
    for i in 0..8 {
        for j in 0..8 {
            let mut v = 0.;
            for k in 0..8 { v+=intermediate[i][k]*basis[j][k]; }
            out[8*i+j] = ((v+if v<0. {-0.5} else {0.5}) as i32).clamp(lo,hi);
        }
    }
    out
}

#[test]
fn annex_a() {
    let mut forward = [[0.;8];8];
    let mut inverse = forward;
    for u in 0..8 {
        for x in 0..8 {
            let scale = if u==0 { std::f64::consts::FRAC_1_SQRT_2 } else { 1. };
            forward[u][x] = 0.5*scale*cos_pi(u as f64*(x as f64+0.5)/8.);
            inverse[x][u] = forward[u][x];
        }
    }
    assert_eq!(transform(&[0;64],true),[0;64]);
    for sign in [1,-1] {
        let mut seed = 1u32;
        for (l,h) in [(256,255),(5,5),(300,300)] {
            let mut errors = [0i32;64];
            let mut sq = [0i32;64];
            for _ in 0..10000 {
                let input = std::array::from_fn(|_| {
                    // Annex A.1 random sequence modulo 2^32. Compute
                    // the scaling as a rational before truncation.
                    seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                    let n = i64::from(seed&0x7ffffffe)*(l+h+1)/0x7fffffff;
                    sign*(n-l) as i32
                });
                let spectrum = reference(&input,&forward,-2048,2047);
                let expected = reference(&spectrum,&inverse,-256,255);
                let actual = transform(&spectrum,true);
                for i in 0..64 {
                    let d = actual[i]-expected[i];
                    assert!(d.abs()<=1);
                    errors[i]+=d;
                    sq[i]+=d*d;
                }
            }
            let bias:i32 = errors.iter().sum();
            let total:i32 = sq.iter().sum();
            println!("sign {sign} L {l} H {h} error sum {bias} squared {total} per 640000");
            assert!(total<=12800 && bias.abs()<=960);
            assert!(sq.iter().all(|x| *x<=600) && errors.iter().all(|x| x.abs()<=150));
        }
    }
}

#[test]
fn reconstruction_and_edges() {
    assert_eq!([reconstruct(1,2),reconstruct(2,-2),reconstruct(31,1),reconstruct(9,-127),
        reconstruct(10,127)],[5,-9,93,-2048,2047]);
    let mut source = [0;64];
    source[0] = 8;
    source[7] = 63;
    source[63] = 192;
    let p = predict(&source,(0,8),(0,0),true);
    assert_eq!([p[0],p[1],p[9],p[7],p[62],p[63]],[8,2,1,63,48,192]);
    assert_eq!(component((-15,3),4),(-7,1));
    assert_eq!(component((-15,3),3),(-15,3));
    assert!(!Grid::new(false).valid((160,128),(1,0)));
}

#[test]
fn still_sampling() {
    for cif in [false,true] {
        let grid = Grid::new(cif);
        let mut input = vec![0;grid.bytes()*4];
        for i in 0..4 {
            phase(grid,i,|_,j| input[j] = 52+i as u8*8);
        }
        assert_eq!(&input[..2],&[52,76]);
        assert_eq!(&input[grid.w*2..grid.w*2+2],&[60,68]);
        let bytes = encode_still(cif,Rate::Quantizer(1),&input).unwrap();
        let p = Pictures::new(&bytes).collect::<R<Vec<_>>>().unwrap();
        assert_eq!(p.len(),4);
        let output = assemble_still([&p[0],&p[1],&p[2],&p[3]]).unwrap();
        assert!(input.iter().zip(output).all(|(a,b)| a.abs_diff(b)<=1));
    }
}

#[test]
fn signed_vector_search_and_refresh() {
    let mut enc = Encoder::new(false,Rate::Quantizer(6)).unwrap();
    let mut a = vec![128;38016];
    for y in 0..144 {
        for x in 0..176 { a[y*176+x] = ((x*x+7*y+3*x*y)%157+34) as u8; }
    }
    let first = enc.encode(31,&a).unwrap();
    assert!(first.len()<=8000);
    assert_eq!(enc.stats().intra,99);
    let moved = enc.reconstructed().to_vec();
    let mut dst = moved.clone();
    for y in 16..128 {
        for x in 16..160 {
            let d = if x/16%2==0 { -15 } else { 15 };
            dst[y*176+x] = moved[((y+3)*176+x).checked_add_signed(d).unwrap()];
        }
    }
    let second = enc.encode(0,&dst).unwrap();
    assert!(enc.stats().motion>=60);
    assert!(enc.stats().skipped>0);
    let mut dec = Decoder::default();
    assert!(dec.decode(&second).is_err());
    assert_eq!(moved,dec.decode(&first).unwrap().pixels);
    assert!(dec.decode(&second[..3]).is_err());
    assert_eq!(dec.decode(&second).unwrap().pixels,enc.reconstructed());
    enc.force_intra();
    assert!(h261_decode(&enc.encode(1,&dst).unwrap()).is_ok());
}

#[test]
fn damaged_video() {
    let mut enc = Encoder::new(false,Rate::Quantizer(8)).unwrap();
    let mut input = vec![128;38016];
    for (i,b) in input.iter_mut().take(2400).enumerate() { *b = (i*39+i/7) as u8; }
    let first = enc.encode(0,&input).unwrap();
    input.rotate_left(12);
    let second = enc.encode(1,&input).unwrap();
    let mut dec = Decoder::default();
    dec.decode(&first).unwrap();
    let mut x = 50391u32;
    let mut next = || {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        (x>>3) as usize
    };
    for i in 0..4096 {
        let mut b = if i%2==0 { first.clone() } else { second.clone() };
        for _ in 0..=next()%7 {
            let j = next()%b.len();
            b[j]^=next() as u8|1;
        }
        match i%5 {
            0=>b.truncate(next()%b.len()),
            1=>b[4..12].fill(255),
            2=>b[4..12].fill(0),
            3=>b.extend([0,1,0,0]),
            _=>(),
        }
        let _ = dec.clone().decode(&b);
    }
}
