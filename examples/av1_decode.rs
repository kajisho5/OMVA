// Decode AV1 temporal units from IVF in display order.
use omva::av1::{Decoder, NativeFrame};
use omva::output::{differs_from, write_failed, Temporary};
use omva::{PErr, R};
use std::io::Write;

// RFC 1321 §3. Only for comparisons with the AOM test data.
fn md5(mut bytes: Vec<u8>) -> String {
    let bits = bytes.len() as u64 * 8;
    bytes.push(128);
    while bytes.len()%64 != 56 { bytes.push(0); }
    bytes.extend(bits.to_le_bytes());
    let constants: [u32;64] = std::array::from_fn(|i| {
        (omva::math::sin_pi((i+1) as f64/std::f64::consts::PI).abs()*4294967296.0) as u32
    });
    let mut state = [0x67452301u32,0xefcdab89,0x98badcfe,0x10325476];
    for chunk in bytes.chunks_exact(64) {
        let words: [u32;16] = std::array::from_fn(|i| {
            let k = i*4;
            u32::from_le_bytes([chunk[k],chunk[k+1],chunk[k+2],chunk[k+3]])
        });
        let [mut a,mut b,mut c,mut d] = state;
        for (i,t) in constants.into_iter().enumerate() {
            let (v,k,shift) = match i/16 {
                0 => ((b & c) | (!b & d),i,[7,12,17,22]),
                1 => ((b & d) | (c & !d),5*i+1,[5,9,14,20]),
                2 => (b ^ c ^ d,3*i+5,[4,11,16,23]),
                _ => (c ^ (b | !d),7*i,[6,10,15,21]),
            };
            let x = a.wrapping_add(v).wrapping_add(words[k%16]).wrapping_add(t);
            (a,b,c,d) = (d,b.wrapping_add(x.rotate_left(shift[i%4])),b,c);
        }
        for (s,x) in state.iter_mut().zip([a,b,c,d]) { *s = s.wrapping_add(x); }
    }
    state.iter().map(|s| format!("{:08x}",s.swap_bytes())).collect()
}

fn samples(frame: NativeFrame, checksum: bool) -> Vec<u8> {
    // av1-1-b8-01-size-16x16 hashes each 384-byte Y,U,V picture
    // separately, with no headers or padding. High depths use LE words.
    // The two 24-monochrome checksums include neutral 4:2:0 chroma
    // planes. Raw monochrome output contains only the decoded luma.
    let (w,h,depth,mono) = match &frame {
        NativeFrame::Bytes(f) => (f.width,f.height,f.depth,f.planes.len() == 1),
        NativeFrame::Words(f) => (f.width,f.height,f.depth,f.planes.len() == 1),
    };
    let bytes = depth.div_ceil(8) as usize;
    let mut raw = Vec::with_capacity(frame.sample_count()*bytes);
    match frame {
        NativeFrame::Bytes(f) => {
            for plane in &f.planes { raw.extend_from_slice(plane); }
        }
        NativeFrame::Words(f) => {
            for plane in &f.planes { raw.extend(plane.iter().flat_map(|v| v.to_le_bytes())); }
        }
    }
    if mono && checksum {
        let neutral = (1u16 << (depth-1)).to_le_bytes();
        for _ in 0..2*w.div_ceil(2)*h.div_ceil(2) {
            raw.extend_from_slice(&neutral[..bytes]);
        }
    }
    raw
}

fn segment(decoder: &mut Decoder, packets: &[&[u8]], emit: &mut impl FnMut(NativeFrame) -> R<()>) -> R<()> {
    for packet in packets {
        for frame in decoder.decode_native(packet)? { emit(frame)?; }
    }
    Ok(())
}

// A sequence header is only a candidate for random access. Accept the
// second decoder's state only if it actually started on a shown key.
fn batch(decoder: &mut Decoder, packets: &[&[u8]], emit: &mut impl FnMut(NativeFrame) -> R<()>) -> R<()> {
    let split = (1..packets.len()).filter(|&i| {
        let data = packets[i];
        data.strip_prefix(&[0x12,0]).unwrap_or(data).first() == Some(&0x0a)
    }).min_by_key(|&i| (2*i).abs_diff(packets.len()));
    let Some(i) = split.filter(|_| std::thread::available_parallelism().is_ok_and(|n| n.get() > 1)) else {
        return segment(decoder,packets,emit);
    };
    let (a,b) = packets.split_at(i);
    std::thread::scope(|scope| {
        let work = || -> R<_> {
            let mut next = Decoder::new(true);
            let mut frames = Vec::new();
            let mut buffered = 0;
            let mut used = 0;
            for unit in b {
                let decoded = next.decode_native(unit)?;
                if used == 0 && !decoded.first().is_some_and(|f| f.random_access()) { break; }
                for frame in decoded {
                    buffered += frame.sample_count();
                    frames.push(frame);
                }
                used += 1;
                if buffered >= 48*1024*1024 { break; }
            }
            Ok((next,frames,used))
        };
        let Ok(worker) = std::thread::Builder::new().spawn_scoped(scope,work) else {
            return segment(decoder,packets,emit);
        };
        let result = segment(decoder,a,emit);
        let ahead = worker.join().map_err(|_| PErr::new("corrupt_file","invalid_bitstream","AV1 frame worker failed"))?;
        result?;
        if let Ok((next,frames,used)) = ahead {
            if used != 0 {
                *decoder = next;
                for frame in frames { emit(frame)?; }
                return segment(decoder,&b[used..],emit);
            }
        }
        // An ordinary repeated sequence header may still need references.
        segment(decoder,b,emit)
    })
}

