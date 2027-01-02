use super::*;

fn samples(n:usize) -> Vec<f64> {
    (0..n).map(|i| (i%37) as f64/32.-0.5).collect()
}

fn collect(rate:u32,ch:usize,configs:Vec<Config>,data:&[f64],step:usize) -> R<(Vec<u64>,Vec<(usize,checks::Levels)>)> {
    let mut chain = Chain::new(rate,ch,configs)?;
    let mut out = vec![];
    let mut source = |_:usize,f:Format,t:u64,x:&mut [f64]| {
        for (i,v) in x.iter_mut().enumerate() { *v = ((t*f.channels as u64+i as u64)%11) as f64/128.; }
        Ok(())
    };
    let mut sink = |x:&[f64]| { out.extend(x.iter().map(|v| v.to_bits())); Ok(()) };
    for part in data.chunks(step) { chain.push_with(part,&mut source,&mut sink)?; }
    chain.finish_with(&mut source,&mut sink)?;
    Ok((out,chain.readings().to_vec()))
}

fn default_stage(s:&str) -> Config { Config::new(s,&[]).unwrap() }

#[test]
fn catalog_and_chunk_sizes() {
    for pair in catalog().windows(2) { assert!(pair[0].name<pair[1].name); }
    for spec in catalog() {
        let c = default_stage(spec.name);
        let data = samples(2053*3);
        let run = |step| collect(44100,3,vec![c.clone()],&data,step)
            .unwrap_or_else(|e| panic!("{}: {}",spec.name,e.message));
        let all = run(data.len());
        assert!(!all.0.is_empty(),"{}",spec.name);
        for step in [1,1024] { assert_eq!(all,run(step),"{}",spec.name); }
        for rate in [8000,11025,48000,96000,192000] {
            for ch in 1..=8 {
                let stages = if spec.name=="join" && ch>4 { vec![default_stage("split"),c.clone()] }
                    else { vec![c.clone()] };
                let out = collect(rate,ch,stages,&data[..ch*19],3)
                    .unwrap_or_else(|e| panic!("{} {rate} {ch}: {}",spec.name,e.message));
                assert!(!out.0.is_empty(),"{} {rate} {ch}",spec.name);
            }
        }
    }
}

#[test]
fn resampling_and_dither() {
    for (input,target,n) in [(8000,192000,1),(48000,44100,2061),(192000,8000,7127),(44100,44100,2062)] {
        let a = Audio { rate:input,channels:2,samples:samples(n*2) };
        let expected = resample::resample(&a,target).unwrap();
        let config = Config::new("resample",&[("rate",&target.to_string())]).unwrap();
        let out = collect(input,2,vec![config.clone()],&a.samples,1).unwrap().0;
        assert_eq!(out,expected.samples.iter().map(|x| x.to_bits()).collect::<Vec<_>>());
        let codes = resample::quantize(&expected,16,Some(0)).unwrap();
        let out = collect(input,2,vec![config,default_stage("quantize")],&a.samples,1024).unwrap().0;
        assert_eq!(out,codes.iter().map(|&x| (f64::from(x)/32768.).to_bits()).collect::<Vec<_>>());
    }
}

#[test]
fn clocked_auxiliary_and_tail() {
    let configs = vec![Config::new("delay",&[("frames","100"),("wet","1"),("dry","0")]).unwrap(),
        default_stage("resample"),default_stage("join"),default_stage("levels")];
    let frames = 1027;
    let x = samples(frames*2);
    let (output,reports) = collect(24000,2,configs.clone(),&x,1).unwrap();
    assert_eq!(output.len(),(frames+100)*2*4);
    for (i,group) in output.chunks_exact(4).enumerate() {
        assert_eq!(group[2],(((i*2)%11) as f64/128.).to_bits());
    }
    assert_eq!(reports[0].0,3);
    assert_eq!((output,reports),collect(24000,2,configs,&x,usize::MAX).unwrap());
}

#[test]
fn known_levels() {
    let x:Vec<_> = (0..48000).map(|i| math_sine(i as f64)).collect();
    let mut m = checks::Meter::new(48000,1,-18.).unwrap();
    for p in x.chunks(997) { m.push(p).unwrap(); }
    let report = m.finish().unwrap();
    assert!((report.crest_db.unwrap()-3.01029995664).abs()<1e-8);
    assert!((report.replay_gain_db.unwrap()+14.99).abs()<0.02);
    let mut m = checks::Meter::new(8000,6,-18.).unwrap();
    m.push(&[0.,0.,0.,1.,0.,0.].repeat(8001)).unwrap();
    assert_eq!(m.finish().unwrap().replay_gain_db,None);
    fn math_sine(i:f64) -> f64 { crate::math::sin_pi(2.*997.*i/48000.) }
}

#[test]
fn malformed_samples() {
    let mut seed = 1u32;
    for index in 0..4096 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let count = seed as usize%63;
        let mut chain = Chain::new(48000,2,vec![default_stage("lowpass")]).unwrap();
        let mut x = samples(count*2+1);
        if index%2==0 {
            x[count] = f64::from_bits(0x7ff0_0000_0000_0000|u64::from(seed));
            assert!(chain.push(&x,&mut |_| Ok(())).is_err());
        } else {
            chain.push(&x,&mut |_| Ok(())).unwrap();
            assert!(chain.finish(&mut |_| Ok(())).is_err());
        }
    }
    assert!(Config::new("resampl",&[]).unwrap_err().message.contains("resample"));
    assert!(Config::new("quantize",&[("bit","12")]).unwrap_err().message.contains("bits"));
    assert!(Config::new("resample",&[("rate","192001")]).unwrap_err().message.contains("192000"));
    assert!(Config::new("quantize",&[("dither","triangulr")]).unwrap_err().message.contains("triangular"));
}
