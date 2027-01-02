//! Decode VP9 in display order, or measure a pass without file I/O.
use omva::output::{differs_from, write_failed, Temporary};
use omva::vp9::{Decoder, NativeFrame};
use omva::{PErr, R};
use std::io::Write;
use std::time::Instant;

fn bad(at: usize, reason: &str) -> PErr {
    PErr::new("corrupt_file","invalid_bitstream",format!("IVF at byte {at}: {reason}"))
}

fn packets(data: &[u8], mut visit: impl FnMut(&[u8]) -> R<()>) -> R<()> {
    if data.len() < 32 || &data[..12] != b"DKIF\0\0 \0VP90" {
        return Err(bad(0,"expected VP9 IVF header"));
    }
    let mut pos = 32;
    while pos < data.len() {
        let hdr = data.get(pos..pos+12).ok_or_else(|| bad(pos,"short packet header"))?;
        let size = u32::from_le_bytes([hdr[0],hdr[1],hdr[2],hdr[3]]) as usize;
        pos += 12;
        if size == 0 || size > data.len()-pos {
            return Err(bad(pos,"empty or truncated packet"));
        }
        visit(&data[pos..pos+size]).map_err(|mut e| {
            e.message = format!("IVF at byte {pos}: {}",e.message);
            e
        })?;
        pos += size;
    }
    if pos == 32 { return Err(bad(pos,"no VP9 chunks")); }
    Ok(())
}

fn decode(data: &[u8], mut emit: impl FnMut(&NativeFrame) -> R<()>) -> R<u64> {
    let mut decoder = Decoder::new();
    let mut shown = 0;
    packets(data,|packet| {
        for frame in decoder.decode_native(packet)? {
            emit(&frame)?;
            shown += 1;
        }
        Ok(())
    })?;
    if shown == 0 { return Err(bad(data.len(),"no VP9 pictures for display")); }
    Ok(shown)
}

fn write_frame(output: &mut impl Write, frame: &NativeFrame) -> R<()> {
    match frame {
        NativeFrame::Byte(f) => {
            for plane in &f.planes { output.write_all(plane).map_err(write_failed)?; }
        }
        NativeFrame::Wide(f) => {
            let mut bytes = [0;8192];
            for plane in &f.planes {
                for part in plane.chunks(bytes.len()/2) {
                    for (dst,sample) in bytes.chunks_exact_mut(2).zip(part) {
                        dst.copy_from_slice(&sample.to_le_bytes());
                    }
                    output.write_all(&bytes[..2*part.len()]).map_err(write_failed)?;
                }
            }
        }
    }
    Ok(())
}

// Test harness: every packet is a separate deliberately invalid stream.
// Framing errors must fail the run, not count as a rejection by the codec.
fn check_corrupt(data: &[u8]) -> R<u64> {
    let mut count = 0;
    packets(data,|packet| {
        match Decoder::new().decode_native(packet) {
            Err(e) if e.code == "invalid_bitstream" && e.category == "corrupt_file" && !e.message.is_empty() => {
                count += 1;
                Ok(())
            }
            Err(e) => Err(e),
            Ok(_) => Err(PErr::new("io_error","backend_failure",
                format!("accepted deliberately corrupt packet {count}"))),
        }
    })?;
    Ok(count)
}

fn run() -> R<()> {
    let usage = || PErr::new("invalid_argument","invalid_request",
        "usage: vp9_speed <in.ivf> <out.yuv> | vp9_speed --bench <in.ivf> | vp9_speed --check-corrupt <bad.ivf>");
    let args: Vec<_> = std::env::args_os().collect();
    let [_,a,b] = args.as_slice() else { return Err(usage()); };
    let a = a.to_str().ok_or_else(usage)?;
    let b = b.to_str().ok_or_else(usage)?;
    if a == "--bench" {
        let data = omva::input::read_file(b)?;
        let start = Instant::now();
        let frames = decode(&data,|frame| {
            std::hint::black_box(frame);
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
    let data = omva::input::read_file(a)?;
    let mut output = Temporary::create(b)?;
    decode(&data,|frame| write_frame(&mut output.file,frame))?;
    output.put_in_place(b,true)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{}",omva::err_json(&e));
        std::process::exit(1);
    }
}

#[test]
fn invalid_sync_codes() {
    // Key-frame sync must be 0x498342 (§6.2). Every packet has
    // intact IVF framing so these failures reach decode_native.
    let mut data = vec![0;32];
    data[..12].copy_from_slice(b"DKIF\0\0 \0VP90");
    for i in 0..2048u16 {
        let [hi,lo] = i.to_be_bytes();
        data.extend(5u32.to_le_bytes());
        data.extend(u64::from(i).to_le_bytes());
        data.extend([0x82,0x49,hi,lo,0]);
    }
    assert_eq!(check_corrupt(&data).unwrap(),2048);
    data.pop();
    assert!(check_corrupt(&data).unwrap_err().message.contains("truncated packet"));
}
