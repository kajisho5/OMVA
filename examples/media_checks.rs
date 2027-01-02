use omva::media_checks::{Frame,Layout,levels,general_flashes,representative};

fn main() -> omva::R<()> {
    for bits in 8..=16 {
        let white = ((1u32<<bits)-1) as u16;
        let mut centre = [0;25];
        centre[12] = white;
        let block = [0,0,white,white,white].repeat(5);
        for (layout,n) in [(Layout::Rgb,25),(Layout::Yuv444,25),(Layout::Yuv420,9),(Layout::Yuv422,15)] {
            fn make(p: &[u16],n:usize,bits:u8,layout:Layout) -> omva::R<Frame<'_>> { Frame::new(5,5,bits,layout,[p,&p[..n],&p[..n]]) }
            let point = make(&centre,n,bits,layout)?;
            let black = make(&[0;25],n,bits,layout)?;
            let step = make(&block,n,bits,layout)?;
            assert_eq!(point.active(0.1)?,Some([2,2,3,3]));
            assert_eq!(black.active(0.)?,None);
            assert!(point.focus()?>2.);
            assert_eq!(black.focus()?,0.);
            // Five unit jumps across twenty horizontal and vertical boundary edges.
            assert!((step.blocking(2)?-0.25).abs()<1e-12);
            assert!(step.cut(black,0.5)?);
            assert_eq!(representative(&[step,black,black])?,1);
        }
    }
    assert!(Frame::new(usize::MAX,3,8,Layout::Rgb,[&[1];3]).is_err());
    assert!(representative(&[]).is_err());
    assert_eq!(general_flashes(&[0.,1.,0.,1.,0.,1.,0.,1.,0.])?,4);
    assert_eq!(general_flashes(&[0.8,1.,0.8])?,0);
    assert!(general_flashes(&[f64::NAN]).is_err());
    let pulse = levels(&[-32768,0],1,48000,-18.)?;
    assert_eq!(pulse.peak_dbfs,0.);
    assert!((pulse.crest_db.unwrap()-3.01029995664).abs()<1e-9);
    let tone = [0,8192,0,-8192].repeat(12000);
    let gain = |target| levels(&tone,1,48000,target).map(|m| m.replay_gain_db.unwrap());
    assert!((gain(-18.)?-gain(-21.)?-3.).abs()<1e-10);
    assert!(levels(&[],1,48000,-18.).is_err());
    println!("PASS: known grids, flash sequences, impulse and track gain");
    Ok(())
}
