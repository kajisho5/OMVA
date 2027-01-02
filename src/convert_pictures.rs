//! The part of convert that encodes pictures again, in another size or with
//! another quality. Specification: docs/convert-spec.md, §5.

use super::drawn::{Contrasts, Drawing, Shot, Texts, Witness};
use super::{read_back, Data, Made, Making};
use omva::chroma::{self, Coarser};
use omva::digest::Digest;
use omva::filters::recipe::{Prepared, Recipe};
use omva::h264::encode::{digest, Encoder, NewPicture, Planes, Request, Settings, LONGEST_GROUP};
use omva::h264::{ColorInfo, Config, DecodedFrame, Plane, Stated};
use omva::lettering::View;
use omva::math::log10;
use omva::movie::Movie;
use omva::mux::compose::{self, Area, NewTrack, Place, Resize};
use omva::mux::{Section, Value};
use omva::parallel::{in_order, processors, Helpers};
use omva::picture_encode::{self, Form, Wish};
use omva::presented::{Pictures, Timed};
use omva::reshape::{Layout, Orientation, Rect, Reshaper};
use omva::rgb::{rgba_of, Colors};
use omva::video::{Config as Codec, Native};
use omva::{picture, unsupported, PErr, R};
use std::collections::BTreeMap;

/// The quantisation parameter if none is requested.
const QP: u8 = 22;

/// The same for VP8, which has other numbers.
const VP8_QP: u8 = 22;

/// The quality of JPEG if none is requested.
const QUALITY: u8 = 90;

/// So many seconds after a key frame, the next one begins.
const KEY_SECONDS: u64 = 2;

/// So many units of the timescale after it at the latest. A composition offset is no greater
/// than twice this time, and has to fit into 32 bits.
const MOST_UNITS: u64 = 1 << 30;

/// The size of the pictures as they are shown. What is left open follows from their
/// shape.
#[derive(Clone, Copy)]
pub enum Size {
    Both(u32, u32),
    Width(u32),
    Height(u32),
}

impl Size {
    /// `<W>x<H>`, `<W>x` or `x<H>`.
    pub fn read(text: &str) -> Option<Size> {
        let (width, height) = text.split_once('x')?;
        let number = |text: &str| text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse().ok())?;
        match (width, height) {
            ("", height) => number(height).map(Size::Height),
            (width, "") => number(width).map(Size::Width),
            (width, height) => Some(Size::Both(number(width)?, number(height)?)),
        }
    }
}

/// How the pictures come to their new size.
#[derive(Clone, Copy)]
pub enum Frame {
    Size(Size),
    /// As large as possible within this one, with black beside them.
    Fit(u32, u32),
    /// They cover all of this one, and what goes beyond it is cut off.
    Fill(u32, u32),
}

/// What the pictures are to be.
#[derive(Clone, Copy)]
pub struct Wanted {
    /// The part of the pictures, as they are shown, that remains.
    pub crop: Option<Rect>,
    /// How what is shown is turned.
    pub turn: Orientation,
    /// Whether the samples are turned, so that no player has to do it.
    pub is_upright: bool,
    pub frame: Option<Frame>,
    /// The number of pictures in a second, as a fraction.
    pub rate: Option<(u32, u32)>,
    pub qp: Option<u8>,
    /// Without one it is H.264, if the pictures are encoded at all.
    pub codec: Option<picture_encode::Codec>,
    /// Of JPEG.
    pub quality: Option<u8>,
    /// The pictures go into a format that is made for screens: upright, with square pixels and
    /// without anything that says how to show them.
    pub is_for_screens: bool,
}

impl Wanted {
    /// Whether the samples have to be read, and not only the header.
    fn is_about_samples(&self) -> bool {
        self.is_for_screens || self.is_upright || self.frame.is_some() || self.crop.is_some() || self.rate.is_some() || self.qp.is_some() || self.codec.is_some()
    }

    fn encoder(&self) -> Wish {
        let codec = self.codec.unwrap_or(picture_encode::Codec::H264);
        Wish { codec, quality: self.quality.unwrap_or(QUALITY), quantizer: self.qp.unwrap_or(VP8_QP) }
    }
}

/// How the pictures are encoded.
enum Encoding {
    H264(u8, Box<Settings>),
    Other(Wish),
}

/// `<W>x<H>`.
pub fn both(text: &str) -> Option<(u32, u32)> {
    match Size::read(text)? {
        Size::Both(width, height) => Some((width, height)),
        _ => None,
    }
}

/// `<W>x<H>+<X>+<Y>`.
pub fn part(text: &str) -> Option<Rect> {
    let mut fields = text.split('+');
    let (width, height) = both(fields.next()?)?;
    let mut number = || fields.next().filter(|text| text.bytes().all(|b| b.is_ascii_digit()))?.parse().ok();
    let part = Rect { x: number()?, y: number()?, width, height };
    fields.next().is_none().then_some(part)
}

/// The first video track, and what is to become of it.
pub struct Change<'a> {
    movie: &'a Movie,
    pub track: usize,
    /// `None` if only the header changes.
    pictures: Option<Pictures<'a>>,
    /// What becomes of each picture as it is stored, and the size of the new one.
    layout: Layout,
    to: (u32, u32),
    /// How the movie turns the pictures, before and after the change.
    orientations: [Orientation; 2],
    /// The parts of the picture that are used, as it is shown before and after the change.
    used: [Option<Rect>; 2],
    pub resize: Option<Resize>,
    timescale: u32,
    /// The pictures as they are encoded, and the texts that they get.
    shots: Vec<Shot>,
    /// The edit list for them, in the units of this timescale.
    edits: Vec<(u64, i64)>,
    /// The rate that was demanded.
    wanted_rate: Option<(u32, u32)>,
    /// How many pictures are shown again, and how many are left out, for it.
    repeated: Option<(usize, usize)>,
    pub drawing: Option<Drawing<'a>>,
    filters: Option<Filters>,
    /// What the samples mean when they go to an encoder other than that of H.264.
    color: ColorInfo,
    /// `None` if the pictures are copied, or become an animation.
    encoder: Option<Encoding>,
    is_for_screens: bool,
}

/// The filters for the pictures.
struct Filters {
    names: Vec<String>,
    prepared: Prepared,
    /// The number of the first shot of each picture, if the movie shows it.
    firsts: Vec<Option<usize>>,
}

/// What the pictures are after the filters in the first shot, and what they were before if
/// the filters do something else in a later one.
type Filtered = ([Vec<u8>; 3], Option<[Vec<u8>; 3]>);

impl Filters {
    fn apply(&self, planes: [Vec<u8>; 3], picture: usize, shots: &[Shot]) -> R<Filtered> {
        let Some(first) = self.firsts[picture] else { return Ok((planes, None)) };
        let is_same = |number: usize| self.prepared.is_same((first, shots[first].start), (number, shots[number].start));
        let goes_on = (first + 1..shots.len()).take_while(|&number| shots[number].picture == picture).any(|number| !is_same(number));
        let before = goes_on.then(|| planes.clone());
        Ok((self.prepared.apply(planes, first, shots[first].start)?, before))
    }

    /// The same for the shot `number`, unless it looks like the one in front of it.
    fn again(&self, before: &[Vec<u8>; 3], number: usize, shots: &[Shot]) -> R<Option<[Vec<u8>; 3]>> {
        let is_same = self.prepared.is_same((number - 1, shots[number - 1].start), (number, shots[number].start));
        if is_same { Ok(None) } else { self.prepared.apply(before.clone(), number, shots[number].start).map(Some) }
    }
}

fn invalid(message: String) -> PErr {
    PErr::new("invalid_argument", "invalid_request", message)
}

fn too_far() -> PErr {
    PErr::new("verification_failed", "internal_error", "the times at which pictures are decoded and shown are too far apart".to_string())
}

/// The even number that is nearest to `value`, but not 0.
fn even(value: f64) -> u32 {
    (2.0 * f64::clamp((value / 2.0).round(), 1.0, (1u32 << 30) as f64)) as u32
}

fn check_size(option: &str, (width, height): (u32, u32)) -> R<()> {
    if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
        return Err(invalid(format!("{option}: the width and the height must be even and greater than 0, not {width}x{height}")));
    }
    Ok(())
}

