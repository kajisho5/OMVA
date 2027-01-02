use omva::filters::Layout;
use omva::filters::test_sources::{image,Pattern,sound,fir};

fn main() -> omva::R<()> {
    for depth in 8..=16 {
        let peak = ((1u32<<depth)-1) as u16;
        for (layout,n) in [(Layout::Yuv420,4),(Layout::Yuv422,6),(Layout::Yuv444,9),(Layout::Rgb,9)] {
            let g = image(layout,3,3,depth,Pattern::Gradient{vertical:false})?;
            assert_eq!(g[0][0],0);
            assert_eq!(g[0][2],peak);
            assert_eq!(g[1].len(),n);
            let z = image(layout,3,3,depth,Pattern::Zone{cycles:1.})?;
            assert_eq!(z[0][4],peak);
        }
    }
    let bars = image(Layout::Rgb,8,1,8,Pattern::Bars100)?;
    assert_eq!(bars[0],[255,255,0,0,255,255,0,0]);
    assert_eq!(image(Layout::Rgb,8,1,8,Pattern::Bars75)?[2],[191,0,191,0,191,0,191,0]);
    let chart = image(Layout::Rgb,2,1,16,Pattern::Colors{first:65535})?;
    assert_eq!(chart[1],[0,1]);
    assert_eq!(chart[2],[65535,0]);
    assert!(image(Layout::Rgb,1,1,8,Pattern::Colors{first:u64::MAX}).is_err());
    assert!(image(Layout::Rgb,usize::MAX,2,8,Pattern::Bars100).is_err());
    let m = image(Layout::Rgb,4,3,8,Pattern::Mandelbrot{iterations:8})?;
    assert_eq!(m[0][6],0);
    assert_eq!(m[0][7],96);
    assert_eq!(image(Layout::Rgb,1,1,8,Pattern::Noise{seed:0})?[0],[60]);
    assert_eq!(sound(8000,1,4,|t,_| omva::math::sin_pi(4000.*t))?,[0,32767,0,-32768]);
    assert!(sound(8000,1,1,|_,_| f64::NAN).is_err());
    assert_eq!(fir(&[1.,0.,0.])?,[0.25;4]);
    assert_eq!(fir(&[1.;3])?,[0.,0.,1.,0.]);
    assert!(fir(&[]).is_err());
    println!("PASS: patterns, code carry, tone and frequency response");
    Ok(())
}
