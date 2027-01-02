use super::*;

fn next(state:&mut u32) -> u8 {
    *state = state.wrapping_mul(1664525).wrapping_add(1013904223);
    (*state>>24) as u8
}

#[test]
fn gpu_readback() {
    // Checksums over uncompressed glGetTexImage bytes from 256 by 256
    // compressed textures. GL_RGBA/UNSIGNED_BYTE or GL_RGB/HALF_FLOAT.
    let modes = [0,1,2,6,10,14,18,22,26,30,3,7,11,15];
    for (f,expected) in [(HapFormat::R,0x61d8c645ce1949c8),(HapFormat::HdrUnsigned,0xa5586ff7396e9252),
                         (HapFormat::HdrSigned,0x1099da9842930e73)] {
        let mut blocks = Vec::new();
        let mut seed = 103;
        for i in 0..4096 {
            let mut b:[u8;16] = std::array::from_fn(|_| next(&mut seed));
            if f==HapFormat::R {
                let mode = i%8;
                b[15] = (b[15]&(!1u8<<mode))|(1<<mode);
            } else {
                let mode = modes[i%14];
                b[15] = (b[15]&if mode<2 { 252 } else { 224 })|mode;
            }
            b.reverse();
            blocks.extend(b);
        }
        let frame = HapFrame::from_blocks(256,256,f,blocks,Vec::new()).unwrap();
        let data = if f==HapFormat::R { frame.rgba().unwrap() } else {
            frame.rgb16f().unwrap().into_iter().flatten().flat_map(u16::to_le_bytes).collect()
        };
        assert_eq!(data.iter().fold(0u64,|a,&x| a.wrapping_mul(257).wrapping_add(u64::from(x))),expected);
    }
}

#[test]
fn known_blocks_and_odd_edges() {
    for (kind,bytes,expected) in [
        (HapFormat::Hap,&[0,0,255,255,170,170,170,170][..],[127,127,127,255]),
        (HapFormat::Alpha,&[211,45,0,0,0,0,0,0,0,0,255,255,170,170,170,170],[85,85,85,211]),
        (HapFormat::Q,&[128,45,0,0,0,0,0,0,35,132,0,0,0,0,0,0],[128,129,126,255]),
    ] {
        let frame = HapFrame::from_blocks(3,2,kind,bytes.to_vec(),Vec::new()).unwrap();
        assert_eq!(frame.rgba().unwrap(),expected.repeat(6));
    }
    let mut rgba = Vec::new();
    for i in 0..117 { rgba.extend([72,120,204,if i%2==0 { 0 } else { 255 }]); }
    for f in [HapFormat::Hap,HapFormat::Alpha,HapFormat::Q,HapFormat::QAlpha,HapFormat::AlphaOnly,HapFormat::R] {
        let frame = HapFrame::from_rgba(13,9,f,&rgba).unwrap();
        let restored = frame.rgba().unwrap();
        assert_eq!(rgba.len(),restored.len());
        for (x,y) in rgba.chunks_exact(4).zip(restored.chunks_exact(4)) {
            if f!=HapFormat::AlphaOnly { assert!((0..3).all(|i| x[i].abs_diff(y[i])<=8)); }
            if !matches!(f,HapFormat::Hap|HapFormat::Q) { assert_eq!(x[3],y[3]); }
        }
    }
}

#[test]
fn damaged_records() {
    let mut seed = 830;
    let mut cases = vec![b"YUV4MPEG2 W4 H4 F30:1 It C420jpeg Xx\nFRAME\n0123456789abcdefghijklmn".to_vec(),
        b"YUV4MPEG2 W2 H2 Im C444p10\nFRAME IBii Xx\n0123456789abcdefghijklmn".to_vec()];
    for f in [HapFormat::Hap,HapFormat::Alpha,HapFormat::Q,HapFormat::QAlpha,HapFormat::R] {
        let frame = HapFrame::from_rgba(16,12,f,&[31;768]).unwrap();
        for mode in [HapCompression::None,HapCompression::Snappy,HapCompression::Chunks { count:3,offsets:true }] {
            cases.push(frame.write(mode).unwrap());
        }
    }
    for i in 0..32768 {
        let mut p = cases[i%cases.len()].clone();
        for _ in 0..=next(&mut seed)%6 {
            let j = (usize::from(next(&mut seed))*256+usize::from(next(&mut seed)))%p.len();
            p[j]^=next(&mut seed)|1;
        }
        match i%4 {
            0 => p.truncate(usize::from(next(&mut seed))%p.len()),
            1 => p.extend((i as u32).to_le_bytes()),
            2 => p[..4].fill(255),
            _ => (),
        }
        if let Ok(f) = HapFrame::read(16,12,&p) {
            let _ = f.rgba();
            let _ = f.rgb16f();
        }
        if let Ok(reader) = Y4mReader::read(&p) { for frame in reader { if frame.is_err() { break; } } }
        let _ = Y4m::read(&p);
        let _ = snappy::expand(&p,&mut Vec::new(),8192);
        let _ = V210.unpack_rows(4,2,Layout::new(16,2,None,false).unwrap(),&p);
    }
}
