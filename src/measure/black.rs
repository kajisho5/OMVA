//! Black segments of an H.264 video track in MP4/MOV.
//!
//! Contract: docs/black-spec.md. Section numbers in comments refer to it. The
//! `black` component is a command line around [`detect`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::decimal::{fixed6, Dec};
use crate::h264::{self, DecodedFrame};
use crate::input::Input;
use crate::movie::{Iter, Movie, Shown, Timeline};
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

/// The pictures that the movie shows of a track.
struct Presentation<'a> {
    line: Timeline<'a>,
    /// Whether the movie shows a sample, by its number in decoding order.
    shown: Vec<bool>,
    /// N, the number of pictures.
    count: usize,
    /// The timescale of the track, if all times are whole numbers of its units.
    whole: Option<u32>,
}

impl Presentation<'_> {
    fn new(movie: &Movie, index: usize) -> R<Presentation<'_>> {
        let line = picture::timeline(movie, index)?;
        line.check_repeats()?;
        let (clock, track) = (line.clock(), &movie.tracks[index]);
        let (mut shown, mut count, mut is_whole) = (vec![false; track.samples.count()], 0, true);
        for picture in line.shown() {
            shown[picture.sample] = true;
            count += 1;
            is_whole = is_whole && [picture.start, picture.end].iter().all(|&t| clock.is_whole(t, track.timescale));
        }
        if count == 0 {
            return Err(picture::nothing_shown());
        }
        Ok(Presentation { line, shown, count, whole: is_whole.then_some(track.timescale) })
    }

    /// How many ticks a second has.
    fn timescale(&self) -> i128 {
        self.whole.map_or(self.line.clock().rate, |timescale| timescale as i128)
    }

    /// The pictures in presentation order, with their times in ticks.
    fn pictures(&self) -> impl Iterator<Item = Shown> + '_ {
        let clock = self.line.clock();
        let tick = move |time| self.whole.map_or(time, |timescale| clock.units(time, timescale));
        self.line.shown().map(move |s| Shown { start: tick(s.start), end: tick(s.end), ..s })
    }
}

// ---------- requests (§4.1) ----------

/// Consecutive samples that are decoded together: `count` of them from the
/// sample `first` on, which is the next one of `samples`.
struct Request<'a> {
    first: usize,
    count: usize,
    samples: Iter<'a>,
}

/// Finds the requests one after the other, so that no list of them is needed.
struct Requests<'a> {
    movie: &'a Movie,
    nal_length_size: usize,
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
                || match picture::content(self.movie, &sample, self.nal_length_size) {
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

// ---------- black pixels and pictures (§5.1) ----------

/// The luma threshold T (§5.1).
fn luma_threshold(p: &Dec, full_range: bool) -> u32 {
    if full_range {
        (p.num() * 255 / p.pow()) as u32
    } else {
        16 + (p.num() * 219 / p.pow()) as u32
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

/// First count: each luma value of the display region is compared with T.
fn count_direct(y: &[u8], stride: usize, w: usize, h: usize, t: u32) -> u64 {
    if t >= 255 {
        return (w as u64) * (h as u64); // every 8-bit value is <= T
    }
    let t = t as u8;
    // In parts whose count fits in a byte, which a processor adds up quickly.
    let part = |part: &[u8]| part.iter().fold(0u8, |n, &v| n.wrapping_add((v <= t) as u8)) as u64;
    (0..h).flat_map(|row| y[row * stride..row * stride + w].chunks(255)).map(part).sum()
}

/// Second count: a 256-bin histogram, then the sum of the bins 0 to T.
/// Returns (that sum, the sum of all bins).
///
/// The histogram is gathered in four partial tables, one for each of four
/// neighbouring samples, so that equal neighbours do not wait for one
/// another's bin; the tables are added up before they can overflow.
fn count_histogram(y: &[u8], stride: usize, w: usize, h: usize, t: u32) -> (u64, u64) {
    let mut hist = [0u64; 256];
    let mut part = [[0u32; 256]; 4];
    let mut pending = 0u64; // samples in the partial tables
    for row in 0..h {
        if pending + (w as u64) > u32::MAX as u64 {
            fold_partial_tables(&mut hist, &mut part);
            pending = 0;
        }
        pending += w as u64;
        let line = &y[row * stride..row * stride + w];
        let mut fours = line.chunks_exact(4);
        for q in &mut fours {
            part[0][q[0] as usize] += 1;
            part[1][q[1] as usize] += 1;
            part[2][q[2] as usize] += 1;
            part[3][q[3] as usize] += 1;
        }
        for &v in fours.remainder() {
            part[0][v as usize] += 1;
        }
    }
    fold_partial_tables(&mut hist, &mut part);
    let upto = (t as usize).min(255);
    (hist[..=upto].iter().sum(), hist.iter().sum())
}

fn fold_partial_tables(hist: &mut [u64; 256], part: &mut [[u32; 256]; 4]) {
    for table in part.iter_mut() {
        for (bin, n) in hist.iter_mut().zip(table.iter_mut()) {
            *bin += *n as u64;
            *n = 0;
        }
    }
}

// ---------- worker threads (§4.3) ----------

/// Runs `job` for each of `inputs` on up to `workers` threads, the calling
/// thread included, and returns the results in the order of the inputs.
///
/// When `ends(&result)` holds for a result, no further job begins. Those of the
/// inputs in front of it have begun before, and run to their end. A helper
/// thread that cannot be started is not an error: the others do its work.
fn run_side_by_side<I, T, J, E>(inputs: impl Iterator<Item = I> + Send, workers: usize, job: J, ends: E) -> Vec<T>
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
        // The stack size a main thread usually has, so that a helper can
        // decode whatever the calling thread can.
        let helper = || std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(scope, &run).ok();
        let helpers: Vec<_> = (1..workers).filter_map(|_| helper()).collect();
        let mut results = run();
        for helper in helpers {
            results.extend(helper.join().unwrap_or_else(|payload| std::panic::resume_unwind(payload)));
        }
        results
    });
    results.sort_unstable_by_key(|r| r.0);
    results.into_iter().map(|r| r.1).collect()
}

