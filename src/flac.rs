//! FLAC audio frames and native streams (RFC 9639).

use crate::bits::BitReader;
use crate::{corrupt, flac_file, PErr, R};
use std::ops::Range;

fn invalid(message: &str) -> PErr {
    corrupt("invalid_bitstream", message)
}

/// The block STREAMINFO (section 8.2).
#[derive(Clone, Debug, PartialEq)]
pub struct StreamInfo {
    pub min_block_size: usize,
    pub max_block_size: usize,
    pub min_frame_size: usize,
    pub max_frame_size: usize,
    pub sample_rate: u32,
    pub channels: usize,
    pub bits_per_sample: u32,
    pub total_samples: u64,
    pub md5: [u8; 16],
}

impl StreamInfo {
    /// Read the 34 bytes of the block, without its header.
    pub fn parse(d: &[u8]) -> R<StreamInfo> {
        if d.len() != 34 {
            return Err(invalid("FLAC STREAMINFO must be 34 bytes"));
        }
        let mut bits = BitReader::new(d);
        let info = StreamInfo {
            min_block_size: bits.read(16)? as usize,
            max_block_size: bits.read(16)? as usize,
            min_frame_size: bits.read(24)? as usize,
            max_frame_size: bits.read(24)? as usize,
            sample_rate: bits.read(20)?,
            channels: bits.read(3)? as usize + 1,
            bits_per_sample: bits.read(5)? + 1,
            total_samples: (bits.read(4)? as u64) << 32 | bits.read(32)? as u64,
            md5: std::array::from_fn(|i| d[18 + i]),
        };
        info.check()?;
        Ok(info)
    }

    fn check(&self) -> R<()> {
        if self.min_block_size < 16 || self.min_block_size > self.max_block_size || self.max_block_size > 65535 {
            return Err(invalid("invalid FLAC STREAMINFO block size bounds"));
        }
        if self.max_frame_size != 0 && self.min_frame_size > self.max_frame_size {
            return Err(invalid("reversed FLAC STREAMINFO frame size bounds"));
        }
        if !(1..=0xfffff).contains(&self.sample_rate) || !(1..=8).contains(&self.channels)
            || !(4..=32).contains(&self.bits_per_sample) {
            return Err(invalid("invalid FLAC STREAMINFO audio format"));
        }
        Ok(())
    }
}

// ===================== Frame header (section 9.1) =====================

/// No header has more bytes.
pub(crate) const LONGEST_HEADER: usize = 16;

pub(crate) struct Header {
    /// Whether the blocks can have different sizes. Then `number` is the one of
    /// the first sample, and else the one of the frame.
    pub variable: bool,
    pub number: u64,
    /// The samples per channel.
    pub count: usize,
    assignment: u32,
}

impl Header {
    /// Read the header at the start of `d`.
    pub fn read(d: &[u8], info: &StreamInfo) -> R<Header> {
        header(d, &mut BitReader::new(d), info)
    }
}

fn crc(bytes: &[u8], width: u32, polynomial: u32) -> u32 {
    let mut value = 0;
    for &byte in bytes {
        value ^= (byte as u32) << (width - 8);
        for _ in 0..8 {
            value <<= 1;
            if value & (1 << width) != 0 {
                value ^= polynomial;
            }
        }
    }
    value
}

/// The remainder for each byte with so many bytes of zeros behind it, with the
/// polynomial of the checksum of a frame.
const REMAINDERS: [[u16; 256]; 8] = {
    let (mut all, mut byte) = ([[0; 256]; 8], 0);
    while byte < 256 {
        let (mut value, mut bit) = ((byte as u16) << 8, 0);
        while bit < 8 {
            value = value << 1 ^ if value & 0x8000 != 0 { 0x8005 } else { 0 };
            bit += 1;
        }
        all[0][byte] = value;
        byte += 1;
    }
    let mut at = 256;
    while at < 8 * 256 {
        let value = all[at / 256 - 1][at % 256];
        all[at / 256][at % 256] = value << 8 ^ all[0][(value >> 8) as usize];
        at += 1;
    }
    all
};

