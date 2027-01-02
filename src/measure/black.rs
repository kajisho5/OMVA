//! Black segments of an H.264 video track in MP4/MOV.
//!
//! Contract: docs/black-spec.md. Section numbers in comments refer to it. The
//! `black` component is a command line around [`detect`].

use std::collections::BTreeSet;
use std::iter::Peekable;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use crate::decimal::{fixed6, Dec};
use crate::picture::Units;
use crate::video::{Config, Luma, LumaSequence, LumaTask, Samples};
use crate::input::Input;
use crate::movie::{Iter, Movie, Shown, Timeline};
use crate::parallel::{self, Helpers};
use crate::{picture, unsupported, PErr, R};

fn invalid_range(message: &str) -> PErr {
    PErr::new("invalid_argument", "invalid_range", message)
}
fn mismatch(message: &str) -> PErr {
    PErr::new("verification_failed", "mismatch", message)
}

// ---------- parameters (§5.2) ----------

/// What to look for (§5.2), and in which video track (1-based, §3.1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub track: u64,
    pub pixel: Dec,
    pub ratio: Dec,
    pub min_dur: Dec,
}

/// The defaults of §5.2.
impl Default for Params {
    fn default() -> Params {
        Params {
            track: 1,
            pixel: Dec { neg: false, a: 0, b: 10, k: 2 },
            ratio: Dec { neg: false, a: 0, b: 98, k: 2 },
            min_dur: Dec::whole(2),
        }
    }
}

impl Params {
    /// Validation of argument values (§2.4 step 2).
    pub fn validate(&self) -> R<()> {
        if [self.pixel, self.ratio, self.min_dur].iter().any(Dec::is_negative) {
            return Err(invalid_range("negative value"));
        }
        if self.pixel.num() > self.pixel.pow() {
            return Err(invalid_range("pixel threshold above 1"));
        }
        if self.ratio.num() > self.ratio.pow() {
            return Err(invalid_range("picture ratio above 1"));
        }
        Ok(())
    }
}

// ---------- what the movie shows (§3.2) ----------

/// The pictures that the movie shows of a track. Times are in ticks.
struct Presentation<'a> {
    line: Timeline<'a>,
    /// How many there are. A picture that is shown twice counts twice.
    count: usize,
    /// Whether the movie shows a sample, by its number in decoding order.
    shown: Vec<bool>,
    /// How many ticks a second has: the timescale of the track if all times are
    /// whole numbers of its units.
    timescale: i128,
    is_whole: bool,
    /// `None` if there are too many (§4.4).
    list: Option<List>,
}

impl<'a> Presentation<'a> {
    fn new(movie: &'a Movie, index: usize) -> R<Presentation<'a>> {
        let line = picture::timeline(movie, index)?;
        line.check_repeats()?;
        let (clock, track) = (line.clock(), &movie.tracks[index]);
        let (mut count, mut is_whole) = (0, true);
        let mut shown = vec![false; track.samples.count()];
        for Shown { sample, start, end } in line.shown() {
            count += 1;
            is_whole &= [start, end].iter().all(|&t| clock.is_whole(t, track.timescale));
            shown[sample] = true;
        }
        if count == 0 {
            return Err(picture::nothing_shown());
        }
        let timescale = if is_whole { track.timescale as i128 } else { clock.rate };
        let mut presentation = Presentation { line, count, shown, timescale, is_whole, list: None };
        if count <= 2 * track.samples.count() + REPEATED {
            presentation.list = List::of(presentation.pictures());
        }
        Ok(presentation)
    }

    /// The pictures in presentation order.
    fn pictures(&self) -> impl Iterator<Item = Shown> + '_ {
        let clock = self.line.clock();
        let tick = move |time| if self.is_whole { clock.units(time, self.timescale as u32) } else { time };
        self.line.shown().map(move |Shown { sample, start, end }| Shown { sample, start: tick(start), end: tick(end) })
    }
}

/// How many pictures a movie may show beyond twice the number of samples until
/// black does without a `List`. Its size depends on that of the file then.
const REPEATED: usize = 1 << 16;

/// The pictures in presentation order, in a form in which the neighbours of a
/// picture can be found.
struct List {
    /// The sample of each picture, by its position, and when it appears.
    samples: Vec<u32>,
    starts: Vec<i64>,
    /// The stretches without a pause: the position behind the last picture of
    /// each, and when this picture disappears.
    stretches: Vec<(usize, i64)>,
    /// The positions in the order of their samples.
    by_sample: Vec<u32>,
}

impl List {
    /// `None` if a number is too large.
    fn of(pictures: impl Iterator<Item = Shown>) -> Option<List> {
        let (mut samples, mut starts, mut stretches) = (Vec::new(), Vec::new(), Vec::<(usize, i64)>::new());
        for Shown { sample, start, end } in pictures {
            let (start, end) = (i64::try_from(start).ok()?, i64::try_from(end).ok()?);
            samples.push(u32::try_from(sample).ok()?);
            starts.push(start);
            match stretches.last_mut().filter(|(_, until)| *until == start) {
                Some(stretch) => *stretch = (samples.len(), end),
                None => stretches.push((samples.len(), end)),
            }
        }
        let mut by_sample: Vec<u32> = (0..u32::try_from(samples.len()).ok()?).collect();
        by_sample.sort_by_key(|&position| samples[position as usize]);
        Some(List { samples, starts, stretches, by_sample })
    }

    /// The stretch in which a position lies: its positions, and when it ends.
    fn stretch(&self, position: usize) -> (Range<usize>, i64) {
        let at = self.stretches.partition_point(|&(behind, _)| behind <= position);
        let begin = if at == 0 { 0 } else { self.stretches[at - 1].0 };
        (begin..self.stretches[at].0, self.stretches[at].1)
    }

    /// When the picture at a position disappears.
    fn end(&self, position: usize) -> i64 {
        let (stretch, end) = self.stretch(position);
        if position + 1 < stretch.end { self.starts[position + 1] } else { end }
    }

    /// The positions at which the movie shows a sample, in ascending order.
    fn positions(&self, sample: usize) -> impl Iterator<Item = usize> + '_ {
        let sample_at = |&position: &u32| self.samples[position as usize] as usize;
        let begin = self.by_sample.partition_point(|position| sample_at(position) < sample);
        self.by_sample[begin..].iter().take_while(move |position| sample_at(position) == sample).map(|&p| p as usize)
    }

    /// Whether the picture at a position cannot be part of a segment, whatever
    /// it shows (§4.4): the pictures at the positions `others` are not black, and
    /// between the nearest ones of them there is less time than D.
    fn is_settled(&self, position: usize, others: &BTreeSet<usize>, d: &Dec, timescale: i128) -> bool {
        let (stretch, end) = self.stretch(position);
        // The picture behind one that is not black appears when that disappears.
        let begin = others.range(stretch.start..=position).next_back().map_or(stretch.start, |&other| other + 1);
        let until = others.range(position..stretch.end).next().map_or(end, |&other| self.starts[other]);
        begin > position || !lasts(until as i128 - self.starts[begin] as i128, d, timescale)
    }
}

// ---------- requests (§4.1) ----------

/// Consecutive samples that are decoded together: `count` of them from the
/// sample `first` on, which is the next one of `samples`.
#[derive(Clone)]
struct Request<'a> {
    first: usize,
    count: usize,
    samples: Iter<'a>,
}

/// Finds the requests one after the other, so that no list of them is needed.
struct Requests<'a> {
    movie: &'a Movie,
    units: Units,
    /// Whether the movie shows a sample.
    shown: &'a [bool],
    /// The samples up to the last one that the movie shows, and the number of
    /// the next one to look at.
    samples: Iter<'a>,
    next: usize,
    /// The request to which the sample in front of that one belongs.
    begun: Option<Request<'a>>,
}

impl<'a> Iterator for Requests<'a> {
    type Item = R<Request<'a>>;

    fn next(&mut self) -> Option<R<Request<'a>>> {
        loop {
            let samples = self.samples.clone();
            let Some(sample) = self.samples.next() else { return self.begun.take().map(Ok) };
            let number = self.next;
            self.next += 1;
            let begins = number == 0
                || match picture::content(self.movie, &sample, self.units) {
                    Ok(content) => content.idr,
                    Err(e) => return Some(Err(e)),
                };
            let done = if begins { self.begun.replace(Request { first: number, count: 0, samples }) } else { None };
            if let Some(request) = self.begun.as_mut().filter(|_| self.shown[number]) {
                request.count = number + 1 - request.first;
            }
            if let Some(done) = done.filter(|r| r.count > 0) {
                return Some(Ok(done));
            }
        }
    }
}

// ---------- groups of requests (§4.3) ----------

/// The most requests in a group. Without a limit, a long black part would be
/// examined by a single thread if D is long.
const GROUP: usize = 8;

/// Consecutive requests that one thread processes.
struct Group<'a> {
    begin: Arc<Beginning<'a>>,
    rest: Vec<Request<'a>>,
    /// The beginning of the next group.
    next: Option<Arc<Beginning<'a>>>,
}

/// The first request of a group. Its first picture is decoded once, by the
/// thread that needs it first: that of the group or that of the group in front.
struct Beginning<'a> {
    request: Request<'a>,
    begun: Mutex<Option<R<Begun<'a>>>>,
}

/// What the first picture of a request shows, and the decoder that goes on
/// behind it until somebody takes it.
struct Begun<'a> {
    first: Option<Seen>,
    decoder: Option<LumaSequence<'a>>,
}

/// Finds the groups one after the other.
struct Groups<'a> {
    presentation: &'a Presentation<'a>,
    min_dur: Dec,
    requests: Peekable<Requests<'a>>,
    next: Option<R<Arc<Beginning<'a>>>>,
}

impl<'a> Groups<'a> {
    fn beginning(request: R<Request<'a>>) -> R<Arc<Beginning<'a>>> {
        request.map(|request| Arc::new(Beginning { request, begun: Mutex::new(None) }))
    }

    /// Whether everything between the first pictures of two requests is settled
    /// if neither of them is black. `other` stands behind `begin`.
    fn is_near(presentation: &Presentation, min_dur: &Dec, begin: &Request, other: &Request) -> bool {
        let Some(list) = &presentation.list else { return false };
        let position = |request: &Request| list.positions(request.first).next();
        let (Some(from), Some(to)) = (position(begin), position(other)) else { return false };
        let between = list.starts[to] as i128 - list.end(from) as i128;
        let in_front = from < to && to < list.stretch(from).0.end;
        in_front && !lasts(between, min_dur, presentation.timescale)
    }
}

impl<'a> Iterator for Groups<'a> {
    type Item = R<Group<'a>>;

    fn next(&mut self) -> Option<R<Group<'a>>> {
        let begin = match self.next.take().or_else(|| self.requests.next().map(Self::beginning))? {
            Ok(begin) => begin,
            Err(e) => return Some(Err(e)),
        };
        let mut rest = Vec::new();
        let near = |r: &R<Request>| {
            r.as_ref().is_ok_and(|r| Self::is_near(self.presentation, &self.min_dur, &begin.request, r))
        };
        while rest.len() < GROUP {
            let Some(Ok(request)) = self.requests.next_if(near) else { break };
            rest.push(request);
        }
        // The last one that is near begins the next group.
        self.next = rest.pop().map(Ok).or_else(|| self.requests.next()).map(Self::beginning);
        let next = self.next.as_ref().and_then(|next| next.as_ref().ok()).cloned();
        Some(Ok(Group { begin, rest, next }))
    }
}

// ---------- black pixels and pictures (§5.1) ----------

/// The luma threshold T (§5.1).
fn luma_threshold(p: &Dec, full_range: bool, depth: u32) -> u32 {
    if full_range {
        (p.num() * ((1 << depth) - 1) / p.pow()) as u32
    } else {
        (16 << (depth - 8)) + (p.num() * (219 << (depth - 8)) / p.pow()) as u32
    }
}

/// The smallest number of black pixels for which a picture is black: ceil(r * W * H).
fn min_black_pixels(r: &Dec, pixels: u128) -> u128 {
    let v = r.num() * pixels;
    v / r.pow() + if v % r.pow() != 0 { 1 } else { 0 }
}

/// B / (W * H) >= r, evaluated exactly.
fn is_black_picture(black_pixels: u64, r: &Dec, pixels: u128) -> bool {
    (black_pixels as u128) * r.pow() >= r.num() * pixels
}