/// (width, height, full_range) of a decoded picture.
type Format = (u32, u32, bool);

/// What the pictures of a track are examined with.
struct Examiner<'a> {
    movie: &'a Movie,
    timescale: u32,
    config: &'a h264::Config,
    /// Whether the movie shows a sample.
    shown: &'a [bool],
    pixel: Dec,
}

/// What processing a request gave.
struct Outcome {
    /// The number of its first sample.
    first: usize,
    /// The format of its first picture. The caller compares it with that of the
    /// first picture of the track.
    format: Option<Format>,
    /// What was counted, or the first error.
    result: R<Counted>,
}

/// The black pixels of the pictures that the movie shows, counted twice (§7).
struct Counted {
    /// The first count for each sample of the request. 0 if the movie does not
    /// show it.
    black_pixels: Vec<u64>,
    /// How many pictures were counted, and the total of the second counts.
    pictures: usize,
    histograms: u64,
    /// Whether both counts of each picture agree and its histogram has all
    /// pixels.
    is_right: bool,
}

/// Notes the format of the first picture, and refuses another one behind it.
fn same_format(first: &mut Option<Format>, this: Format) -> R<()> {
    match *first.get_or_insert(this) == this {
        true => Ok(()),
        false => Err(unsupported("unsupported_format", "picture size or range changes within the track")),
    }
}

impl Examiner<'_> {
    /// Decodes a request, one picture after the other, and counts on up to
    /// `workers` threads. Each of them decodes the next picture when it is done
    /// with the one before, so that as many pictures are held as there are
    /// threads.
    fn examine(&self, request: Request, workers: usize) -> Outcome {
        let mut format = None;
        let result = self.count(&request, workers, &mut format);
        Outcome { first: request.first, format, result }
    }

    fn count(&self, request: &Request, workers: usize, format: &mut Option<Format>) -> R<Counted> {
        let samples = request.samples.clone().take(request.count);
        let units = samples.map(|sample| picture::access_unit(self.movie, &sample));
        let frames = h264::Frames::new("h264", self.config, units, self.timescale, None)?;
        let look = |(number, frame): (usize, R<DecodedFrame>)| {
            let frame = frame?;
            if number >= request.count || frame.source_index as usize != number {
                return Err(mismatch("backend returned an unexpected source index"));
            }
            self.count_picture(request.first + number, &frame)
        };
        let mut counted = Counted { black_pixels: Vec::new(), pictures: 0, histograms: 0, is_right: true };
        for picture in run_side_by_side(frames.enumerate(), workers, look, R::is_err) {
            let (this, counts) = picture?;
            same_format(format, this)?;
            let (direct, histogram, is_right) = counts.unwrap_or((0, 0, true));
            counted.black_pixels.push(direct);
            counted.pictures += counts.is_some() as usize;
            counted.histograms += histogram;
            counted.is_right &= is_right;
        }
        match counted.black_pixels.len() == request.count {
            true => Ok(counted),
            false => Err(mismatch("backend did not return one frame per access unit")),
        }
    }

    /// The format of a frame, and, if the movie shows it, both counts and whether
    /// they are right.
    fn count_picture(&self, sample: usize, frame: &DecodedFrame) -> R<(Format, Option<(u64, u64, bool)>)> {
        let (w, h, y) = (frame.width as usize, frame.height as usize, &frame.planes[0]);
        let stride = y.stride as usize;
        let fits = w > 0 && h > 0 && stride >= w && stride.checked_mul(h).is_some_and(|need| y.data.len() >= need);
        if !fits {
            return Err(mismatch("backend returned a luma plane smaller than the picture"));
        }
        let counts = self.shown[sample].then(|| {
            let threshold = luma_threshold(&self.pixel, frame.color.full_range);
            let direct = count_direct(&y.data, stride, w, h, threshold);
            let (histogram, total) = count_histogram(&y.data, stride, w, h, threshold);
            (direct, histogram, direct == histogram && total == w as u64 * h as u64)
        });
        Ok(((frame.width, frame.height, frame.color.full_range), counts))
    }
}

