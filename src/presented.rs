//! The pictures of a video track in the order in which the movie shows them,
//! with everything that an edit list hides left out. Convert specification §5.4.

use crate::h264::{AccessUnitIn, DecodedFrame, Stated};
use crate::movie::{Movie, Sample, Shown, Timeline, Track};
use crate::parallel::{processors, Helpers};
use crate::video::{self, Config, Native};
use crate::{picture, unsupported, PErr, R};
use std::collections::BTreeMap;

/// More pictures than a stream may keep back until they are shown.
const KEPT_BACK: usize = 32;

/// A part of the movie that plays the media without a pause and without a jump. No
/// picture is shown twice in it.
struct Part {
    /// When the movie begins and ends to show it, in ticks.
    start: i128,
    end: i128,
    /// The samples and for how many units of the timescale of the track each of them
    /// is shown.
    pictures: Vec<(usize, u32)>,
}

/// What a movie shows of a track.
pub struct Pictures<'a> {
    movie: &'a Movie,
    track: &'a Track,
    line: Timeline<'a>,
    parts: Vec<Part>,
    /// The edit list for a track that has these pictures one after the other: lengths
    /// in units of the timescale of the movie, and media times or -1.
    pub edits: Vec<(u64, i64)>,
    /// How many pictures each stretch of it has that is not interrupted by a pause.
    pub stretches: Vec<usize>,
    /// Whether the track needs no edit list, because the movie plays it from its start to
    /// its end.
    pub is_whole: bool,
    /// Of the first picture. All have the same.
    pub stated: Stated,
    /// The numbers of the sample entries in use.
    pub entries: Vec<usize>,
}

fn too_long() -> PErr {
    unsupported("unsupported_format", "a picture is shown for too long")
}

/// Form the edit list, and say whether the track can do without it. If rounded times make
/// a part longer, its last picture gets a longer duration, so that the edit does not go on
/// into the pictures of the next one.
fn edits(movie: &Movie, timescale: u32, line: &Timeline, parts: &mut [Part]) -> R<(Vec<(u64, i64)>, Vec<usize>, bool)> {
    let clock = line.clock();
    if let [Part { start: 0, end, ref pictures }] = parts[..] {
        if clock.is_whole(end, timescale) && line.moment().is_none() {
            return Ok((vec![(clock.units_up(end, movie.timescale) as u64, 0)], vec![pictures.len()], true));
        }
    }
    let (mut edits, mut stretches, mut at, mut media) = (Vec::new(), Vec::new(), 0, 0);
    let mut parts = parts.iter_mut().peekable();
    while let Some(part) = parts.next() {
        // Times that are not whole units come from pictures that begin within an edit.
        // The next part begins where this one ends, if there is no pause between them.
        let start = clock.units(part.start, movie.timescale).max(at);
        let is_followed = parts.peek().is_some_and(|next| next.start == part.end);
        let mut end = if is_followed { clock.units(part.end, movie.timescale) } else { clock.units_up(part.end, movie.timescale) };
        if parts.peek().is_none() && line.moment().is_some() {
            // Not every player shows a picture that appears when the last edit ends. So
            // this one ends a little later.
            end += 1;
        }
        let end = end.max(start + 1);
        if start > at {
            edits.push(((start - at) as u64, -1));
        }
        match stretches.last_mut().filter(|_| start == at) {
            Some(count) => *count += part.pictures.len(),
            None => stretches.push(part.pictures.len()),
        }
        edits.push(((end - start) as u64, media));
        at = end;

        let length = clock.units_up(clock.ticks((end - start) as i64, movie.timescale), timescale);
        let own = part.pictures.iter().map(|picture| picture.1 as i128).sum::<i128>();
        if let Some(last) = part.pictures.last_mut().filter(|_| length > own) {
            last.1 = u32::try_from(last.1 as i128 + length - own).map_err(|_| too_long())?;
        }
        media += length.max(own) as i64;
    }
    Ok((edits, stretches, false))
}

