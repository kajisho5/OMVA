//! The edit list of a track (`elst`), as the file has it: which parts of the
//! media are played, and when. [`crate::movie`] applies it.

use crate::{corrupt, ru32, ru64, R};

/// The `media_rate` of a part that is played at normal speed (16.16 fixed point).
pub(crate) const NORMAL_RATE: u32 = 0x0001_0000;

/// One entry of an edit list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edit {
    /// Length, in units of the movie timescale.
    pub segment_duration: u64,
    /// Start within the media, in units of the media timescale. Negative for
    /// an empty edit.
    pub media_time: i64,
    /// Playback rate, 16.16 fixed point.
    pub media_rate: u32,
}

/// Read all entries of the `elst` box whose body is `d[start..end]`.
pub fn read_edit_list(d: &[u8], start: usize, end: usize) -> R<Vec<Edit>> {
    if start + 8 > end {
        return Err(corrupt("truncated", "elst truncated"));
    }
    let long = d[start] == 1;
    let entry = if long { 20 } else { 12 };
    let count = ru32(d, start + 4)? as usize;
    if (end - start - 8) / entry < count {
        return Err(corrupt("truncated", "elst entry truncated"));
    }
    (0..count)
        .map(|i| {
            let at = start + 8 + i * entry;
            Ok(if long {
                Edit {
                    segment_duration: ru64(d, at)?,
                    media_time: ru64(d, at + 8)? as i64,
                    media_rate: ru32(d, at + 16)?,
                }
            } else {
                Edit {
                    segment_duration: ru32(d, at)? as u64,
                    media_time: ru32(d, at + 4)? as i32 as i64,
                    media_rate: ru32(d, at + 8)?,
                }
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_versions_are_read_to_their_end() {
        let be = |values: &[u32]| values.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
        let edit = |segment_duration, media_time| Edit { segment_duration, media_time, media_rate: NORMAL_RATE };

        let short = be(&[0, 2, 500, u32::MAX, NORMAL_RATE, 44100, 1024, NORMAL_RATE]);
        assert_eq!(read_edit_list(&short, 0, short.len()).unwrap(), [edit(500, -1), edit(44100, 1024)]);
        let long = be(&[1 << 24, 2, 1, 5, u32::MAX, u32::MAX, NORMAL_RATE, 0, 44100, 0, 1024, NORMAL_RATE]);
        assert_eq!(read_edit_list(&long, 0, long.len()).unwrap(), [edit((1 << 32) + 5, -1), edit(44100, 1024)]);
        for cut in [short.len() - 1, 8, 7, 0] {
            let e = read_edit_list(&short, 0, cut).unwrap_err();
            assert_eq!((e.category.as_str(), e.code.as_str()), ("corrupt_file", "truncated"));
        }
        let many = be(&[0, u32::MAX]);
        assert!(read_edit_list(&many, 0, many.len()).is_err());
    }
}