/// The size of a picture of this shape that is as large as possible within `limit`.
fn largest((width, height): (u32, u32), shape: f64) -> (u32, u32) {
    match width as f64 > height as f64 * shape {
        true => (even(height as f64 * shape).min(width), height),
        false => (width, even(width as f64 / shape).min(height)),
    }
}

/// Where something of this size begins in the middle of something larger.
fn centred(all: (u32, u32), size: (u32, u32)) -> (u32, u32) {
    ((all.0 - size.0) / 4 * 2, (all.1 - size.1) / 4 * 2)
}

/// The size that is meant for pictures whose width is `shape` times their height.
fn choose_size(size: Size, shape: f64) -> R<(u32, u32)> {
    let (width, height) = match size {
        Size::Both(width, height) => (width, height),
        Size::Width(width) => (width, even(width as f64 / shape)),
        Size::Height(height) => (even(height as f64 * shape), height),
    };
    check_size("--size", (width, height))?;
    let keeps_shape = |(width, height): (u32, u32)| {
        let (width, height) = (width as f64, height as f64);
        (width - height * shape).abs() <= 1.0 || (height - width / shape).abs() <= 1.0
    };
    if keeps_shape((width, height)) {
        return Ok((width, height));
    }
    let others = [(width, even(width as f64 / shape)), (even(height as f64 * shape), height)];
    let others: Vec<String> = others.into_iter().filter(|&size| keeps_shape(size)).map(|(width, height)| format!("{width}x{height}")).collect();
    let advice = match &others[..] {
        [] => "a larger size is needed to keep the shape".to_string(),
        [one] => format!("{one} keeps the shape"),
        more => format!("{} keep the shape", more.join(" and ")),
    };
    Err(invalid(format!(
        "--size: {width}x{height} would distort the pictures, whose width is {shape:.4} times their height; {advice}"
    )))
}

/// Whether players take the colours for those of BT.709 if a stream of this size
/// does not say what they are.
fn is_guessed_709((width, height): (u32, u32)) -> bool {
    width >= 1280 || height > 576
}

/// The number of pictures in a second as a fraction, and whether they all last
/// equally long. If not, how many begin within a second at most.
fn rate(durations: &[u32], timescale: u32) -> ((u32, u32), bool) {
    let first = durations.first().copied().unwrap_or(1).max(1);
    // How long the last one lasts does not matter. More than a thousand in a second
    // are not meant like that.
    if durations.iter().rev().skip(1).all(|&duration| duration == first) && timescale / first <= 1000 {
        return ((timescale, first), true);
    }
    let start = |at: &mut u64, &duration: &u32| Some(std::mem::replace(at, *at + duration as u64));
    let starts: Vec<u64> = durations.iter().scan(0, start).collect();
    let (mut most, mut end) = (1, 0);
    for (number, start) in starts.iter().enumerate() {
        while starts.get(end).is_some_and(|&next| next < start + timescale as u64) {
            end += 1;
        }
        most = most.max(end - number);
    }
    ((most as u32, 1), false)
}

/// How a movie places a track: the size that its header states, and what the matrices
/// do to it.
struct Placed {
    /// `None` if the header does not state one.
    size: Option<(f64, f64)>,
    /// How much wider than high the matrices make it, before it is turned.
    wider: f64,
    orientation: Orientation,
    /// Whether it is turned by right angles or mirrored, and no more than that.
    is_straight: bool,
}

impl Placed {
    /// A matrix that leaves nothing of the track counts as none.
    fn of(movie: &Movie, track: usize) -> Placed {
        let nothing = Placed { size: None, wider: 1.0, orientation: Orientation::UPRIGHT, is_straight: true };
        let Some((matrix, width, height)) = movie.display(track) else { return nothing };
        let size = (width > 0.0 && height > 0.0).then_some((width, height));
        let (wide, high) = compose::scales(&matrix);
        if wide == 0.0 || high == 0.0 {
            return Placed { size, ..nothing };
        }
        let orientation = compose::orientation_of(&matrix);
        Placed { size, wider: wide / high, orientation: orientation.unwrap_or(Orientation::UPRIGHT), is_straight: orientation.is_some() }
    }
}

fn interlaced() -> PErr {
    unsupported("interlaced_not_supported", "the pictures are interlaced, and only whole ones are written")
}

fn oblique() -> PErr {
    unsupported("unsupported_format", "the file turns the pictures by another angle than 90, 180 or 270 degrees")
}

/// What becomes of the movie if the file turns the same samples in another way.
fn turned(movie: &Movie, track: usize, turn: Orientation, orientation: Orientation) -> R<Resize> {
    let message = "the file does not say where it shows the pictures, so they cannot be turned";
    let area = compose::area_of(movie, track).ok_or_else(|| unsupported("unsupported_format", message))?;
    let new = turn.size((area.width, area.height));
    let factors = (new.0 / area.width, new.1 / area.height);
    Ok(Resize { track, factors, texts: 1.0, shift: (0.0, 0.0), size: None, orientation })
}

/// The change with what depends on the other tracks. Refuses it if one of them would no
/// longer fit to the pictures.
fn settled(movie: &Movie, mut resize: Resize, wanted: &Wanted) -> R<Resize> {
    let (track, (across, down)) = (resize.track, resize.factors);
    let others = || (0..movie.tracks.len()).filter(|&other| other != track);
    if wanted.turn != Orientation::UPRIGHT || wanted.crop.is_some() || (across / down - 1.0).abs() > 0.01 {
        let is_shown = |other: usize| movie.tracks[other].kind == "video" && compose::picture_area(movie, other).is_some();
        if others().any(is_shown) {
            let message = "the movie shows a second track with pictures, which would no longer fit to the first one";
            return Err(unsupported("unsupported_format", message));
        }
    }
    if let Some(old) = compose::area_of(movie, track) {
        // Texts are as large as they can be for a picture of this height, or of this width.
        let limit = |area: Area| f64::min(area.height, 0.75 * area.width);
        let new = resize.area(old);
        resize.texts = limit(new) / limit(old);
        // Some programs leave pictures that they turn beside the place where the picture
        // begins. Without other tracks there, that says nothing.
        if others().all(|other| compose::area_of(movie, other).is_none()) {
            resize.shift = (-new.x, -new.y);
        }
    }
    Ok(resize)
}

/// How the file makes players turn the pictures.
fn words(orientation: Orientation) -> String {
    let mirrored = orientation.then(Orientation::MIRRORED);
    let turned = |orientation: Orientation| (0..4).find(|&count| Orientation::quarters(count) == orientation);
    match (turned(orientation), turned(mirrored)) {
        (Some(0), _) => "upright".to_string(),
        (Some(count), _) => format!("turned by {}", 90 * count),
        (_, Some(0)) => "mirrored".to_string(),
        (_, count) => format!("turned by {} and mirrored", 90 * count.unwrap_or(0)),
    }
}