// ---------- segments (§5.3) ----------

/// A picture in presentation order.
struct Position {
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

/// First scan (§5.3 as written): goes through the pictures and keeps the run of
/// black ones that has not ended yet. A run is a segment if it lasts for D
/// seconds or longer.
fn scan_runs(pictures: impl Iterator<Item = Position>, d: &Dec, timescale: i128) -> Vec<Segment> {
    // Seconds, and fractions of a second in units of 1 / (timescale * 10^k).
    let shortest = (d.a as i128, d.b as i128 * timescale);
    let is_long = |run: &Segment| {
        let span = run.end_tick - run.start_tick;
        (span / timescale, span % timescale * d.pow() as i128) >= shortest
    };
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
    pub backend_id: String,
    pub width: u32,
    pub height: u32,
    pub full_range: bool,
    pub timescale: i128,
    pub frames: usize,
    /// For how long the movie shows the track.
    pub shown_ticks: i128,
    pub luma_threshold: u32,
    pub min_black_pixels: u128,
    pub segments: Vec<Segment>,
    pub checks: Vec<Check>,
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

// ---------- detection on a file (§2.4) ----------

/// Finds the black segments of a video track: step 2 and steps 4 to 9 of §2.4,
/// on an MP4/MOV file.
pub fn detect(input: Input, params: &Params) -> R<Report> {
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    detect_with_workers(input, params, workers)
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

    // The requests are processed side by side (§4.3). If there are fewer of them
    // than threads, the others take part in the counting.
    let shown = &presentation.shown;
    let end = shown.iter().rposition(|&is_shown| is_shown).map_or(0, |last| last + 1);
    let mut requests = Requests {
        movie: &movie,
        nal_length_size: config.nal_length_size,
        shown,
        samples: track.samples.range(0..end),
        next: 0,
        begun: None,
    };
    let first: Vec<R<Request>> = requests.by_ref().take(workers.max(1)).collect();
    let workers_each = workers / first.len().max(1);
    let examiner = Examiner { movie: &movie, timescale: track.timescale, config: &config, shown, pixel: params.pixel };
    let process = |request: R<Request>| match request {
        Ok(request) => examiner.examine(request, workers_each),
        Err(e) => Outcome { first: 0, format: None, result: Err(e) },
    };
    let outcomes = run_side_by_side(first.into_iter().chain(requests), workers, process, |o| o.result.is_err());

    // The outcomes are taken in decoding order, so that the first error is the
    // one that a serial run would meet.
    let mut format = None;
    let mut black_pixels = vec![0; shown.len()]; // by sample
    let (mut examined, mut histograms, mut counts_agree) = (0, 0, true);
    for Outcome { first, format: this, result } in outcomes {
        if let Some(this) = this {
            same_format(&mut format, this)?;
        }
        let counted = result?;
        black_pixels[first..first + counted.black_pixels.len()].copy_from_slice(&counted.black_pixels);
        examined += counted.pictures;
        histograms += counted.histograms;
        counts_agree &= counted.is_right;
    }
    let (width, height, full_range) = format.ok_or_else(|| mismatch("no picture was decoded"))?;
    let pixels = width as u128 * height as u128;

    // Detection (§5): black pictures in presentation order, then segments.
    let pictures = || {
        presentation.pictures().map(|Shown { sample, start, end }| {
            let count = black_pixels[sample];
            Position { is_black: is_black_picture(count, &params.ratio, pixels), count, start, end }
        })
    };
    let timescale = presentation.timescale();
    let mut report = Report {
        params: *params,
        track_index,
        backend_id: h264::capabilities().backend_id.to_string(),
        width,
        height,
        full_range,
        timescale,
        frames: presentation.count,
        shown_ticks: pictures().map(|p| p.end - p.start).sum(),
        luma_threshold: luma_threshold(&params.pixel, full_range),
        min_black_pixels: min_black_pixels(&params.ratio, pixels),
        segments: scan_runs(pictures(), &params.min_dur, timescale),
        checks: Vec::new(),
    };

    // Verification (§7).
    let expected = shown.iter().filter(|&&is_shown| is_shown).count();
    let rerun = rescan_runs(pictures(), &params.min_dur, timescale);
    let consistent = segments_consistent(&report.segments, pictures(), report.black_frames());
    report.checks = vec![
        Check { name: "frame_count", expected: expected.to_string(), actual: examined.to_string(), ok: examined == expected },
        Check {
            name: "black_recount",
            expected: black_pixels.iter().sum::<u64>().to_string(),
            actual: histograms.to_string(),
            ok: counts_agree,
        },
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
        let mut b = Bits::new();
        b.ue(0); // first_mb_in_slice
        b.ue(5); // slice_type: P
        b.ue(0); // pic_parameter_set_id
        b.u(4, frame_num % 16);
        b.u(1, 0); // num_ref_idx_active_override_flag
        b.u(1, 0); // ref_pic_list_modification_flag_l0
        b.u(1, 0); // adaptive_ref_pic_marking_mode_flag
        b.se(0); // slice_qp_delta
        b.ue(1); // disable_deblocking_filter_idc
        b.ue((mbw * mbh) as u32); // mb_skip_run
        sample(nal(2, 1, b.rbsp()))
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
        assert_eq!(luma_threshold(&dec("0.10"), false), 37);
        assert_eq!(luma_threshold(&dec("0.10"), true), 25);
        assert_eq!(luma_threshold(&dec("0"), false), 16);
        assert_eq!(luma_threshold(&dec("0"), true), 0);
        assert_eq!(luma_threshold(&dec("1"), false), 235);
        assert_eq!(luma_threshold(&dec("1"), true), 255);
        assert_eq!(luma_threshold(&dec("0.5"), false), 125); // 16 + floor(109.5)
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

    #[test]
    fn the_two_counts_agree_and_ignore_what_lies_beyond_the_width() {
        // 4 wide, 2 high, stride 6: the last 2 columns are not part of the picture.
        let y = [10, 37, 38, 200, 0, 0,
                 37, 37, 255, 16, 0, 0];
        assert_eq!(count_direct(&y, 6, 4, 2, 37), 5);
        assert_eq!(count_histogram(&y, 6, 4, 2, 37), (5, 8));
        assert_eq!(count_direct(&y, 6, 4, 2, 255), 8);
        assert_eq!(count_histogram(&y, 6, 4, 2, 255), (8, 8));
    }

    #[test]
    fn the_two_counts_agree_with_a_sample_by_sample_count() {
        // Values from a fixed linear congruential sequence; widths around
        // the multiples of 4 the histogram walks in, and every kind of T.
        let mut state = 12345u32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        };
        for &(w, h, stride) in &[(1usize, 1usize, 1usize), (3, 2, 3), (4, 3, 9), (5, 4, 5), (6, 1, 8), (7, 5, 7), (64, 9, 70), (67, 3, 67)] {
            let y: Vec<u8> = (0..stride * h).map(|_| next()).collect();
            for &t in &[0u32, 1, 16, 37, 127, 128, 254, 255] {
                let mut expected = 0u64;
                for row in 0..h {
                    for col in 0..w {
                        if (y[row * stride + col] as u32) <= t { expected += 1; }
                    }
                }
                assert_eq!(count_direct(&y, stride, w, h, t), expected, "direct {}x{} T={}", w, h, t);
                assert_eq!(count_histogram(&y, stride, w, h, t), (expected, (w * h) as u64), "histogram {}x{} T={}", w, h, t);
            }
        }
    }

    // ---------- worker threads ----------

    #[test]
    fn jobs_side_by_side_give_their_results_in_order() {
        for workers in [0usize, 1, 2, 3, 8, 100] {
            for n in [0usize, 1, 2, 37] {
                let results = run_side_by_side(0..n, workers, |i| i * i, |_| false);
                let expected: Vec<usize> = (0..n).map(|i| i * i).collect();
                assert_eq!(results, expected, "workers {} n {}", workers, n);
            }
        }
    }

    #[test]
    fn every_job_before_one_that_ends_the_work_still_runs() {
        for workers in [1usize, 2, 3, 8] {
            for _ in 0..50 {
                // Jobs 11 and 23 end the work. 11 comes first in order.
                let results = run_side_by_side(0..40, workers, |i| i, |&i| i == 11 || i == 23);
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

    #[test]
    fn the_first_error_in_sample_order_is_returned_for_any_number_of_worker_threads() {
        fn error(data: &[u8], workers: usize) -> (String, String, String) {
            match detect_in(data, &[], workers) {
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
        let mut hevc = good.clone();
        hevc.entries[0][4..8].copy_from_slice(b"hvc1");
        assert_eq!(error_of(&hevc, &[]), pair("unsupported_format", "unsupported_codec"));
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
