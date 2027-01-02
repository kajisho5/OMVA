use super::*;

fn signal() -> Vec<i16> {
    (0..259).flat_map(|i| [(i*203-29003) as i16,(17007-i*144) as i16]).collect()
}

#[test]
fn real_duration() {
    let input = signal();
    for (name,size,bits) in [(Microsoft,70,4),(Ima,64,4),(Ima,80,3),(QuickTime,68,4),(Yamaha,1,4),(Oki,1,4)] {
        let codec = Adpcm::new(name,2).unwrap().with_bits(bits).unwrap();
        let bytes = if name==QuickTime { codec.write_caf(&input,22050) } else { codec.write_wave(&input,22050,size) }.unwrap();
        let file = AudioFile::read(&bytes).unwrap();
        assert_eq!((file.rate(),file.channels(),file.frames(),file.block_bytes()),(22050,2,259,size));
        let decoded = file.decode(false).unwrap();
        assert_eq!(file.decode(true).unwrap()[..input.len()],decoded);
        assert_eq!(decoded.len(),input.len());
        if name==Oki {
            assert_eq!(file.oki_pole(),Some(0));
            let raw = codec.write_vox(&input).unwrap();
            assert_eq!(raw,file.payload());
            assert_eq!(AudioFile::vox(&raw,22050,2).unwrap().decode(false).unwrap(),decoded);
        }
        if name==QuickTime {
            let mut adjusted = bytes.clone();
            let at = bytes.windows(4).position(|p| p==b"pakt").unwrap()+12;
            adjusted[at+8..at+16].copy_from_slice(&257u64.to_be_bytes());
            adjusted[at+16..at+20].copy_from_slice(&2u32.to_be_bytes());
            let edited = AudioFile::read(&adjusted).unwrap();
            assert_eq!(edited.decode(false).unwrap(),decoded[4..]);
        }
    }
}

#[test]
fn custom_predictors_and_payload_extents() {
    let mut table = MS_COEFFICIENTS.to_vec();
    table.extend([(-8192,3076),(17,-8)]);
    let mut codec = Adpcm::new(Microsoft,2).unwrap().with_coefficients(&table).unwrap();
    codec.predictors(Some([7,8])).unwrap();
    let mut data = codec.write_wave(&signal(),8000,29).unwrap();
    let file = AudioFile::read(&data).unwrap();
    assert_eq!(file.config().coefficients(),table);
    assert_eq!(&file.payload()[..2],&[7,8]);
    assert_eq!(file.decode(false).unwrap().len(),518);
    let at = data.windows(4).position(|p| p==b"fact").unwrap()+8;
    data[at..at+4].copy_from_slice(&0x7fffffffu32.to_le_bytes());
    assert!(AudioFile::read(&data).is_err());
}

#[test]
fn sector_copy_and_integrity() {
    let a = XaTrack { file:3,channel:1,rate:37800,channels:1,bits:4,emphasis:false };
    let b = XaTrack { channel:2,channels:2,rate:18900,bits:8,..a };
    let x = a.write(&signal(),None,false).unwrap();
    let y = b.write(&signal(),Some([1,3]),false).unwrap();
    let mut mix = [y.clone(),x.clone()].concat();
    let disc = XaDisc::read(&mix).unwrap();
    assert_eq!(disc.tracks(),&[a,b]);
    assert_eq!(disc.decode(0).unwrap().len(),4032);
    assert_eq!(disc.decode(1).unwrap().len(),2016);
    mix[400]^=32;
    assert!(XaDisc::read(&mix).is_err());
    mix[400]^=32;
    mix[21]^=1;
    assert!(XaDisc::read(&mix).is_err());
}

#[test]
fn damaged_audio() {
    let pcm = signal();
    let mut seeds = Vec::new();
    for n in 1..=2 {
        for (fmt,align,bits) in [(Ima,24,4),(Ima,n*16,3),(Microsoft,36,4),(Yamaha,1,4),(Oki,1,4),(QuickTime,34*n,4)] {
            let codec = Adpcm::new(fmt,n).unwrap().with_bits(bits).unwrap();
            let data = if fmt==QuickTime { codec.write_caf(&pcm,22050) } else { codec.write_wave(&pcm,22050,align) }.unwrap();
            seeds.push(data);
        }
        for bits in [4,8] {
            let xa = XaTrack { file:1,channel:0,channels:n,rate:37800,bits,emphasis:false };
            seeds.push(xa.write(&pcm,None,n==1).unwrap());
        }
    }
    let mut state = 192837u32;
    let mut next = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state>>4) as usize
    };
    for i in 0..16384 {
        let mut data = seeds[i%seeds.len()].clone();
        for _ in 0..=next()%6 {
            let at = next()%data.len();
            data[at]^=next() as u8|1;
        }
        match next()%4 {
            0 => data.truncate(next()%data.len()),
            1 => data[4..8].fill(255),
            2 => data.extend((i as u32).to_le_bytes()),
            _ => (),
        }
        if let Ok(f) = AudioFile::read(&data) { let _ = f.decode(false); }
        if let Ok(f) = XaDisc::read(&data) { let _ = f.decode(0); }
        let ch = i%2+1;
        let size = data.len().min(128);
        for fmt in [Ima,Microsoft,Oki,Yamaha,QuickTime,Xa] {
            let mut stream = Adpcm::new(fmt,ch).unwrap();
            let n = if fmt==QuickTime { size.min(ch*34) } else { size };
            let _ = stream.decode(&data[..n]);
        }
    }
}

#[test]
fn continuous_wave_formats() {
    let input = signal();
    let oki = Adpcm::new(Oki,1).unwrap();
    for rate in [6000,8000] {
        let wave = oki.write_dialogic(&input,rate).unwrap();
        let f = AudioFile::read(&wave).unwrap();
        assert_eq!(&wave[20..22],&[0x17,0]);
        assert_eq!(f.payload(),oki.write_vox(&input).unwrap());
        assert_eq!(f.oki_pole(),None);
    }
    let mut wave = oki.write_wave(&input,11025,1).unwrap();
    wave[38..40].copy_from_slice(&[9,1]);
    assert_eq!(AudioFile::read(&wave).unwrap().oki_pole(),Some(265));
    let yamaha = Adpcm::new(Yamaha,2).unwrap();
    for r in [5125,7350,9600,11025,22050,44100] {
        let wave = yamaha.write_wave(&input,r,1).unwrap();
        assert_eq!(AudioFile::read(&wave).unwrap().rate(),r);
    }
    assert!(yamaha.write_wave(&input,48000,1).is_err());
    assert!(yamaha.write_wave(&input,44100,2).is_err());
}