/// How pictures of the size `from` are laid out, whose width is `shape` times their height
/// without any turn. The movie turns them by the first orientation now and by the second one
/// later. Also the new size, and the parts that are used of the pictures and filled by them,
/// as they are shown.
fn lay_out(wanted: &Wanted, from: (u32, u32), shape: f64, [old, new]: [Orientation; 2]) -> R<(Layout, (u32, u32), [Option<Rect>; 2])> {
    // With square samples, the pictures have this size.
    let square = (if (shape * from.1 as f64 - from.0 as f64).abs() < 1.0 { from.0 } else { even(shape * from.1 as f64) }, from.1);
    let all = old.size(square);
    let part = wanted.crop.unwrap_or(Rect::whole(all));
    if wanted.crop.is_some() {
        check_size("--crop", part.size())?;
        if part.x % 2 != 0 || part.y % 2 != 0 {
            return Err(invalid(format!("--crop: the place must be even, not {} and {}", part.x, part.y)));
        }
        let is_inside = |start: u32, length: u32, all: u32| start.checked_add(length).is_some_and(|end| end <= all);
        if !is_inside(part.x, part.width, all.0) || !is_inside(part.y, part.height, all.1) {
            return Err(invalid(format!("--crop: the part goes beyond the pictures, which are shown with {}x{}", all.0, all.1)));
        }
    }
    let shown_shape = match wanted.crop {
        Some(part) => part.width as f64 / part.height as f64,
        None => old.size((shape, 1.0)).0 / old.size((shape, 1.0)).1,
    };
    let turned_shape = if wanted.turn.is_turned { 1.0 / shown_shape } else { shown_shape };
    let (mut part, mut filled, canvas) = match wanted.frame {
        None => (part, wanted.turn.size(part.size()), wanted.turn.size(part.size())),
        Some(Frame::Size(size)) => {
            let size = choose_size(size, turned_shape)?;
            (part, size, size)
        }
        Some(Frame::Fit(width, height)) => {
            check_size("--fit", (width, height))?;
            (part, largest((width, height), turned_shape), (width, height))
        }
        Some(Frame::Fill(width, height)) => {
            check_size("--fill", (width, height))?;
            let (wide, high) = wanted.turn.size((width as f64, height as f64));
            let size = largest(part.size(), wide / high);
            let (x, y) = centred(part.size(), size);
            (Rect { x: part.x + x, y: part.y + y, width: size.0, height: size.1 }, (width, height), (width, height))
        }
    };
    let place = centred(canvas, filled);
    let used = [Some(part), Some(Rect { x: place.0, y: place.1, width: filled.0, height: filled.1 })];

    let is_whole = part == Rect::whole(all);
    part = old.stored(part, square);
    if !is_whole && (part.x % 2 != 0 || part.y % 2 != 0) {
        let message = format!("a part of pictures with {}x{} pixels cannot be taken when they are turned or mirrored, because these numbers are not even", from.0, from.1);
        return Err(unsupported("unsupported_format", &message));
    }
    if square.0 != from.0 {
        // The samples are not square. The nearest even ones begin and end the part.
        let stored = |x: u32| ((x as f64 * from.0 as f64 / square.0 as f64 / 2.0).round() as u32 * 2).min(from.0);
        let start = stored(part.x).min(from.0 - 2);
        part = Rect { x: start, width: (stored(part.x + part.width).max(start + 2)) - start, ..part };
    }
    let (turn, orientation) = if wanted.is_upright { (new, Orientation::UPRIGHT) } else { (Orientation::UPRIGHT, new) };
    let stored_canvas = orientation.size(canvas);
    let placed = orientation.stored(Rect { x: place.0, y: place.1, width: filled.0, height: filled.1 }, stored_canvas);
    filled = new.size(filled);
    let layout = Layout { from, part, to: filled, turn, canvas: stored_canvas, place: (placed.x, placed.y) };
    Ok((layout, canvas, used))
}

/// The pictures for another rate.
struct Retimed {
    shots: Vec<Shot>,
    timescale: u32,
    edits: Vec<(u64, i64)>,
    /// How many pictures are shown more than once, all but the first time, and how many
    /// not at all.
    repeated: (usize, usize),
}

/// The pictures at this rate. `None` if they have it already.
fn at_rate(pictures: &Pictures, (number, parts): (u32, u32)) -> R<Option<Retimed>> {
    let durations: Vec<u32> = pictures.durations().collect();
    let is_own = |(own, one): (u32, u32)| own as u64 * parts as u64 == number as u64 * one as u64;
    // The last picture can last longer than the others.
    let last = durations.last().map_or(0.0, |&last| last as f64 / pictures.timescale() as f64) * number as f64 / parts as f64;
    if matches!(rate(&durations, pictures.timescale()), (own, true) if is_own(own)) && (0.499..1.501).contains(&last) {
        return Ok(None);
    }
    // Fine enough for the end of the last picture, which does not wait for the next one.
    let timescale = number * 10000u32.div_ceil(number);
    let step = parts as u64 * (timescale / number) as u64;
    let period = parts as f64 / number as f64;
    let times: Vec<(f64, f64)> = pictures.times().collect();
    // Many programs round times to milliseconds. A picture that begins so little later is
    // meant as well.
    let late = f64::min(0.001, period / 4.0);
    let unfit = || PErr::new("verification_failed", "internal_error", "the edit list does not fit the times of the pictures".to_string());

    let (mut shots, mut edits, mut media) = (Vec::<Shot>::new(), Vec::new(), 0);
    let (mut seen, mut last) = (0, None);
    let (mut first, mut stretches) = (0, pictures.stretches.iter());
    for stretch in pictures.edits.chunk_by(|a, b| (a.1 < 0) == (b.1 < 0)) {
        let length = stretch.iter().map(|edit| edit.0).sum::<u64>();
        if stretch[0].1 < 0 {
            edits.push((length, -1));
            continue;
        }
        let count = *stretches.next().unwrap_or(&0);
        let own = times.get(first..first + count).filter(|own| !own.is_empty()).ok_or_else(unfit)?;
        let (start, end) = (own[0].0, own[count - 1].1);
        let new = ((end - start) / period).round().max(1.0) as u64;
        // The edit must not go on into the pictures of the next one.
        let whole = (length as u128 * timescale as u128).div_ceil(pictures.movie_timescale() as u128) as u64;
        let whole = whole.max((new - 1) * step + 1);
        let mut at = 0;
        for k in 0..new {
            let time = start + k as f64 * period;
            while own.get(at + 1).is_some_and(|next| next.0 <= time + late) {
                at += 1;
            }
            let duration = if k + 1 == new { whole - k * step } else { step };
            let duration = u32::try_from(duration).map_err(|_| unsupported("unsupported_format", "a picture is shown for too long"))?;
            let end = if k + 1 == new { end } else { time + period };
            seen += (last != Some(first + at)) as usize;
            last = Some(first + at);
            shots.push(Shot { picture: first + at, start: time, end, duration, is_last: true });
        }
        edits.push((length, media as i64));
        media += whole;
        first += count;
    }
    if first != times.len() {
        return Err(unfit());
    }
    let repeated = (shots.len() - seen, times.len() - seen);
    Ok(Some(Retimed { shots, timescale, edits, repeated }))
}

impl<'a> Change<'a> {
    /// Only the header of the track gets another matrix. So it does not matter how the
    /// pictures are encoded.
    fn by_header(movie: &'a Movie, track: usize, wanted: Wanted, placed: Placed) -> R<Change<'a>> {
        if !placed.is_straight {
            return Err(oblique());
        }
        let orientations = [placed.orientation, placed.orientation.then(wanted.turn)];
        let resize = settled(movie, turned(movie, track, wanted.turn, orientations[1])?, &wanted)?;
        let stated = movie.describe(track, 0)?;
        let from = (stated.width.unwrap_or(0), stated.height.unwrap_or(0));
        Ok(Change {
            movie,
            track,
            pictures: None,
            layout: Layout::same(from),
            to: from,
            orientations,
            used: [None, None],
            resize: Some(resize),
            timescale: movie.tracks[track].timescale,
            shots: Vec::new(),
            edits: Vec::new(),
            wanted_rate: None,
            repeated: None,
            drawing: None,
            filters: None,
            color: ColorInfo::default(),
            encoder: None,
            is_for_screens: false,
        })
    }

    /// The pictures, whenever their samples are read.
    fn pictures(&self) -> R<&Pictures<'a>> {
        let missing = || PErr::new("verification_failed", "internal_error", "the pictures were not read".to_string());
        self.pictures.as_ref().ok_or_else(missing)
    }

    /// Whether the samples of a picture have another place in it than before.
    fn is_rearranged(&self) -> bool {
        let Layout { from, part, to, turn, canvas, .. } = self.layout;
        part != Rect::whole(from) || turn != Orientation::UPRIGHT || to != canvas
    }

