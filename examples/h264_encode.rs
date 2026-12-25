//! Encodes raw 4:2:0 pictures, for the tests that let other decoders read the
//! result.
//!
//! `h264_encode <in.yuv> <width> <height> <pictures/seconds> <qp> <key interval> <out.264> [<out.yuv>]`
//!
//! The output is an Annex B stream. OMVA's own decoder reads it back and has to
//! show what the encoder states. `<out.yuv>` gets those pictures, which every
//! other decoder has to show as well.

use std::collections::BTreeMap;
use std::io::{Read, Write};

use omva::h264::encode::{digest, Encoder, NewPicture, Planes, Request, Settings};
use omva::h264::{AccessUnitIn, ColorInfo, Frames};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let number = |i: usize| args[i].parse::<u32>().expect("a number");
    let (width, height) = (number(1), number(2));
    let (pictures, seconds) = args[3].split_once('/').expect("a fraction");
    let rate = (pictures.parse().expect("a number"), seconds.parse().expect("a number"));
    let color = ColorInfo::default();
    let (qp, key_interval) = (number(4) as u8, number(5));
    let request = Request { width, height, rate, is_rate_constant: true, qp, key_interval, color, sample_aspect: None };
    let settings = Settings::new(request).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let mut encoder = Encoder::new(&settings, 0).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));

    let mut input = std::fs::File::open(&args[0]).expect("the input");
    let luma = width as usize * height as usize;
    let mut picture = vec![0; luma * 3 / 2];
    let (mut stream, mut units) = (Vec::new(), Vec::new());
    for parameters in encoder.config().sps.iter().chain(&encoder.config().pps) {
        stream.extend_from_slice(&[0, 0, 0, 1]);
        stream.extend_from_slice(parameters);
    }
    let start = std::time::Instant::now();
    let mut error = 0u64;
    let end = encoder.side_by_side(
        |push| {
            while input.read_exact(&mut picture).is_ok() {
                let planes = [&picture[..luma], &picture[luma..luma * 5 / 4], &picture[luma * 5 / 4..]].map(<[u8]>::to_vec);
                push(NewPicture { planes, is_key: false, is_apart: false }, ())?;
            }
            Ok(())
        },
        |coded, ()| Ok(coded),
        |coded| {
            stream.extend_from_slice(&[0, 0, 0, 1]);
            stream.extend_from_slice(&coded.data[4..]);
            let (pts, dts) = (coded.number as i64, units.len() as i64);
            units.push((AccessUnitIn { data: coded.data, pts, dts }, coded.digest));
            Ok(())
        },
    );
    end.unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let spent = start.elapsed();
    std::fs::File::create(&args[6]).and_then(|mut file| file.write_all(&stream)).expect("the output");
    let mut shown = args.get(7).map(|path| std::fs::File::create(path).expect("the pictures"));

    input = std::fs::File::open(&args[0]).expect("the input");
    let count = units.len();
    let (sources, wanted): (Vec<_>, Vec<_>) = units.into_iter().unzip();
    let config = encoder.config();
    let frames = Frames::new("h264", config, sources.into_iter().map(Ok), 90000, None).unwrap_or_else(|e| panic!("{}", e.message));
    // The frames come in decoding order, and go out in the order in which they are shown.
    let (mut read, mut waiting, mut next) = (0, BTreeMap::new(), 0);
    for (frame, wanted) in frames.zip(&wanted) {
        let frame = frame.unwrap_or_else(|e| panic!("picture {read}: {}: {}", e.code, e.message));
        let [y, cb, cr] = &frame.planes;
        assert_eq!(&digest(Planes([&y.data, &cb.data, &cr.data])), wanted, "picture {read}");
        read += 1;
        waiting.insert(frame.pts, frame.planes);
        while let Some(planes) = waiting.remove(&next) {
            if let Some(file) = &mut shown {
                planes.iter().try_for_each(|plane| file.write_all(&plane.data)).expect("the pictures");
            }
            input.read_exact(&mut picture).expect("the input again");
            error += planes[0].data.iter().zip(&picture).map(|(&a, &b)| (a.abs_diff(b) as u64).pow(2)).sum::<u64>();
            next += 1;
        }
    }
    assert_eq!((read, next), (count, count as i64), "pictures read back");
    let mean = error as f64 / (count * luma) as f64;
    let kilobits = stream.len() as f64 * 8.0 / 1000.0 * rate.0 as f64 / rate.1 as f64 / count as f64;
    println!(
        "{count} pictures, {} bytes, {kilobits:.0} kbit/s, PSNR {:.2} dB, {:.1} pictures/s",
        stream.len(),
        10.0 * omva::math::log10(255.0 * 255.0 / mean.max(1e-9)),
        count as f64 / spent.as_secs_f64()
    );
}
