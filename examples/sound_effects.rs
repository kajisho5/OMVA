use omva::filters_sound::effects::{View,Band,Compressor,Modulation,Stereo};

fn main() -> omva::R<()> {
    let unity = Compressor{threshold_db:-12.,ratio:1.};
    for rate in [8000,44100,48000,192000] {
        for ch in 1..=8 {
            let mut p = vec![0.;ch*16];
            p[0] = 1.;
            let a = View::new(rate,ch,&p)?;
            assert_eq!(a.iir([1.,0.,0.],[0.,0.])?,p);
            assert_eq!(a.multiband(1000.,unity,unity)?,p);
            assert_eq!(a.graphic(&[Band{hz:1000.,q:1.,db:0.}])?,p);
            assert_eq!(a.echo(1,0.5)?[ch],0.5);
            assert_eq!(a.echo(1,0.5)?[2*ch],0.25);
            let tail = a.fir(&[1.,0.25,-0.5])?;
            assert_eq!(tail.len(),18*ch);
            assert_eq!(tail[ch],0.25);
            assert_eq!(tail[ch*2],-0.5);
            assert_eq!(a.excite(0.)?,p);
            assert_eq!(a.soft_clip()[0],0.5);
            for kind in [Modulation::Vibrato,Modulation::Chorus,Modulation::Tremolo,
                         Modulation::Phaser,Modulation::Flanger] {
                assert_eq!(a.modulate(kind,1.,0.)?,p);
                let y = a.modulate(kind,1.,1.)?;
                assert!(y[0]<1.);
                assert!(y.iter().enumerate().all(|(i,v)| v.is_finite() && (i%ch==0 || *v==0.)));
            }
            let de = a.deemphasis()?;
            assert!((de[0]-(1.+rate as f64*30e-6)/(1.+rate as f64*100e-6)).abs()<1e-12);
        }
    }
    let pair = View::new(48000,2,&[1.,-1.])?;
    assert_eq!(pair.stereo(Stereo::Width(0.))?,[0.,0.]);
    assert_eq!(pair.stereo(Stereo::Surround)?,[1.,-1.,0.,0.,1.,-1.]);
    assert_eq!(pair.stereo(Stereo::Headphones(0.))?,[1.,-1.]);
    let impulse = View::new(48000,1,&[0.,1.,0.])?;
    assert_eq!(impulse.declick(0.8)?,[0.;3]);
    assert_eq!(impulse.declip(1.,1)?,[0.;3]);
    assert!(pair.declip(1.,1).is_err());
    assert!(pair.iir([1.;3],[0.,1.]).is_err());
    assert!(View::new(48000,0,&[]).is_err());
    assert!(View::new(48000,1,&[f64::NAN]).is_err());
    let curve = Compressor{threshold_db:-20.,ratio:2.};
    let duck = impulse.sidechain(impulse,curve)?;
    assert!((duck[1]-0.31622776601683794).abs()<1e-12);
    let band = Band{hz:1000.,q:1.,db:-6.};
    assert!(impulse.dynamic(band,0.25)?[1]<1.);
    println!("PASS: impulses, channel isolation, gain and repair");
    Ok(())
}
