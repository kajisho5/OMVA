//! ITU-T T.800 (06/2019). Raw codestreams and JP2 with directly
//! represented components. Samples are in component order after inverse MCT.
mod boxes;
mod packet;
mod tier1;
mod wavelet;
mod read;
mod write;
pub use read::{decode, look, plane_sizes};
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

/// What a file says about its picture without decoding it.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub width: usize,
    pub height: usize,
    /// How many planes [`decode`] returns.
    pub channels: usize,
    /// The number of the colour space in the file (T.800 §I.5.3.3): 16 for sRGB, 17 for
    /// gray, 18 for sYCC. 0 if it has a profile instead, and `None` for a codestream alone.
    pub colours: Option<usize>,
    /// How many of the channels are colours, and whether the one behind them says how
    /// opaque the picture is.
    pub coloured: usize,
    pub has_opacity: bool,
    pub depth: u8,
    /// What else a JP2 file contains.
    pub notes: Vec<&'static str>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_d6_two_layers() {
        // Table D.6, one code-block with two packet contributions.
        let mut data = vec![255,79,255,81,0,41,0,0];
        for x in [1u32,4,0,0,1,4,0,0] { data.extend_from_slice(&x.to_be_bytes()); }
        data.extend_from_slice(&[0,1,4,1,1,255,82,0,12,0,0,0,2,0,0,4,4,0,1,255,92,0,4,32,32]);
        data.extend_from_slice(&[255,144,0,10,0,0,0,0,0,23,0,1,255,147]);
        data.extend_from_slice(&[0xf8,0x10,0x15,0xfc,0x21,0x80,0,0x14,0x1f,255,217]);
        assert_eq!(decode(&data).unwrap().planes,[vec![26,17,19,9]]);
    }

    #[test]
    fn reversible_raw_and_jp2() {
        for depth in [1,8,10,12,16] {
            let planes = (0..3).map(|c| (0..515*9)
                .map(|i| ((i*257+c*3997) & ((1u32<<depth)-1)) as u16).collect()).collect();
            let image = Image { width:515, height:9, depth, planes };
            for jp2 in [false,true] {
                let data = encode(&image,jp2).unwrap();
                assert_eq!(decode(&data).unwrap(), image);
                assert_eq!(plane_sizes(&data).unwrap(),[(515,9);3]);
            }
        }
    }

    #[test]
    fn only_one_tile_part_has_to_state_their_number() {
        let image = Image { width:40, height:30, depth:8, planes:vec![(0..1200).map(|i| (i * 7 % 256) as u16).collect()] };
        let data = encode(&image,false).unwrap();
        let start = data.windows(2).position(|w| w == [255,144]).unwrap();
        let (head,body) = (&data[..start],&data[start+14..data.len()-2]);
        assert_eq!(data[start+12..start+14],[255,147]);
        for totals in [[2,0],[0,2],[2,2],[0,0],[2,3]] {
            let mut file = head.to_vec();
            for (number,part) in [&body[..100],&body[100..]].into_iter().enumerate() {
                file.extend_from_slice(&[255,144,0,10,0,0]);
                file.extend_from_slice(&(part.len() as u32 + 14).to_be_bytes());
                file.extend_from_slice(&[number as u8,totals[number],255,147]);
                file.extend_from_slice(part);
            }
            file.extend_from_slice(&[255,217]);
            assert_eq!(decode(&file).is_ok_and(|found| found == image),totals != [2,3],"{totals:?}");
        }
    }

    #[test]
    fn jp2_boxes_and_boundaries() {
        let image = Image { width:2, height:1, depth:8, planes: vec![vec![0,255]] };
        let data = encode(&image,true).unwrap();
        for i in 0..data.len() { assert!(decode(&data[..i]).is_err()); }
        for (name,offset,value) in [(b"ihdr",15,8),(b"ihdr",7,255),(b"colr",4,7),
                                     (b"jp2c",4,0),(b"ftyp",12,0)] {
            let mut b = data.clone();
            let k = b.windows(4).position(|w| w == name).unwrap();
            b[k+offset] = value;
            assert!(decode(&b).is_err());
        }
    }
}
