//! Which samples of a decoded audio track an ISO BMFF file presents.
//!
//! An encoder puts samples in front of the audio (priming) and fills up the
//! last frame. The container states where the audio lies: the edit list names
//! the presented parts of the media, and the time-to-sample table can end the
//! media inside its last frame. The rules are those of the decode
//! specification, §5.3.

use crate::{corrupt, ru32, ru64, unsupported, R};
use std::ops::Range;

/// The `media_rate` of a part that is played at normal speed (16.16 fixed point).
pub(crate) const NORMAL_RATE: u32 = 0x0001_0000;

/// One entry of an edit list (`elst`).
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

/// What the boxes of a track state about its presented parts.
#[derive(Debug, Clone, Default)]
pub struct Timing {
    /// From `mvhd`.
    pub movie_timescale: u32,
    /// From `mdhd`.
    pub media_timescale: u32,
    /// The `stts` delta of the last sample, if the table states one.
    pub last_delta: Option<u32>,
    /// All entries of the edit list, in the order of the list.
    pub edits: Vec<Edit>,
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

/// The delta that the `stts` box with the body `d[start..end]` states for the
/// sample `index` (from 0). `None` if the table ends before that sample.
pub fn read_sample_delta(d: &[u8], start: usize, end: usize, index: usize) -> Option<u32> {
    if start + 8 > end {
        return None;
    }
    let mut left = index as u64;
    for i in 0..ru32(d, start + 4).ok()? as usize {
        let at = start + 8 + i * 8;
        if at + 8 > end {
            return None;
        }
        let count = ru32(d, at).ok()? as u64;
        if left < count {
            return ru32(d, at + 4).ok();
        }
        left -= count;
    }
    None
}

/// a / b, rounded to the nearest integer, halves upwards.
fn divide_rounded(a: u128, b: u128) -> u128 {
    (2 * a + b) / (2 * b)
}

impl Timing {
    /// The presented parts, in the order of presentation, as ranges of the
    /// `frames` × `frame_length` samples that the decoder returns per channel.
    /// There is always at least one part, which can be empty.
    pub fn presented(&self, frames: usize, frame_length: usize, sample_rate: u32) -> R<Vec<Range<usize>>> {
        let rate = sample_rate as u128;
        let media = self.media_timescale.max(1) as u128;
        let movie = self.movie_timescale as u128;
        let frame = frame_length as u128;

        // The end of the media. Only a last sample that is short by at least
        // one unit of the media timescale says that its frame is not full.
        let decoded = frames as u128 * frame;
        let end = match self.last_delta.map(|d| d as u128) {
            Some(d) if frames > 0 && d > 0 && (d + 1) * rate <= frame * media => {
                decoded - frame + divide_rounded(d * rate, media)
            }
            _ => decoded,
        };

        let mut parts = Vec::new();
        let mut total = 0;
        for edit in self.edits.iter().filter(|e| e.media_time >= 0) {
            if edit.media_rate != NORMAL_RATE {
                return Err(unsupported(
                    "unsupported_edit_list",
                    "the edit list plays a part of the track at a rate other than 1.0",
                ));
            }
            let start = (edit.media_time as u128 * rate / media).min(end);
            let left = end - start;
            let duration = edit.segment_duration as u128;
            // An end that lies less than one unit of the movie timescale
            // before the end of the media cannot be told apart from it.
            let length = if duration == 0 || movie == 0 || left * movie < (duration + 1) * rate {
                left
            } else {
                divide_rounded(duration * rate, movie)
            };
            total += length;
            if total > end {
                return Err(unsupported(
                    "unsupported_edit_list",
                    "the parts of the edit list are longer than the track",
                ));
            }
            parts.push(start as usize..(start + length) as usize);
        }
        if parts.is_empty() {
            parts.push(0..end as usize);
        }
        Ok(parts)
    }
}

/// The number of samples in the presented parts.
pub fn length(parts: &[Range<usize>]) -> usize {
    parts.iter().map(|p| p.len()).sum()
}

/// Reduce the decoded samples of one channel to the presented parts.
pub fn keep(samples: &mut Vec<f32>, parts: &[Range<usize>]) {
    if let [part] = parts {
        samples.truncate(part.end);
        samples.drain(..part.start);
    } else {
        *samples = parts.iter().flat_map(|p| &samples[p.clone()]).copied().collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: usize = 1024;

    /// The parts of a 44.1 kHz track of 45 frames (46080 samples).
    fn parts(movie: u32, media: u32, last: Option<u32>, edits: &[(u64, i64)]) -> Vec<Range<usize>> {
        let edits = edits.iter().map(|&(segment_duration, media_time)| Edit {
            segment_duration,
            media_time,
            media_rate: NORMAL_RATE,
        });
        Timing { movie_timescale: movie, media_timescale: media, last_delta: last, edits: edits.collect() }
            .presented(45, FRAME, 44100)
            .unwrap()
    }

    #[test]
    fn the_sample_table_ends_the_media_inside_the_last_frame() {
        let end = |last| parts(1000, 44100, last, &[])[0].clone();
        assert_eq!(end(Some(172)), 0..44 * FRAME + 172);
        assert_eq!(end(Some(1023)), 0..46079);
        assert_eq!(end(Some(1)), 0..44 * FRAME + 1);
        // A full frame, a delta that states nothing, and one that is too long.
        for full in [Some(1024), Some(0), Some(2000), None] {
            assert_eq!(end(full), 0..46080);
        }
        // A frame lasts 23.2 units of 1/1000 second: 23 is not shorter, 22 is.
        assert_eq!(parts(1000, 1000, Some(23), &[])[0], 0..46080);
        assert_eq!(parts(1000, 1000, Some(22), &[])[0], 0..44 * FRAME + 970);
        // A track without samples.
        let empty = Timing { last_delta: Some(5), media_timescale: 44100, ..Timing::default() };
        assert_eq!(empty.presented(0, FRAME, 44100).unwrap(), [0..0]);
    }

    #[test]
    fn one_entry_of_the_edit_list_cuts_both_ends() {
        let one = |movie, last, duration| parts(movie, 44100, Some(last), &[(duration, 1024)])[0].clone();
        assert_eq!(one(44100, 1024, 44100), 1024..45124);
        assert_eq!(one(1000, 1024, 1000), 1024..45124);
        // Rounded to the nearest sample: 500.5 ms are 22072.05 samples.
        assert_eq!(one(2000, 1024, 1001), 1024..1024 + 22072);
        assert_eq!(one(600, 1024, 301), 1024..1024 + 22124); // 22123.5
        // At the end of the media, beyond it, and without a length.
        for duration in [45056, 99999, 0] {
            assert_eq!(one(44100, 1024, duration), 1024..46080);
        }
        assert_eq!(one(0, 1024, 44100), 1024..46080);
        // The entry starts behind the media.
        assert_eq!(parts(44100, 44100, None, &[(1000, 90000)]), [46080..46080]);
    }

    #[test]
    fn an_end_that_the_movie_timescale_cannot_state_is_the_end_of_the_media() {
        // 54444 samples behind 1024 of priming: 1234.56 units of 1/1000 second.
        let part = |segment_duration| {
            let edits = vec![Edit { segment_duration, media_time: 1024, media_rate: NORMAL_RATE }];
            Timing { movie_timescale: 1000, media_timescale: 44100, last_delta: Some(172), edits }
                .presented(55, FRAME, 44100)
                .unwrap()
        };
        assert_eq!(part(1234), [1024..1024 + 54444]); // taken alone: 54419 samples
        assert_eq!(part(1235), [1024..1024 + 54444]); // taken alone: 54464 samples
        assert_eq!(part(1233), [1024..1024 + 54375]); // more than one unit earlier: a cut
    }

    #[test]
    fn several_entries_follow_each_other_in_the_order_of_the_list() {
        let two = parts(44100, 44100, Some(1024), &[(5000, 30000), (10000, 5000)]);
        assert_eq!(two, [30000..35000, 5000..15000]);
        assert_eq!(length(&two), 15000);
        let mut samples: Vec<f32> = (0..46080).map(|i| i as f32).collect();
        keep(&mut samples, &two);
        assert_eq!(samples.len(), 15000);
        assert_eq!((samples[0], samples[4999], samples[5000], samples[14999]), (30000.0, 34999.0, 5000.0, 14999.0));

        // An empty edit presents no media, wherever it stands.
        assert_eq!(parts(44100, 44100, None, &[(8000, -1), (20000, 1024)]), [1024..21024]);
        assert_eq!(parts(44100, 44100, None, &[(8000, -1)]), [0..46080]);
    }

    #[test]
    fn the_start_is_converted_from_the_media_timescale() {
        // 2090 / 90000 s are 1024.1 samples, 23 ms are 1014.3 samples.
        assert_eq!(parts(44100, 90000, Some(2090), &[(44100, 2090)]), [1024..45124]);
        assert_eq!(parts(44100, 1000, Some(23), &[(44100, 23)]), [1014..45114]);
        // A timescale of 0 counts as 1, and extreme values do not overflow.
        assert_eq!(parts(44100, 0, None, &[(44100, 1)]), [44100..46080]);
        assert_eq!(parts(1, 1, Some(u32::MAX), &[(u64::MAX, i64::MAX)]), [46080..46080]);
    }

    #[test]
    fn a_list_that_cannot_be_applied_is_refused() {
        let refused = |edits: &[(u64, i64, u32)]| {
            let edits = edits.iter().map(|&(segment_duration, media_time, media_rate)| Edit {
                segment_duration,
                media_time,
                media_rate,
            });
            let timing = Timing {
                movie_timescale: 44100,
                media_timescale: 44100,
                last_delta: None,
                edits: edits.collect(),
            };
            timing.presented(45, FRAME, 44100).err().map(|e| (e.category, e.code))
        };
        let expected = Some(("unsupported_format".to_string(), "unsupported_edit_list".to_string()));
        assert_eq!(refused(&[(20000, 1024, 0x0002_0000)]), expected);
        assert_eq!(refused(&[(20000, 1024, 0)]), expected);
        assert_eq!(refused(&[(30000, 0, NORMAL_RATE), (30000, 0, NORMAL_RATE)]), expected);
        // The same part twice, but not longer than the track; the rate of an
        // empty edit has no meaning.
        assert_eq!(refused(&[(20000, 0, NORMAL_RATE), (20000, 0, NORMAL_RATE)]), None);
        assert_eq!(refused(&[(8000, -1, 0), (20000, 0, NORMAL_RATE)]), None);
    }

    #[test]
    fn the_boxes_are_read_to_their_end() {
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

        let table = be(&[0, 3, 44, 1024, 0, 7, 1, 68]);
        let delta = |i| read_sample_delta(&table, 0, table.len(), i);
        assert_eq!((delta(0), delta(43), delta(44), delta(45)), (Some(1024), Some(1024), Some(68), None));
        assert_eq!(read_sample_delta(&table, 0, table.len() - 1, 44), None);
        assert_eq!(read_sample_delta(&table, 0, 4, 0), None);
    }
}