/// How often `is_counted` holds in the display region.
fn count<T: Copy + Into<u32>>(luma: &Luma, data: &[T], is_counted: impl Fn(u32) -> bool) -> u64 {
    let (width, rows) = (luma.width as usize, data.chunks(luma.stride).take(luma.height as usize));
    // In parts whose count fits in a byte, which a processor adds up quickly.
    let part = |part: &[T]| part.iter().fold(0u8, |n, &v| n.wrapping_add(is_counted(v.into()) as u8)) as u64;
    rows.flat_map(|row| row[..width].chunks(255)).map(part).sum()
}

/// First count: the pixels whose luma value is T or less.
fn count_black(luma: &Luma, t: u32) -> u64 {
    match luma.samples {
        Samples::Eight(data) => count(luma, data, |v| v <= t),
        Samples::More(data, _) => count(luma, data, |v| v <= t),
    }
}

/// Second count: all pixels without the brighter ones.
fn count_others(luma: &Luma, t: u32) -> u64 {
    let brighter = match luma.samples {
        Samples::Eight(data) => count(luma, data, |v| v > t),
        Samples::More(data, _) => count(luma, data, |v| v > t),
    };
    luma.width as u64 * luma.height as u64 - brighter
}

// ---------- worker threads (§4.3) ----------

/// Runs `job` for each of `inputs` on the calling thread and on those that are
/// free among `helpers`, and returns the results in the order of the inputs. When
/// there are no more inputs, the jobs that still run can use the other threads.
///
/// When `ends(&result)` holds for a result, no further job begins. Those of the
/// inputs in front of it have begun before, and run to their end. A helper
/// thread that cannot be started is not an error: the others do its work.
fn run_side_by_side<I, T, J, E>(inputs: impl Iterator<Item = I> + Send, helpers: &Helpers, job: J, ends: E) -> Vec<T>
where
    I: Send,
    T: Send,
    J: Fn(I) -> T + Sync,
    E: Fn(&T) -> bool + Sync,
{
    let inputs = Mutex::new(inputs.enumerate());
    let ended = AtomicBool::new(false);
    let run = || -> Vec<(usize, T)> {
        let mut done = Vec::new();
        while !ended.load(Ordering::Relaxed) {
            // The lock fails if another thread has panicked.
            let next = inputs.lock().ok().and_then(|mut inputs| inputs.next());
            let Some((number, input)) = next else { break };
            let result = job(input);
            if ends(&result) {
                ended.store(true, Ordering::Relaxed);
            }
            done.push((number, result));
        }
        done
    };

    let mut results = std::thread::scope(|scope| {
        // No more than are free now: one that finds no input ends at once.
        let threads: Vec<_> = (0..helpers.free()).map_while(|_| helpers.start(scope, &run)).collect();
        let mut results = run();
        helpers.while_waiting(|| {
            for thread in threads {
                results.extend(thread.join().unwrap_or_else(|payload| std::panic::resume_unwind(payload)));
            }
        });
        results
    });
    results.sort_unstable_by_key(|r| r.0);
    results.into_iter().map(|r| r.1).collect()
}

/// (width, height, full_range) of a decoded picture.
type Format = (u32, u32, bool, u32);

/// What a decoded picture shows: its format, and, if it was examined, its black
/// pixels, counted twice (§7).
#[derive(Clone, Copy)]
struct Seen {
    format: Format,
    counts: Option<(u64, u64)>,
}

/// Notes the format of the first picture, and refuses another one behind it.
fn same_format(first: &mut Option<Format>, this: Format) -> R<()> {
    match *first.get_or_insert(this) == this {
        true => Ok(()),
        false => Err(unsupported("unsupported_format", "picture size or range changes within the track")),
    }
}

/// What the pictures of a track are examined with.
struct Examiner<'a> {
    movie: &'a Movie,
    timescale: u32,
    config: &'a Config,
    units: Units,
    presentation: &'a Presentation<'a>,
    params: Params,
    helpers: &'a Helpers,
}

/// What processing a group gave.
struct Outcome {
    /// The format of its first picture. The caller compares it with that of the
    /// first picture of the track.
    format: Option<Format>,
    /// The examined samples with their counts, or the first error.
    result: R<Vec<(usize, (u64, u64))>>,
}

impl<'a> Examiner<'a> {
    fn decoder(&self) -> R<LumaSequence<'a>> {
        LumaSequence::new(self.config, self.timescale)
    }

    /// Decodes a picture, and counts its black pixels if it is to be examined.
    fn see(&self, picture: LumaTask, is_examined: bool) -> R<Seen> {
        picture.look(is_examined, self.helpers, |luma| {
            let (w, h) = (luma.width as usize, luma.height as usize);
            // The last row may end behind its last pixel.
            let need = h.checked_sub(1).and_then(|rows| luma.stride.checked_mul(rows)?.checked_add(w));
            if w == 0 || luma.stride < w || need.is_none_or(|need| luma.samples.len() < need) {
                return Err(mismatch("backend returned a luma plane smaller than the picture"));
            }
            let threshold = luma_threshold(&self.params.pixel, luma.full_range, luma.samples.depth());
            let counts = is_examined.then(|| (count_black(luma, threshold), count_others(luma, threshold)));
            Ok(Seen { format: (luma.width, luma.height, luma.full_range, luma.samples.depth()), counts })
        })?
    }

    /// Decodes the first picture of a request, and examines it if the movie
    /// shows it. There is none if neither the movie nor the stream shows it.
    fn start(&self, request: &Request) -> R<(Option<Seen>, LumaSequence<'a>)> {
        let first = request.samples.clone().next().ok_or_else(|| mismatch("a request without a sample"))?;
        let mut decoder = self.decoder()?;
        let picture = decoder.prepare(&picture::access_unit(self.movie, &first)?, true, false)?;
        let is_shown = self.presentation.shown[request.first];
        if picture.is_missing() && !is_shown {
            return Ok((None, decoder));
        }
        Ok((Some(self.see(picture, is_shown)?), decoder))
    }

    /// The first picture of a group, and the decoder behind it for the one who
    /// asks for it first with `take`.
    fn begin(&self, beginning: &Beginning<'a>, take: bool) -> R<(Option<Seen>, Option<LumaSequence<'a>>)> {
        // The value is complete or missing, also if another thread has panicked.
        let mut begun = beginning.begun.lock().unwrap_or_else(PoisonError::into_inner);
        let start = || self.start(&beginning.request).map(|(first, d)| Begun { first, decoder: Some(d) });
        match begun.get_or_insert_with(start) {
            Ok(begun) => Ok((begun.first, if take { begun.decoder.take() } else { None })),
            Err(e) => Err(e.clone()),
        }
    }

    /// Examines the pictures of a group on which the report can depend (§4.4).
    fn examine(&self, group: &Group<'a>) -> Outcome {
        let mut look = Look { examiner: self, format: None, examined: Vec::new(), others: BTreeSet::new() };
        let result = look.group(group);
        Outcome { format: look.format, result: result.map(|()| look.examined) }
    }
}

/// What is known while a group is processed. It depends on the file and the
/// parameters alone, and not on what other threads have found (§2.5).
struct Look<'a, 'b> {
    examiner: &'b Examiner<'a>,
    format: Option<Format>,
    /// The examined samples of the group with their counts.
    examined: Vec<(usize, (u64, u64))>,
    /// The positions of pictures that are not black.
    others: BTreeSet<usize>,
}

impl<'a> Look<'a, '_> {
    /// Takes over what a decoded picture shows.
    fn note(&mut self, sample: usize, seen: Seen) -> R<()> {
        same_format(&mut self.format, seen.format)?;
        let pixels = seen.format.0 as u128 * seen.format.1 as u128;
        if seen.counts.is_some_and(|counts| !is_black_picture(counts.0, &self.examiner.params.ratio, pixels)) {
            self.others.extend(self.examiner.presentation.list.iter().flat_map(|list| list.positions(sample)));
        }
        Ok(())
    }

    /// The same for a picture of the group.
    fn record(&mut self, sample: usize, seen: Seen) -> R<()> {
        self.note(sample, seen)?;
        self.examined.extend(seen.counts.map(|counts| (sample, counts)));
        Ok(())
    }

    /// Whether a segment could contain the picture of a sample that has not been
    /// examined. Each group examines at least one, which says what its pictures are like.
    fn is_open(&self, sample: usize) -> bool {
        let Examiner { presentation, params, .. } = self.examiner;
        let is_settled = |list: &List| {
            let mut positions = list.positions(sample);
            positions.all(|p| list.is_settled(p, &self.others, &params.min_dur, presentation.timescale))
        };
        presentation.shown[sample] && (self.format.is_none() || !presentation.list.as_ref().is_some_and(is_settled))
    }

    fn last_open(&self, samples: Range<usize>) -> Option<usize> {
        samples.rev().find(|&sample| self.is_open(sample))
    }

    fn group(&mut self, group: &Group<'a>) -> R<()> {
        let requests: Vec<&Request> = std::iter::once(&group.begin.request).chain(&group.rest).collect();
        let (first, mut decoder) = self.examiner.begin(&group.begin, true)?;
        first.map_or(Ok(()), |first| self.record(requests[0].first, first))?;
        let last = requests[requests.len() - 1];
        if self.last_open(requests[0].first + 1..last.first + last.count).is_none() {
            return Ok(());
        }
        if let Some(next) = group.next.as_ref().filter(|next| self.is_open(next.request.first)) {
            // An error is reported by the group to which the picture belongs.
            let first = self.examiner.begin(next, false).map(|(first, _)| first);
            if let Some(first) = first.ok().flatten().filter(|first| self.format == Some(first.format)) {
                self.note(next.request.first, first)?;
            }
        }
        for (number, request) in requests.iter().enumerate() {
            let this = decoder.take();
            let samples = request.first + this.is_some() as usize..request.first + request.count;
            if self.last_open(samples.clone()).is_none() {
                continue;
            }
            // The first picture of the next request can settle this one. An
            // error in it comes behind those of this request.
            let mut ahead = Ok(());
            if let Some(next) = requests.get(number + 1).filter(|next| self.is_open(next.first)) {
                let begun = self.examiner.start(next);
                ahead = begun.and_then(|(first, behind)| {
                    decoder = Some(behind);
                    first.map_or(Ok(()), |first| self.record(next.first, first))
                });
            }
            self.request(request, samples, this)?;
            ahead?;
        }
        Ok(())
    }

    /// Goes through the samples of a request, up to the last one that is open.
    /// With a decoder, the first picture of the request has been decoded by it.
    ///
    /// Other threads decode pictures ahead of this one if they are free. Their
    /// results count in the order of the samples, and only if the samples are
    /// still to be decoded after the results in front of them.
    fn request(&mut self, request: &Request, samples: Range<usize>, decoder: Option<LumaSequence<'a>>) -> R<()> {
        let examiner = self.examiner;
        let mut decoder = decoder.map_or_else(|| examiner.decoder(), Ok)?;
        let last = self.last_open(samples.clone());
        let progress = RwLock::new(Progress { look: self, last });
        let read = || progress.read().unwrap_or_else(PoisonError::into_inner);

        let job = |Ahead { sample, is_needed, picture }: Ahead| {
            let is_open = read().is_open(sample)?;
            let refusal = picture.as_ref().ok().and_then(|picture| picture.refusal());
            // Where a picture is missing, no other one needs it.
            let is_needed = is_needed && !picture.as_ref().is_ok_and(|picture| picture.is_missing());
            let is_examined = is_open && refusal.is_none();
            let seen = (is_examined || is_needed).then(|| picture.and_then(|picture| examiner.see(picture, is_examined)));
            (is_open || is_needed).then_some((sample, is_needed, refusal, seen))
        };
        let sink = |ahead: Option<(usize, bool, Option<PErr>, Option<R<Seen>>)>| {
            let Some((sample, is_needed, refusal, seen)) = ahead else { return Ok(()) };
            let mut progress = progress.write().unwrap_or_else(PoisonError::into_inner);
            let Some(is_open) = progress.is_open(sample) else { return Ok(()) };
            // Whether it is still to be examined must not depend on how far the threads are.
            if let Some(refusal) = refusal.filter(|_| is_open) {
                return Err(refusal);
            }
            if let Some(seen) = seen.filter(|_| is_open || is_needed) {
                let Seen { format, counts } = seen?;
                progress.look.record(sample, Seen { format, counts: counts.filter(|_| is_open) })?;
            }
            progress.go_on_behind(sample);
            Ok(())
        };
        parallel::in_order(examiner.helpers, job, sink, |push, is_shared| {
            for (sample, place) in (request.first..).zip(request.samples.clone()).skip(samples.start - request.first) {
                let Some(is_open) = read().is_open(sample) else { break };
                // What no other picture refers to can be left out (backend
                // contract §7.7), but not what cannot be read.
                let content = picture::content(examiner.movie, &place, examiner.units);
                let is_needed = sample == request.first || content.map_or(true, |content| content.is_needed);
                if !is_open && !is_needed {
                    continue;
                }
                let unit = picture::access_unit(examiner.movie, &place);
                let picture = unit.and_then(|unit| decoder.prepare(&unit, is_needed, is_shared()));
                if !is_open && picture.as_ref().is_ok_and(|picture| picture.is_missing()) {
                    continue;
                }
                // Nothing can be decoded behind a picture that others need.
                let is_last = is_needed && picture.is_err();
                push(Ahead { sample, is_needed, picture }, 0)?;
                if is_last {
                    break;
                }
            }
            Ok(())
        })
    }
}

