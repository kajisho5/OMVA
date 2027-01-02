// Decode Annex B HEVC to planar samples in display order.
use omva::hevc::{Decoder, Decoded};
use omva::output::{differs_from, write_failed, Temporary};
use omva::{PErr, R};
use std::io::{BufWriter, Write};

fn decode(data: &[u8], check: bool, mut emit: impl FnMut(Decoded) -> R<()>) -> R<usize> {
    let mut decoder = Decoder::new();
    if check { decoder.require_hashes(); }
    let mut count = 0;
    decoder.decode_pictures(data, |frame| {
        count += 1;
        emit(frame)
    })?;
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
    decode(&data, false, |frame| frame.write_planar(&mut out))?;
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
