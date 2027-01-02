use omva::filters_sound::checks::levels;

fn main() -> omva::R<()> {
    let pulse = levels(&[-32768,0],1,48000,-18.)?;
    assert_eq!(pulse.peak_dbfs,0.);
    assert!((pulse.crest_db.unwrap()-3.01029995664).abs()<1e-9);
    let tone = [0,8192,0,-8192].repeat(12000);
    let gain = |target| levels(&tone,1,48000,target).map(|m| m.replay_gain_db.unwrap());
    assert!((gain(-18.)?-gain(-21.)?-3.).abs()<1e-10);
    assert!(levels(&[],1,48000,-18.).is_err());
    println!("PASS: impulse and track gain");
    Ok(())
}