/// A picture that is decoded before it is certain that it has to be.
struct Ahead {
    sample: usize,
    /// Whether other pictures refer to it.
    is_needed: bool,
    picture: R<LumaTask>,
}

/// How far the pictures of a request have been taken into account.
struct Progress<'a, 'b, 'c> {
    look: &'c mut Look<'a, 'b>,
    /// The last sample that is open.
    last: Option<usize>,
}

impl Progress<'_, '_, '_> {
    /// Whether a sample is open. None if neither this one nor any behind it is.
    fn is_open(&self, sample: usize) -> Option<bool> {
        self.last.is_some_and(|last| sample <= last).then(|| self.look.is_open(sample))
    }

    /// Notes that everything up to a sample has been taken into account.
    fn go_on_behind(&mut self, sample: usize) {
        self.last = self.last.and_then(|last| self.look.last_open(sample + 1..last + 1));
    }
}

// ---------- segments (§5.3) ----------

/// A picture in presentation order.
struct Position {
    /// Whether it was examined and is black.
    is_black: bool,
    /// Its black pixels.
    count: u64,
    start: i128,
    end: i128,
}

impl Position {
    /// Whether `next`, the picture behind this one, belongs to the same run.
    fn goes_on_with(&self, next: &Position) -> bool {
        self.is_black && next.is_black && self.end == next.start
    }
}

/// Whether a time of `ticks` lasts for D seconds or longer (§5.3).
fn lasts(ticks: i128, d: &Dec, timescale: i128) -> bool {
    // Seconds, and fractions of a second in units of 1 / (timescale * 10^k).
    (ticks / timescale, ticks % timescale * d.pow() as i128) >= (d.a as i128, d.b as i128 * timescale)
}

/// First scan (§5.3 as written): goes through the pictures and keeps the run of
/// black ones that has not ended yet. A run is a segment if it lasts for D
/// seconds or longer.
fn scan_runs(pictures: impl Iterator<Item = Position>, d: &Dec, timescale: i128) -> Vec<Segment> {
    let is_long = |run: &Segment| lasts(run.end_tick - run.start_tick, d, timescale);
    let mut segments = Vec::new();
    let mut run: Option<Segment> = None;
    for (j, p) in pictures.enumerate() {
        match &mut run {
            Some(run) if p.is_black && p.start == run.end_tick => {
                *run = Segment { end: j + 1, end_tick: p.end, min_black: run.min_black.min(p.count), ..*run };
            }
            _ => {
                let next = Segment { start: j, end: j + 1, start_tick: p.start, end_tick: p.end, min_black: p.count };
                segments.extend(std::mem::replace(&mut run, p.is_black.then_some(next)).filter(is_long));
            }
        }
    }
    segments.extend(run.filter(is_long));
    segments
}

/// Second scan: finds the beginning and the end of each run on its own, by
/// comparing each black picture with the one in front of it and the one behind
/// it, and compares the length with the smallest number of ticks that is not
/// shorter than D seconds. Returns the positions of the segments.
fn rescan_runs(pictures: impl Iterator<Item = Position>, d: &Dec, timescale: i128) -> Vec<(usize, usize)> {
    let least = (d.a as i128 * timescale) as u128 + (d.b * timescale as u128).div_ceil(d.pow());
    let mut segments = Vec::new();
    let mut pictures = pictures.enumerate().peekable();
    let (mut before, mut begin): (Option<Position>, _) = (None, (0, 0));
    while let Some((j, p)) = pictures.next() {
        if p.is_black && !before.is_some_and(|before| before.goes_on_with(&p)) {
            begin = (j, p.start);
        }
        let goes_on = pictures.peek().is_some_and(|(_, next)| p.goes_on_with(next));
        if p.is_black && !goes_on && (p.end - begin.1) as u128 >= least {
            segments.push((begin.0, j + 1));
        }
        before = Some(p);
    }
    segments
}

/// The conditions of the `segments_consistency` check (§7).
fn segments_consistent(segments: &[Segment], pictures: impl Iterator<Item = Position>, black_frames: u64) -> bool {
    if segments.iter().any(|s| s.start >= s.end) || segments.windows(2).any(|s| s[0].end > s[1].start) {
        return false;
    }
    let mut rest = segments.iter().enumerate().peekable();
    // The picture in front, and the segment it belongs to.
    let mut before: Option<(Position, Option<usize>)> = None;
    let mut inside = 0;
    for (j, p) in pictures.enumerate() {
        while rest.next_if(|(_, s)| s.end <= j).is_some() {}
        let segment = rest.peek().filter(|(_, s)| s.start <= j).map(|s| s.0);
        // Pictures are in the same segment if they belong to the same run, and
        // in no other case.
        let is_right = match &before {
            Some((before, other)) if before.goes_on_with(&p) => *other == segment,
            Some((_, other)) => segment.is_none() || *other != segment,
            None => true,
        };
        if !is_right || segment.is_some() && !p.is_black {
            return false;
        }
        inside += segment.is_some() as u64;
        before = Some((p, segment));
    }
    let length: u64 = segments.iter().map(|s| (s.end - s.start) as u64).sum();
    // They are not equal either if a segment goes on behind the last picture.
    inside == length && length == black_frames
}

// ---------- report (§6) ----------

/// One verification item of §7.
#[derive(Clone, Debug, PartialEq)]
pub struct Check { pub name: &'static str, pub expected: String, pub actual: String, pub ok: bool }

/// A black segment (§5.3): the pictures start to end - 1 in presentation order.
/// `min_black` is the smallest number of black pixels among them (§5.4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment { pub start: usize, pub end: usize, pub start_tick: i128, pub end_tick: i128, pub min_black: u64 }

/// What was measured. It exists only if every check of §7 holds. Ticks are in
/// units of 1/timescale seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub params: Params,
    pub track_index: usize,
    pub codec_name: &'static str,
    pub backend_id: String,
    pub width: u32,
    pub height: u32,
    pub full_range: bool,
    pub timescale: i128,
    pub frames: usize,
    /// How many pictures were examined, each counted once (§4.4).
    pub examined: usize,
    /// For how long the movie shows the track.
    pub shown_ticks: i128,
    pub luma_threshold: u32,
    pub min_black_pixels: u128,
    pub segments: Vec<Segment>,
    pub checks: Vec<Check>,
    /// What the file contains and was not measured.
    pub left_out: Vec<String>,
}

impl Report {
    fn pixels(&self) -> i128 { self.width as i128 * self.height as i128 }
    pub fn range(&self) -> &'static str { if self.full_range { "full" } else { "limited" } }
    pub fn secs(&self, ticks: i128) -> String { fixed6(ticks, self.timescale) }
    pub fn black_frames(&self) -> u64 { self.segments.iter().map(|s| (s.end - s.start) as u64).sum() }
    pub fn black_ticks(&self) -> i128 { self.segments.iter().map(|s| s.end_tick - s.start_tick).sum() }
    /// 0 if the movie shows nothing but a picture without a duration.
    pub fn black_ratio(&self) -> String { fixed6(self.black_ticks(), self.shown_ticks.max(1)) }
    /// The values of one segment, in the column order of §6.
    pub fn segment_values(&self, s: &Segment) -> [String; 9] {
        [
            s.start.to_string(),
            s.end.to_string(),
            (s.end - s.start).to_string(),
            s.start_tick.to_string(),
            s.end_tick.to_string(),
            self.secs(s.start_tick),
            self.secs(s.end_tick),
            self.secs(s.end_tick - s.start_tick),
            fixed6(s.min_black as i128, self.pixels()),
        ]
    }
}

/// How many of the samples that the movie shows were not examined although the
/// report depends on them (§7). `is_black` states what is known of a sample. A
/// run of pictures that are black or unknown must not be long enough for a
/// segment if one of them is unknown.
fn missing_samples<I: Iterator<Item = Shown>>(
    pictures: impl Fn() -> I,
    is_black: impl Fn(usize) -> Option<bool>,
    d: &Dec,
    timescale: i128,
) -> usize {
    let possible = pictures().map(|Shown { sample, start, end }| {
        Position { is_black: is_black(sample).unwrap_or(true), count: 0, start, end }
    });
    let runs = rescan_runs(possible, d, timescale);
    let mut ahead = runs.iter().peekable();
    let mut missing = BTreeSet::new();
    for (position, Shown { sample, .. }) in pictures().enumerate() {
        ahead.next_if(|(_, end)| *end <= position);
        if ahead.peek().is_some_and(|(start, _)| *start <= position) && is_black(sample).is_none() {
            missing.insert(sample);
        }
    }
    missing.len()
}

// ---------- detection on a file (§2.4) ----------

/// Finds the black segments of a video track: step 2 and steps 4 to 9 of §2.4,
/// on an MP4/MOV file.
pub fn detect(input: Input, params: &Params) -> R<Report> {
    detect_with_workers(input, params, parallel::processors())
}

