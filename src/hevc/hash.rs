//! Decoded picture hash SEI (§D.3.20). Hash the uncropped planes.

use super::*;
use crate::md5::Md5;

/// What the upper byte of the CRC adds to the 16 bits behind it, for the polynomial 0x1021.
const CRC: [u16; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc << 1) ^ ((crc >> 15) * 0x1021);
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

fn crc(crc: u16, bytes: &[u8]) -> u16 {
    bytes.iter().fold(crc, |crc, &byte| (crc << 8 | byte as u16) ^ CRC[(crc >> 8) as usize])
}

/// The sum of the samples of the row `y`, each byte combined with its position.
fn sum<T: super::reconstruct::Sample>(y: usize, row: &[T], is_wide: bool) -> u32 {
    let row_mask = (y as u32 & 255) ^ (y as u32 >> 8);
    row.iter().enumerate().fold(0u32, |sum, (x, &v)| {
        let mask = row_mask ^ (x as u32 & 255) ^ (x as u32 >> 8);
        let upper = if is_wide { (v.word() as u32 >> 8) ^ mask } else { 0 };
        sum.wrapping_add((v.word() as u32 & 255) ^ mask).wrapping_add(upper)
    })
}

pub(super) fn check<T: super::reconstruct::Sample>(index: u32, hash: &[u8], planes: &[Vec<T>], s: &Sps) -> R<()> {
    let mut bytes = Vec::new();
    for (i, plane) in planes.iter().enumerate() {
        let rows = plane.chunks(s.width as usize / s.subsampling(i).0);
        let is_wide = s.depths[(i != 0) as usize] > 8;
        // The samples of a row with the lower byte first.
        let mut in_bytes = |row: &[T], take: &mut dyn FnMut(&[u8])| {
            bytes.clear();
            if is_wide { bytes.extend(row.iter().flat_map(|v| v.word().to_le_bytes())); } else { bytes.extend(row.iter().map(|&v| v.word() as u8)); }
            take(&bytes);
        };
        let result = match hash[0] {
            0 => {
                let mut md5 = Md5::default();
                rows.for_each(|row| in_bytes(row, &mut |bytes| md5.update(bytes)));
                md5.finish().to_vec()
            }
            1 => {
                let mut value = 0xffff;
                rows.for_each(|row| in_bytes(row, &mut |bytes| value = crc(value, bytes)));
                crc(value, &[0, 0]).to_be_bytes().to_vec()
            }
            _ => rows.enumerate().fold(0u32, |all, (y, row)| all.wrapping_add(sum(y, row, is_wide))).to_be_bytes().to_vec(),
        };
        let pos = 1 + i*result.len();
        if hash.get(pos..pos+result.len()) != Some(&result) {
            return Err(invalid(&format!("decoded picture hash mismatch at picture {index}, plane {}", ["Y", "Cb", "Cr"][i])));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_crc_is_that_of_the_bits() {
        // §D.3.20 shifts the bits in one after the other.
        let data: Vec<u8> = (0..300u32).map(|i| (i * i % 251) as u8).chain([0, 0]).collect();
        let bits = data.iter().flat_map(|byte| (0..8).rev().map(move |bit| (byte >> bit & 1) as u16));
        let expected = bits.fold(0xffffu16, |crc, bit| (crc << 1 | bit) ^ ((crc >> 15) * 0x1021));
        assert_eq!(crc(0xffff, &data), expected);
    }

    #[test]
    fn the_sum_takes_the_position_into_account() {
        // (0x12 ^ 1 ^ 1) + (0x34 ^ 1 ^ 1) for x = 256 and y = 1, and the samples in front.
        let mut row = vec![0u16; 257];
        row[256] = 0x3412;
        let masks: u32 = (0..256).map(|x| 2 * (x ^ 1)).sum();
        assert_eq!(sum(1, &row, true), masks + 0x12 + 0x34);
        assert_eq!(sum(1, &row[..256], false), masks / 2);
    }
}
