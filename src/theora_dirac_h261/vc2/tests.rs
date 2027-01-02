use super::*;
use Profile::*;
const PROFILES:[Profile;4] = [LowDelay,Simple,Main,HighQuality];

fn pattern(f:Format) -> Vec<u16> {
    let mut seed = 76543u32;
    (0..f.samples().unwrap()).map(|_| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed>>(32-f.depth(0))) as u16
    }).collect()
}
fn stream(cfg:Config) -> (Vec<u16>,Vec<u8>) {
    let samples = pattern(cfg.format);
    let mut e = Encoder::new(cfg,0).unwrap();
    let mut bytes = e.encode(&samples).unwrap();
    bytes.extend(e.finish().unwrap());
    (samples,bytes)
}
fn decode(bytes:&[u8]) -> R<Vec<Picture>> { Decoder::new(bytes).with_limit(65536).collect() }

#[test]
fn all_profiles() {
    for profile in PROFILES {
        for f in 0..=6 {
            for c in 0..=2 {
                let format = Format::new(34,22,c,if c==1 {16} else {10}).unwrap();
                let mut cfg = Config::new(profile,format);
                cfg.transform = Transform::symmetric(f,3);
                if profile.core() {
                    cfg.differential = true;
                    cfg.codeblocks = vec![(2,2),(1,2),(3,2),(4,5)];
                } else {
                    cfg.slices = (5,3);
                    cfg.fragment_slices = 4;
                }
                let (samples,b) = stream(cfg);
                let decoded = decode(&b).unwrap();
                assert_eq!(decoded.len(),1);
                assert_eq!(decoded[0].header.format,format);
                assert_eq!(decoded[0].header.profile,profile);
                assert_eq!(decoded[0].samples,samples);
            }
        }
    }
}

#[test]
fn asymmetric_and_matrices() {
    for i in 0..23 {
        let f = Format::preset(i).unwrap();
        let h = Config::new(HighQuality,f).header().unwrap();
        assert_eq!(Header::parse(&h.bytes().unwrap()).unwrap(),h);
    }
    for v in 0..7 {
        for h in 0..7 {
            for d in 0..=4 {
                for extra in 0..=4 {
                    let t = Transform { vertical:v,horizontal:h,depth:d,horizontal_only:extra };
                    if let Ok(m) = t.default_matrix() {
                        assert!(d+extra<=5 && (v==h || (v,h)==(3,1)));
                        assert_eq!(m.len(),1+extra+3*d);
                    } else { assert!(d+extra>5 || v!=h && (v,h)!=(3,1)); }
                }
            }
            let mut cfg = Config::new(HighQuality,Format::new(37,17,0,8).unwrap());
            cfg.transform = Transform { vertical:v,horizontal:h,depth:2,horizontal_only:2 };
            cfg.matrix = Some(vec![0;9]);
            cfg.slices = (4,5);
            cfg.prefix = vec![0x23;8];
            cfg.scaler = 4;
            let (pixels,bytes) = stream(cfg);
            assert_eq!(decode(&bytes).unwrap()[0].samples,pixels);
        }
    }
    assert_eq!(Transform::symmetric(3,4).default_matrix().unwrap(),[20,16,16,12,12,12,8,8,8,4,4,4,0]);
}

#[test]
fn quant_and_lifting() {
    assert_eq!((0..8).map(|q| Quant::new(q).decode(4).unwrap()).collect::<Vec<_>>(),
        [4,6,7,8,9,11,13,15]);
    assert_eq!(Quant::new(255).decode(0).unwrap(),0);
    assert!(Quant::new(255).decode(-1).is_err());
    let f = Format::new(2,2,0,8).unwrap();
    let t = Transform::symmetric(6,1);
    let mut p = Plane::allocate(f,t,12).unwrap();
    // Table 22. One constant -128 LL coefficient, all high bands zero.
    p[0].data[0] = -128;
    p[0].transform(t,true).unwrap();
    let mut output = Vec::new();
    p[0].samples(&mut output);
    assert_eq!(output,[86,85,86,85]);
    // A pure high input also exercises the first lift.
    let mut pair = [0,128];
    super::transform::lift(&mut pair,1,2,6,true).unwrap();
    assert_eq!(pair,[-79,78]);
    let mut plane = Plane::allocate(f,Transform::symmetric(0,0),12).unwrap();
    plane[0].data = vec![-4,2,1,0];
    plane[0].dc(true).unwrap();
    assert_eq!(plane[0].data,[-4,-2,-3,-3]);
}