/// [`detect`] with an explicit number of worker threads (§4.3). The report
/// and the error returned do not depend on `workers` (§2.5).
fn detect_with_workers(input: Input, params: &Params, workers: usize) -> R<Report> {
    params.validate()?;
    let (movie, track_index) = picture::open(input, params.track)?;
    let track = &movie.tracks[track_index];
    let presentation = Presentation::new(&movie, track_index)?;
    if track.samples.entries().runs().len() > 1 {
        return Err(unsupported("unsupported_format", "the samples of the track use more than one sample entry"));
    }
    let config = picture::configuration(&movie, track, 0)?;
    let units = Units::of(&config)?;

    // The groups of requests are processed side by side (§4.3).
    let helpers = Helpers::new(workers.saturating_sub(1));
    let shown = &presentation.shown;
    let end = shown.iter().rposition(|&is_shown| is_shown).map_or(0, |last| last + 1);
    let requests = Requests {
        movie: &movie,
        units,
        shown,
        samples: track.samples.range(0..end),
        next: 0,
        begun: None,
    };
    let groups =
        Groups { presentation: &presentation, min_dur: params.min_dur, requests: requests.peekable(), next: None };
    let examiner = Examiner {
        movie: &movie,
        timescale: track.timescale,
        config: &config,
        units,
        presentation: &presentation,
        params: *params,
        helpers: &helpers,
    };
    let outcomes = run_side_by_side(
        groups,
        &helpers,
        |group| match group {
            Ok(group) => examiner.examine(&group),
            Err(e) => Outcome { format: None, result: Err(e) },
        },
        |outcome| outcome.result.is_err(),
    );

    // The outcomes are taken in decoding order, so that the first error is the
    // one that a serial run would meet.
    let mut format = None;
    // By sample: the first count, if the picture was examined.
    let mut black_pixels: Vec<Option<u32>> = vec![None; shown.len()];
    let (mut examined, mut totals, mut counts_agree) = (0, (0, 0), true);
    for Outcome { format: this, result } in outcomes {
        if let Some(this) = this {
            same_format(&mut format, this)?;
        }
        for (sample, (first, second)) in result? {
            let count = u32::try_from(first).map_err(|_| mismatch("a picture with more than 2^32 pixels"))?;
            black_pixels[sample] = Some(count);
            examined += 1;
            totals = (totals.0 + first, totals.1 + second);
            counts_agree &= first == second;
        }
    }
    let (width, height, full_range, depth) = format.ok_or_else(|| mismatch("no picture was decoded"))?;
    let pixels = width as u128 * height as u128;

    // Detection (§5): black pictures in presentation order, then segments.
    let count = |sample: usize| black_pixels[sample].map(u64::from);
    let is_black = |sample| count(sample).map(|count| is_black_picture(count, &params.ratio, pixels));
    let pictures = || {
        presentation.pictures().map(|Shown { sample, start, end }| Position {
            is_black: is_black(sample).unwrap_or(false),
            count: count(sample).unwrap_or(0),
            start,
            end,
        })
    };
    let timescale = presentation.timescale;
    let mut report = Report {
        params: *params,
        track_index,
        codec_name: config.codec_name(),
        backend_id: config.backend_id().to_string(),
        width,
        height,
        full_range,
        timescale,
        frames: presentation.count,
        examined,
        shown_ticks: pictures().map(|p| p.end - p.start).sum(),
        luma_threshold: luma_threshold(&params.pixel, full_range, depth),
        min_black_pixels: min_black_pixels(&params.ratio, pixels),
        segments: scan_runs(pictures(), &params.min_dur, timescale),
        checks: Vec::new(),
        left_out: movie.foreign.as_ref().map_or_else(Vec::new, |foreign| foreign.lost()),
    };

    // Verification (§7).
    let expected = shown.iter().filter(|&&is_shown| is_shown).count();
    let accounted = expected - missing_samples(|| presentation.pictures(), is_black, &params.min_dur, timescale);
    let rerun = rescan_runs(pictures(), &params.min_dur, timescale);
    let consistent = segments_consistent(&report.segments, pictures(), report.black_frames());
    report.checks = vec![
        Check { name: "frame_count", expected: expected.to_string(), actual: accounted.to_string(), ok: accounted == expected },
        Check { name: "black_recount", expected: totals.0.to_string(), actual: totals.1.to_string(), ok: counts_agree },
        Check {
            name: "segments_rescan",
            expected: report.segments.len().to_string(),
            actual: rerun.len().to_string(),
            ok: report.segments.iter().map(|s| (s.start, s.end)).eq(rerun),
        },
        Check {
            name: "segments_consistency",
            expected: "consistent".to_string(),
            actual: if consistent { "consistent" } else { "inconsistent" }.to_string(),
            ok: consistent,
        },
    ];
    match report.checks.iter().find(|c| !c.ok) {
        Some(failed) => Err(mismatch(&format!("{} check failed", failed.name))),
        None => Ok(report),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decimal::parse_dec;
    use crate::test_files::*;

    // ---------- a small H.264 writer for the fixtures ----------
    //
    // The pictures are built by hand so that every luma value is known:
    // IDR pictures whose macroblocks are all I_PCM (the samples are stored
    // raw), and P pictures whose macroblocks are all skipped (the picture
    // repeats the previous one). Nothing here comes from an encoder.

    struct Bits { bytes: Vec<u8>, cur: u8, n: u8 }

    impl Bits {
        fn new() -> Bits { Bits { bytes: Vec::new(), cur: 0, n: 0 } }
        fn bit(&mut self, b: u32) {
            self.cur = (self.cur << 1) | (b as u8 & 1);
            self.n += 1;
            if self.n == 8 {
                self.bytes.push(self.cur);
                self.cur = 0;
                self.n = 0;
            }
        }
        fn u(&mut self, n: u32, v: u32) {
            for i in (0..n).rev() { self.bit((v >> i) & 1); }
        }
        fn ue(&mut self, v: u32) {
            let x = v + 1;
            let len = 32 - x.leading_zeros();
            self.u(len - 1, 0);
            self.u(len, x);
        }
        fn se(&mut self, v: i32) {
            self.ue(if v > 0 { (2 * v - 1) as u32 } else { (-2 * v) as u32 });
        }
        fn align_zero(&mut self) {
            while self.n != 0 { self.bit(0); }
        }
        fn raw(&mut self, b: &[u8]) {
            assert_eq!(self.n, 0);
            self.bytes.extend_from_slice(b);
        }
        /// Appends the RBSP trailing bits and returns the bytes.
        fn rbsp(mut self) -> Vec<u8> {
            self.bit(1);
            self.align_zero();
            self.bytes
        }
    }

    /// A NAL unit: the header byte, then the RBSP with emulation prevention.
    fn nal(ref_idc: u8, typ: u8, rbsp: Vec<u8>) -> Vec<u8> {
        let mut out = vec![(ref_idc << 5) | typ];
        let mut zeros = 0;
        for b in rbsp {
            if zeros >= 2 && b <= 3 {
                out.push(3);
                zeros = 0;
            }
            out.push(b);
            zeros = if b == 0 { zeros + 1 } else { 0 };
        }
        out
    }

    /// Main profile, frame_num of 4 bits, picture order count type 2, one
    /// reference frame. `crop` is (right, bottom) in units of 2 luma samples.
    fn sps(mbw: u32, mbh: u32, full_range: bool, crop: Option<(u32, u32)>) -> Vec<u8> {
        let mut b = Bits::new();
        b.u(8, 77);
        b.u(8, 0x40);
        b.u(8, 21);
        b.ue(0); // seq_parameter_set_id
        b.ue(0); // log2_max_frame_num_minus4
        b.ue(2); // pic_order_cnt_type
        b.ue(1); // max_num_ref_frames
        b.u(1, 0); // gaps_in_frame_num_value_allowed_flag
        b.ue(mbw - 1);
        b.ue(mbh - 1);
        b.u(1, 1); // frame_mbs_only_flag
        b.u(1, 1); // direct_8x8_inference_flag
        match crop {
            Some((right, bottom)) => {
                b.u(1, 1);
                b.ue(0);
                b.ue(right);
                b.ue(0);
                b.ue(bottom);
            }
            None => b.u(1, 0),
        }
        b.u(1, 1); // vui_parameters_present_flag
        b.u(1, 0); // aspect_ratio_info_present_flag
        b.u(1, 0); // overscan_info_present_flag
        if full_range {
            b.u(1, 1); // video_signal_type_present_flag
            b.u(3, 5); // video_format
            b.u(1, 1); // video_full_range_flag
            b.u(1, 0); // colour_description_present_flag
        } else {
            b.u(1, 0);
        }
        b.u(1, 0); // chroma_loc_info_present_flag
        b.u(1, 0); // timing_info_present_flag
        b.u(1, 0); // nal_hrd_parameters_present_flag
        b.u(1, 0); // vcl_hrd_parameters_present_flag
        b.u(1, 0); // pic_struct_present_flag
        b.u(1, 1); // bitstream_restriction_flag
        b.u(1, 1); // motion_vectors_over_pic_boundaries_flag
        b.ue(0);
        b.ue(0);
        b.ue(16);
        b.ue(16);
        b.ue(0); // max_num_reorder_frames
        b.ue(2); // max_dec_frame_buffering
        nal(3, 7, b.rbsp())
    }

    /// CAVLC, one slice group, deblocking filter control present.
    fn pps() -> Vec<u8> {
        let mut b = Bits::new();
        b.ue(0); // pic_parameter_set_id
        b.ue(0); // seq_parameter_set_id
        b.u(1, 0); // entropy_coding_mode_flag
        b.u(1, 0); // bottom_field_pic_order_in_frame_present_flag
        b.ue(0); // num_slice_groups_minus1
        b.ue(0); // num_ref_idx_l0_default_active_minus1
        b.ue(0); // num_ref_idx_l1_default_active_minus1
        b.u(1, 0); // weighted_pred_flag
        b.u(2, 0); // weighted_bipred_idc
        b.se(0); // pic_init_qp_minus26
        b.se(0); // pic_init_qs_minus26
        b.se(0); // chroma_qp_index_offset
        b.u(1, 1); // deblocking_filter_control_present_flag
        b.u(1, 0); // constrained_intra_pred_flag
        b.u(1, 0); // redundant_pic_cnt_present_flag
        nal(3, 8, b.rbsp())
    }

    /// A sample holding one NAL unit behind a 4-byte length.
    fn sample(nal_unit: Vec<u8>) -> Vec<u8> {
        let mut s = (nal_unit.len() as u32).to_be_bytes().to_vec();
        s.extend_from_slice(&nal_unit);
        s
    }

    /// An IDR picture of I_PCM macroblocks. `luma` is the coded picture in
    /// row-major order, (16 * mbw) by (16 * mbh). Chroma is 128.
    fn idr(mbw: usize, mbh: usize, idr_pic_id: u32, luma: &[u8]) -> Vec<u8> {
        assert_eq!(luma.len(), 256 * mbw * mbh);
        let mut b = Bits::new();
        b.ue(0); // first_mb_in_slice
        b.ue(7); // slice_type: I
        b.ue(0); // pic_parameter_set_id
        b.u(4, 0); // frame_num
        b.ue(idr_pic_id);
        b.u(1, 0); // no_output_of_prior_pics_flag
        b.u(1, 0); // long_term_reference_flag
        b.se(0); // slice_qp_delta
        b.ue(1); // disable_deblocking_filter_idc
        for mby in 0..mbh {
            for mbx in 0..mbw {
                b.ue(25); // mb_type: I_PCM
                b.align_zero();
                for y in 0..16 {
                    let row = (mby * 16 + y) * mbw * 16 + mbx * 16;
                    b.raw(&luma[row..row + 16]);
                }
                b.raw(&[128u8; 128]);
            }
        }
        sample(nal(3, 5, b.rbsp()))
    }

    /// A P picture in which every macroblock is skipped.
    fn p_skip(mbw: usize, mbh: usize, frame_num: u32) -> Vec<u8> {
        p_skip_of(mbw, mbh, frame_num, 2)
    }

    /// The same with this nal_ref_idc. With 0, no other picture refers to it.
    fn p_skip_of(mbw: usize, mbh: usize, frame_num: u32, ref_idc: u8) -> Vec<u8> {
        let mut b = Bits::new();
        b.ue(0); // first_mb_in_slice
        b.ue(5); // slice_type: P
        b.ue(0); // pic_parameter_set_id
        b.u(4, frame_num % 16);
        b.u(1, 0); // num_ref_idx_active_override_flag
        b.u(1, 0); // ref_pic_list_modification_flag_l0
        if ref_idc > 0 {
            b.u(1, 0); // adaptive_ref_pic_marking_mode_flag
        }
        b.se(0); // slice_qp_delta
        b.ue(1); // disable_deblocking_filter_idc
        b.ue((mbw * mbh) as u32); // mb_skip_run
        sample(nal(ref_idc, 1, b.rbsp()))
    }

    /// A P picture of 16x16 samples in one colour, none of them predicted.
    fn p_flat(v: u8, frame_num: u32, ref_idc: u8) -> Vec<u8> {
        let mut b = Bits::new();
        b.ue(0); // first_mb_in_slice
        b.ue(5); // slice_type: P
        b.ue(0); // pic_parameter_set_id
        b.u(4, frame_num % 16);
        b.u(1, 0); // num_ref_idx_active_override_flag
        b.u(1, 0); // ref_pic_list_modification_flag_l0
        if ref_idc > 0 {
            b.u(1, 0); // adaptive_ref_pic_marking_mode_flag
        }
        b.se(0); // slice_qp_delta
        b.ue(1); // disable_deblocking_filter_idc
        b.ue(0); // mb_skip_run
        b.ue(5 + 25); // mb_type: I_PCM
        b.align_zero();
        b.raw(&[v; 256]);
        b.raw(&[128; 128]);
        sample(nal(ref_idc, 1, b.rbsp()))
    }

    // ---------- helpers ----------

    const BLACK: u8 = 16;
    const BRIGHT: u8 = 200;

    fn flat(v: u8) -> Vec<u8> { vec![v; 256] }

    /// A 16x16 picture whose first `dark` samples in row-major order hold
    /// `low` and the rest `high`.
    fn split(dark: usize, low: u8, high: u8) -> Vec<u8> {
        let mut v = vec![high; 256];
        for p in v.iter_mut().take(dark) { *p = low; }
        v
    }

    /// 16x16 pictures: each element of `runs` is a luma value and a number of
    /// pictures, coded as one IDR picture followed by skipped P pictures.
    fn clip_of_runs(runs: &[(u8, usize)]) -> TestTrack {
        let mut samples = Vec::new();
        for (r, &(v, count)) in runs.iter().enumerate() {
            samples.push(idr(1, 1, (r % 4) as u32, &flat(v)));
            for k in 1..count { samples.push(p_skip(1, 1, k as u32)); }
        }
        clip(sps(1, 1, false, None), samples)
    }

    /// A track with these samples at 10 pictures per second and in a timescale
    /// of 10. Its sync flags are not right, since all of them are set.
    fn clip(sps: Vec<u8>, units: Vec<Vec<u8>>) -> TestTrack {
        let stated = |unit: &Vec<u8>| Stated { size: unit.len() as u32, duration: 1, shift: 0, sync: true };
        let samples = units.iter().map(stated).collect();
        TestTrack { entries: vec![avc1(&sps, &pps())], timescale: 10, samples, edits: Vec::new(), units, ..video(0) }
    }

    /// A part of an edit list: how long it lasts and where it begins in the
    /// media (-1: nowhere), both in tenths of a second.
    fn edit(length: u32, media: i32) -> (u32, i32, u32) {
        (length * 4800, media, NORMAL)
    }

    /// `clip` with other samples: a change for each number.
    fn with_samples(clip: &TestTrack, change: impl Fn(usize, &mut Stated)) -> TestTrack {
        let mut clip = clip.clone();
        clip.samples.iter_mut().enumerate().for_each(|(i, s)| change(i, s));
        clip
    }

    /// The default parameters, with the named ones replaced.
    fn params_of(changes: &[(&str, &str)]) -> Params {
        let mut p = Params::default();
        for &(name, value) in changes {
            match name {
                "track" => p.track = value.parse().expect("a track number"),
                "pixel" => p.pixel = dec(value),
                "ratio" => p.ratio = dec(value),
                "min_dur" => p.min_dur = dec(value),
                _ => panic!("no such parameter: {}", name),
            }
        }
        p
    }

    fn detect_in(data: &[u8], changes: &[(&str, &str)], workers: usize) -> R<Report> {
        detect_with_workers(Input::open(TestFile::new(data).path())?, &params_of(changes), workers)
    }

    fn report_in(data: &[u8], changes: &[(&str, &str)]) -> Report {
        match detect_in(data, changes, 4) {
            Ok(r) => r,
            Err(e) => panic!("expected a report, got {} / {}: {}", e.category, e.code, e.message),
        }
    }

    fn report_of(clip: &TestTrack, changes: &[(&str, &str)]) -> Report {
        report_in(&progressive(&[clip.clone()]), changes)
    }

    fn error_in(data: &[u8], changes: &[(&str, &str)]) -> (String, String) {
        match detect_in(data, changes, 4) {
            Ok(_) => panic!("expected an error, got a report"),
            Err(e) => (e.category, e.code),
        }
    }

    fn error_of(clip: &TestTrack, changes: &[(&str, &str)]) -> (String, String) {
        error_in(&progressive(&[clip.clone()]), changes)
    }

    fn pair(category: &str, code: &str) -> (String, String) {
        (category.to_string(), code.to_string())
    }

    fn spans(r: &Report) -> Vec<(usize, usize)> {
        r.segments.iter().map(|s| (s.start, s.end)).collect()
    }

    /// Positions, and ticks.
    fn placed(r: &Report) -> Vec<(usize, usize, i128, i128)> {
        r.segments.iter().map(|s| (s.start, s.end, s.start_tick, s.end_tick)).collect()
    }

    fn dec(s: &str) -> Dec {
        match parse_dec(s) {
            Some(d) => d,
            None => panic!("number rejected: {}", s),
        }
    }

    // ---------- parameters ----------

    #[test]
    fn out_of_range_values_are_invalid_range() {
        for bad in [("pixel", "-0.1"), ("pixel", "1.000000000000000001"), ("ratio", "-1"), ("ratio", "1.5"), ("min_dur", "-2")] {
            match params_of(&[bad]).validate() {
                Err(e) => assert_eq!((e.category.as_str(), e.code.as_str()), ("invalid_argument", "invalid_range")),
                Ok(()) => panic!("accepted {:?}", bad),
            }
            // A caller that skips `validate` gets the same error, not a report.
            assert_eq!(error_of(&clip_of_runs(&[(BLACK, 2)]), &[bad]), pair("invalid_argument", "invalid_range"));
        }
        for good in [("pixel", "1.000"), ("ratio", "1"), ("ratio", "0"), ("min_dur", "0")] {
            assert!(params_of(&[good]).validate().is_ok(), "rejected {:?}", good);
        }
    }

    // ---------- detection rules ----------

    #[test]
    fn luma_threshold_follows_the_range() {
        assert_eq!(luma_threshold(&dec("0.10"), false, 8), 37);
        assert_eq!(luma_threshold(&dec("0.10"), true, 8), 25);
        assert_eq!(luma_threshold(&dec("0"), false, 8), 16);
        assert_eq!(luma_threshold(&dec("0"), true, 8), 0);
        assert_eq!(luma_threshold(&dec("1"), false, 8), 235);
        assert_eq!(luma_threshold(&dec("1"), true, 8), 255);
        assert_eq!(luma_threshold(&dec("0.5"), false, 8), 125); // 16 + floor(109.5)
        // With 10 bits, 64 is black and 940 white, or 0 and 1023.
        assert_eq!(luma_threshold(&dec("0.10"), false, 10), 64 + 87);
        assert_eq!(luma_threshold(&dec("1"), false, 10), 940);
        assert_eq!(luma_threshold(&dec("0.10"), true, 10), 102);
        assert_eq!(luma_threshold(&dec("1"), true, 12), 4095);
    }

    #[test]
    fn a_picture_is_black_from_exactly_the_ratio() {
        let r = dec("0.98");
        assert_eq!(min_black_pixels(&r, 256), 251); // 250.88 rounded up
        assert!(is_black_picture(251, &r, 256));
        assert!(!is_black_picture(250, &r, 256));
        // An exact product is not rounded up.
        assert_eq!(min_black_pixels(&dec("0.5"), 256), 128);
        assert!(is_black_picture(128, &dec("0.5"), 256));
        assert!(!is_black_picture(127, &dec("0.5"), 256));
        // The ends of the range.
        assert_eq!(min_black_pixels(&dec("0"), 256), 0);
        assert!(is_black_picture(0, &dec("0"), 256));
        assert_eq!(min_black_pixels(&dec("1"), 256), 256);
        assert!(!is_black_picture(255, &dec("1"), 256));
    }

    /// The first and the second count.
    fn counts(data: &[u8], stride: usize, width: usize, height: usize, t: u32) -> (u64, u64) {
        let luma = Luma { samples: Samples::Eight(data), stride, width: width as u32, height: height as u32, full_range: false };
        (count_black(&luma, t), count_others(&luma, t))
    }

    #[test]
    fn the_two_counts_agree_and_ignore_what_lies_beyond_the_width() {
        // 4 wide, 2 high, stride 6: the last 2 columns are not part of the picture.
        let y = [10, 37, 38, 200, 0, 0,
                 37, 37, 255, 16, 0, 0];
        assert_eq!(counts(&y, 6, 4, 2, 37), (5, 5));
        assert_eq!(counts(&y, 6, 4, 2, 255), (8, 8));
        // The rest of the last row may be missing.
        assert_eq!(counts(&y[..10], 6, 4, 2, 37), (5, 5));
    }

    #[test]
    fn the_two_counts_agree_with_a_sample_by_sample_count() {
        // Widths around the 255 pixels that are counted together, and every kind of T.
        let mut next = numbers(12345);
        let sizes = [(1usize, 1usize, 1usize), (3, 2, 3), (4, 3, 9), (7, 5, 7), (64, 9, 70), (254, 2, 254), (255, 2, 256),
                     (256, 3, 256), (511, 2, 600)];
        for (w, h, stride) in sizes {
            let y: Vec<u8> = (0..stride * h).map(|_| next(256) as u8).collect();
            for t in [0u32, 1, 16, 37, 127, 128, 254, 255] {
                let is_black = |&(at, &v): &(usize, &u8)| at % stride < w && v as u32 <= t;
                let expected = y.iter().enumerate().filter(is_black).count() as u64;
                assert_eq!(counts(&y, stride, w, h, t), (expected, expected), "{w}x{h} T={t}");
            }
        }
        // All pixels alike: a part must not count more than fits in a byte.
        assert_eq!(counts(&[0; 1024], 512, 512, 2, 0), (1024, 1024));
    }

    /// Numbers below the one that is asked for, from a fixed sequence.
    fn numbers(seed: u32) -> impl FnMut(u32) -> u32 {
        let mut state = seed;
        move |below| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 16) % below
        }
    }

    // ---------- which pictures are examined ----------

    #[test]
    fn a_picture_is_settled_if_no_segment_can_contain_it() {
        let mut next = numbers(7);
        let mut seen = [0; 2];
        for _ in 0..4000 {
            // Pictures of different lengths, with pauses between some of them.
            let count = 1 + next(12) as usize;
            let mut time = 0;
            let mut pictures = Vec::new();
            for sample in 0..count {
                let start = time;
                time += next(4) as i128;
                pictures.push(Shown { sample, start, end: time });
                time += if next(6) == 0 { 1 + next(3) as i128 } else { 0 };
            }
            let line = List::of(pictures.iter().copied()).expect("a list");
            // What is known of each: nothing, black, not black.
            let known: Vec<u32> = (0..count).map(|_| next(3)).collect();
            let others: BTreeSet<usize> = (0..count).filter(|&position| known[position] == 2).collect();
            let d = dec(["0", "0.1", "0.3", "0.55", "1"][next(5) as usize]);

            // The segments if everything is black that is not known to be otherwise.
            let possible = pictures.iter().map(|&Shown { sample, start, end }| {
                Position { is_black: known[sample] != 2, count: 0, start, end }
            });
            let possible = scan_runs(possible, &d, 10);
            for position in 0..count {
                let is_possible = possible.iter().any(|s| (s.start..s.end).contains(&position));
                assert_eq!(line.is_settled(position, &others, &d, 10), !is_possible, "{position} {known:?} {:?}", line.starts);
                seen[is_possible as usize] += 1;
            }
            // The check of the finished result counts those that are unknown.
            let is_black = |sample: usize| [None, Some(true), Some(false)][known[sample] as usize];
            let missing = (0..count).filter(|&p| known[p] == 0 && !line.is_settled(p, &others, &d, 10)).count();
            assert_eq!(missing_samples(|| pictures.iter().copied(), is_black, &d, 10), missing, "{known:?} {:?}", line.starts);
        }
        assert!(seen.iter().all(|&n| n > 5000), "{seen:?}");
    }

    #[test]
    fn only_the_pictures_that_matter_are_examined() {
        // 20 requests of 5 bright pictures each, 0.5 s long.
        let bright = clip_of_runs(&[(BRIGHT, 5); 20]);
        let examined = |clip: &TestTrack, min_dur| report_of(clip, &[("min_dur", min_dur)]).examined;
        assert_eq!(examined(&bright, "0"), 100);
        // Between two key frames there are 0.4 s. A second picture settles the rest.
        assert_eq!(examined(&bright, "0.400001"), 20);
        assert_eq!(examined(&bright, "0.4"), 40);
        // Every fourth key frame: 1.9 s lie between them, and 2.4 s would lie
        // between every fifth. The last key frame is examined in any case.
        assert_eq!(examined(&bright, "2"), 6);
        assert_eq!(examined(&bright, "1.9"), 8);
        // Every eighth, however long D is.
        assert_eq!(examined(&bright, "20"), 4);

        // A black part from 3.0 to 5.0 s is examined as a whole, with the 5
        // pictures in front of it and the key frames at 0, 2, 5, 6, 8 and 9.5 s.
        let mut runs = [(BRIGHT, 5); 20];
        runs[6..10].fill((BLACK, 5));
        let r = report_of(&clip_of_runs(&runs), &[]);
        assert_eq!((spans(&r), r.frames), (vec![(30, 50)], 100));
        assert_eq!((r.examined, r.checks[0].expected.as_str()), (31, "100"));
        // Three of the four requests: too short, and still nothing is missing.
        runs[6] = (BRIGHT, 5);
        let r = report_of(&clip_of_runs(&runs), &[]);
        assert_eq!((spans(&r), r.checks[0].actual.as_str()), (vec![], "100"));
    }

    #[test]
    fn a_movie_that_repeats_its_pictures_too_often_is_examined_as_a_whole() {
        // 0.5 s of black in the middle of 2 s, again and again.
        let clip = clip_of_runs(&[(BRIGHT, 5), (BRIGHT, 3), (BLACK, 5), (BRIGHT, 5), (BRIGHT, 2)]);
        for (times, examined) in [(REPEATED / 20 + 2, 12), (REPEATED / 20 + 3, 20)] {
            let r = report_of(&TestTrack { edits: vec![edit(20, 0); times], ..clip.clone() }, &[("min_dur", "0.5")]);
            assert_eq!((r.frames, r.examined, r.segments.len()), (20 * times, examined, times));
            assert_eq!(spans(&r)[times - 1], (20 * times - 12, 20 * times - 7));
        }
    }

    #[test]
    fn pictures_that_nothing_refers_to_are_left_out() {
        // One key frame, then in turn a picture that nothing refers to and one
        // that the others need.
        let units = |damaged: Option<usize>| {
            let unit = |k: u32| match k {
                _ if damaged == Some(k as usize) => vec![0; 9],
                0 => idr(1, 1, 0, &flat(BRIGHT)),
                _ => p_skip_of(1, 1, k.div_ceil(2), if k % 2 == 1 { 0 } else { 2 }),
            };
            progressive(&[clip(sps(1, 1, false, None), (0..15).map(unit).collect())])
        };
        let run = |damaged, min_dur| detect_in(&units(damaged), &[("min_dur", min_dur)], 2).map(|r| (r.examined, r.frames));
        assert_eq!(run(None, "0").ok(), Some((15, 15)));
        // Whatever stands less than 1 s in front of the end is settled.
        assert_eq!(run(None, "1").ok(), Some((6, 15)));
        // A damaged picture is an error if it is decoded, and in no other case.
        let code = |damaged, min_dur| run(Some(damaged), min_dur).err().map(|e| e.code);
        assert_eq!(code(3, "0").as_deref(), Some("invalid_bitstream"));
        assert_eq!(code(4, "1").as_deref(), Some("invalid_bitstream"));
        assert_eq!([code(13, "1"), code(14, "1")], [None, None]);
    }

    #[test]
    fn the_segments_are_those_of_a_complete_examination() {
        let mut next = numbers(99);
        let mut skipped = 0;
        for round in 0..150 {
            let runs: Vec<(u8, usize)> =
                (0..1 + next(9)).map(|_| (if next(2) == 0 { BLACK } else { BRIGHT }, 1 + next(6) as usize)).collect();
            let colours: Vec<u8> = runs.iter().flat_map(|&(v, count)| vec![v; count]).collect();
            let total = colours.len();
            let mut clip = clip_of_runs(&runs);
            // The whole, a part of it, or parts with a pause and in another order.
            let from = next(total as u32) as i32;
            let length = 1 + next(total as u32 - from as u32);
            clip.edits = match round % 3 {
                0 => vec![edit(total as u32, 0)],
                1 => vec![edit(length, from)],
                _ => vec![edit(length, from), edit(2, -1), edit(from as u32 + 1, 0)],
            };
            // When which picture is shown, in tenths of a second.
            let mut shown = Vec::new();
            let mut time = 0;
            for &(length, media, _) in &clip.edits {
                for k in 0..length as i32 / 4800 {
                    if media >= 0 {
                        shown.push((colours[(media + k) as usize] == BLACK, time, time + 1));
                    }
                    time += 1;
                }
            }
            let data = progressive(&[clip]);
            for d in ["0", "0.3", "0.35", "0.8", "2"] {
                let with = |workers| detect_in(&data, &[("min_dur", d)], workers).expect("a report");
                let report = with(1);
                assert_eq!(report.timescale, 10);
                assert_eq!(spans(&report), segments(&shown, d, 10), "{runs:?} {d}");
                assert!([2, 3, 8].iter().all(|&workers| with(workers) == report), "{runs:?} {d}");
                skipped += (report.checks[0].expected != report.examined.to_string()) as usize;
            }
        }
        assert!(skipped > 200, "{skipped}");
    }

    // ---------- worker threads ----------

    #[test]
    fn jobs_side_by_side_give_their_results_in_order() {
        for workers in [0usize, 1, 2, 3, 8, 100] {
            for n in [0usize, 1, 2, 37] {
                let results = run_side_by_side(0..n, &Helpers::new(workers.saturating_sub(1)), |i| i * i, |_| false);
                let expected: Vec<usize> = (0..n).map(|i| i * i).collect();
                assert_eq!(results, expected, "workers {} n {}", workers, n);
            }
        }
    }

    #[test]
    fn no_thread_is_started_twice() {
        for free in [1usize, 3, 8] {
            for _ in 0..200 {
                // Without inputs, every thread ends at once and is free again.
                let started = Mutex::new(BTreeSet::new());
                let inputs = std::iter::from_fn(|| {
                    started.lock().unwrap().insert(format!("{:?}", std::thread::current().id()));
                    None::<usize>
                });
                assert!(run_side_by_side(inputs, &Helpers::new(free), |i| i, |_| false).is_empty());
                assert!(started.into_inner().unwrap().len() <= free + 1);
            }
        }
    }

    #[test]
    fn every_job_before_one_that_ends_the_work_still_runs() {
        for workers in [1usize, 2, 3, 8] {
            for _ in 0..50 {
                // Jobs 11 and 23 end the work. 11 comes first in order.
                let results = run_side_by_side(0..40, &Helpers::new(workers - 1), |i| i, |&i| i == 11 || i == 23);
                assert!(results.len() > 11 && results.iter().copied().eq(0..results.len()), "workers {}", workers);
                assert!(workers > 1 || results.len() == 12);
            }
        }
    }

    // ---------- segments ----------

    /// Pictures that follow one another, each until the next tick. One pixel of
    /// the picture j is black for each j.
    fn positions(black: &[bool], ticks: &[i128]) -> Vec<(bool, i128, i128)> {
        black.iter().zip(ticks.windows(2)).map(|(&is_black, t)| (is_black, t[0], t[1])).collect()
    }

    fn listed(pictures: &[(bool, i128, i128)]) -> impl Iterator<Item = Position> + '_ {
        let position = |(j, &(is_black, start, end))| Position { is_black, count: j as u64, start, end };
        pictures.iter().enumerate().map(position)
    }

    /// The segments by both scans, which have to agree.
    fn segments(pictures: &[(bool, i128, i128)], d: &str, timescale: i128) -> Vec<(usize, usize)> {
        let found = scan_runs(listed(pictures), &dec(d), timescale);
        let spans: Vec<(usize, usize)> = found.iter().map(|s| (s.start, s.end)).collect();
        assert_eq!(rescan_runs(listed(pictures), &dec(d), timescale), spans, "d = {}", d);
        for s in &found {
            let ticks = (pictures[s.start].1, pictures[s.end - 1].2);
            assert_eq!((s.start_tick, s.end_tick, s.min_black), (ticks.0, ticks.1, s.start as u64));
        }
        let sum = spans.iter().map(|s| (s.1 - s.0) as u64).sum();
        assert!(segments_consistent(&found, listed(pictures), sum));
        spans
    }

    #[test]
    fn a_run_is_reported_from_exactly_the_minimum_duration() {
        // 10 ticks per second; pictures 1 and 2 are black: 20 ticks, 2 seconds.
        let pictures = positions(&[false, true, true, false], &[0, 10, 20, 30, 40]);
        for (d, expected) in [
            ("2.0", vec![(1usize, 3usize)]),
            ("2", vec![(1, 3)]),
            ("1.999999999999999999", vec![(1, 3)]),
            ("2.000000000000000001", vec![]),
            ("2.1", vec![]),
            ("0", vec![(1, 3)]),
            ("999999999999", vec![]),
        ] {
            assert_eq!(segments(&pictures, d, 10), expected, "d = {}", d);
        }
        // The same time in the finest unit that can occur, and one tick less.
        let (rate, half) = (1i128 << 62, 1i128 << 61);
        for (end, d, expected) in [
            (2 * rate + half, "2.5", true),
            (2 * rate + half - 1, "2.5", false),
            (2 * rate + half - 1, "2.499999999999999999", true),
            // The longest time that a file can state.
            (rate << 40, "999999999999.999999999999999999", true),
        ] {
            assert_eq!(!segments(&[(true, 0, end)], d, rate).is_empty(), expected, "d = {}", d);
        }
    }

    #[test]
    fn runs_are_split_by_other_pictures_and_may_reach_either_end() {
        // Unevenly spaced ticks; the last run ends with the last picture.
        let pictures = positions(&[true, false, true, true, false, true], &[0, 5, 10, 15, 45, 50, 65]);
        assert_eq!(segments(&pictures, "0", 10), [(0, 1), (2, 4), (5, 6)]);
        // 0.5 s, 3.5 s and 1.5 s long.
        assert_eq!(segments(&pictures, "1.5", 10), [(2, 4), (5, 6)]);
        assert_eq!(segments(&pictures, "1.500001", 10), [(2, 4)]);
        // No picture at all is black.
        assert_eq!(segments(&positions(&[false, false], &[0, 1, 2]), "0", 10), []);
    }

    #[test]
    fn a_pause_splits_a_run() {
        // Black from 0 to 20 and from 25 to 45, and from 45 on again.
        let pictures = [(true, 0, 10), (true, 10, 20), (true, 25, 35), (true, 35, 45), (true, 45, 50)];
        assert_eq!(segments(&pictures, "2", 10), [(0, 2), (2, 5)]);
        assert_eq!(segments(&pictures, "2.1", 10), [(2, 5)]);
        // Both sides of the pause together would be long enough.
        assert_eq!(segments(&pictures[..4], "2.1", 10), []);
    }

    #[test]
    fn inconsistent_segments_are_recognized() {
        let is_consistent = |spans: &[(usize, usize)], pictures: &[(bool, i128, i128)], sum| {
            let segment = |&(start, end)| Segment { start, end, start_tick: 0, end_tick: 0, min_black: 0 };
            segments_consistent(&spans.iter().map(segment).collect::<Vec<_>>(), listed(pictures), sum)
        };
        let pictures = positions(&[true, true, false, true], &[0, 1, 2, 3, 4]);
        assert!(is_consistent(&[(0, 2), (3, 4)], &pictures, 3));
        assert!(is_consistent(&[(0, 2)], &pictures, 2)); // a short run was not reported
        assert!(is_consistent(&[], &pictures, 0));
        assert!(!is_consistent(&[(0, 2), (3, 4)], &pictures, 2)); // sum of lengths
        assert!(!is_consistent(&[(0, 1)], &pictures, 1)); // bounded by a black picture
        assert!(!is_consistent(&[(1, 2)], &pictures, 1)); // the same in front
        assert!(!is_consistent(&[(0, 1), (1, 2)], &pictures, 2)); // one run in two parts
        assert!(!is_consistent(&[(0, 3)], &pictures, 3)); // holds a non-black picture
        assert!(!is_consistent(&[(3, 4), (0, 2)], &pictures, 3)); // order
        assert!(!is_consistent(&[(0, 2), (0, 2)], &pictures, 4)); // twice
        assert!(!is_consistent(&[(3, 5)], &pictures, 2)); // beyond the track
        assert!(!is_consistent(&[(2, 2)], &pictures, 0)); // empty
        // A pause between the pictures 0 and 1.
        let pictures = [(true, 0, 1), (true, 2, 3), (false, 3, 4)];
        assert!(is_consistent(&[(0, 1), (1, 2)], &pictures, 2));
        assert!(!is_consistent(&[(0, 2)], &pictures, 2));
    }

    // ---------- whole files ----------

    #[test]
    fn a_black_run_between_other_pictures_is_reported() {
        let clip = clip_of_runs(&[(BRIGHT, 5), (BLACK, 25), (BRIGHT, 5)]);
        let r = report_of(&clip, &[]);
        assert_eq!((r.frames, r.width, r.height, r.range(), r.timescale), (35, 16, 16, "limited", 10));
        assert_eq!((r.luma_threshold, r.min_black_pixels), (37, 251));
        assert_eq!(spans(&r), vec![(5, 30)]);
        let v = r.segment_values(&r.segments[0]);
        assert_eq!(v, ["5", "30", "25", "5", "30", "0.500000", "3.000000", "2.500000", "1.000000"].map(String::from));
        assert_eq!((r.black_frames(), r.secs(r.black_ticks()), r.black_ratio()),
                   (25, "2.500000".to_string(), "0.714286".to_string()));
        assert!(r.checks.iter().all(|c| c.ok));
        let names: Vec<&str> = r.checks.iter().map(|c| c.name).collect();
        assert_eq!(names, ["frame_count", "black_recount", "segments_rescan", "segments_consistency"]);
        // 25 black pictures of 256 samples each.
        assert_eq!((r.checks[1].expected.as_str(), r.checks[1].actual.as_str()), ("6400", "6400"));
        assert_eq!((r.checks[0].expected.as_str(), r.checks[0].actual.as_str()), ("35", "35"));
    }

    #[test]
    fn a_run_shorter_than_the_minimum_duration_is_not_reported() {
        let clip = clip_of_runs(&[(BRIGHT, 2), (BLACK, 19), (BRIGHT, 2)]);
        assert_eq!(spans(&report_of(&clip, &[])), vec![]);
        assert_eq!(spans(&report_of(&clip, &[("min_dur", "1.9")])), vec![(2, 21)]);
        let clip = clip_of_runs(&[(BRIGHT, 2), (BLACK, 20), (BRIGHT, 2)]);
        assert_eq!(spans(&report_of(&clip, &[])), vec![(2, 22)]);
    }

    #[test]
    fn a_run_that_reaches_the_last_picture_ends_at_the_end_of_the_track() {
        let clip = clip_of_runs(&[(BRIGHT, 3), (BLACK, 20)]);
        let r = report_of(&clip, &[]);
        assert_eq!(spans(&r), vec![(3, 23)]);
        assert_eq!((r.segments[0].start_tick, r.segments[0].end_tick), (3, 23));
        // A single black picture at the very end is one picture long.
        let clip = clip_of_runs(&[(BRIGHT, 3), (BLACK, 1)]);
        let r = report_of(&clip, &[("min_dur", "0.1")]);
        assert_eq!(spans(&r), vec![(3, 4)]);
        assert_eq!(r.segment_values(&r.segments[0])[7], "0.100000");
        assert_eq!(spans(&report_of(&clip, &[("min_dur", "0.11")])), vec![]);
    }

    #[test]
    fn several_runs_and_no_run() {
        let clip = clip_of_runs(&[(BLACK, 3), (BRIGHT, 2), (BLACK, 4), (BRIGHT, 1), (BLACK, 2)]);
        let r = report_of(&clip, &[("min_dur", "0")]);
        assert_eq!(spans(&r), vec![(0, 3), (5, 9), (10, 12)]);
        assert_eq!(r.black_frames(), 9);
        assert_eq!(spans(&report_of(&clip, &[("min_dur", "0.3")])), vec![(0, 3), (5, 9)]);

        let clip = clip_of_runs(&[(BRIGHT, 4)]);
        let r = report_of(&clip, &[("min_dur", "0")]);
        assert_eq!(spans(&r), vec![]);
        assert_eq!(r.black_ratio(), "0.000000");
    }

    #[test]
    fn the_thresholds_are_inclusive() {
        // 251 of 256 samples at the luma threshold: black. One sample fewer, or one level brighter: not.
        let pictures = [split(251, 37, 38), split(250, 37, 38), split(251, 38, 39), split(256, 37, 37)];
        let samples: Vec<Vec<u8>> = pictures.iter().enumerate().map(|(i, p)| idr(1, 1, (i % 4) as u32, p)).collect();
        let clip = clip(sps(1, 1, false, None), samples);
        let r = report_of(&clip, &[("min_dur", "0")]);
        assert_eq!(spans(&r), vec![(0, 1), (3, 4)]);
        assert_eq!(r.segment_values(&r.segments[0])[8], "0.980469"); // 251 / 256
        // The same pictures under other thresholds.
        assert_eq!(spans(&report_of(&clip, &[("min_dur", "0"), ("ratio", "0.97")])), vec![(0, 2), (3, 4)]);
        let r = report_of(&clip, &[("min_dur", "0"), ("pixel", "0.105")]);
        assert_eq!(r.luma_threshold, 38); // 16 + floor(22.995)
        assert_eq!(spans(&r), vec![(0, 4)]);
        assert_eq!(r.segment_values(&r.segments[0])[8], "0.980469"); // the third picture: 251 at 38
    }

    #[test]
    fn full_range_video_uses_the_full_range_threshold() {
        let pictures = [flat(25), flat(26), flat(25)];
        let samples: Vec<Vec<u8>> = pictures.iter().enumerate().map(|(i, p)| idr(1, 1, (i % 4) as u32, p)).collect();
        let r = report_of(&clip(sps(1, 1, true, None), samples.clone()), &[("min_dur", "0")]);
        assert_eq!((r.range(), r.luma_threshold), ("full", 25));
        assert_eq!(spans(&r), vec![(0, 1), (2, 3)]);
        // The same samples as limited range: 26 is within 37.
        let r = report_of(&clip(sps(1, 1, false, None), samples), &[("min_dur", "0")]);
        assert_eq!((r.range(), r.luma_threshold), ("limited", 37));
        assert_eq!(spans(&r), vec![(0, 3)]);
    }

    #[test]
    fn pictures_are_examined_in_presentation_order() {
        // Decoding order: black, bright, black, bright. The composition
        // offsets present them as: black, black, bright, bright.
        let luma = [BLACK, BRIGHT, BLACK, BRIGHT];
        let samples: Vec<Vec<u8>> = luma.iter().enumerate().map(|(i, &v)| idr(1, 1, (i % 4) as u32, &flat(v))).collect();
        let clip = with_samples(&clip(sps(1, 1, false, None), samples), |i, s| {
            s.shift = [1, 2, 0, 1][i]; // presentation times 1, 3, 2, 4
            s.duration = [1, 1, 1, 3][i];
        });
        let shifted = TestTrack { edits: vec![edit(6, 1)], ..clip.clone() };
        let r = report_of(&shifted, &[("min_dur", "0")]);
        assert_eq!((placed(&r), r.shown_ticks), (vec![(0, 2, 0, 2)], 6)); // the last picture lasts 3 ticks
        assert_eq!(r.segment_values(&r.segments[0])[3..8], ["0", "2", "0.000000", "0.200000", "0.200000"].map(String::from));
        assert_eq!(r.black_ratio(), "0.333333");

        // Without an edit list the movie shows nothing for the first tick.
        let r = report_of(&clip, &[("min_dur", "0")]);
        assert_eq!((placed(&r), r.shown_ticks), (vec![(0, 2, 1, 3)], 6));

        // Without composition offsets the same samples give two runs.
        let decoded = with_samples(&clip, |_, s| s.shift = 0);
        assert_eq!(spans(&report_of(&decoded, &[("min_dur", "0")])), vec![(0, 1), (2, 3)]);
    }

    #[test]
    fn pictures_that_the_movie_does_not_show_do_not_count() {
        // Black, 4 bright, 3 black, 2 bright, 2 black. The movie begins with
        // the last bright picture of the first run and ends with the first
        // picture of the second black run.
        let clip = clip_of_runs(&[(BLACK, 1), (BRIGHT, 4), (BLACK, 3), (BRIGHT, 2), (BLACK, 2)]);
        let r = report_of(&TestTrack { edits: vec![edit(7, 4)], ..clip.clone() }, &[("min_dur", "0")]);
        assert_eq!(placed(&r), [(1, 4, 1, 4), (6, 7, 6, 7)]);
        assert_eq!((r.frames, r.shown_ticks, r.black_ratio()), (7, 7, "0.571429".to_string()));
        // 4 of the 7 pictures have 256 black pixels.
        assert_eq!((r.checks[0].expected.as_str(), r.checks[1].expected.as_str()), ("7", "1024"));
        assert_eq!(r.examined, 7);

        // What the movie never shows is not decoded, except in front of a
        // picture that it shows. Samples 5 and 10 begin requests.
        let damaged = |number: usize| {
            let mut clip = TestTrack { edits: vec![edit(3, 7)], ..clip.clone() };
            clip.units[number] = vec![0; clip.units[number].len()];
            detect_in(&progressive(&[clip]), &[("min_dur", "0")], 4).map(|r| placed(&r)).map_err(|e| e.code)
        };
        let expected = Ok(vec![(0, 1, 0, 1)]);
        for number in [0, 1, 4, 10, 11] {
            assert_eq!(damaged(number), expected, "{}", number);
        }
        for number in [6, 7, 9] {
            assert_eq!(damaged(number), Err("invalid_bitstream".to_string()), "{}", number);
        }
        // Behind the sample 5, which is not needed, no request begins any more.
        assert_eq!(damaged(5), Err("invalid_bitstream".to_string()));
    }

    #[test]
    fn times_are_those_of_the_movie() {
        let clip = clip_of_runs(&[(BLACK, 4), (BRIGHT, 1), (BLACK, 1)]);
        let of = |edits: Vec<(u32, i32, u32)>| report_of(&TestTrack { edits, ..clip.clone() }, &[("min_dur", "0")]);
        // Nothing for 0.5 s in front.
        let r = of(vec![edit(5, -1), edit(6, 0)]);
        assert_eq!((placed(&r), r.shown_ticks), (vec![(0, 4, 5, 9), (5, 6, 10, 11)], 6));
        // Two black pictures, a pause, the other two, and the last picture
        // directly behind them: three segments, and only one bright picture.
        let r = of(vec![edit(2, 0), edit(3, -1), edit(2, 2), edit(1, 5), edit(1, 4)]);
        assert_eq!((placed(&r), r.shown_ticks), (vec![(0, 2, 0, 2), (2, 5, 5, 8)], 6));
        assert_eq!((r.frames, r.black_frames(), r.black_ratio()), (6, 5, "0.833333".to_string()));
        // Two parts that show the same pictures, which are decoded once.
        let r = of(vec![edit(5, 0), edit(5, 0)]);
        assert_eq!((placed(&r), r.frames), (vec![(0, 4, 0, 4), (5, 9, 5, 9)], 10));
        assert_eq!((r.checks[0].actual.as_str(), r.checks[1].actual.as_str()), ("5", "1024"));

        // The movie begins within a picture: 0.05 s, and in ticks of 1/48000 s
        // because 0.05 s is not a whole number of units of the timescale.
        let r = of(vec![(2400, 0, NORMAL), edit(1, 4), edit(1, 5)]);
        assert_eq!((r.timescale, r.shown_ticks), (48000, 12000));
        assert_eq!(placed(&r), [(0, 1, 0, 2400), (2, 3, 7200, 12000)]);
        assert_eq!(r.segment_values(&r.segments[0])[3..8], ["0", "2400", "0.000000", "0.050000", "0.050000"].map(String::from));
        // It ends within one.
        let r = of(vec![(2 * 4800 + 2400, 0, NORMAL)]);
        assert_eq!((r.timescale, r.shown_ticks, placed(&r)), (48000, 12000, vec![(0, 3, 0, 12000)]));
    }

    #[test]
    fn the_report_of_a_fragmented_file_is_the_same() {
        let clip = clip_of_runs(&[(BRIGHT, 2), (BLACK, 3), (BRIGHT, 1)]);
        let rows: Vec<u32> = clip.samples.iter().flat_map(|s| [s.duration, s.size]).collect();
        let traf = |size: u32| {
            let run = [words(&[6, size + 8]), words(&rows)].concat();
            let tfhd = full(b"tfhd", 0, 0x02_0000, &words(&[1]));
            let tfdt = full(b"tfdt", 0, 0, &words(&[0]));
            vec![boxed(b"traf", &[tfhd, tfdt, full(b"trun", 0, 0x301, &run)].concat())]
        };
        let mdat = boxed(b"mdat", &clip.data());
        let file = [initialization(&[clip.clone()], &[[1, 0, 0, 0]]), moof(traf), mdat].concat();
        let report = report_in(&file, &[("min_dur", "0")]);
        assert_eq!(spans(&report), [(2, 5)]);
        assert_eq!(report, report_of(&clip, &[("min_dur", "0")]));
    }

    #[test]
    fn only_the_display_region_is_examined() {
        // A 32x16 coded picture cropped to 20x10. The display region is
        // black; everything the cropping removes is bright.
        let mut luma = vec![BRIGHT; 32 * 16];
        for y in 0..10 {
            for x in 0..20 { luma[y * 32 + x] = BLACK; }
        }
        let clip = clip(sps(2, 1, false, Some((6, 3))), vec![idr(2, 1, 0, &luma), p_skip(2, 1, 1)]);
        let r = report_of(&clip, &[("min_dur", "0")]);
        assert_eq!((r.width, r.height, r.min_black_pixels), (20, 10, 196));
        assert_eq!(spans(&r), vec![(0, 2)]);
        assert_eq!(r.segment_values(&r.segments[0])[8], "1.000000");
        assert_eq!(r.checks[1].expected, "400");
    }

    #[test]
    fn the_report_does_not_depend_on_the_number_of_worker_threads() {
        // Seven requests, then one request of seven pictures.
        let several = clip_of_runs(&[(BRIGHT, 2), (BLACK, 3), (BRIGHT, 1), (BLACK, 1), (BLACK, 4), (BRIGHT, 2), (BLACK, 2)]);
        let mut single = vec![idr(1, 1, 0, &flat(BLACK))];
        for k in 1..7 { single.push(p_skip(1, 1, k)); }
        let single = clip(sps(1, 1, false, None), single);
        for (clip, expected) in [(several, vec![(2, 5), (6, 11), (13, 15)]), (single, vec![(0, 7)])] {
            let data = progressive(&[clip]);
            let with = |workers| detect_in(&data, &[("min_dur", "0")], workers).ok();
            let serial = with(1);
            assert_eq!(serial.as_ref().map(spans), Some(expected));
            for workers in [0usize, 2, 3, 4, 8, 64] {
                assert_eq!(with(workers), serial, "workers {}", workers);
            }
        }
    }

    /// Between two key frames the pictures are decoded before it is certain which
    /// of them are to be examined.
    #[test]
    fn pictures_decoded_ahead_change_neither_the_report_nor_the_error() {
        let mut next = numbers(99);
        let (mut reports, mut errors, mut left_out) = (0, 0, 0);
        for round in 0..150 {
            let mut units = Vec::new();
            // The places at which the movie shows the pictures.
            let mut places: Vec<i32> = (0..40).collect();
            let (mut frame_num, mut colour) = (0, BRIGHT);
            for k in 0..40 {
                if k == 0 || next(30) == 0 {
                    units.push(idr(1, 1, k % 4, &flat(colour)));
                    frame_num = 1;
                    continue;
                }
                colour = if next(6) == 0 { [BLACK, BRIGHT][next(2) as usize] } else { colour };
                let ref_idc = next(2) as u8;
                // Some are shown before the ones that have been decoded earlier.
                if ref_idc == 0 && frame_num > 1 {
                    places.swap(k as usize - 1, k as usize);
                }
                units.push(match next(3) {
                    0 => p_skip_of(1, 1, frame_num, ref_idc),
                    _ => p_flat(colour, frame_num, ref_idc),
                });
                frame_num += ref_idc as u32;
            }
            // In two of three files, one or two pictures are damaged: no NAL
            // unit, no slice header, or no picture data behind it.
            for _ in 0..round % 3 {
                let unit = &mut units[1 + next(39) as usize];
                match next(3) {
                    0 => unit.fill(0),
                    1 => unit[5..].fill(0xFF),
                    _ => unit.truncate(9),
                }
                let size = unit.len() as u32 - 4;
                if unit[..4] != [0; 4] {
                    unit[..4].copy_from_slice(&size.to_be_bytes());
                }
            }
            let clip = with_samples(&clip(sps(1, 1, false, None), units), |k, s| s.shift = places[k] - k as i32);
            let data = progressive(&[clip]);
            for d in ["0", "0.3", "0.8", "2"] {
                let with = |workers| detect_in(&data, &[("min_dur", d)], workers).map_err(|e| (e.code, e.message));
                let serial = with(1);
                for workers in [2, 4, 8] {
                    assert_eq!(with(workers), serial, "round {round}, D = {d}, {workers} threads");
                }
                match serial {
                    Ok(report) => (reports, left_out) = (reports + 1, left_out + (report.examined < 40) as usize),
                    Err(_) => errors += 1,
                }
            }
        }
        assert!(reports > 200 && errors > 200 && left_out > 100, "{reports} {errors} {left_out}");
    }

    #[test]
    fn the_first_error_in_sample_order_is_returned_for_any_number_of_worker_threads() {
        fn error(data: &[u8], workers: usize) -> (String, String, String) {
            match detect_in(data, &[("min_dur", "0")], workers) {
                Ok(_) => panic!("expected an error, got a report"),
                Err(e) => (e.category, e.code, e.message),
            }
        }
        // Eight samples. The third carries one macroblock where the
        // parameter set declares two. The sixth is a NAL unit of length 0,
        // which fails the request it belongs to (the one that starts at
        // the fifth sample). The two fail in different ways.
        let good = |id: u32| idr(2, 1, id, &vec![BLACK; 512]);
        let short = idr(1, 1, 2, &flat(BLACK));
        let empty = vec![0u8, 0, 0, 0];
        let samples = vec![good(0), good(1), short.clone(), good(3), good(0), empty.clone(), good(2), good(3)];
        let file = |samples| progressive(&[clip(sps(2, 1, false, None), samples)]);
        let both = file(samples);
        let only_first = file(vec![good(0), good(1), short, good(3)]);
        let only_second = file(vec![good(0), good(1), empty, good(3)]);

        let first = error(&only_first, 1);
        let second = error(&only_second, 1);
        assert_ne!(first, second); // the two failures can be told apart
        for workers in [1usize, 2, 3, 4, 8, 64] {
            for _ in 0..20 {
                assert_eq!(error(&both, workers), first, "workers {}", workers);
            }
        }

        // The first picture of a request is examined before the rest of the one
        // in front of it. Its error comes behind the errors of that one.
        let (bright, skipped) = (|id: u32| idr(2, 1, id, &[BRIGHT; 512]), |k: u32| p_skip(2, 1, k));
        let requests = |third: Vec<u8>, fifth: Vec<u8>| {
            file(vec![bright(0), skipped(1), third, skipped(3), fifth, skipped(1), bright(2), skipped(1)])
        };
        let short = idr(1, 1, 1, &flat(BRIGHT));
        for (min_dur, workers) in [("0", 1), ("0", 4), ("0.4", 1), ("0.4", 4)] {
            let error = |data: Vec<u8>| detect_in(&data, &[("min_dur", min_dur)], workers).err().map(|e| (e.code, e.message));
            let damaged = error(requests(vec![0; 9], bright(1)));
            let begins_damaged = error(requests(skipped(2), short.clone()));
            assert!(begins_damaged.is_some() && damaged != begins_damaged, "{min_dur}");
            // With 0.4 s, the pictures 1 to 3 are settled by those around them,
            // and the damage is not met. If the second one of these is damaged,
            // it settles nothing.
            assert_eq!(damaged.is_some(), min_dur == "0", "{min_dur}");
            let both = error(requests(vec![0; 9], short.clone())).map(|e| e.1);
            assert_eq!(both.as_deref(), Some("zero-length NAL unit"), "{min_dur} {workers}");
        }
        // The same within a group. It has two requests, and the black picture
        // that begins the next one leaves both of them open.
        let samples = vec![bright(0), skipped(1), vec![0; 9], skipped(3), short, skipped(1), good(2), skipped(1)];
        let error = detect_in(&file(samples), &[("min_dur", "0.6")], 1).err().map(|e| e.message);
        assert_eq!(error.as_deref(), Some("zero-length NAL unit"));
    }

    // ---------- errors ----------

    #[test]
    fn what_cannot_be_examined_is_refused() {
        let good = clip_of_runs(&[(BLACK, 2)]);
        let data = progressive(&[good.clone()]);
        assert_eq!(error_in(&boxed(b"abcd", &[0u8; 16]), &[]), pair("unsupported_format", "unsupported_format"));
        assert_eq!(error_in(&ftyp(), &[]), pair("corrupt_file", "missing_required_box"));
        assert_eq!(error_in(&data[..data.len() - 1], &[]), pair("corrupt_file", "truncated"));
        assert_eq!(error_in(&data, &[("track", "2")]), pair("invalid_argument", "track_out_of_range"));
        assert_eq!(error_in(&data, &[("track", "0")]), pair("invalid_argument", "track_out_of_range"));
        assert_eq!(error_of(&sound(2), &[]), pair("unsupported_format", "no_video_track"));
        assert_eq!(error_of(&clip(sps(1, 1, false, None), Vec::new()), &[]), pair("unsupported_format", "no_samples"));

        let with_edits = |edits| error_of(&TestTrack { edits, ..good.clone() }, &[]);
        assert_eq!(with_edits(vec![edit(5, -1)]), pair("unsupported_format", "no_samples"));
        assert_eq!(with_edits(vec![(9600, 0, 2 * NORMAL)]), pair("unsupported_format", "unsupported_edit_list"));
        // 1,000 pictures, 17,000 times.
        let endless = TestTrack { edits: vec![(1000 * 1600, 1024, NORMAL); 17_000], ..video(1000) };
        assert_eq!(error_of(&endless, &[]), pair("unsupported_format", "unsupported_edit_list"));

        // A second sample entry, also if the movie does not show its sample.
        let entries = vec![good.entries[0].clone(); 2];
        let two = TestTrack { entries, second_from: 1, edits: vec![edit(1, 0)], ..good.clone() };
        assert_eq!(error_of(&two, &[]), pair("unsupported_format", "unsupported_format"));
        let mut other = good.clone();
        other.entries[0][4..8].copy_from_slice(b"mp4v");
        assert_eq!(error_of(&other, &[]), pair("unsupported_format", "unsupported_codec"));
    }

    /// The stream hides its key pictures, and the movie their samples.
    #[test]
    fn a_request_can_begin_with_a_picture_that_nobody_shows() {
        let [key, next, _] = crate::video::tests::VP9;
        let hidden = [&[key[0] & !2], &key[1..]].concat();
        let units: Vec<Vec<u8>> = [&hidden, next, &hidden, next].map(<[u8]>::to_vec).into();
        let fields = &avc1(&[0; 4], &[0; 4])[8..86];
        let entry = boxed(b"vp09", &[fields, &boxed(b"vpcC", &[1, 0, 0, 0, 0, 10, 0x82, 2, 2, 2, 0, 0])].concat());
        let movie = |edits| TestTrack { entries: vec![entry.clone()], edits, ..clip(Vec::new(), units.clone()) };
        for edits in [vec![edit(1, 1)], vec![edit(1, 1), edit(1, 3)]] {
            for changes in [&[][..], &[("pixel", "0.9"), ("min_dur", "0")]] {
                let count = edits.len() as i64;
                let r = report_of(&movie(edits.clone()), changes);
                assert_eq!(spans(&r).len() as i64, if changes.is_empty() { 0 } else { 1 }, "{count} {changes:?}");
            }
        }
        // It is an error where the movie does show one.
        assert_eq!(error_of(&movie(vec![edit(2, 2)]), &[("min_dur", "0")]), pair("unsupported_format", "unsupported_format"));
    }

    #[test]
    fn all_pictures_have_the_same_size_and_range() {
        // The second request brings its own parameter set.
        let changed = |second: Vec<u8>, picture: Vec<u8>, count: usize| {
            let first = [idr(1, 1, 0, &flat(BLACK)), p_skip(1, 1, 1)];
            let second = [sample(second), picture].concat();
            let units = first.into_iter().chain((0..count).map(|_| second.clone())).collect();
            detect_in(&progressive(&[clip(sps(1, 1, false, None), units)]), &[("min_dur", "0")], 4)
        };
        let codes = |r: R<Report>| r.map(|r| spans(&r)).map_err(|e| (e.category, e.code));
        assert_eq!(codes(changed(sps(1, 1, false, None), idr(1, 1, 1, &flat(BLACK)), 1)), Ok(vec![(0, 3)]));
        let refused = Err(pair("unsupported_format", "unsupported_format"));
        assert_eq!(codes(changed(sps(2, 1, false, None), idr(2, 1, 1, &[BLACK; 512]), 1)), refused);
        assert_eq!(codes(changed(sps(1, 1, true, None), idr(1, 1, 1, &flat(BLACK)), 3)), refused);
        // A parameter set may not change in front of a picture that is not IDR.
        // If one does all the same, the change is found within the request.
        let within = |second: Vec<u8>| {
            let units = vec![idr(1, 1, 0, &flat(BLACK)), [sample(second), p_skip(1, 1, 1)].concat(), p_skip(1, 1, 2)];
            codes(detect_in(&progressive(&[clip(sps(1, 1, false, None), units)]), &[("min_dur", "0")], 4))
        };
        assert_eq!(within(sps(1, 1, false, None)), Ok(vec![(0, 3)]));
        assert_eq!(within(sps(1, 1, true, None)), refused);
        assert_eq!(within(sps(1, 1, false, Some((2, 0)))), refused);
        assert_eq!(within(sps(2, 1, false, None)), Err(pair("corrupt_file", "invalid_bitstream")));
    }

    #[test]
    fn decoder_errors_are_passed_on_unaltered() {
        // The track starts with a picture that is not IDR.
        let not_idr = clip(sps(1, 1, false, None), vec![p_skip(1, 1, 1), idr(1, 1, 0, &flat(BLACK))]);
        assert_eq!(error_of(&not_idr, &[]), pair("unsupported_format", "non_idr_start_not_supported"));
        // If the movie does not show that picture, it is not needed.
        let later = TestTrack { edits: vec![edit(1, 1)], ..not_idr };
        assert_eq!(spans(&report_of(&later, &[("min_dur", "0")])), [(0, 1)]);
        // The second picture carries one macroblock where the parameter set declares two.
        let short = clip(sps(2, 1, false, None), vec![idr(2, 1, 0, &[BLACK; 512]), idr(1, 1, 1, &flat(BLACK))]);
        assert_eq!(error_of(&short, &[]), pair("corrupt_file", "invalid_bitstream"));
    }
}
