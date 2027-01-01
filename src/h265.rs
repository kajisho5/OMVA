//! What the sequence parameter set of HEVC (Rec. ITU-T H.265) states about the
//! pictures of a stream.

use crate::h264::{rbsp, BitReader, SAMPLE_ASPECTS};
use crate::{corrupt, R};

/// A sequence parameter set, as far as a container needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sps {
    pub id: u32,
    /// `general_profile_space` and what follows it up to `general_level_idc`.
    pub profile: [u8; 12],
    pub temporal_layers: u8,
    /// Whether pictures of a higher layer can be added at any point.
    pub is_nested: bool,
    pub chroma_format: u32,
    /// Of luma and chroma, in bits.
    pub depths: [u32; 2],
    /// The size of the stored picture.
    pub size: (u32, u32),
    /// How many samples of luma are not shown: left, right, top, bottom.
    pub cropped: [u32; 4],
    pub sample_aspect: Option<(u16, u16)>,
    /// `vui_num_units_in_tick` and `vui_time_scale`. A picture lasts one of these ticks.
    pub tick: Option<(u32, u32)>,
}

fn invalid(what: &str) -> crate::PErr {
    corrupt("invalid_bitstream", &format!("the sequence parameter set of HEVC {what}"))
}

/// Read the NAL unit of a sequence parameter set, with its header of two bytes.
pub fn read_sps(unit: &[u8]) -> R<Sps> {
    let data = rbsp(unit.get(2..).unwrap_or_default());
    let mut bits = BitReader::new(&data);
    bits.bits(4)?;
    let higher = bits.bits(3)?;
    let is_nested = bits.bit()? == 1;
    let mut profile = [0; 12];
    for byte in &mut profile {
        *byte = bits.bits(8)? as u8;
    }
    let mut present = [(0, 0); 7];
    for layer in present.iter_mut().take(higher as usize) {
        *layer = (bits.bit()?, bits.bit()?);
    }
    if higher > 0 {
        bits.bits(2 * (8 - higher))?;
    }
    for (has_profile, has_level) in present {
        for _ in 0..11 * has_profile + has_level {
            bits.bits(8)?;
        }
    }
    let id = bits.ue()?;
    let chroma_format = bits.ue()?;
    if id > 15 || chroma_format > 3 {
        return Err(invalid("has a number that does not exist"));
    }
    if chroma_format == 3 {
        bits.bit()?;
    }
    let size = (bits.ue()?, bits.ue()?);
    let mut cropped = [0; 4];
    if bits.bit()? == 1 {
        let units = [[1, 1], [2, 2], [2, 1], [1, 1]][chroma_format as usize];
        for (side, cropped) in cropped.iter_mut().enumerate() {
            *cropped = bits.ue()?.saturating_mul(units[side / 2]);
        }
    }
    let left = |size: u32, a: u32, b: u32| size.checked_sub(a.saturating_add(b)).filter(|&left| left > 0);
    if left(size.0, cropped[0], cropped[1]).is_none() || left(size.1, cropped[2], cropped[3]).is_none() {
        return Err(invalid("describes pictures without a size"));
    }
    let depths = [bits.ue()?.saturating_add(8), bits.ue()?.saturating_add(8)];
    let order_bits = bits.ue()?.saturating_add(4);
    if depths.iter().any(|&depth| depth > 16) || order_bits > 16 {
        return Err(invalid("has a number that does not exist"));
    }
    let first = if bits.bit()? == 1 { 0 } else { higher };
    for _ in 3 * first..3 * (higher + 1) {
        bits.ue()?;
    }
    for _ in 0..6 {
        bits.ue()?;
    }
    if bits.bit()? == 1 && bits.bit()? == 1 {
        skip_scaling_lists(&mut bits)?;
    }
    bits.bits(2)?;
    if bits.bit()? == 1 {
        bits.bits(8)?;
        (bits.ue()?, bits.ue()?, bits.bit()?);
    }
    skip_reference_sets(&mut bits)?;
    if bits.bit()? == 1 {
        let count = bits.ue()?;
        if count > 32 {
            return Err(invalid("has too many long-term references"));
        }
        for _ in 0..count {
            bits.bits(order_bits + 1)?;
        }
    }
    bits.bits(2)?;
    let (mut sample_aspect, mut tick) = (None, None);
    if bits.bit()? == 1 {
        if bits.bit()? == 1 {
            sample_aspect = match bits.bits(8)? {
                255 => Some((bits.bits(16)? as u16, bits.bits(16)? as u16)),
                index => SAMPLE_ASPECTS.get(index as usize).copied(),
            };
        }
        // Overscan, the kind of signal and the place of the samples of colour (§E.2.1).
        if bits.bit()? == 1 {
            bits.bit()?;
        }
        if bits.bit()? == 1 {
            bits.bits(4)?;
            if bits.bit()? == 1 {
                bits.bits(24)?;
            }
        }
        if bits.bit()? == 1 {
            (bits.ue()?, bits.ue()?);
        }
        bits.bits(3)?;
        if bits.bit()? == 1 {
            for _ in 0..4 {
                bits.ue()?;
            }
        }
        if bits.bit()? == 1 {
            tick = Some((bits.bits(32)?, bits.bits(32)?));
        }
    }
    let sample_aspect = sample_aspect.filter(|&(across, down)| across > 0 && down > 0);
    let temporal_layers = higher as u8 + 1;
    Ok(Sps { id, profile, temporal_layers, is_nested, chroma_format, depths, size, cropped, sample_aspect, tick })
}