/// The checksum of a frame after more bytes.
pub(crate) fn crc16(sum: u16, bytes: &[u8]) -> u16 {
    let (blocks, rest) = bytes.as_chunks::<8>();
    // The remainders of the bytes of a block add up, so that none has to wait for the
    // one in front of it.
    let sum = blocks.iter().fold(sum, |sum, block| {
        let [high, low] = sum.to_be_bytes();
        let first = [block[0] ^ high, block[1] ^ low];
        (2..8).fold(REMAINDERS[7][first[0] as usize] ^ REMAINDERS[6][first[1] as usize], |sum, i| sum ^ REMAINDERS[7 - i][block[i] as usize])
    });
    rest.iter().fold(sum, |sum, &byte| sum << 8 ^ REMAINDERS[0][(sum >> 8) as usize ^ byte as usize])
}

fn coded_number(bits: &mut BitReader, variable: bool) -> R<u64> {
    let first = bits.read(8)? as u8;
    let length = first.leading_ones();
    if length == 0 {
        return Ok(first as u64);
    }
    if length == 1 || length > 7 || (length == 7 && !variable) {
        return Err(invalid("invalid FLAC coded number prefix"));
    }
    let mut number = (first & (0x7f >> length)) as u64;
    for _ in 1..length {
        if bits.read(2)? != 2 {
            return Err(invalid("invalid FLAC coded number continuation"));
        }
        number = number << 6 | bits.read(6)? as u64;
    }
    let minimum = [0, 0, 7, 11, 16, 21, 26, 31];
    if number < 1 << minimum[length as usize] {
        return Err(invalid("overlong FLAC coded number"));
    }
    Ok(number)
}

fn header(data: &[u8], bits: &mut BitReader, info: &StreamInfo) -> R<Header> {
    if bits.read(15)? != 0x7ffc {
        return Err(invalid("missing FLAC frame sync"));
    }
    let variable = bits.flag()?;
    let size = bits.read(4)?;
    let rate = bits.read(4)?;
    let assignment = bits.read(4)?;
    let channels = match assignment {
        0..=7 => assignment as usize + 1,
        8..=10 => 2,
        _ => return Err(invalid("reserved FLAC channel assignment")),
    };
    let depth = [info.bits_per_sample, 8, 12, 0, 16, 20, 24, 32][bits.read(3)? as usize];
    if depth == 0 || bits.flag()? {
        return Err(invalid("reserved FLAC bit depth or frame header bit"));
    }
    let number = coded_number(bits, variable)?;
    let count = match size {
        0 => return Err(invalid("reserved FLAC block size")),
        1 => 192,
        2..=5 => 144 << size,
        6 => bits.read(8)? as usize + 1,
        7 => bits.read(16)? as usize + 1,
        _ => 1 << size,
    };
    let rates = [info.sample_rate, 88200, 176400, 192000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000];
    let rate = match rate {
        12 => bits.read(8)? * 1000,
        13 => bits.read(16)?,
        14 => bits.read(16)? * 10,
        15 => return Err(invalid("forbidden FLAC sample rate code")),
        i => rates[i as usize],
    };
    if crc(&data[..bits.position() / 8], 8, 0x107) != bits.read(8)? {
        return Err(invalid("FLAC header CRC-8 mismatch"));
    }
    if count > info.max_block_size {
        return Err(invalid("FLAC frame exceeds STREAMINFO maximum block size"));
    }
    if channels != info.channels || rate != info.sample_rate || depth != info.bits_per_sample {
        return Err(invalid(&format!("FLAC frame ({rate} Hz, {channels} channels, {depth} bits) contradicts STREAMINFO")));
    }
    Ok(Header { variable, number, count, assignment })
}

// ===================== Subframes (section 9.2) =====================

/// Side channels can have 33 bits. Escaped partitions can have none.
fn signed(bits: &mut BitReader, width: u32) -> R<i64> {
    if width == 0 {
        return Ok(0);
    }
    let sign = bits.flag()?;
    let low = bits.read(width - 1)? as i64;
    Ok(low - ((sign as i64) << (width - 1)))
}

