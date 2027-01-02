//! Exercise hostile inputs in one process with a deterministic seed.
use omva::{subtitle_render::Script,text_shaping::Face};
fn main() {
    let files=std::env::args().skip(1).collect::<Vec<_>>();
    let font=std::fs::read(&files[0]).unwrap();
    let ass=std::fs::read(&files[1]).unwrap();
    let fonts=[Face::read(font.clone(),1).unwrap()];
    let mut seed=1234567u32;
    let mut roll=|n:usize| {
        seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed as usize)%n
    };
    let mut rejected=[0;3];
    for i in 0..2048 {
        let mut d=ass.clone();
        let j=roll(d.len());
        d[j]=255;
        assert!(Script::parse(&d).is_err());
        rejected[0]+=1;
        let mut d=ass.clone();
        for _ in 0..=i%5 {
            let j=roll(d.len());
            d[j]=32+roll(95) as u8;
        }
        if Script::parse(&d).and_then(|s| s.frame(&fonts,160,90,1000)).is_err() { rejected[1]+=1; }
        let mut b=font.clone();
        if i%2==0 { b.truncate(roll(font.len())); }
        else {
            for _ in 0..=i%7 {
                let j=roll(512.min(b.len()));
                b[j]^=1<<roll(8);
            }
        }
        let probe=Face::read(b,1).and_then(|face| {
            for x in face.shape("office AV",false,true)? { face.outline(x.glyph)?; }
            Ok(())
        });
        if probe.is_err() { rejected[2]+=1; }
    }
    assert!(rejected[1]>100 && rejected[2]>900);
    println!("PASS 6144 damaged inputs, rejected {rejected:?} (UTF-8, script mutations, font mutations)");
}
