use super::*;

const FORMAT:Format = Format {width:17,height:13,layout:Layout::Yuv420,depth:10};

fn sample(format:Format,n:usize) -> Timed {
    let planes = std::array::from_fn(|i| {
        let (w,h) = format.shape(i);
        (0..w*h).map(|j| ((i*5+j*17+n*19) as u16)&format.peak()).collect()
    });
    Timed::new(Frame {format,planes},n as i64*100-20,100)
}

fn default_stage(name:&str) -> Config { Config::new(name,&[]).unwrap() }

fn run(config:Vec<Config>,input:Vec<Timed>,batch:bool) -> R<Vec<Timed>> {
    let mut chain = Chain::new(config)?;
    let mut result = vec![];
    let mut sink = |v:Timed| { v.frame.validate()?; result.push(v); Ok(()) };
    if batch { chain.extend(input,&mut sink)?; }
    else { for v in input { chain.push(v,&mut sink)?; } }
    chain.finish(&mut sink)?;
    Ok(result)
}

#[test]
fn all_formats_and_chunking() {
    for depth in [8,10] {
        for layout in [Layout::Yuv420,Layout::Yuv444,Layout::Yuv422,Layout::Rgb] {
            let f = Format {depth,layout,..FORMAT};
            for spec in catalog() {
                let mut input:Vec<_> = (0..2*spec.frames.max(1)).map(|i| sample(f,i)).collect();
                if spec.name=="inverse_pulldown" {
                    input = run(vec![default_stage("pulldown")],(0..8).map(|i| sample(f,i)).collect(),false).unwrap();
                }
                let step = default_stage(spec.name);
                let a = run(vec![step.clone()],input.clone(),false)
                    .unwrap_or_else(|e| panic!("{} {f:?}: {}",spec.name,e.message));
                assert!(!a.is_empty(),"{}",spec.name);
                assert!(a.windows(2).all(|v| v[0].pts<v[1].pts),"{}",spec.name);
                if spec.frames==0 {
                    let mut chain = Chain::new(vec![step.clone()]).unwrap();
                    let mut generated = vec![];
                    for i in &input {
                        chain.generate(f,i.pts,i.duration,&mut |v| { generated.push(v); Ok(()) }).unwrap();
                    }
                    chain.finish(&mut |_| panic!("unexpected source tail")).unwrap();
                    assert_eq!(generated,a);
                }
                assert_eq!(a,run(vec![step],input,true).unwrap(),"{}",spec.name);
            }
        }
    }
}

#[test]
fn cadence_and_flush() {
    let input:Vec<_> = (0..8).map(|i| sample(FORMAT,i)).collect();
    for (left,right) in [("pulldown","inverse_pulldown"),("separate","weave"),("reverse","reverse")] {
        let result = run(vec![default_stage(left),default_stage(right)],input.clone(),true).unwrap();
        assert_eq!(result,input,"{left}");
    }
    let output = run(vec![default_stage("speed"),default_stage("reverse"),default_stage("loop")],
        input[..2].to_vec(),false).unwrap();
    assert_eq!(output.iter().map(|v| v.pts).collect::<Vec<_>>(),[-20,80,180,280,380,480,580,680]);
    assert_eq!(output[0].frame,input[1].frame);
    assert_eq!(output[3].frame,input[0].frame);
    let output = run(vec![default_stage("double_rate")],input[..1].to_vec(),true).unwrap();
    assert_eq!(output.len(),2);
    assert_eq!(output[1].pts,30);
    assert_eq!(output[1].duration,50);
    assert!(run(vec![default_stage("pulldown")],input[..3].to_vec(),true).is_err());
}

#[test]
fn corrupt_inputs_and_callback_error() {
    let mut data = sample(FORMAT,0).frame.bytes().unwrap();
    let mut state = 12345u32;
    for n in 0..4096 {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let k = state as usize%data.len();
        match n%4 {
            0=>assert!(Frame::read(FORMAT,&data[..k]).is_err()),
            1=>{
                let offset = k|1;
                data[offset] ^= 0x80;
                assert!(Frame::read(FORMAT,&data).is_err());
                data[offset] ^= 0x80;
            }
            2=>assert!(Frame::read(Format { width:usize::MAX-k,..FORMAT },&data).is_err()),
            _=>{
                let mut v = sample(FORMAT,n);
                v.frame.planes[k%3].pop();
                assert!(run(vec![default_stage("speed")],vec![v],false).is_err());
            }
        }
    }
    let mut chain = Chain::new(vec![default_stage("reverse")]).unwrap();
    chain.push(sample(FORMAT,0),&mut |_| panic!("early reverse")).unwrap();
    assert!(chain.finish(&mut |_| Err(bad("sink failed"))).is_err());
    assert!(chain.finish(&mut |_| Ok(())).is_err());
    let mut input = sample(FORMAT,0);
    input.pts = i64::MAX;
    assert!(run(vec![],vec![input],false).is_err());
}

#[test]
fn known_pixels_and_rates() {
    let f = Format {depth:8,layout:Layout::Rgb,..FORMAT};
    let mut input = sample(f,0);
    for p in &mut input.frame.planes { p.fill(64); }
    let mut next = input.clone();
    next.pts += 100;
    for p in &mut next.frame.planes { p.fill(128); }
    let output = run(vec![default_stage("mix_frames"),Config::new("exposure",&[("stops","1")]).unwrap()],
        vec![input,next],false).unwrap();
    assert!(output[0].frame.planes.iter().flatten().all(|&v| v==192));
    let speed = Config::new("speed",&[("numerator","3"),("denominator","2")]).unwrap();
    let output = run(vec![speed],(0..6).map(|i| sample(f,i)).collect(),true).unwrap();
    assert_eq!(output.len(),4);
    assert_eq!(output[1].frame.planes[0][0],29);
    assert_eq!(output[2].frame.planes[0][0],57);
}
