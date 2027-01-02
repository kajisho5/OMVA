//! ITU-T T.800 (06/2019). Raw codestreams and JP2 with directly
//! represented components. Samples are in component order after inverse MCT.
mod boxes;
mod packet;
mod tier1;
mod wavelet;
mod read;
mod write;
pub use read::decode;
pub use write::encode;
use crate::{corrupt, unsupported, PErr, R};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub depth: u8,
    /// Unsigned component planes in row order, without padding.
    pub planes: Vec<Vec<u16>>,
}

struct Coding {
    levels: usize,
    block_w: usize,
    block_h: usize,
    style: u8,
    order: u8,
    layers: usize,
    sop: bool,
    eph: bool,
    mb: Vec<usize>,
}

fn bad(why: &str) -> PErr {
    corrupt("invalid_bitstream", &format!("JPEG 2000 {why}"))
}

fn feature(why: &str) -> PErr {
    unsupported("unsupported_element", &format!("JPEG 2000 {why}"))
}

fn size(width: usize, height: usize, components: usize) -> R<()> {
    let samples = width.checked_mul(height).and_then(|n| n.checked_mul(components));
    if samples.is_none_or(|n| n > 1 << 26) {
        return Err(unsupported("unsupported_format", "JPEG 2000 exceeds 2^26 component samples"));
    }
    Ok(())
}

fn get16(data: &[u8]) -> usize {
    u16::from_be_bytes([data[0], data[1]]) as usize
}

fn get32(data: &[u8]) -> usize {
    u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize
}

fn take<'a>(data: &mut &'a [u8], n: usize) -> R<&'a [u8]> {
    let (a,b) = data.split_at_checked(n).ok_or_else(|| bad("truncated box or marker segment"))?;
    *data = b;
    Ok(a)
}

// Sub-band gain, table E.1. Index zero is the final LL band.
fn gain(i: usize) -> usize {
    if i == 0 { 0 } else if i.is_multiple_of(3) { 2 } else { 1 }
}