fn fits(value: i64, width: u32) -> bool {
    matches!(value >> (width - 1), -1 | 0)
}

fn rice(bits: &mut BitReader, parameter: u32) -> R<i64> {
    let mut quotient = 0u64;
    loop {
        let zeros = bits.peek(32).leading_zeros();
        quotient += zeros as u64;
        if quotient > (u32::MAX >> parameter) as u64 {
            return Err(invalid("FLAC Rice quotient exceeds residual range"));
        }
        if zeros < 32 {
            bits.skip(zeros as usize + 1)?;
            break;
        }
        bits.skip(32)?;
    }
    let folded = (quotient << parameter) | bits.read(parameter)? as u64;
    if folded == u32::MAX as u64 {
        return Err(invalid("forbidden FLAC residual -2147483648"));
    }
    Ok((folded >> 1) as i64 ^ -((folded & 1) as i64))
}

fn predicted(bits: &mut BitReader, count: usize, width: u32, kind: u32) -> R<Vec<i64>> {
    let fixed: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
    let order = (if kind < 32 { kind - 8 } else { kind - 31 }) as usize;
    let mut samples = Vec::new();
    for _ in 0..order {
        samples.push(signed(bits, width)?);
    }
    let mut linear = [0; 32];
    let (coefficients, shift) = if kind < 32 {
        (fixed[order], 0)
    } else {
        let precision = bits.read(4)? + 1;
        let shift = bits.read(5)?;
        if precision == 16 || shift >= 16 {
            return Err(invalid("forbidden FLAC LPC precision or negative shift"));
        }
        for coefficient in &mut linear[..order] {
            *coefficient = signed(bits, precision)?;
        }
        (&linear[..order], shift)
    };

    let parameter_bits = match bits.read(2)? {
        0 => 4,
        1 => 5,
        _ => return Err(invalid("reserved FLAC residual coding method")),
    };
    let partitions = 1 << bits.read(4)?;
    let size = count / partitions;
    if size <= order || count % partitions != 0 {
        return Err(invalid("FLAC partition too small for predictor or unevenly divided block"));
    }
    for partition in 1..=partitions {
        let parameter = bits.read(parameter_bits)?;
        let escaped = parameter == (1 << parameter_bits) - 1;
        let raw = if escaped { bits.read(5)? } else { 0 };
        while samples.len() < partition * size {
            let error = if escaped { signed(bits, raw)? } else { rice(bits, parameter)? };
            // At most 32 products of a 15-bit coefficient and a checked 33-bit sample.
            let sum: i64 = coefficients.iter().zip(samples.iter().rev()).map(|(a, b)| a * b).sum();
            let sample = (sum >> shift) + error;
            if !fits(sample, width) {
                return Err(invalid("FLAC prediction plus residual exceeds subframe bit depth"));
            }
            samples.push(sample);
        }
    }
    Ok(samples)
}

fn subframe(bits: &mut BitReader, count: usize, depth: u32) -> R<Vec<i64>> {
    if bits.flag()? {
        return Err(invalid("nonzero FLAC subframe header padding"));
    }
    let kind = bits.read(6)?;
    let mut wasted = 0;
    if bits.flag()? {
        loop {
            wasted += 1;
            if wasted >= depth {
                return Err(invalid("FLAC wasted bits leave no sample bits"));
            }
            if bits.flag()? {
                break;
            }
        }
    }
    let width = depth - wasted;
    let mut samples = match kind {
        0 => vec![signed(bits, width)?; count],
        1 => (0..count).map(|_| signed(bits, width)).collect::<R<Vec<_>>>()?,
        8..=12 | 32..=63 => predicted(bits, count, width, kind)?,
        _ => return Err(invalid("reserved FLAC subframe type")),
    };
    for sample in &mut samples {
        *sample <<= wasted;
    }
    Ok(samples)
}