    /// `texts` are to be drawn into the pictures.
    /// So are the results of the filters of `recipe`.
    pub fn new(movie: &'a Movie, wanted: Wanted, texts: Option<&'a Texts>, recipe: Option<&Recipe>) -> R<Change<'a>> {
        // A filter has to know where the top of the picture is, and that a pixel is square.
        let wanted = Wanted { is_upright: wanted.is_upright || recipe.is_some() || wanted.is_for_screens, ..wanted };
        let track = movie.tracks.iter().position(|track| track.kind == "video");
        let track = track.ok_or_else(|| unsupported("no_video_track", "the file has no pictures that could be changed"))?;
        let placed = Placed::of(movie, track);
        let orientation = placed.orientation.then(wanted.turn);
        if texts.is_none() && !wanted.is_about_samples() {
            return Change::by_header(movie, track, wanted, placed);
        }
        let pictures = Pictures::new(movie, track)?;
        let Stated { width, height, color, mut sample_aspect } = pictures.stated;
        let meaning = picture::shown_colors(movie, track, color)?;
        // The encoder writes 4:2:0 and nothing else.
        let mut color = chroma::converted(color);
        let from = (width, height);
        let is_turned_anew = orientation != placed.orientation;
        let bakes = wanted.is_upright && orientation != Orientation::UPRIGHT;
        let is_reshaped = wanted.frame.is_some() || wanted.crop.is_some() || bakes || recipe.is_some() || wanted.is_for_screens;
        let (mut layout, mut resize) = (Layout::same(from), None);
        let (mut orientations, mut used) = ([placed.orientation, orientation], [None, None]);
        let mut shape = 1.0;
        if (is_reshaped || is_turned_anew || wanted.is_upright || texts.is_some()) && !placed.is_straight {
            return Err(oblique());
        }
        if is_reshaped || texts.is_some() {
            let mut samples = None;
            for &entry in &pictures.entries {
                let stated = movie.describe(track, entry)?.pixel;
                if samples.is_some_and(|samples| samples != stated) {
                    return Err(unsupported("unsupported_format", "the shape of the samples changes within the track"));
                }
                if compose::is_cut_off(movie, track, entry, from)? {
                    return Err(unsupported("unsupported_format", "the file shows only a part of the pictures (clap)"));
                }
                samples = Some(stated);
            }
            let by_stream = sample_aspect.map(|(width, height)| (width as u32, height as u32));
            let samples = samples.flatten().or(by_stream);
            let (across, down) = samples.unwrap_or((1, 1));
            shape = (width as f64 * across as f64) / (height as f64 * down as f64);
            let own = (width as f64 * across as f64 / down as f64, height as f64);
            let (wide, high) = placed.size.unwrap_or(own);
            let by_header = (wide * placed.wider, high);
            // Some programs write the stored size into the header, whatever shape the
            // samples have. Such a header says nothing about the shape.
            let is_stored_size = by_header == (width as f64, height as f64);
            let header_shape = by_header.0 / by_header.1;
            if samples.is_none() {
                shape = header_shape;
            } else if (header_shape / shape - 1.0).abs() > 0.01 && !is_stored_size {
                let message = format!(
                    "the file contradicts itself about the shape of the pictures: the width is {header_shape:.4} times the \
                     height by the track header, but {shape:.4} times by the pictures"
                );
                return Err(unsupported("unsupported_format", &message));
            }
            if is_reshaped {
                let (canvas, parts);
                (layout, canvas, parts) = lay_out(&wanted, from, shape, [placed.orientation, orientation])?;
                if layout != Layout::same(from) || across != down {
                    let old = placed.orientation.size(by_header);
                    let factors = (canvas.0 as f64 / old.0, canvas.1 as f64 / old.1);
                    if bakes {
                        orientations[1] = Orientation::UPRIGHT;
                    }
                    resize = Some(Resize { track, factors, texts: 1.0, shift: (0.0, 0.0), size: Some(layout.canvas), orientation: orientations[1] });
                    sample_aspect = Some((1, 1));
                    used = parts;
                }
            }
        }
        if resize.is_none() && is_turned_anew {
            resize = Some(turned(movie, track, wanted.turn, orientation)?);
        }
        let resize = resize.map(|resize| settled(movie, resize, &wanted)).transpose()?;
        let to = layout.canvas;