fn decode(data: &[u8], mut emit: impl FnMut(usize,NativeFrame) -> R<()>) -> R<()> {
    let bad = |offset,why| PErr::new("corrupt_file","invalid_bitstream",&format!("IVF at byte {offset}: {why}"));
    if data.len() < 32 || &data[..8] != b"DKIF\0\0 \0" || &data[8..12] != b"AV01" {
        return Err(bad(0,"expected AV1 IVF header"));
    }
    let mut decoder = Decoder::new(true);
    let mut pos = 32;
    let mut count = 0;
    let mut packets = Vec::with_capacity(16);
    while pos < data.len() {
        let hdr = data.get(pos..pos+12).ok_or_else(|| bad(pos,"short packet header"))?;
        let len = u32::from_le_bytes([hdr[0],hdr[1],hdr[2],hdr[3]]) as usize;
        pos += 12;
        if len == 0 || len > data.len()-pos { return Err(bad(pos,"empty or truncated packet")); }
        packets.push(&data[pos..pos+len]);
        pos += len;
        if packets.len() == 16 || pos == data.len() {
            batch(&mut decoder,&packets,&mut |frame| {
                count += 1;
                emit(count,frame)
            })?;
            packets.clear();
        }
    }
    if count == 0 { return Err(bad(pos,"no AV1 pictures for display")); }
    Ok(())
}

// AOM's scalable lists keep the original stream stem across revisions.
// This changes only the label after the digest.
fn label(name: &str) -> &str {
    let Some(stem) = name.strip_suffix(".ivf").filter(|s| s.contains("-svc-")) else { return name; };
    match stem.rsplit_once('-') {
        Some((original,revision)) if !revision.is_empty() && revision.bytes().all(|c| c.is_ascii_digit()) => original,
        _ => stem,
    }
}

fn run() -> R<()> {
    let args: Vec<_> = std::env::args_os().collect();
    let usage = || PErr::new("invalid_argument","invalid_request",
        "usage: av1_decode <in.ivf> <out.yuv> | av1_decode --md5 <in.ivf>");
    let [_,a,b] = args.as_slice() else { return Err(usage()); };
    let first = a.to_str().ok_or_else(usage)?;
    let second = b.to_str().ok_or_else(usage)?;
    if first == "--md5" {
        let name = std::path::Path::new(second).file_name().and_then(|n| n.to_str()).ok_or_else(usage)?;
        let name = label(name);
        let data = omva::input::read_file(second)?;
        let mut out = std::io::stdout().lock();
        return decode(&data,|i,f| {
            let (w,h) = f.dimensions();
            let digest = md5(samples(f,true));
            writeln!(out,"{digest}  {name}-{w}x{h}-{i:04}.i420").map_err(write_failed)
        });
    }
    differs_from(second,&[first])?;
    let data = omva::input::read_file(first)?;
    let mut temp = Temporary::create(second)?;
    decode(&data,|_,frame| {
        if let NativeFrame::Bytes(f) = frame {
            for plane in &f.planes { temp.file.write_all(plane).map_err(write_failed)?; }
            Ok(())
        } else { temp.file.write_all(&samples(frame,false)).map_err(write_failed) }
    })?;
    temp.put_in_place(second,true)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{}",omva::err_json(&e));
        std::process::exit(1);
    }
}

#[test]
fn rfc_1321_examples() {
    assert_eq!(md5(Vec::new()),"d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(md5(b"abc".to_vec()),"900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(md5(b"1234567890".repeat(8)),"57edf4a22be3c955ac49da2e2107b67a");
}

#[test]
fn scalable_labels_keep_the_layer_description() {
    assert_eq!(label("stream-svc-L1T2.ivf"),"stream-svc-L1T2");
    assert_eq!(label("stream-svc-L2T1-2.ivf"),"stream-svc-L2T1");
    assert_eq!(label("stream-2.ivf"),"stream-2.ivf");
}
