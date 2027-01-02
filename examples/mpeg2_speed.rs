//! Decode an H.262 elementary stream in display order, or measure one
//! pass over the same bytes without input or output time.
use omva::mpeg2::decode;
use omva::output::{differs_from, write_failed, Temporary};
use omva::{PErr, R};
use std::io::Write;
use std::time::Instant;

// One process checks many unrelated bad streams. Each record starts
// with a little-endian byte count. A framing error fails the test.
fn check_corrupt(mut data: &[u8]) -> R<u64> {
    let mut count = 0;
    let bad = || PErr::new("invalid_argument","invalid_request","expected complete length-prefixed test records");
    if data.is_empty() { return Err(bad()); }
    while !data.is_empty() {
        let size = u32::from_le_bytes(*data.first_chunk().ok_or_else(bad)?) as usize;
        data = &data[4..];
        if size == 0 || size > data.len() { return Err(bad()); }
        match decode(&data[..size],|_| Ok(())) {
            Err(e) if e.code == "invalid_bitstream" && e.category == "corrupt_file" && !e.message.is_empty() => {
                count += 1;
            }
            Err(mut e) => {
                e.message = format!("test record {count}: {}",e.message);
                return Err(e);
            }
            Ok(()) => return Err(PErr::new("io_error","backend_failure",
                format!("accepted deliberately corrupt MPEG-2 record {count}"))),
        }
        data = &data[size..];
    }
    Ok(count)
}

fn run() -> R<()> {
    let usage = || PErr::new("invalid_argument","invalid_request",
        "usage: mpeg2_speed <in.m2v> <out.yuv> | mpeg2_speed --bench <in.m2v> | mpeg2_speed --check-corrupt <records>");
    let args: Vec<_> = std::env::args_os().collect();
    let [_,a,b] = args.as_slice() else { return Err(usage()); };
    let a = a.to_str().ok_or_else(usage)?;
    let b = b.to_str().ok_or_else(usage)?;
    if a == "--bench" {
        let data = omva::input::read_file(b)?;
        let mut frames = 0u64;
        let start = Instant::now();
        decode(&data,|frame| {
            std::hint::black_box(&frame);
            frames += 1;
            Ok(())
        })?;
        let elapsed = start.elapsed().as_nanos();
        return writeln!(std::io::stdout().lock(),"{{\"frames\":{frames},\"elapsed_ns\":{elapsed}}}").map_err(write_failed);
    }
    if a == "--check-corrupt" {
        let count = check_corrupt(&omva::input::read_file(b)?)?;
        return writeln!(std::io::stdout().lock(),"{{\"rejected\":{count}}}").map_err(write_failed);
    }
    differs_from(b,&[a])?;
    let input = omva::input::read_file(a)?;
    let mut temp = Temporary::create(b)?;
    decode(&input,|frame| {
        for plane in frame.planes { temp.file.write_all(&plane).map_err(write_failed)?; }
        Ok(())
    })?;
    temp.put_in_place(b,true)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{}",omva::err_json(&e));
        std::process::exit(1);
    }
}

#[test]
fn bad_batch_is_not_a_decoder_error() {
    let mut data = Vec::new();
    for byte in 0..=255u8 {
        // An extension cannot precede the first sequence header.
        data.extend(5u32.to_le_bytes());
        data.extend([0,0,1,0xb5,byte]);
    }
    assert_eq!(check_corrupt(&data).unwrap(),256);
    data.pop();
    assert_eq!(check_corrupt(&data).unwrap_err().code,"invalid_request");
    assert!(check_corrupt(&[]).is_err());
    assert!(check_corrupt(&[0xff;4]).is_err());
}
