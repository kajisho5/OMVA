//! Decode VP8 IVF into planar 8-bit 4:2:0, or time decoding without file I/O.
use omva::output::{differs_from, write_failed, Temporary};
use omva::vp8::{ivf, Decoder, Frame};
use omva::{PErr, R};
use std::io::Write;
use std::time::Instant;

fn decode(data:&[u8], mut emit:impl FnMut(&Frame)->R<()>) -> R<u64> {
    let mut decoder=Decoder::new();
    let mut coded=0u64;
    let mut shown=0u64;
    ivf(data,|packet| {
        // Even a picture with show_frame clear updates the decoder state.
        let frame=decoder.decode(packet).map_err(|mut e| {
            e.message=format!("VP8 packet {coded}: {}",e.message);
            e
        })?;
        coded+=1;
        if let Some(frame)=frame {
            emit(&frame)?;
            shown+=1;
        }
        Ok(())
    })?;
    if shown==0 {
        return Err(PErr::new("corrupt_file","invalid_bitstream","no VP8 pictures for display"));
    }
    Ok(shown)
}

// Each damaged packet starts a fresh stream. An IVF framing error or a
// worker failure must fail the test, never count as a rejection.
fn check_corrupt(data:&[u8]) -> R<u64> {
    let mut count=0;
    ivf(data,|packet| {
        match Decoder::new().decode(packet) {
            Err(e) if e.category=="corrupt_file" && e.code=="invalid_bitstream"
                && !e.message.is_empty() && !e.message.contains("worker") => {
                count+=1;
                Ok(())
            }
            Err(e) => Err(e),
            Ok(_) => Err(PErr::new("io_error","backend_failure",
                format!("accepted deliberately corrupt VP8 packet {count}"))),
        }
    })?;
    Ok(count)
}

fn run() -> R<()> {
    let usage=|| PErr::new("invalid_argument","invalid_request",
        "usage: vp8_speed <in.ivf> <out.yuv> | vp8_speed --bench <in.ivf> | vp8_speed --check-corrupt <bad.ivf>");
    let args:Vec<_>=std::env::args_os().collect();
    let [_,a,b]=args.as_slice() else { return Err(usage()); };
    let a=a.to_str().ok_or_else(usage)?;
    let b=b.to_str().ok_or_else(usage)?;
    if a=="--bench" {
        let data=omva::input::read_file(b)?;
        let start=Instant::now();
        let frames=decode(&data,|frame| {
            std::hint::black_box(frame);
            Ok(())
        })?;
        let elapsed=start.elapsed().as_nanos();
        return writeln!(std::io::stdout().lock(),"{{\"frames\":{frames},\"elapsed_ns\":{elapsed}}}").map_err(write_failed);
    }
    if a=="--check-corrupt" {
        let count=check_corrupt(&omva::input::read_file(b)?)?;
        return writeln!(std::io::stdout().lock(),"{{\"rejected\":{count}}}").map_err(write_failed);
    }
    differs_from(b,&[a])?;
    let data=omva::input::read_file(a)?;
    let mut output=Temporary::create(b)?;
    decode(&data,|frame| {
        for plane in &frame.planes { output.file.write_all(plane).map_err(write_failed)?; }
        Ok(())
    })?;
    output.put_in_place(b,true)
}

fn main() {
    if let Err(e)=run() {
        eprintln!("{}",omva::err_json(&e));
        std::process::exit(1);
    }
}

#[test]
fn invalid_sync_codes() {
    // The key frame start code is 9d 01 2a (§9.1).
    let mut data=vec![0;32];
    data[..12].copy_from_slice(b"DKIF\0\0 \0VP80");
    for i in 0..4096u16 {
        let [hi,lo]=i.to_be_bytes();
        data.extend(11u32.to_le_bytes());
        data.extend(u64::from(i).to_le_bytes());
        data.extend([0x30,0,0,0x9c,hi,lo,16,0,16,0,0]);
    }
    assert_eq!(check_corrupt(&data).unwrap(),4096);
    data.pop();
    assert!(check_corrupt(&data).unwrap_err().message.contains("IVF size"));
}