#[test]
fn fields_and_wrap() {
    for top in [true,false] {
        let mut f = Format::new(32,24,2,10).unwrap();
        f.interlaced = true;
        f.fields = true;
        f.top_first = top;
        let n = f.samples().unwrap();
        let frame:Vec<_> = (0..2*n).map(|v| (v%1024) as u16).collect();
        let fields = f.split_fields(&frame).unwrap();
        assert_eq!(fields[0][0],if top {0} else {32});
        assert_eq!(f.weave(&fields[0],&fields[1]).unwrap(),frame);
        let cfg = Config::new(Main,f);
        let mut e = Encoder::new(cfg,u32::MAX-1).unwrap();
        let mut bytes = Vec::new();
        for field in fields.iter().cycle().take(4) { bytes.extend(e.encode(field).unwrap()); }
        bytes.extend(e.finish().unwrap());
        let pics = decode(&bytes).unwrap();
        assert_eq!(pics.iter().map(|p| p.number).collect::<Vec<_>>(),[u32::MAX-1,u32::MAX,0,1]);
        assert_eq!(f.weave(&pics[2].samples,&pics[3].samples).unwrap(),frame);
    }
}

#[test]
fn offsets_and_fragments() {
    for profile in PROFILES {
        let mut cfg = Config::new(profile,Format::new(24,16,1,8).unwrap());
        let (samples,mut b) = stream(cfg.clone());
        let at = word(&b[5..]) as usize;
        b[at+5..at+9].fill(0);
        assert_eq!(decode(&b).unwrap()[0].samples,samples);
        b[at+9]^=32;
        assert!(decode(&b).is_err());
        if !profile.core() {
            cfg.fragment_slices = 3;
            cfg.slices = (4,3);
            let (_,mut data) = stream(cfg);
            let setup = word(&data[5..]) as usize;
            let first = setup+word(&data[setup+5..]) as usize;
            data[first+22]^=1;
            assert!(decode(&data).is_err());
            data[first+22]^=1;
            data[first+16]^=1;
            assert!(decode(&data).is_err());
            assert!(decode(&data[..first]).is_err());
        }
    }
}

#[test]
fn damaged_streams() {
    let mut seeds = Vec::new();
    for p in PROFILES {
        for i in 0..4 {
            let mut cfg = Config::new(p,Format::new(16,16,i%3,8).unwrap());
            cfg.quantizer = i as u8*7;
            if !p.core() {
                cfg.slices = (3,2);
                cfg.fragment_slices = i;
            } else if i>0 { cfg.codeblocks = vec![(2,2);4]; cfg.differential = true; }
            seeds.push(stream(cfg).1);
        }
    }
    let mut state = 721983u32;
    let mut next = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state>>5) as usize
    };
    for i in 0..8192 {
        let mut bytes = seeds[i%seeds.len()].clone();
        for _ in 0..=next()%4 {
            let at = next()%bytes.len();
            bytes[at]^=next() as u8|1;
        }
        match i%5 {
            0=>bytes.truncate(next()%bytes.len()),
            1=>bytes[5..9].fill(255),
            2=>bytes[13..19].fill(0),
            _=>(),
        }
        let _ = decode(&bytes);
    }
    for b in &seeds {
        assert!(Decoder::new(b).with_limit(64).next().unwrap().is_err());
        assert!(decode(&b[..b.len()-1]).is_err());
    }
}

#[test]
fn predicted_ramp() {
    // Adjacent original samples differ by one, smaller than the
    // quantization dead zone. Open-loop differencing loses the ramp.
    let f = Format::new(128,8,0,8).unwrap();
    let ramp:Vec<_> = (0..f.samples().unwrap()).map(|i| (i%128+64) as u16).collect();
    for profile in [LowDelay,Simple,Main] {
        let mut cfg = Config::new(profile,f);
        cfg.transform = Transform::symmetric(1,0);
        cfg.quantizer = 12;
        let mut enc = Encoder::new(cfg,0).unwrap();
        let mut b = enc.encode(&ramp).unwrap();
        b.extend(enc.finish().unwrap());
        let out = &decode(&b).unwrap()[0].samples;
        assert!(out.iter().zip(&ramp).all(|(a,b)| a.abs_diff(*b)<8));
    }
}

#[test]
fn slice_boundaries_and_rate() {
    let f = Format::new(64,32,1,10).unwrap();
    let signal = pattern(f);
    for p in PROFILES {
        let cfg = Config::new(p,f);
        let mut enc = Encoder::new(cfg,0).unwrap().with_bitrate(400123).unwrap();
        let mut out = Vec::new();
        for _ in 0..4 { out.extend(enc.encode(&signal).unwrap()); }
        assert!((7990..=8003).contains(&out.len()));
        out.extend(enc.finish().unwrap());
        assert_eq!(decode(&out).unwrap().len(),4);
    }
    let mut cfg = Config::new(LowDelay,f);
    cfg.slices = (8,8);
    for bytes in [1,2,8,128,256,512] {
        cfg.low_delay_bytes = Some((bytes,1));
        let (original,b) = stream(cfg.clone());
        let frames = decode(&b).unwrap();
        if bytes==1 { assert!(frames[0].samples.iter().all(|&x| x==512)); }
        if bytes>=256 { assert_eq!(frames[0].samples,original); }
    }
}
