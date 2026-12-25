//! What subtitles and other tracks beside video and audio say about times
//! within their samples. Moving a sample to another time, or showing only the
//! rest of it, must not change what it means.

use crate::movie::{body, Movie, Track};
use crate::{parse_boxes_full, BoxFull, R};

/// Longer samples are not examined.
const LONGEST: u64 = 1 << 20;

/// Entries of tracks with text whose samples mean the same at any other time.
/// The documents of `stpp` count their times from the start of the track (EBU
/// Tech 3381). What samples of other types say is not known.
fn is_movable_text(entry: &[u8; 4]) -> bool {
    matches!(entry, b"tx3g" | b"text" | b"wvtt" | b"c608" | b"c708")
}

/// Why the samples of a track cannot be copied into another file. `moves` tells
/// whether they are played at other times there.
pub(super) fn obstacle(track: &Track, moves: bool) -> Option<String> {
    if matches!(track.kind, "video" | "audio") {
        return None;
    }
    match &track.handler {
        b"tmcd" | b"meta" => None,
        b"text" | b"sbtl" | b"subt" | b"clcp" => {
            let entry = track.entries.iter().find(|entry| moves && !is_movable_text(&entry.0))?;
            let entry = String::from_utf8_lossy(&entry.0);
            Some(format!("has samples of the type '{entry}', which can state times that count from the start of the track"))
        }
        // The samples of a hint track, for example, state positions in those of
        // other tracks.
        handler => Some(format!("has unsupported handler type '{}'", String::from_utf8_lossy(handler))),
    }
}

/// Whether the sample `sample` states when something in it changes, such as
/// the next word of a karaoke text. Also true if its content is not
/// understood.
pub(super) fn has_inner_times(movie: &Movie, track: usize, sample: usize) -> R<bool> {
    let samples = &movie.tracks[track].samples;
    let Some(place) = samples.places(sample..sample + 1).next_row(u64::MAX, 1) else { return Ok(true) };
    if place.bytes > LONGEST {
        return Ok(true);
    }
    let mut d = vec![0; place.bytes as usize];
    movie.read(place.offset, &mut d)?;
    let entry = movie.tracks[track].entries.get(samples.entries().from(sample).next().unwrap_or(0) as usize);
    let is_timeless = match entry.map(|entry| &entry.0) {
        Some(b"tx3g" | b"text") => text_is_timeless(&d),
        Some(b"wvtt") => cues_are_timeless(&d),
        _ => None,
    };
    Ok(is_timeless != Some(true))
}

/// The boxes between two positions. `None` if there is anything else.
fn boxes(d: &[u8], start: usize, end: usize) -> Option<Vec<BoxFull>> {
    let found = parse_boxes_full(d, start, end).ok()?;
    Some(found).filter(|found| found.last().map_or(start, |b| b.end) == end)
}

/// A sample of `tx3g` or `text`: the length of the text, the text, and boxes.
fn text_is_timeless(d: &[u8]) -> Option<bool> {
    let length = u16::from_be_bytes(*d.first_chunk()?) as usize;
    Some(boxes(d, 2 + length, d.len())?.iter().all(|b| &b.typ != b"krok"))
}

/// A sample of `wvtt`: the cues that are shown while it lasts. `ctim` states
/// when such a cue began, for the times within its text.
fn cues_are_timeless(d: &[u8]) -> Option<bool> {
    let in_cue = |b: &BoxFull| {
        let parts = boxes(d, b.body_start, b.end)?;
        let has_times = |b: &BoxFull| &b.typ == b"ctim" || (&b.typ == b"payl" && states_time(body(d, b)));
        Some(!parts.iter().any(has_times))
    };
    boxes(d, 0, d.len())?.iter().try_fold(true, |all, b| Some(all && (&b.typ != b"vttc" || in_cue(b)?)))
}

/// Whether the text of a cue has a time in it, such as `<00:01.000>`.
fn states_time(text: &[u8]) -> bool {
    text.windows(2).any(|w| w[0] == b'<' && w[1].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::boxed;

    #[test]
    fn times_within_a_text_are_noticed() {
        let text = |more: &[u8]| [b"\0\x05krok!", more].concat();
        assert_eq!(text_is_timeless(&text(&[])), Some(true));
        assert_eq!(text_is_timeless(&text(&boxed(b"styl", &[0; 14]))), Some(true));
        assert_eq!(text_is_timeless(&text(&boxed(b"krok", &[0; 14]))), Some(false));
        assert_eq!(text_is_timeless(&text(b"?")), None);
        assert_eq!((text_is_timeless(b"\0"), text_is_timeless(b"\0\0")), (None, Some(true)));
        assert_eq!(text_is_timeless(b"\0\x05text"), None);

        let cue = |parts: &[u8]| boxed(b"vttc", parts);
        let plain = cue(&boxed(b"payl", b"<i>5 < 6</i>"));
        let timed = cue(&boxed(b"payl", b"one <00:01.000>two"));
        let begun = cue(&[boxed(b"ctim", b"00:00:01.000"), boxed(b"payl", b"one")].concat());
        assert_eq!(cues_are_timeless(&boxed(b"vtte", &[])), Some(true));
        assert_eq!(cues_are_timeless(&[&plain[..], &plain].concat()), Some(true));
        assert_eq!(cues_are_timeless(&[&plain[..], &timed].concat()), Some(false));
        assert_eq!(cues_are_timeless(&[&begun[..], &plain].concat()), Some(false));
        assert_eq!(cues_are_timeless(b"text"), None);
    }
}