        // A text can begin and end within a picture, to the millisecond.
        let retimed = wanted.rate.map(|rate| at_rate(&pictures, rate)).transpose()?.flatten();
        let units = retimed.as_ref().map_or(pictures.timescale(), |retimed| retimed.timescale);
        let finer = if texts.is_some() { 1000u32.div_ceil(units) } else { 1 };
        let timescale = units * finer;
        let (mut shots, mut edits, repeated) = match retimed {
            Some(Retimed { shots, edits, repeated, .. }) => (shots, edits, Some(repeated)),
            None => {
                let times = pictures.durations().zip(pictures.times()).enumerate();
                let shots = times.map(|(picture, (duration, (start, end)))| Shot { picture, start, end, duration, is_last: true });
                let edits = if pictures.is_whole { Vec::new() } else { pictures.edits.clone() };
                (shots.collect(), edits, None)
            }
        };
        for shot in &mut shots {
            let duration = shot.duration.checked_mul(finer);
            shot.duration = duration.ok_or_else(|| unsupported("unsupported_format", "a picture lasts too long to be divided for a text"))?;
        }
        // -1 stands for a pause.
        for (_, time) in edits.iter_mut().filter(|edit| edit.1 > 0) {
            *time = time.saturating_mul(finer as i64);
        }
        let mut drawing = None;
        if let Some(texts) = texts {
            // Where only the samples are not square, the lines count.
            let (wide, high) = if is_reshaped { (to.0 as f64, to.1 as f64) } else { (to.1 as f64 * shape, to.1 as f64) };
            let Orientation { is_turned, is_mirrored } = orientations[1];
            let view = View { stored: to, shown: orientations[1].size((wide, high)), is_turned, is_mirrored };
            let (made, divided) = Drawing::new(texts, view, shots, timescale)?;
            (drawing, shots) = (Some(made), divided);
        }
        let is_changed = resize.is_some_and(|resize| resize.size.is_some()) || repeated.is_some() || wanted.qp.is_some() || wanted.quality.is_some() || texts.is_some() || recipe.is_some();
        let is_changed = is_changed || match wanted.codec {
            Some(codec) => !is_already(movie, track, &pictures.entries, codec)?,
            None => false,
        };
        // The conversion is done without the encoder if nothing else changes the pictures.
        let is_untouched = layout == Layout::same(from) && drawing.is_none() && recipe.is_none();
        let mut meaning = if is_untouched || meaning.matrix_coefficients != Some(0) { meaning } else { chroma::converted(meaning) };
        if matches!(meaning.matrix_coefficients, None | Some(2)) && is_guessed_709(from) != is_guessed_709(to) {
            meaning.matrix_coefficients = Some(if is_guessed_709(from) { 1 } else { 6 });
        }
        let filters = match recipe {
            Some(recipe) => {
                let mut firsts = vec![None; pictures.durations().count()];
                for (number, shot) in shots.iter().enumerate().rev() {
                    firsts[shot.picture] = Some(number);
                }
                let times = shots.iter().map(|shot| (shot.start, shot.end));
                Some(Filters { names: recipe.names(), prepared: recipe.prepared(to, &meaning, is_guessed_709(from), times)?, firsts })
            }
            None => None,
        };
        let wish = wanted.encoder();
        let encoder = match is_changed && !wanted.is_for_screens {
            false => None,
            true if wish.codec != picture_encode::Codec::H264 => Some(Encoding::Other(wish)),
            true => {
                let is_open = matches!(color.matrix_coefficients, None | Some(2)) && !compose::states_colors(movie, track, pictures.entries[0])?;
                if is_open && is_guessed_709(from) != is_guessed_709(to) {
                    color.matrix_coefficients = Some(if is_guessed_709(from) { 1 } else { 6 });
                }
                let durations: Vec<u32> = shots.iter().map(|shot| shot.duration).collect();
                let (rate, is_rate_constant) = rate(&durations, timescale);
                let qp = wanted.qp.unwrap_or(QP);
                let key_interval = (KEY_SECONDS * timescale as u64).min(MOST_UNITS) as u32;
                let (width, height) = to;
                let request = Request { width, height, rate, is_rate_constant, qp, key_interval, color, sample_aspect };
                Some(Encoding::H264(qp, Box::new(Settings::new(request)?)))
            }
        };
        Ok(Change { movie, track, pictures: Some(pictures), layout, to, orientations, used, resize, timescale, shots, edits, wanted_rate: wanted.rate, repeated, drawing, filters, color: meaning, encoder, is_for_screens: wanted.is_for_screens })
    }

    /// The size of the new pictures as they are stored.
    pub fn size(&self) -> (u32, u32) {
        self.to
    }

    pub fn shots(&self) -> &[Shot] {
        &self.shots
    }

    /// The units of the durations of the shots.
    pub fn timescale(&self) -> u32 {
        self.timescale
    }

    pub fn drawn_section(&self) -> Option<Section> {
        self.drawing.as_ref().map(|drawing| drawing.section())
    }

    /// What the samples of the pictures mean. If nothing says it, the size of the pictures
    /// decides, as it does for the filters and in players.
    fn meaning(&self, color: ColorInfo) -> R<Colors> {
        let mut color = picture::shown_colors(self.movie, self.track, color)?;
        if matches!(color.matrix_coefficients, None | Some(2)) {
            color.matrix_coefficients = Some(if is_guessed_709(self.layout.from) { 1 } else { 6 });
        }
        Colors::of(&color)
    }

    /// Whether the pictures are encoded with all that the input has of them.
    fn is_untouched(&self) -> bool {
        self.layout == Layout::same(self.layout.from) && self.drawing.is_none() && self.filters.is_none()
    }

    /// Refuse pictures whose samples of colour do not fit when they are turned or filtered.
    fn check_even(&self) -> R<()> {
        let (width, height) = self.to;
        if width % 2 != 0 || height % 2 != 0 {
            let message = format!("pictures with {width}x{height} pixels cannot be turned or filtered, because these numbers are not even; --size gives them another size");
            return Err(unsupported("unsupported_format", &message));
        }
        Ok(())
    }

    /// Hand over the picture of each shot as R, G, B and how opaque each pixel is, with the
    /// number of the shot.
    pub fn shown(&self, mut take: impl FnMut(Vec<u8>, usize) -> R<()>) -> R<()> {
        let stated = self.pictures()?.stated;
        if !self.is_untouched() {
            let (width, height) = self.to;
            self.check_even()?;
            let color = chroma::converted(stated.color);
            let colors = self.meaning(color)?;
            self.finished(|planes, number, _| {
                let strides = [width, width / 2, width / 2];
                let mut planes = planes.into_iter().zip(strides).map(|(data, stride)| Plane { data, stride });
                let planes = std::array::from_fn(|_| planes.next().unwrap_or(Plane { data: Vec::new(), stride: 0 }));
                let frame = DecodedFrame {
                    source_index: 0,
                    pts: 0,
                    random_access: false,
                    width,
                    height,
                    planes,
                    alpha: None,
                    places: (2, 2),
                    color,
                    sample_aspect: None,
                    is_interlaced: false,
                };
                take(rgba_of(&frame, &colors), number)
            })?;
            return Ok(());
        }
        // Nothing changes the pictures, so each of them keeps all of its colours.
        let colors = self.meaning(stated.color)?;
        let change = |frame: DecodedFrame| {
            if frame.is_interlaced {
                return Err(interlaced());
            }
            if colors.is_rgb && frame.places != (1, 1) {
                return Err(unsupported("unsupported_color_matrix", "the pictures are R, G and B, but have not all of them for each pixel"));
            }
            Ok(rgba_of(&frame, &colors))
        };
        let (mut picture, mut shots) = (0, self.shots.iter().enumerate().peekable());
        self.pictures()?.each(change, |rgba| {
            while let Some((number, _)) = shots.next_if(|(_, shot)| shot.picture == picture) {
                take(rgba.clone(), number)?;
            }
            picture += 1;
            Ok(())
        })
    }

    /// The track whose pictures are encoded again.
    pub fn encoded_track(&self) -> Option<usize> {
        self.encoder.as_ref().map(|_| self.track)
    }

    /// Whether QuickTime has a name for the codec of the new pictures that MP4 files do not have.
    pub fn has_own_entry(&self) -> bool {
        matches!(self.encoder, Some(Encoding::Other(wish)) if wish.codec != picture_encode::Codec::Vp8)
    }

    /// Whether the track stays as it is.
    pub fn is_copied(&self) -> bool {
        self.encoder.is_none() && self.resize.is_none()
    }

    /// Whether the samples are square now, and the pictures have the shape that is shown.
    fn is_reshaped(&self) -> bool {
        self.resize.is_some_and(|resize| resize.size.is_some())
    }

    /// Hand over each picture as it is to be written, in the order in which they are shown,
    /// with the number of its shot. Returns the contrasts of the texts that were drawn.
    fn finished(&self, mut take: impl FnMut([Vec<u8>; 3], usize, Option<Witness>) -> R<()>) -> R<Contrasts> {
        let stated = self.pictures()?.stated;
        let coarser = Coarser::new((stated.width, stated.height), stated.color);
        let color = &chroma::converted(stated.color);
        let reshaper = Reshaper::new(self.layout, color)?;
        let reshaped = |frame: DecodedFrame| {
            if frame.is_interlaced {
                return Err(interlaced());
            }
            let number = frame.pts as usize;
            let planes = reshaper.apply(coarser.apply(frame)?);
            match &self.filters {
                Some(filters) => filters.apply(planes, number, &self.shots),
                None => Ok((planes, None)),
            }
        };
        let mut pen = self.drawing.as_ref().map(|drawing| drawing.pen(self.to.0, *color));
        let mut shots = self.shots.iter().enumerate().peekable();
        let mut picture = 0;
        self.pictures()?.each(reshaped, |(mut planes, before)| {
            let mut is_first = true;
            // More than one shot if a text appears or disappears in between, and any
            // number with another rate.
            while let Some((number, _)) = shots.next_if(|(_, shot)| shot.picture == picture) {
                if let Some(before) = before.as_ref().filter(|_| !std::mem::take(&mut is_first)) {
                    if let Some(filters) = &self.filters {
                        planes = filters.again(before, number, &self.shots)?.unwrap_or(planes);
                    }
                }
                let is_needed = shots.peek().is_some_and(|(_, next)| next.picture == picture);
                let clean = is_needed.then(|| planes.clone());
                let witness = pen.as_mut().map(|pen| pen.draw(number, &mut planes)).transpose()?.flatten();
                take(planes, number, witness)?;
                match clean {
                    Some(clean) => planes = clean,
                    None => break,
                }
            }
            picture += 1;
            Ok(())
        })?;
        Ok(pen.map(|pen| pen.contrasts).unwrap_or_default())
    }

    /// Encode the pictures. Nothing if they are copied.
    pub fn encode(&self, data: &mut Data) -> R<Option<Encoded>> {
        let (qp, settings) = match &self.encoder {
            Some(Encoding::H264(qp, settings)) => (qp, settings),
            Some(Encoding::Other(wish)) => return self.encode_other(*wish, data).map(Some),
            None => return Ok(None),
        };
        let mut encoder = Encoder::new(settings, 0)?;
        let mut encoded = Encoded::new(Stream::H264(settings.config()));
        let mut made = Making::new();
        // A decoder shows the last picture for as long as the file states for it. All others
        // it shows until the next one, whatever durations their samples have.
        let last = self.shots.len() - 1;
        let ends_evenly = self.shots.iter().rev().take(LONGEST_GROUP).all(|shot| shot.duration == self.shots[last].duration);
        // The start of the next picture that is handed over, and the decode time of the next one
        // that is encoded.
        let (mut shown, mut decoded) = (0i64, 0i64);
        let mut durations = self.shots.iter().map(|shot| shot.duration);
        // The digests of pictures that are not shown next, by their number.
        let (mut digests, mut waiting, mut next) = (Digest::new(), BTreeMap::new(), 0);
        let mut contrasts = Contrasts::default();
        encoder.side_by_side(
            |push| {
                contrasts = self.finished(|planes, number, witness| {
                    let duration = self.shots[number].duration;
                    push(NewPicture { planes, duration, is_apart: number == last && !ends_evenly }, (shown, witness))?;
                    shown += duration as i64;
                    Ok(())
                })?;
                Ok(())
            },
            |mut picture, (start, witness)| {
                let how = || [format!("with --qp {qp}, which encodes this picture with {}", picture.qp), "a smaller --qp keeps more".to_string()];
                witness.map_or(Ok(()), |witness| witness.judge(&picture.luma, how))?;
                // Nobody needs the samples while the picture waits for its turn.
                picture.luma = Vec::new();
                Ok((picture, start))
            },
            |(picture, start)| {
                encoded.key_frames += picture.is_key as u64;
                encoded.errors += picture.squared_error;
                encoded.greatest = encoded.greatest.max(picture.squared_error);
                waiting.insert(picture.number, picture.digest);
                while let Some(digest) = waiting.remove(&next) {
                    digests.update(digest.as_bytes());
                    next += 1;
                }
                // The decode times are the starts of the pictures as they are shown. So a
                // picture may have to be shown before it is decoded.
                let duration = durations.next().unwrap_or(0);
                let shift = i32::try_from(start - decoded).map_err(|_| too_far())?;
                decoded += duration as i64;
                encoded.delay = encoded.delay.max(-shift);
                data.add(&mut made, &picture.data, duration, shift, picture.is_key)
            },
        )?;
        // Everything is shown later, so that this does not happen.
        made.samples.delay(encoded.delay).ok_or_else(too_far)?;
        encoded.contrasts = contrasts;
        encoded.made = made.finish();
        encoded.digest = digests.finish();
        Ok(Some(encoded))
    }

    /// What the samples of the new pictures are.
    fn form(&self, codec: picture_encode::Codec) -> R<Form> {
        if !self.is_untouched() {
            self.check_even()?;
            return Form::for_codec(codec, &self.native([Vec::new(), Vec::new(), Vec::new()]));
        }
        // The first picture says it, but for whether a later one is transparent.
        let first = picture::configuration(self.movie, &self.movie.tracks[self.track], 0)?;
        let is_opaque = !matches!(first, Codec::Single(_) | Codec::Gif(..) | Codec::Apng(..) | Codec::Webp(..) | Codec::Ffv1(_) | Codec::Plain(_));
        let (mut found, mut is_enough): (Option<Form>, bool) = (None, false);
        let form = |Timed { frame, .. }: Timed| {
            if frame.is_interlaced {
                return Err(interlaced());
            }
            Form::for_codec(codec, &Native { color: self.color, ..frame })
        };
        let result = self.pictures()?.each_native(form, |form| {
            let found = found.get_or_insert(form);
            found.has_opacity |= form.has_opacity;
            is_enough = is_opaque || found.has_opacity;
            // This ends the reading, and nobody sees it.
            if is_enough { Err(PErr::new("verification_failed", "internal_error", "enough".to_string())) } else { Ok(()) }
        });
        match found.filter(|_| is_enough || result.is_ok()) {
            Some(form) => Ok(form),
            None => Err(result.err().unwrap_or_else(|| unsupported("no_video_track", "the track shows no picture"))),
        }
    }

    /// A finished picture as the other encoders get it.
    fn native(&self, planes: [Vec<u8>; 3]) -> Native {
        Native {
            source_index: 0,
            random_access: false,
            width: self.to.0,
            height: self.to.1,
            depths: [8; 2],
            chroma_format: 1,
            planes: planes.into_iter().map(|plane| plane.into_iter().map(u16::from).collect()).collect(),
            color: self.color,
            sample_aspect: None,
            is_interlaced: false,
        }
    }

    /// Encode the pictures with another codec than H.264.
    fn encode_other(&self, wish: Wish, data: &mut Data) -> R<Encoded> {
        let is_709 = is_guessed_709(self.layout.from);
        let form = self.form(wish.codec)?;
        let encoder = picture_encode::Encoder::new(wish, form, self.to)?;
        let mut steps = encoder.in_order()?;
        let (mut made, mut digests) = (Making::new(), Digest::new());
        let (mut key_frames, mut errors, mut greatest, mut is_same) = (0, 0, 0, true);
        let mut add = |coded: &picture_encode::Coded, number: usize| {
            key_frames += coded.is_key as u64;
            errors += coded.squared_error;
            greatest = greatest.max(coded.squared_error);
            digests.update(coded.digest.as_bytes());
            data.add(&mut made, &coded.data, self.shots[number].duration, 0, coded.is_key)
        };
        let fitted = |frame: Native| picture_encode::fitted(frame, wish.codec, &form, is_709);
        let judged = |coded: &picture_encode::Coded, frame: &Native, witness: Option<Witness>| {
            let Some(witness) = witness else { return Ok(()) };
            let luma = picture_encode::luma(coded.shown.as_ref().unwrap_or(frame), &self.color, is_709)?;
            witness.judge(&luma, || self.how(wish))
        };
        // The units since the last key picture.
        let mut since = 0;
        let mut is_key = |number: usize| {
            let is_due = since >= KEY_SECONDS * self.timescale as u64;
            since = (if is_due { 0 } else { since }) + self.shots[number].duration as u64;
            is_due
        };
        let mut contrasts = Contrasts::default();
        if self.is_untouched() {
            let mut shots = self.shots.iter().enumerate().peekable();
            let mut picture = 0;
            let read = |Timed { frame, .. }: Timed| {
                if frame.is_interlaced {
                    return Err(interlaced());
                }
                let fitted = fitted(Native { color: self.color, ..frame })?;
                let coded = if wish.codec.is_intra() { Some(encoder.encode(&fitted.frame)?) } else { None };
                // Those that are encoded in order are needed for it.
                let frame = coded.is_none().then_some(fitted.frame);
                Ok((coded, frame, fitted.is_same))
            };
            self.pictures()?.each_native(read, |(coded, frame, is_kept)| {
                is_same &= is_kept;
                while let Some((number, _)) = shots.next_if(|(_, shot)| shot.picture == picture) {
                    match (&coded, &frame, &mut steps) {
                        (Some(coded), _, _) => add(coded, number)?,
                        (None, Some(frame), Some(steps)) => add(&steps.encode(frame, is_key(number))?, number)?,
                        _ => return Err(PErr::new("verification_failed", "internal_error", "a picture was not encoded".to_string())),
                    }
                }
                picture += 1;
                Ok(())
            })?;
        } else if let Some(steps) = &mut steps {
            contrasts = self.finished(|planes, number, witness| {
                let fitted = fitted(self.native(planes))?;
                is_same &= fitted.is_same;
                let coded = steps.encode(&fitted.frame, is_key(number))?;
                judged(&coded, &fitted.frame, witness)?;
                add(&coded, number)
            })?;
        } else {
            let job = |(planes, number, witness)| {
                let fitted = fitted(self.native(planes))?;
                let coded = encoder.encode(&fitted.frame)?;
                judged(&coded, &fitted.frame, witness)?;
                Ok((coded, number, fitted.is_same))
            };
            let take = |result: R<(picture_encode::Coded, usize, bool)>| {
                let (coded, number, is_kept) = result?;
                is_same &= is_kept;
                add(&coded, number)
            };
            let bytes = self.to.0 as usize * self.to.1 as usize * 3;
            contrasts = in_order(&Helpers::new(processors() - 1), job, take, |push, _| {
                self.finished(|planes, number, witness| push((planes, number, witness), bytes))
            })?;
        }
        // A rate can leave pictures out.
        let is_lossless = is_same && self.is_untouched() && encoder.is_exact() && self.repeated.is_none_or(|(_, dropped)| dropped == 0);
        let mut encoded = Encoded::new(Stream::Other { encoder: Box::new(encoder), is_lossless });
        (encoded.key_frames, encoded.errors, encoded.greatest) = (key_frames, errors, greatest);
        encoded.contrasts = contrasts;
        encoded.made = made.finish();
        encoded.digest = digests.finish();
        Ok(encoded)
    }

    /// How pictures are encoded, and what makes them better.
    fn how(&self, wish: Wish) -> [String; 2] {
        use picture_encode::Codec::{Mjpeg, Vp8};
        let (how, advice) = match wish.codec {
            Vp8 => (format!("with --qp {}", wish.quantizer), "a smaller --qp keeps more"),
            Mjpeg => (format!("with --quality {}", wish.quality), "a greater --quality keeps more"),
            codec => (format!("as {}", codec.name()), "another codec keeps more"),
        };
        [how, advice.to_string()]
    }

    /// The track with these pictures, and the paths of the boxes that it no longer has.
    pub fn new_track(&self, encoded: &Encoded, is_quicktime: bool) -> R<(NewTrack, Vec<String>)> {
        let entries = &self.pictures()?.entries;
        // R, G and B were converted. A JPEG or PNG picture says itself what its samples are,
        // whatever stands in the file around it.
        let stated = self.pictures()?.stated.color;
        let is_new = stated.matrix_coefficients == Some(0) || matches!(picture::configuration(self.movie, &self.movie.tracks[self.track], 0)?, Codec::Single(_));
        let color = is_new.then(|| chroma::converted(stated));
        let (reshaped, rearranged) = (self.is_reshaped(), self.is_rearranged());
        let (entry, left_out) = match &encoded.stream {
            Stream::H264(config) => compose::avc_entry(self.movie, self.track, entries, config, self.to, reshaped, rearranged, color.as_ref())?,
            Stream::Other { encoder, .. } => {
                let (typ, depth, boxes) = encoder.entry(is_quicktime)?;
                let looks = (&encoder.form.color, self.pictures()?.stated.sample_aspect);
                let (entry, mut left_out) = compose::other_entry(self.movie, self.track, entries, (&typ, depth, &boxes), self.to, reshaped, rearranged, looks, is_quicktime)?;
                let form = &encoder.form;
                if matches!(form.chroma_format, 1 | 2) && !matches!(form.color.chroma_location, None | Some(0)) && encoder.leaves_places_open() {
                    left_out.push(format!("moov/trak[{}]: the place of the samples of colour", self.track));
                }
                (entry, left_out)
            }
        };
        let delay = encoded.delay as i64;
        // -1 stands for a pause.
        let new = |time: i64| if time < 0 { time } else { time.saturating_add(delay) };
        let edits = match self.edits.is_empty() && delay > 0 {
            true => {
                let length = encoded.made.samples.length() as u128 * self.movie.timescale as u128;
                vec![(length.div_ceil(self.timescale as u128) as u64, delay)]
            }
            false => self.edits.iter().map(|&(length, time)| (length, new(time))).collect(),
        };
        let track = NewTrack {
            place: Place::Of(self.track),
            entry,
            timescale: self.timescale,
            samples: encoded.made.samples.clone(),
            edits,
            groups: Vec::new(),
        };
        Ok((track, left_out))
    }

    /// Compare the composed movie with the input and with what the encoder states.
    /// `check` gets a name, what is expected and what is found.
    pub fn check(&self, composed: &Movie, encoded: &Encoded, mut check: impl FnMut(&str, String, String)) -> R<()> {
        let again = Pictures::new(composed, self.track)?;
        let count = encoded.made.samples.count();
        // The times of a movie are whole units of its timescale. The last picture may
        // end a unit later.
        let unit = 1.001 / self.movie.timescale as f64;
        let is_same = |(a, b): &((f64, f64), (f64, f64))| (a.0 - b.0).abs() <= unit && (a.1 - b.1).abs() <= 2.0 * unit;
        let same = self.shots.iter().map(|shot| (shot.start, shot.end)).zip(again.times()).take_while(is_same).count();
        let all = [self.shots.len(), again.times().count(), count];
        check("pictures.times", format!("{0} of {0}", count), format!("{same} of {}", all.into_iter().max().unwrap_or(0)));

        let mut digests = Digest::new();
        let color = match &encoded.stream {
            Stream::H264(_) => chroma::converted(self.pictures()?.stated.color),
            Stream::Other { .. } => self.color,
        };
        let mut drawing = self.drawing.as_ref().map(|drawing| (drawing, drawing.pen(self.to.0, color)));
        let (mut number, mut seen) = (0, BTreeMap::new());
        let mut take = |(digest, luma): (String, Option<Vec<u8>>)| {
            digests.update(digest.as_bytes());
            if let Some(((drawing, pen), luma)) = drawing.as_mut().zip(luma) {
                seen.extend(drawing.look(pen, number, &luma)?.map(|contrast| (number, contrast)));
            }
            number += 1;
            Ok(())
        };
        match &encoded.stream {
            Stream::H264(_) => {
                let read = |frame: DecodedFrame| {
                    let digest = digest(Planes(frame.planes.each_ref().map(|plane| plane.data.as_slice())));
                    let [luma, ..] = frame.planes;
                    Ok((digest, self.drawing.is_some().then_some(luma.data)))
                };
                again.each(read, take)?;
            }
            Stream::Other { encoder, .. } => {
                let is_709 = is_guessed_709(self.layout.from);
                let read = |Timed { frame, .. }: Timed| {
                    let frame = Native { color: encoder.form.color, ..frame };
                    let luma = self.drawing.is_some().then(|| picture_encode::luma(&frame, &self.color, is_709)).transpose()?;
                    Ok((picture_encode::digest(&frame), luma))
                };
                again.each_native(read, &mut take)?;
                let shown = picture::shown_colors(composed, self.track, again.stated.color)?;
                check("pictures.colors", meaning_of(&encoder.form.color), meaning_of(&shown));
            }
        }
        check("pictures.decoded", encoded.digest.clone(), digests.finish());
        if let Some(drawing) = &self.drawing {
            let (all, visible) = drawing.count_visible(&encoded.contrasts, &seen);
            check("drawn_subtitles.visible", all.to_string(), visible.to_string());
        }

        check("pictures.payload_digest", encoded.made.digest.clone(), read_back(composed, self.track)?);

        let areas = (0..self.movie.tracks.len()).filter_map(|track| {
            let old = compose::area_of(self.movie, track)?;
            Some((track, self.resize.map_or(old, |resize| resize.area(old))))
        });
        let (width, height) = self.orientations[1].size(self.to);
        let has_shape = |area: Area| (area.width * height as f64 / (area.height * width as f64) - 1.0).abs() < 0.001;
        let (mut seen, mut kept) = (0, 0);
        for (track, expected) in areas {
            seen += 1;
            let area = compose::area_of(composed, track).filter(|&area| compose::is_same_area(area, expected));
            // The samples are square now.
            let is_resized = track == self.track && self.is_reshaped();
            kept += area.is_some_and(|area| !is_resized || has_shape(area)) as usize;
        }
        check("pictures.place", seen.to_string(), kept.to_string());
        self.check_orientation(composed, check);
        Ok(())
    }

    /// Whether the composed movie turns the pictures as it should.
    pub fn check_orientation(&self, composed: &Movie, mut check: impl FnMut(&str, String, String)) {
        let Some(resize) = self.resize else { return };
        check("pictures.orientation", words(self.orientations[1]), words(Placed::of(composed, self.track).orientation));
        let expected = compose::area_of(self.movie, self.track).map(|area| resize.area(area));
        let is_there = match (expected, compose::area_of(composed, self.track)) {
            (Some(expected), Some(area)) => compose::is_same_area(area, expected),
            // A header without a size says nothing.
            (expected, _) => expected.is_none(),
        };
        check("pictures.area", "as requested".to_string(), if is_there { "as requested" } else { "elsewhere" }.to_string());
    }

    /// What the report states. `encoded` is `None` if the pictures are copied.
    pub fn section(&self, encoded: Option<&Encoded>) -> Section {
        let text = |text: String| Value::from(text.as_str());
        let shown = |orientation: Orientation, size: (u32, u32)| {
            let (width, height) = orientation.size(size);
            text(format!("{width}x{height}"))
        };
        let part = |part: Option<Rect>| part.map_or(Value::Nothing, |Rect { x, y, width, height }| text(format!("{width}x{height}+{x}+{y}")));
        let count = |value: fn((usize, usize)) -> usize| self.repeated.map_or(Value::Nothing, |repeated| value(repeated).into());
        let action = match (encoded, self.resize) {
            _ if self.is_for_screens => "encoded",
            (Some(_), _) => "encoded",
            (None, Some(_)) => "turned",
            (None, None) => "copied",
        };
        let samples = &self.movie.tracks[self.track].samples;
        let luma = self.to.0 as u64 * self.to.1 as u64;
        let psnr = |errors: u64, pictures: u64| match errors {
            // Nothing was lost, and the ratio has no value.
            0 => Value::Nothing,
            _ => Value::Plain(format!("{:.2}", 10.0 * log10(65025.0 * (luma * pictures) as f64 / errors as f64))),
        };
        let size = |samples: &omva::movie::Samples| samples.bytes(0..samples.count());
        let number = |value: fn(&Encoded) -> u64| encoded.map_or(Value::Nothing, |encoded| Value::from(value(encoded)));
        let bits = |encoded: &Encoded| {
            let seconds = encoded.made.samples.length() as f64 / self.timescale as f64;
            let bits = size(&encoded.made.samples) as f64 * 8.0;
            if seconds > 0.0 { Value::from((bits / seconds).round() as u64) } else { Value::Nothing }
        };
        let h264 = Form { chroma_format: 1, depth: 8, color: ColorInfo::default(), has_opacity: false };
        let new = encoded.map(|encoded| match &encoded.stream {
            Stream::H264(_) => h264,
            Stream::Other { encoder, .. } => encoder.form,
        });
        let reason = match action {
            "encoded" => Value::Nothing,
            "turned" => "the file says how players turn the pictures, so their samples are copied".into(),
            _ => "the pictures are as requested already, so encoding would only cost quality".into(),
        };
        Section {
            name: "pictures",
            element: "pictures",
            fields: vec![
                ("track", 1usize.into()),
                ("action", action.into()),
                ("reason", reason),
                ("input_size", shown(self.orientations[0], self.layout.from)),
                ("size", shown(self.orientations[1], self.to)),
                ("codec", self.encoder.as_ref().map_or(Value::Nothing, |encoder| match encoder {
                    Encoding::H264(..) => "h264".into(),
                    Encoding::Other(wish) => wish.codec.name().into(),
                })),
                ("chroma", new.map_or(Value::Nothing, |form| form.chroma().into())),
                ("bits", new.map_or(Value::Nothing, |form| Value::from(form.depth as u64))),
                ("lossless", encoded.map_or(Value::Nothing, |encoded| matches!(encoded.stream, Stream::Other { is_lossless: true, .. }).into())),
                ("qp", match &self.encoder {
                    Some(Encoding::H264(qp, _)) => Value::from(*qp as u64),
                    Some(Encoding::Other(wish)) if wish.codec == picture_encode::Codec::Vp8 => Value::from(wish.quantizer as u64),
                    _ => Value::Nothing,
                }),
                ("quality", match &self.encoder {
                    Some(Encoding::Other(wish)) if wish.codec == picture_encode::Codec::Mjpeg => Value::from(wish.quality as u64),
                    _ => Value::Nothing,
                }),
                ("pictures", number(|encoded| encoded.made.samples.count() as u64)),
                ("key_frames", number(|encoded| encoded.key_frames)),
                ("psnr_db", encoded.map_or(Value::Nothing, |e| psnr(e.errors, e.made.samples.count() as u64))),
                ("lowest_psnr_db", encoded.map_or(Value::Nothing, |e| psnr(e.greatest, 1))),
                ("input_bytes", Value::from(size(samples))),
                ("bytes", encoded.map_or(Value::Nothing, |encoded| Value::from(size(&encoded.made.samples)))),
                ("average_bit_rate", encoded.map_or(Value::Nothing, bits)),
                ("used_part", part(self.used[0])),
                ("filled_part", part(self.used[1])),
                ("orientation", text(words(self.orientations[1]))),
                ("rate", self.wanted_rate.map_or(Value::Nothing, |(number, parts)| text(format!("{number}/{parts}")))),
                ("repeated", count(|repeated| repeated.0)),
                ("dropped", count(|repeated| repeated.1)),
                ("filters", self.filters.as_ref().map_or(Value::Nothing, |filters| text(filters.names.join(", ")))),
            ],
            row_per_field: false,
        }
    }
}