impl<'a> Pictures<'a> {
    /// Refuses a track whose pictures cannot be decoded, or do not all have the same
    /// size, colours and shape of samples.
    pub fn new(movie: &'a Movie, index: usize) -> R<Pictures<'a>> {
        let (line, track) = (picture::timeline(movie, index)?, &movie.tracks[index]);
        line.check_repeats()?;
        let clock = line.clock();
        let (mut parts, mut seen) = (Vec::<Part>::new(), vec![0u32; track.samples.count()]);
        // Without a jump, the time of the media advances like that of the movie.
        let mut ahead = None;
        for Shown { sample, start, end } in line.shown() {
            let number = parts.len() as u32;
            let was_ahead = std::mem::replace(&mut ahead, line.piece_at(start).map(|piece| piece.media - piece.start));
            // The start of a part is not always a whole number of units.
            let goes_on = |part: &&mut Part| {
                let is_next = part.end == start && was_ahead == ahead;
                is_next && seen[sample] != number && clock.is_whole(start - part.start, track.timescale)
            };
            let units = |from: i128| u32::try_from(clock.units_up(end - from, track.timescale)).map_err(|_| too_long());
            match parts.last_mut().filter(goes_on) {
                Some(part) => {
                    part.pictures.push((sample, units(start)?));
                    part.end = end;
                }
                None => parts.push(Part { start, end, pictures: vec![(sample, units(start)?)] }),
            }
            seen[sample] = parts.len() as u32;
        }

        let mut stated = None;
        let mut entries: Vec<(u32, usize)> = Vec::new();
        for (sample, _) in parts.iter().flat_map(|part| &part.pictures) {
            if !entries.is_empty() && track.entries.len() == 1 {
                break;
            }
            let entry = track.samples.range(*sample..*sample + 1).next().map_or(0, |sample| sample.entry);
            if entries.iter().all(|other| other.0 != entry) {
                entries.push((entry, *sample));
            }
        }
        for &(_, sample) in &entries {
            let this = picture::stated(movie, track, sample)?;
            if this.is_none() || stated.is_some_and(|stated| Some(stated) != this) {
                let message = "the size, the colours or the shape of the samples change within the track";
                return Err(unsupported("unsupported_format", message));
            }
            stated = this;
        }
        let stated = stated.ok_or_else(picture::nothing_shown)?;
        let entries = entries.iter().map(|entry| entry.0 as usize).collect();
        let (edits, stretches, is_whole) = edits(movie, track.timescale, &line, &mut parts)?;
        Ok(Pictures { movie, track, line, parts, edits, stretches, is_whole, stated, entries })
    }

    /// For how long each picture is shown, in units of the timescale of the track.
    pub fn durations(&self) -> impl Iterator<Item = u32> + '_ {
        self.parts.iter().flat_map(|part| &part.pictures).map(|picture| picture.1)
    }

    /// The units of [`durations`](Self::durations) in a second.
    pub fn timescale(&self) -> u32 {
        self.track.timescale
    }

    /// The units in a second of the lengths in [`edits`](Self::edits).
    pub fn movie_timescale(&self) -> u32 {
        self.movie.timescale
    }

    /// When the movie begins and ends to show each picture, in seconds.
    pub fn times(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        let clock = self.line.clock();
        self.line.shown().map(move |shown| (clock.seconds(shown.start), clock.seconds(shown.end)))
    }

    /// Decode the pictures on all processors. Each of them is handed to `change` where
    /// it was decoded, with its number in the order of the movie as its time. This thread hands the results to `take`, in the order in which the
    /// movie shows the pictures.
    pub fn each<T: Send>(
        &self,
        change: impl Fn(DecodedFrame) -> R<T> + Sync,
        take: impl FnMut(T) -> R<()>,
    ) -> R<()> {
        self.each_as(change, take)
    }

    /// The same with the samples as the stream has them.
    pub fn each_native<T: Send>(&self, change: impl Fn(Timed) -> R<T> + Sync, take: impl FnMut(T) -> R<()>) -> R<()> {
        self.each_as(change, take)
    }

    fn each_as<K: Kind, T: Send>(&self, change: impl Fn(K) -> R<T> + Sync, mut take: impl FnMut(T) -> R<()>) -> R<()> {
        let helpers = Helpers::new(processors() - 1);
        let mut before = 0;
        self.parts.iter().try_for_each(|part| {
            let change = |mut frame: K| {
                *frame.pts() += before;
                change(frame)
            };
            self.each_of(part, &helpers, &change, &mut take)?;
            before += part.pictures.len() as i64;
            Ok(())
        })
    }

    fn each_of<K: Kind, T: Send>(
        &self,
        part: &Part,
        helpers: &Helpers,
        change: &(impl Fn(K) -> R<T> + Sync),
        take: &mut impl FnMut(T) -> R<()>,
    ) -> R<()> {
        // The samples in decoding order, with their places among those that are shown.
        let mut places: Vec<(usize, usize)> = part.pictures.iter().enumerate().map(|(place, p)| (p.0, place)).collect();
        places.sort_unstable();
        let (Some(&(first, _)), Some(&(last, _))) = (places.first(), places.last()) else { return Ok(()) };

        let (mut waiting, mut next) = (BTreeMap::new(), 0);
        let mut sink = |result: Option<(usize, T)>| {
            waiting.extend(result);
            while let Some(result) = waiting.remove(&next) {
                take(result)?;
                next += 1;
            }
            match waiting.len() > KEPT_BACK {
                true => Err(unsupported("unsupported_format", "the times of the pictures do not fit the order in which they are decoded")),
                false => Ok(()),
            }
        };
        // Hidden pictures have no place.
        let finish = |mut frame: K| {
            if self.stated != frame.stated() {
                return Err(unsupported("unsupported_format", "a picture has another size or other colours than the track states"));
            }
            usize::try_from(*frame.pts()).ok().map(|place| Ok((place, change(frame)?))).transpose()
        };

        // Samples with the same configuration are decoded together.
        let mut at = first;
        while at <= last {
            let config = picture::configuration(self.movie, self.track, at)?;
            let entry = |sample: usize| self.track.samples.range(sample..sample + 1).next().map(|sample| sample.entry);
            let same = self.track.samples.entries();
            let mut end = 0;
            for &(count, _) in same.runs() {
                end += count as usize;
                if end > at {
                    break;
                }
            }
            debug_assert_eq!(entry(at), entry(end - 1));
            let end = end.min(last + 1);
            self.decode(&config, at..end, &places, helpers, &finish, &mut sink)?;
            at = end;
        }
        match next == part.pictures.len() {
            true => Ok(()),
            false => Err(PErr::new("verification_failed", "internal_error", "not every picture was decoded".to_string())),
        }
    }