struct Frame {
    len: usize,
    channels: Vec<Vec<i64>>,
}

fn read_frame(data: &[u8], info: &StreamInfo) -> R<Frame> {
    info.check()?;
    if data.len() > usize::MAX / 8 {
        return Err(invalid("FLAC input too long to address in bits"));
    }
    let mut bits = BitReader::new(data);
    let read = |bits: &mut BitReader| {
        let header = header(data, bits, info)?;
        let mut channels = Vec::new();
        for ch in 0..info.channels {
            let side = matches!((header.assignment, ch), (8 | 10, 1) | (9, 0));
            channels.push(subframe(bits, header.count, info.bits_per_sample + side as u32)?);
        }
        let padding = (8 - bits.position() % 8) % 8;
        if bits.read(padding as u32)? != 0 {
            return Err(invalid("nonzero FLAC frame padding"));
        }
        let end = bits.position() / 8;
        let stored = bits.read(16)?;
        if crc16(0, &data[..end]) as u32 != stored {
            return Err(invalid("FLAC frame CRC-16 mismatch"));
        }
        let len = end + 2;

        if let [first, second] = channels.as_mut_slice() {
            for (a, b) in first.iter_mut().zip(second) {
                match header.assignment {
                    8 => *b = *a - *b,
                    9 => *a += *b,
                    10 => {
                        let sum = (*a << 1) | (*b & 1);
                        *a = (sum + *b) >> 1;
                        *b = (sum - *b) >> 1;
                    }
                    _ => break,
                }
                if !fits(*a, info.bits_per_sample) || !fits(*b, info.bits_per_sample) {
                    return Err(invalid("FLAC stereo reconstruction exceeds bit depth"));
                }
            }
        }
        Ok(Frame { len, channels })
    };
    read(&mut bits).map_err(|e| PErr { message: format!("FLAC frame bit {}: {}", bits.position(), e.message), ..e })
}

pub struct Decoder {
    info: StreamInfo,
}

impl Decoder {
    pub fn new(info: StreamInfo) -> Decoder {
        Decoder { info }
    }

    /// Append exactly one complete frame. A caller can start at any frame.
    pub fn decode(&mut self, frame: &[u8], out: &mut [Vec<i32>]) -> R<()> {
        if out.len() != self.info.channels {
            return Err(invalid("wrong number of FLAC output channels"));
        }
        let decoded = read_frame(frame, &self.info)?;
        if decoded.len != frame.len() {
            return Err(invalid("extra bytes after FLAC frame CRC"));
        }
        for (dest, samples) in out.iter_mut().zip(decoded.channels) {
            dest.extend(samples.into_iter().map(|x| x as i32));
        }
        Ok(())
    }
}

/// How many bytes the frame at the start of `d` has.
pub(crate) fn frame_length(d: &[u8], info: &StreamInfo) -> R<usize> {
    read_frame(d, info).map(|frame| frame.len)
}

