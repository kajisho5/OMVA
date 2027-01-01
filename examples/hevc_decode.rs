// Decode Annex B HEVC to planar samples in display order.
use omva::hevc::{access_units, Decoder, Frame};
use omva::output::{differs_from, write_failed, Temporary};
use omva::{PErr, R};
use std::io::{BufWriter, Write};

fn write(out: &mut impl Write, frame: Frame) -> R<()> {
    for (i, plane) in frame.planes.iter().enumerate() {
        let bytes = frame.depths[(i != 0) as usize].div_ceil(8) as usize;
        for value in plane {
            out.write_all(&value.to_le_bytes()[..bytes]).map_err(write_failed)?;
        }
    }
    Ok(())
}

fn decode(data: &[u8], check: bool, mut emit: impl FnMut(Frame) -> R<()>) -> R<usize> {
    let mut decoder = Decoder::new();
    if check { decoder.require_hashes(); }
    let mut count = 0;
    let mut output = |frames: Vec<Frame>| {
        count += frames.len();
        for frame in frames { emit(frame)?; }
        Ok(())
    };
    access_units(data, |au| output(decoder.decode(au)?))?;
    output(decoder.finish()?)?;
    if count == 0 {
        return Err(PErr::new("corrupt_file", "invalid_bitstream", "no HEVC output pictures at end of input"));
    }
    Ok(count)
}

fn run() -> R<()> {
    let args: Vec<_> = std::env::args_os().collect();
    let usage = || PErr::new("invalid_argument", "invalid_request",
        "usage: hevc_decode <in.bit> <out.yuv> | hevc_decode --check <in.bit>");
    let [_, first, second] = args.as_slice() else { return Err(usage()); };
    let input = first.to_str().ok_or_else(usage)?;
    let output = second.to_str().ok_or_else(usage)?;
    if input == "--check" {
        let data = omva::input::read_file(output)?;
        let count = decode(&data, true, |_| Ok(()))?;
        return writeln!(std::io::stdout(), "verified {count} pictures").map_err(write_failed);
    }
    differs_from(output, &[input])?;
    let data = omva::input::read_file(input)?;
    let mut temp = Temporary::create(output)?;
    let mut out = BufWriter::new(&mut temp.file);
    decode(&data, false, |frame| write(&mut out, frame))?;
    out.flush().map_err(write_failed)?;
    drop(out);
    temp.put_in_place(output,true)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{}", omva::err_json(&e));
        std::process::exit(1);
    }
}
