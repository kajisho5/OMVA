// Compile against the library from #110. RFC 6716 Tables 2 and 3.
use omva::opus::parse;

#[test]
fn all_toc_durations_and_both_channel_counts() {
    for config in 0u8..32 {
        let duration = match config {
            0..=11 => [480,960,1920,2880][usize::from(config%4)],
            12..=15 => [480,960][usize::from(config%2)],
            _ => [120,240,480,960][usize::from(config%4)],
        };
        for stereo in [false,true] {
            let toc = (config<<3) | (u8::from(stereo)<<2);
            let data = [toc,23];
            let packet = parse(&data).unwrap();
            assert_eq!((packet.config,packet.stereo,packet.duration),(config,stereo,duration));
            assert_eq!(packet.frames,[&[23][..]]);
            let n = 5760/duration;
            assert_eq!(parse(&[toc|3,n as u8]).unwrap().frames.len(),n);
            assert!(parse(&[toc|3,n as u8+1]).is_err());
        }
    }
}