/// `scaling_list_data()` (§7.3.4).
fn skip_scaling_lists(bits: &mut BitReader) -> R<()> {
    for size in 0..4 {
        for _ in 0..if size == 3 { 2 } else { 6 } {
            if bits.bit()? == 0 {
                bits.ue()?;
                continue;
            }
            let count = 64.min(1 << (4 + 2 * size)) + (size > 1) as u32;
            for _ in 0..count {
                bits.se()?;
            }
        }
    }
    Ok(())
}

/// The short-term reference picture sets (§7.3.7). The length of one that is predicted
/// depends on the values in the one before it.
fn skip_reference_sets(bits: &mut BitReader) -> R<()> {
    let count = bits.ue()?;
    if count > 64 {
        return Err(invalid("has too many sets of reference pictures"));
    }
    let mut before: Vec<i64> = Vec::new();
    for index in 0..count {
        let mut set = Vec::new();
        if index > 0 && bits.bit()? == 1 {
            let sign = bits.bit()?;
            let distance = bits.ue()? as i64 + 1;
            let moved = if sign == 1 { -distance } else { distance };
            // The last one is the picture itself that the set before belongs to.
            for reference in before.iter().copied().chain([0]) {
                let is_used = bits.bit()? == 1 || bits.bit()? == 1;
                if is_used && reference + moved != 0 {
                    set.push(reference + moved);
                }
            }
            // First those in front of the picture, then those behind it, the nearest first.
            set.sort_by_key(|&reference| (reference > 0, reference.abs()));
        } else {
            let counts = [bits.ue()?, bits.ue()?];
            if counts.iter().any(|&count| count > 16) {
                return Err(invalid("has too many reference pictures"));
            }
            for (count, sign) in counts.into_iter().zip([-1, 1]) {
                let mut at = 0;
                for _ in 0..count {
                    at += sign * (bits.ue()? as i64 + 1);
                    bits.bit()?;
                    set.push(at);
                }
            }
        }
        if set.len() > 16 {
            return Err(invalid("has too many reference pictures"));
        }
        before = set;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::BitWriter;

    fn ue(bits: &mut BitWriter, value: u32) {
        let length = (value + 1).ilog2();
        bits.put(0, length);
        bits.put(value + 1, length + 1);
    }

    /// A parameter set with everything that can stand in front of the shape of a sample.
    /// `sets` writes the sets of reference pictures.
    fn unit(size: (u32, u32), sets: impl Fn(&mut BitWriter)) -> Vec<u8> {
        let mut bits = BitWriter::default();
        // Two layers, of which the lower one states its own profile and level.
        bits.put(1, 7);
        bits.flag(true);
        for byte in 1..=12 {
            bits.put(byte, 8);
        }
        bits.put(0b11, 2);
        bits.put(0, 14);
        (0..12).for_each(|_| bits.put(0xFF, 8));
        ue(&mut bits, 3);
        ue(&mut bits, 2);
        (ue(&mut bits, size.0), ue(&mut bits, size.1));
        bits.flag(true);
        [0, 4, 0, 5].into_iter().for_each(|value| ue(&mut bits, value));
        [2, 2, 4].into_iter().for_each(|value| ue(&mut bits, value));
        bits.flag(true);
        (0..6).for_each(|_| ue(&mut bits, 1));
        (0..6).for_each(|_| ue(&mut bits, 2));
        // Scaling lists: the first is copied, the others are written out.
        bits.put(0b110, 3);
        ue(&mut bits, 0);
        for (size, lists) in [5, 6, 6, 2].into_iter().enumerate() {
            for _ in 0..lists {
                bits.flag(true);
                (0..[16, 64, 65, 65][size]).for_each(|_| ue(&mut bits, 3));
            }
        }
        bits.put(0b111, 3);
        bits.put(0x77, 8);
        (ue(&mut bits, 0), ue(&mut bits, 1));
        bits.flag(true);
        sets(&mut bits);
        bits.flag(true);
        ue(&mut bits, 2);
        bits.put(0x1FF, 9);
        bits.put(0x155, 9);
        bits.put(0b11_1_1, 4);
        bits.put(255, 8);
        (bits.put(4, 16), bits.put(3, 16));
        bits.put(0b11_1_101_1_1, 8);
        bits.put(0x09_10_09, 24);
        bits.flag(true);
        (ue(&mut bits, 2), ue(&mut bits, 2));
        bits.put(0b000_1, 4);
        [1, 2, 3, 4].into_iter().for_each(|value| ue(&mut bits, value));
        bits.flag(true);
        for number in [0, 1001, 0, 60_000] {
            bits.put(number, 16);
        }
        bits.flag(true);
        let mut d = vec![0x42, 1];
        for byte in bits.finish() {
            if d.ends_with(&[0, 0]) && byte < 4 && d.len() > 3 {
                d.push(3);
            }
            d.push(byte);
        }
        d
    }

    #[test]
    fn everything_in_front_of_the_shape_of_a_sample_is_passed_over() {
        // Two sets: -1, -3, +2, and one that is predicted from it by -1: of -2, -4, +1
        // and -1, the second is not used, so that three are left for a third set.
        let sets = |bits: &mut BitWriter| {
            ue(bits, 3);
            [2, 1].into_iter().for_each(|count| ue(bits, count));
            for distance in [0, 1, 1] {
                ue(bits, distance);
                bits.flag(true);
            }
            bits.put(0b11, 2);
            ue(bits, 0);
            bits.put(0b1_00_01_1, 6);
            bits.put(0b10, 2);
            ue(bits, 0);
            bits.put(0b1111, 4);
        };
        let sps = read_sps(&unit((1928, 1090), sets)).unwrap();
        assert_eq!(sps, Sps {
            id: 3,
            profile: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
            temporal_layers: 2,
            is_nested: true,
            chroma_format: 2,
            depths: [10, 10],
            size: (1928, 1090),
            cropped: [0, 8, 0, 5],
            sample_aspect: Some((4, 3)),
            tick: Some((1001, 60_000)),
        });
    }

    #[test]
    fn a_parameter_set_that_cannot_be_is_refused() {
        let none = |bits: &mut BitWriter| ue(bits, 0);
        assert!(read_sps(&unit((9, 6), none)).is_ok());
        for d in [unit((8, 6), none), unit((9, 5), none), unit((9, 6), |bits| ue(bits, 65))] {
            assert_eq!(read_sps(&d).unwrap_err().code, "invalid_bitstream");
        }
        let d = unit((9, 6), none);
        (0..d.len() - 6).for_each(|length| assert!(read_sps(&d[..length]).is_err(), "{length}"));
    }
}