/// STREAMINFO, and where the frames of a FLAC file are.
pub fn frames(file: &[u8]) -> R<(StreamInfo, Vec<Range<usize>>)> {
    let mut places = Vec::new();
    let contents = flac_file::scan(file, |place, _| places.push(place.start as usize..place.end as usize))?;
    Ok((contents.info, places))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::bits::BitWriter;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    // The three hexadecimal examples and interleaved PCM from RFC 9639, Appendix D.
    const EXAMPLES: [(&str, &str); 3] = [
        (
            "664c6143800000221000100000000f00000f0ac442f0000000013e84b41807dc690307586a3dad1a2e0ffff8\
             69180000bf0358fd03128baa9a",
            "f463b028",
        ),
        (
            "664c614300000022001000100000170000440ac442f000000013d5b0564975e98b8d8b930422757b81030300\
             00120000000000000000000000000000000000100400003a200000007265666572656e6365206c6962464c41\
             4320312e332e33203230313930383034010000000e0000005449544c453dd7a9d79cd795d79d810000060000\
             00000000fff86998000f9912086701623d1442998f5df70d6fe00c17caeb21000ee7a77a24a1590c1217b603\
             097b784faa9a33d285e070ad5b1b4851b4010d99d2cd1a68f1e6b810fff869180102a402c382c40bc14a03ee\
             48dd03b67c1330",
            "8428b617794631295e3a2722d445d1280b3db723eb45df28723f1e259d464929b84170265747b8298f438127\
             aec714df9fc441dd54c7e4dea5c440dd1ec633de82c390dc0bc402dd4ac13edb",
        ),
        (
            "664c6143800000221000100000001f00001f07d0007000000018f8f9e396f5cbcfc6dc807f9977906b32fff8\
             68020017e944004f6f313d1047d227cb6d090831452bdc2822228057a3",
            "004f6f4e08c3a6bcf32a43350de5d2daf40e181306fcfb00",
        ),
    ];

    fn pcm(file: &[u8]) -> R<Vec<u8>> {
        let (info, ranges) = frames(file)?;
        let width = info.bits_per_sample.div_ceil(8) as usize;
        let mut out = vec![Vec::new(); info.channels];
        let mut decoder = Decoder::new(info);
        for range in ranges {
            decoder.decode(&file[range], &mut out)?;
        }
        let mut bytes = Vec::new();
        for i in 0..out[0].len() {
            for channel in &out {
                bytes.extend(&channel[i].to_le_bytes()[..width]);
            }
        }
        Ok(bytes)
    }

    #[test]
    fn appendix_d() {
        for (file, expected) in EXAMPLES {
            assert_eq!(pcm(&hex(file)).unwrap(), hex(expected));
        }
    }

    fn info(depth: u32, channels: usize) -> StreamInfo {
        StreamInfo {
            min_block_size: 16, max_block_size: 65535, min_frame_size: 0, max_frame_size: 0,
            sample_rate: 44100, channels, bits_per_sample: depth, total_samples: 0, md5: [0; 16],
        }
    }

    pub fn finish(header: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut frame = header.to_vec();
        frame.push(crc(header, 8, 0x107) as u8);
        frame.extend(payload);
        let check = crc(&frame, 16, 0x18005) as u16;
        frame.extend(check.to_be_bytes());
        frame
    }

    /// A frame of one channel in which all of `count` samples have the value `value`.
    pub fn still(number: u8, count: usize, value: i16) -> Vec<u8> {
        let [hi, lo] = (count as u16 - 1).to_be_bytes();
        finish(&[255, 248, 0x70, 0, number, hi, lo], &[&[0][..], &value.to_be_bytes()].concat())
    }

    /// STREAMINFO of one channel with 48 kHz and 16 bits.
    pub fn stated(sizes: [u16; 2], total: u32, md5: [u8; 16]) -> Vec<u8> {
        let form = [0x0B, 0xB8, 0x00, 0xF0];
        [&sizes[0].to_be_bytes()[..], &sizes[1].to_be_bytes(), &[0; 6], &form, &total.to_be_bytes(), &md5].concat()
    }

    fn mono(count: usize, bits: BitWriter) -> Vec<i32> {
        let [hi, lo] = (count as u16 - 1).to_be_bytes();
        let frame = finish(&[255, 249, 0x70, 0, 0, hi, lo], &bits.finish());
        let mut out = [vec![]];
        Decoder::new(info(16, 1)).decode(&frame, &mut out).unwrap();
        out.into_iter().next().unwrap()
    }

    #[test]
    fn all_predictor_orders() {
        for kind in (8..=12).chain(32..=63) {
            let mut bits = BitWriter::default();
            bits.put(kind << 1, 8);
            let order = if kind < 32 { kind - 8 } else { kind - 31 };
            for i in 0..order {
                bits.put(i + 1, 16);
            }
            if kind >= 32 {
                // Copy the oldest sample, testing the order of the coefficients.
                bits.put(14, 4);
                bits.put(2, 5);
                for i in 0..order {
                    bits.put(if i + 1 == order { 4 } else { 0 }, 15);
                }
            }
            // One escaped partition with all residuals zero.
            bits.put(0, 6);
            bits.put(15, 4);
            bits.put(0, 5);
            let expected: Vec<_> = (0..64).map(|i| match kind {
                8 => 0,
                9 => 1,
                10..=12 => i + 1,
                _ => i % order + 1,
            } as i32).collect();
            assert_eq!(mono(64, bits), expected, "kind {kind}");
        }
    }

    #[test]
    fn partition_orders_and_both_rice_methods() {
        for method in 0..=1 {
            for order in 0..=15 {
                let mut bits = BitWriter::default();
                bits.put(16, 8);
                bits.put(method, 2);
                bits.put(order, 4);
                let mut expected = Vec::new();
                for partition in 0..1 << order {
                    if partition % 2 == 0 {
                        bits.put(1, 4 + method);
                        bits.put(0b0010, 4); // folded 4
                        expected.push(2);
                    } else {
                        bits.put((1 << (4 + method)) - 1, 4 + method);
                        bits.put(3, 5);
                        bits.put(5, 3);
                        expected.push(-3);
                    }
                }
                assert_eq!(mono(1 << order, bits), expected);
            }
        }
    }

    #[test]
    fn stereo_at_32_bits() {
        for assignment in 8..=10 {
            let mut bits = BitWriter::default();
            for channel in 0..2 {
                bits.put(0, 8);
                match (assignment, channel) {
                    (9, 0) | (8 | 10, 1) => {
                        bits.flag(false);
                        bits.put(u32::MAX, 32);
                    }
                    (8, 0) => bits.put(i32::MAX as u32, 32),
                    (9, 1) => bits.put(i32::MIN as u32, 32),
                    _ => bits.put(u32::MAX, 32),
                }
            }
            let frame = finish(&[255, 248, 0x69, assignment << 4 | 14, 0, 15], &bits.finish());
            let mut out = [vec![], vec![]];
            Decoder::new(info(32, 2)).decode(&frame, &mut out).unwrap();
            assert_eq!(out, [vec![i32::MAX; 16], vec![i32::MIN; 16]]);
        }
    }

    #[test]
    fn all_depths_and_wasted_bits() {
        for depth in 4..=32 {
            for wasted in 0..depth {
                let mut bits = BitWriter::default();
                bits.put(1, 7);
                bits.flag(wasted != 0);
                if wasted != 0 {
                    bits.put(1, wasted);
                }
                bits.put(u32::MAX >> (32 - depth + wasted), depth - wasted);
                let frame = finish(&[255, 248, 0x60, 0, 0, 0], &bits.finish());
                let mut out = [vec![]];
                Decoder::new(info(depth, 1)).decode(&frame, &mut out).unwrap();
                assert_eq!(out[0], vec![-1i32 << wasted]);
            }
        }
    }

    #[test]
    fn variable_blocks_and_declared_count() {
        let mut file = hex(EXAMPLES[2].0);
        file.truncate(42);
        file[8..18].copy_from_slice(&[0, 16, 0, 64, 0, 0, 0, 0, 0, 0]);
        file[25] = 51;
        file[26..].fill(0);
        for (start, size) in [(0, 16), (16, 32), (48, 3)] {
            file.extend(finish(&[255, 249, 0x68, 2, start, size - 1], &[0, start]));
        }
        assert_eq!(pcm(&file).unwrap(), [vec![0; 16], vec![16; 32], vec![48; 3]].concat());
        for wrong in [50, 52] {
            file[25] = wrong;
            assert!(frames(&file).is_err());
        }
        file[25] = 0;
        assert!(frames(&file).is_ok());
        file.extend(finish(&[255, 249, 0x68, 2, 51, 15], &[0, 0]));
        assert!(frames(&file).is_err());
    }

    #[test]
    fn header_rates_and_coded_numbers() {
        let rates = [1048575, 88200, 176400, 192000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000,
                     255000, 65535, 655350];
        for (code, rate) in rates.into_iter().enumerate() {
            let mut header = vec![255, 248, 0x60 | code as u8, 0, 0, 15];
            if code >= 12 {
                header.push(255);
            }
            if code >= 13 {
                header.push(255);
            }
            let frame = finish(&header, &[0, 0, 0]);
            let mut stream = info(16, 1);
            stream.sample_rate = rate;
            assert!(read_frame(&frame, &stream).is_ok());
        }
        for (s, n) in [("7f", 127), ("c280", 128), ("e0a080", 2048), ("f0908080", 65536),
                       ("f888808080", 1 << 21), ("fc8480808080", 1 << 26), ("febfbfbfbfbfbf", (1u64 << 36) - 1)] {
            assert_eq!(coded_number(&mut BitReader::new(&hex(s)), true).unwrap(), n);
        }
        for s in ["80", "c080", "c200", "e08080", "ff", "fe828080808080"] {
            assert!(coded_number(&mut BitReader::new(&hex(s)), false).is_err());
        }
    }

    #[test]
    fn exact_frame_and_independent_checksums() {
        let file = hex(EXAMPLES[0].0);
        let mut decoder = Decoder::new(StreamInfo::parse(&file[8..42]).unwrap());
        let mut out = [vec![1], vec![2]];
        let frame = &file[42..];
        for i in 0..frame.len() {
            for change in 1..=255 {
                let mut bad = frame.to_vec();
                bad[i] ^= change;
                let code = decoder.decode(&bad, &mut out).unwrap_err().code;
                assert!(matches!(&code[..], "invalid_bitstream" | "truncated"), "{code}");
            }
        }
        let mut bad = frame.to_vec();
        bad[6] ^= 1;
        let check = crc(&bad[..13], 16, 0x18005) as u16;
        bad[13..].copy_from_slice(&check.to_be_bytes());
        assert!(decoder.decode(&bad, &mut out).unwrap_err().message.contains("CRC-8"));
        assert!(decoder.decode(&[frame, frame].concat(), &mut out).is_err());
        assert!(decoder.decode(frame, &mut out[..1]).is_err());
        assert_eq!(out, [vec![1], vec![2]]);
    }

    #[test]
    fn malformed_frames_with_valid_checksums() {
        for header in [
            [255, 248, 0x60, 1, 0, 15], [255, 248, 0x60, 6, 0, 15],
            [255, 248, 0x60, 0xb0, 0, 15], [255, 248, 0x6f, 0, 0, 15],
            [255, 248, 0x68, 0, 0, 15], [255, 248, 0x60, 2, 0, 15],
        ] {
            let frame = finish(&header, &[0, 0, 0]);
            assert!(read_frame(&frame, &info(16, 1)).is_err());
        }
        let header = [255, 248, 0x60, 0, 0, 15];
        for payload in ["800000", "040000", "010001", "108000", "101400", "400000f000", "4000000800"] {
            let frame = finish(&header, &hex(payload));
            assert!(read_frame(&frame, &info(16, 1)).is_err());
        }
        // Folded 0xffffffff would decode to the forbidden -2^31.
        assert!(rice(&mut BitReader::new(&hex("1fffffffc0")), 30).is_err());
        assert_eq!(rice(&mut BitReader::new(&hex("1fffffff80")), 30).unwrap(), i32::MAX as i64);
    }

    /// What a planted mistake in the decoder showed to be without a test.
    #[test]
    fn common_block_sizes_short_partitions_and_padding_bits() {
        for (code, count) in [(1, 192), (2, 576), (3, 1152), (4, 2304), (5, 4608), (8, 256), (15, 32768)] {
            let header = [255, 248, code << 4, 0, 0];
            let frame = finish(&header, &[0, 0, 0]);
            let mut out = [vec![]];
            Decoder::new(StreamInfo { max_block_size: 32768, ..info(16, 1) }).decode(&frame, &mut out).unwrap();
            assert_eq!(out[0].len(), count, "code {code}");
        }
        // 16 samples in partitions of two. The first one of a predictor of order
        // 2 has no residual left, and that is not allowed (§9.2.7.2).
        for (order, is_right) in [(1, true), (2, false), (3, false)] {
            let mut bits = BitWriter::default();
            bits.put((8 + order) << 1, 8);
            (0..order).for_each(|_| bits.put(0, 16));
            bits.put(0, 2);
            bits.put(3, 4);
            for partition in 0..8 {
                bits.put(0, 4);
                (0..2 - if partition == 0 { order.min(2) } else { 0 }).for_each(|_| bits.flag(true));
            }
            let frame = finish(&[255, 248, 0x60, 0, 0, 15], &bits.finish());
            assert_eq!(read_frame(&frame, &info(16, 1)).is_ok(), is_right, "order {order}");
        }
        // A constant subframe with one wasted bit has 8 + 1 + 15 bits, and with 12 bits
        // per sample four bits are left in front of the checksum.
        for left in 0..16 {
            let frame = finish(&[255, 248, 0x60, 0, 0, 15], &[0, 0, left]);
            assert_eq!(read_frame(&frame, &info(12, 1)).is_ok(), left == 0, "{left:04b}");
        }
    }

    #[test]
    fn the_checksum_of_many_bytes_at_once() {
        let bytes: Vec<u8> = (0..40u32).map(|i| (i * i * 37 + 11 * i) as u8).collect();
        for length in 0..bytes.len() {
            let expected = crc(&bytes[..length], 16, 0x18005) as u16;
            for cut in 0..=length {
                assert_eq!(crc16(crc16(0, &bytes[..cut]), &bytes[cut..length]), expected, "{cut} {length}");
            }
        }
    }

    #[test]
    fn metadata_and_frame_boundaries() {
        let mut file = hex(EXAMPLES[2].0);
        file.truncate(42);
        file[4] = 0;
        file[8..18].copy_from_slice(&[0, 16, 0, 16, 0, 0, 0, 0, 0, 0]);
        file[25..].fill(0);
        // A whole frame inside a verbatim subframe is still just PCM.
        let inner = finish(&[255, 248, 0x68, 2, 0, 15], &[0, 0]);
        let mut payload = vec![2];
        payload.extend(inner);
        payload.resize(17, 0);
        let outer = finish(&[255, 248, 0x68, 2, 0, 15], &payload);
        let with = |block: &[u8]| [&file[..], block, &outer].concat();
        let valid = with(&[129, 0, 0, 0]);
        assert_eq!(frames(&valid).unwrap().1, vec![46..valid.len()]);
        for (tag, is_right) in [(128, false), (255, false), (135, true), (254, true)] {
            assert_eq!(frames(&with(&[tag, 0, 0, 0])).is_ok(), is_right, "block type {}", tag & 127);
        }
        assert!(frames(&with(&[129, 255, 255, 255])).is_err());
        // Padding should be 0, but what it contains is no part of the sound.
        assert!(frames(&with(&[129, 0, 0, 1, 1])).is_ok());
        assert!(frames(&[&valid[..], &outer].concat()).is_err());
        assert!(frames(&[&valid[..], &[255, 248]].concat()).is_err());
    }

    #[test]
    fn damaged_files() {
        let mut state = 9639u32;
        let mut next = |limit: usize| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 8) as usize % limit
        };
        let files = EXAMPLES.map(|(s, _)| hex(s));
        for i in 0..5000 {
            let mut file = files[next(3)].clone();
            let start = std::time::Instant::now();
            let (_, ranges) = frames(&file).unwrap();
            let at = next(file.len());
            let single = i % 3 == 0;
            if i % 3 == 1 {
                file.truncate(at);
            } else {
                file[at] ^= (next(255) + 1) as u8;
                if !single {
                    for _ in 0..next(8) + 1 {
                        let pos = next(file.len());
                        file[pos] ^= (next(255) + 1) as u8;
                    }
                }
            }
            let result = pcm(&file);
            if single && at >= ranges[0].start {
                assert!(result.is_err());
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(1));
        }
    }
}
