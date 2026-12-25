//! Encodes samples to AAC, for the tests:
//! `aac_encode <in.f32> <sample rate> <channels> <bits per second> <out.aac> [<played.f32>]`
//!
//! The samples are 32-bit floating point numbers, little-endian, one channel
//! after the other in turn. The stream has an ADTS header in front of each frame.
//! The last file gets the samples that OMVA's decoder plays for the stream.

use omva::aac::encode::{Encoder, Request, Settings};
use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [input, sample_rate, channels, bit_rate, output, played @ ..] = &arguments[..] else {
        return Err("usage: aac_encode <in.f32> <sample rate> <channels> <bits per second> <out.aac> [<played.f32>]".into());
    };
    let channels: usize = channels.parse()?;
    let request = Request { sample_rate: sample_rate.parse()?, channels, bit_rate: bit_rate.parse()? };
    let settings = Settings::new(request).map_err(|error| error.message)?;
    let samples: Vec<f32> = std::fs::read(input)?.as_chunks::<4>().0.iter().map(|bytes| f32::from_le_bytes(*bytes)).collect();
    let apart: Vec<Vec<f32>> = (0..channels).map(|channel| samples.iter().skip(channel).step_by(channels).copied().collect()).collect();

    let mut encoder = Encoder::new(&settings);
    let mut frames = Vec::new();
    let length = apart[0].len();
    // In parts of a length that has nothing to do with that of a frame.
    for start in (0..length).step_by(5000) {
        let part: Vec<&[f32]> = apart.iter().map(|samples| &samples[start..(start + 5000).min(length)]).collect();
        frames.extend(encoder.push(&part).map_err(|error| error.message)?);
    }
    frames.extend(encoder.finish().map_err(|error| error.message)?);

    let config = settings.config();
    let rate = (config[0] as u32 & 7) << 1 | config[1] as u32 >> 7;
    let mut stream = Vec::new();
    for frame in &frames {
        let size = frame.data.len() as u32 + 7;
        // Twelve bits that mark the header, MPEG-4, no checksum, AAC-LC, the sample
        // rate, the channels, the size, no statement about the buffer, one frame.
        stream.extend([0xFF, 0xF1, 0x40 | (rate << 2) as u8, (channels << 6) as u8 | (size >> 11) as u8]);
        stream.extend([(size >> 3) as u8, (size << 5) as u8 | 0x1F, 0xFC]);
        stream.extend(&frame.data);
    }
    std::fs::write(output, stream)?;
    if let [path] = played {
        let whole = frames.iter().flat_map(|frame| {
            (0..frame.played[0].len()).flat_map(|i| frame.played.iter().flat_map(move |channel| channel[i].to_le_bytes()))
        });
        std::fs::write(path, whole.collect::<Vec<u8>>())?;
    }
    Ok(())
}