    fn decode<K: Kind, T: Send>(
        &self,
        config: &Config,
        range: std::ops::Range<usize>,
        places: &[(usize, usize)],
        helpers: &Helpers,
        finish: &(impl Fn(K) -> R<T> + Sync),
        sink: &mut impl FnMut(T) -> R<()>,
    ) -> R<()> {
        let place = |sample: usize| places.binary_search_by_key(&sample, |place| place.0).ok().map(|at| places[at].1);
        let unit = |sample: &Sample, place: Option<usize>| {
            let mut unit = picture::access_unit(self.movie, sample)?;
            unit.pts = place.map_or(-1, |place| place as i64);
            Ok(unit)
        };
        // What stands in front of the first one is needed to decode it.
        let first = range.start;
        let content = picture::Units::of(config)?;
        // Pictures behind an open key picture can need more than that one does.
        let mut target = first;
        for (number, sample) in range.clone().zip(self.track.samples.range(range.clone())) {
            let content = picture::content(self.movie, &sample, content)?;
            if number > first && (content.idr || content.is_open) {
                break;
            }
            if content.looks_back && place(number).is_some() {
                target = number;
                break;
            }
        }
        let mut lead = picture::samples_for(self.movie, self.track, target, content)?;
        lead.retain(|&(number, _)| number < first);
        let rest = range.clone().zip(self.track.samples.range(range)).filter_map(|(number, sample)| {
            let place = place(number);
            if place.is_none() {
                match picture::content(self.movie, &sample, content) {
                    Ok(content) if !content.is_needed && number != first => return None,
                    Ok(_) => {}
                    Err(e) => return Some(Err(e)),
                }
            }
            Some(unit(&sample, place))
        });
        let units = lead.iter().map(|(_, sample)| unit(sample, None)).chain(rest);
        K::decode(config, units, self.track.timescale, helpers, finish, sink)
    }
}

/// A picture as the stream has it, with its number in the order of the movie.
pub struct Timed {
    pub frame: Native,
    pub pts: i64,
}

/// The two ways in which a picture can be handed over.
trait Kind: Sized {
    fn pts(&mut self) -> &mut i64;
    fn stated(&self) -> Stated;
    fn decode<T: Send>(
        config: &Config,
        units: impl Iterator<Item = R<AccessUnitIn>>,
        timescale: u32,
        helpers: &Helpers,
        finish: impl Fn(Self) -> R<T> + Sync,
        sink: impl FnMut(T) -> R<()>,
    ) -> R<()>;
}

impl Kind for DecodedFrame {
    fn pts(&mut self) -> &mut i64 {
        &mut self.pts
    }

    fn stated(&self) -> Stated {
        Stated { width: self.width, height: self.height, color: self.color, sample_aspect: self.sample_aspect }
    }

    fn decode<T: Send>(
        config: &Config,
        units: impl Iterator<Item = R<AccessUnitIn>>,
        timescale: u32,
        helpers: &Helpers,
        finish: impl Fn(Self) -> R<T> + Sync,
        sink: impl FnMut(T) -> R<()>,
    ) -> R<()> {
        video::decode_each(config, units, timescale, helpers, finish, sink)
    }
}

impl Kind for Timed {
    fn pts(&mut self) -> &mut i64 {
        &mut self.pts
    }

    fn stated(&self) -> Stated {
        let Native { width, height, color, sample_aspect, .. } = self.frame;
        Stated { width, height, color, sample_aspect }
    }

    fn decode<T: Send>(
        config: &Config,
        units: impl Iterator<Item = R<AccessUnitIn>>,
        timescale: u32,
        helpers: &Helpers,
        finish: impl Fn(Self) -> R<T> + Sync,
        sink: impl FnMut(T) -> R<()>,
    ) -> R<()> {
        video::decode_native(config, units, timescale, helpers, |frame, pts| finish(Timed { frame, pts }), sink)
    }
}