/// Whether the track has this codec already.
fn is_already(movie: &Movie, track: usize, entries: &[usize], codec: picture_encode::Codec) -> R<bool> {
    let own = &movie.tracks[track];
    for &entry in entries {
        if movie.describe(track, entry)?.codec != codec.name() {
            return Ok(false);
        }
        let sample = own.samples.iter().position(|sample| sample.entry as usize == entry);
        if let (picture_encode::Codec::Hap(format), Some(sample)) = (codec, sample) {
            if !matches!(picture::configuration(movie, own, sample)?, Codec::Plain(coding) if coding.hap() == Some(format)) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// What a file says about the colours of its pictures.
fn meaning_of(color: &ColorInfo) -> String {
    let number = |value: Option<u8>| value.filter(|&value| value != 2).map_or("?".to_string(), |value| value.to_string());
    let [primaries, transfer, matrix] = [color.colour_primaries, color.transfer_characteristics, color.matrix_coefficients].map(number);
    format!("{primaries}/{transfer}/{matrix} {}", if color.full_range { "full" } else { "limited" })
}

enum Stream {
    H264(Config),
    Other { encoder: Box<picture_encode::Encoder>, is_lossless: bool },
}

/// The pictures that were encoded.
pub struct Encoded {
    made: Made,
    stream: Stream,
    key_frames: u64,
    /// Of the digests of all pictures as a decoder shows them.
    digest: String,
    /// The squared differences between the luma samples and those that were encoded:
    /// their sum, and the greatest one of a picture.
    errors: u64,
    greatest: u64,
    /// The media time at which the first picture appears.
    delay: i32,
    contrasts: Contrasts,
}

impl Encoded {
    fn new(stream: Stream) -> Encoded {
        Encoded { made: Made::default(), stream, key_frames: 0, digest: String::new(), errors: 0, greatest: 0, delay: 0, contrasts: BTreeMap::new() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_keeps_the_shape() {
        let wide = 16.0 / 9.0;
        let size = |text: &str, shape| choose_size(Size::read(text).unwrap(), shape).map_err(|e| e.message);
        assert_eq!(size("1280x720", wide), Ok((1280, 720)));
        assert_eq!(size("640x", wide), Ok((640, 360)));
        assert_eq!(size("x360", wide), Ok((640, 360)));
        // 426.67 and 240.2 are not even, and even the nearest numbers are a little off.
        assert_eq!(size("x240", wide), Ok((426, 240)));
        assert_eq!(size("427x", wide).unwrap_err(), "--size: the width and the height must be even and greater than 0, not 427x240");
        for (text, is_right) in [("426x240", true), ("428x240", true), ("424x240", false), ("430x240", false), ("426x238", false)] {
            assert_eq!(size(text, wide).is_ok(), is_right, "{text}");
        }
        let of = |size: &str| format!("--size: {size} would distort the pictures, whose width is 100.0000 times their height; ");
        assert_eq!(size("20x20", 100.0).unwrap_err(), of("20x20") + "2000x20 keeps the shape");
        assert_eq!(size("2x", 100.0).unwrap_err(), of("2x2") + "200x2 keeps the shape");
        assert_eq!(size("x2", 0.01).unwrap_err().split("; ").last(), Some("2x200 keeps the shape"));
        // A damaged file can state any shape.
        for (text, shape) in [("130x", 1e-9), ("x130", 1e9), ("4294967294x", 1.0)] {
            assert!(size(text, shape).is_err() || shape == 1.0, "{text}");
        }
        for text in ["x", "", "640", "640x360x2", "-2x", "+2x", "6 40x", "640X360", "99999999999x"] {
            assert!(Size::read(text).is_none(), "{text}");
        }
    }

    #[test]
    fn the_rate_is_that_of_the_pictures() {
        assert_eq!(rate(&[1001; 5], 30000), ((30000, 1001), true));
        // How long the last one lasts says nothing about the others.
        assert_eq!(rate(&[1001, 1001, 7], 30000), ((30000, 1001), true));
        assert_eq!(rate(&[3003], 90000), ((90000, 3003), true));
        // Three begin within the second that starts with the second one.
        assert_eq!(rate(&[900, 300, 300, 900], 1000), ((3, 1), false));
        // As many as a clock can state are not a rate.
        assert_eq!(rate(&[1; 40], 90000), ((40, 1), false));
        assert_eq!(rate(&[], 1000), ((1000, 1), true));
    }
}
