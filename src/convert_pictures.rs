//! The part of convert that encodes pictures again, in another size or with
//! another quality. Specification: docs/convert-spec.md, §5.

use super::drawn::{Contrasts, Drawing, Shot, Texts};
use super::{read_back, Data, Made, Making};
use omva::digest::Digest;
use omva::h264::encode::{digest, Encoder, NewPicture, Planes, Request, Settings, LONGEST_GROUP};
use omva::h264::{Config, DecodedFrame, Stated};
use omva::lettering::View;
use omva::math::log10;
use omva::movie::Movie;
use omva::mux::compose::{self, Area, NewTrack, Place, Resize};
use omva::mux::{Section, Value};
use omva::presented::Pictures;
use omva::scale::Scaler;
use omva::{unsupported, PErr, R};
use std::collections::BTreeMap;

/// The quantisation parameter if none is requested.
const QP: u8 = 22;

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

/// What the pictures are to be.
#[derive(Clone, Copy)]
pub struct Wanted {
    pub size: Option<Size>,
    pub qp: Option<u8>,
}

/// The first video track, and what is to become of it.
pub struct Change<'a> {
    movie: &'a Movie,
    pub track: usize,
    pictures: Pictures<'a>,
    is_turned: bool,
    /// The size in which the pictures are stored.
    from: (u32, u32),
    to: (u32, u32),
    pub resize: Option<Resize>,
    /// The timescale of the new track, which has so many units for each old one.
    timescale: u32,
    finer: u32,
    /// The pictures as they are encoded, and the texts that they get.
    shots: Vec<Shot>,
    pub drawing: Option<Drawing<'a>>,
    /// `None` if the pictures are copied.
    encoder: Option<(u8, Settings)>,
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

/// The size that is meant for pictures whose width is `shape` times their height.
fn choose_size(size: Size, shape: f64) -> R<(u32, u32)> {
    let (width, height) = match size {
        Size::Both(width, height) => (width, height),
        Size::Width(width) => (width, even(width as f64 / shape)),
        Size::Height(height) => (even(height as f64 * shape), height),
    };
    if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
        return Err(invalid(format!("--size: the width and the height must be even and greater than 0, not {width}x{height}")));
    }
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
    is_turned: bool,
    /// Whether the columns and the lines of the pictures run in the other direction.
    is_mirrored: (bool, bool),
    /// Whether it is turned by right angles or mirrored, and no more than that.
    is_straight: bool,
}

impl Placed {
    /// A matrix that leaves nothing of the track counts as none.
    fn of(movie: &Movie, track: usize) -> Placed {
        let nothing = Placed { size: None, wider: 1.0, is_turned: false, is_mirrored: (false, false), is_straight: true };
        let Some((matrix, width, height)) = movie.display(track) else { return nothing };
        let size = (width > 0.0 && height > 0.0).then_some((width, height));
        let ([a, b, _, c, d, ..], (wide, high)) = (matrix, compose::scales(&matrix));
        if wide == 0.0 || high == 0.0 {
            return Placed { size, ..nothing };
        }
        let is_turned = a == 0.0 && d == 0.0;
        let is_mirrored = if is_turned { (b < 0.0, c < 0.0) } else { (a < 0.0, d < 0.0) };
        Placed { size, wider: wide / high, is_turned, is_mirrored, is_straight: is_turned || b == 0.0 && c == 0.0 }
    }
}

impl<'a> Change<'a> {
    /// `texts` are to be drawn into the pictures.
    pub fn new(movie: &'a Movie, wanted: Wanted, texts: Option<&'a Texts>) -> R<Change<'a>> {
        let track = movie.tracks.iter().position(|track| track.kind == "video");
        let track = track.ok_or_else(|| unsupported("no_video_track", "the file has no pictures that could be changed"))?;
        let pictures = Pictures::new(movie, track)?;
        let Stated { width, height, mut color, mut sample_aspect } = pictures.stated;
        let from = (width, height);
        let placed = Placed::of(movie, track);
        let is_turned = placed.is_turned;
        let (mut to, mut resize) = (from, None);
        let mut shape = 1.0;
        if wanted.size.is_some() || texts.is_some() {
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
            if !placed.is_straight {
                return Err(unsupported("unsupported_format", "the file turns the pictures by another angle than 90, 180 or 270 degrees"));
            }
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
            if let Some(size) = wanted.size {
                let shown = choose_size(size, if is_turned { 1.0 / shape } else { shape })?;
                to = if is_turned { (shown.1, shown.0) } else { shown };
                if to != from || across != down {
                    resize = Some(Resize { track, from: by_header, to, is_turned });
                    sample_aspect = Some((1, 1));
                }
            }
        }
        // A text can begin and end within a picture, to the millisecond.
        let finer = if texts.is_some() { 1000u32.div_ceil(pictures.timescale()) } else { 1 };
        let timescale = pictures.timescale() * finer;
        let mut shots = Vec::with_capacity(pictures.durations().count());
        for (duration, (start, end)) in pictures.durations().zip(pictures.times()) {
            let duration = duration.checked_mul(finer);
            let duration = duration.ok_or_else(|| unsupported("unsupported_format", "a picture lasts too long to be divided for a text"))?;
            shots.push(Shot { start, end, duration, is_last: true });
        }
        let mut drawing = None;
        if let Some(texts) = texts {
            // Where only the samples are not square, the lines count.
            let (wide, high) = if wanted.size.is_some() { (to.0 as f64, to.1 as f64) } else { (to.1 as f64 * shape, to.1 as f64) };
            let shown = if is_turned { (high, wide) } else { (wide, high) };
            let view = View { stored: to, shown, is_turned, is_mirrored: placed.is_mirrored };
            let (made, divided) = Drawing::new(texts, view, shots, timescale)?;
            (drawing, shots) = (Some(made), divided);
        }
        let is_changed = resize.is_some() || wanted.qp.is_some() || texts.is_some();
        let encoder = match is_changed {
            false => None,
            true => {
                let is_open = matches!(color.matrix_coefficients, None | Some(2)) && !compose::states_colors(movie, track, pictures.entries[0])?;
                if is_open && is_guessed_709(from) != is_guessed_709(to) {
                    color.matrix_coefficients = Some(if is_guessed_709(from) { 1 } else { 6 });
                }
                let durations: Vec<u32> = shots.iter().map(|shot| shot.duration).collect();
                let (rate, is_rate_constant) = rate(&durations, timescale);
                let qp = wanted.qp.unwrap_or(QP);
                // Key frames are due by the time, not by the number of pictures.
                let key_interval = u32::MAX;
                let (width, height) = to;
                let request = Request { width, height, rate, is_rate_constant, qp, key_interval, color, sample_aspect };
                Some((qp, Settings::new(request)?))
            }
        };
        Ok(Change { movie, track, pictures, is_turned, from, to, resize, finer, timescale, shots, drawing, encoder })
    }

    pub fn is_copied(&self) -> bool {
        self.encoder.is_none()
    }

    /// Encode the pictures. Nothing if they are copied.
    pub fn encode(&self, data: &mut Data) -> R<Option<Encoded>> {
        let Some((qp, settings)) = &self.encoder else { return Ok(None) };
        let color = &self.pictures.stated.color;
        let scaler = (self.to != self.from).then(|| Scaler::new(self.from, self.to, color)).transpose()?;
        let scaled = |frame: DecodedFrame| {
            let planes = frame.planes.map(|plane| plane.data);
            Ok(match &scaler {
                Some(scaler) => scaler.scale(planes.each_ref().map(Vec::as_slice)),
                None => planes,
            })
        };
        let mut encoder = Encoder::new(settings, 0)?;
        let (made, config) = (Made::default(), settings.config());
        let mut encoded = Encoded { made, config, key_frames: 0, digest: String::new(), errors: 0, greatest: 0, delay: 0, contrasts: BTreeMap::new() };
        let mut made = Making::new();
        let mut pen = self.drawing.as_ref().map(|drawing| drawing.pen(self.to.0, *color));
        let mut shots = self.shots.iter().enumerate();
        let mut since_key = 0;
        let key_after = (KEY_SECONDS * self.timescale as u64).min(MOST_UNITS);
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
        encoder.side_by_side(
            |push| {
                self.pictures.each(scaled, |mut planes| {
                    // More than one shot only if a text appears or disappears in between.
                    for (number, shot) in shots.by_ref() {
                        let clean = (!shot.is_last).then(|| planes.clone());
                        let witness = pen.as_mut().map(|pen| pen.draw(number, &mut planes)).transpose()?.flatten();
                        let is_key = number == 0 || since_key >= key_after;
                        since_key = shot.duration as u64 + if is_key { 0 } else { since_key };
                        let is_apart = number == last && !ends_evenly;
                        push(NewPicture { planes, is_key, is_apart }, (shown, witness))?;
                        shown += shot.duration as i64;
                        match clean {
                            Some(clean) => planes = clean,
                            None => break,
                        }
                    }
                    Ok(())
                })
            },
            |mut picture, (start, witness)| {
                witness.map_or(Ok(()), |witness| witness.judge(&picture.luma, *qp, picture.qp))?;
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
        encoded.contrasts = pen.map(|pen| pen.contrasts).unwrap_or_default();
        encoded.made = made.finish();
        encoded.digest = digests.finish();
        Ok(Some(encoded))
    }

    /// The track with these pictures, and the paths of the boxes that it no longer has.
    pub fn new_track(&self, encoded: &Encoded) -> R<(NewTrack, Vec<String>)> {
        let entries = &self.pictures.entries;
        let (entry, left_out) = compose::avc_entry(self.movie, self.track, entries, &encoded.config, self.to, self.resize.is_some())?;
        // -1 stands for a pause.
        let delay = encoded.delay as i64;
        let new = |time: i64| if time < 0 { time } else { time.saturating_mul(self.finer as i64).saturating_add(delay) };
        let edits = match self.pictures.is_whole && delay == 0 {
            true => Vec::new(),
            false => self.pictures.edits.iter().map(|&(length, time)| (length, new(time))).collect(),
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
        let read = |frame: DecodedFrame| {
            let digest = digest(Planes(frame.planes.each_ref().map(|plane| plane.data.as_slice())));
            let [luma, ..] = frame.planes;
            Ok((digest, self.drawing.is_some().then_some(luma.data)))
        };
        let mut drawing = self.drawing.as_ref().map(|drawing| (drawing, drawing.pen(self.to.0, self.pictures.stated.color)));
        let (mut number, mut seen) = (0, BTreeMap::new());
        again.each(read, |(digest, luma)| {
            digests.update(digest.as_bytes());
            if let Some(((drawing, pen), luma)) = drawing.as_mut().zip(luma) {
                seen.extend(drawing.look(pen, number, &luma)?.map(|contrast| (number, contrast)));
            }
            number += 1;
            Ok(())
        })?;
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
        let (width, height) = if self.is_turned { (self.to.1, self.to.0) } else { self.to };
        let has_shape = |area: Area| (area.width * height as f64 / (area.height * width as f64) - 1.0).abs() < 0.001;
        let (mut seen, mut kept) = (0, 0);
        for (track, expected) in areas {
            seen += 1;
            let area = compose::area_of(composed, track).filter(|&area| compose::is_same_area(area, expected));
            // The samples are square now.
            let is_resized = track == self.track && self.resize.is_some();
            kept += area.is_some_and(|area| !is_resized || has_shape(area)) as usize;
        }
        check("pictures.place", seen.to_string(), kept.to_string());
        Ok(())
    }

    /// What the report states. `encoded` is `None` if the pictures are copied.
    pub fn section(&self, encoded: Option<&Encoded>) -> Section {
        let shown = |(width, height)| Value::from(if self.is_turned { format!("{height}x{width}") } else { format!("{width}x{height}") }.as_str());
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
        let reason = "the pictures have this size already, so encoding would only cost quality";
        Section {
            name: "pictures",
            element: "pictures",
            fields: vec![
                ("track", 1usize.into()),
                ("action", if encoded.is_some() { "encoded" } else { "copied" }.into()),
                ("reason", if encoded.is_some() { Value::Nothing } else { reason.into() }),
                ("input_size", shown(self.from)),
                ("size", shown(self.to)),
                ("qp", self.encoder.as_ref().map_or(Value::Nothing, |encoder| Value::from(encoder.0 as u64))),
                ("pictures", number(|encoded| encoded.made.samples.count() as u64)),
                ("key_frames", number(|encoded| encoded.key_frames)),
                ("psnr_db", encoded.map_or(Value::Nothing, |e| psnr(e.errors, e.made.samples.count() as u64))),
                ("lowest_psnr_db", encoded.map_or(Value::Nothing, |e| psnr(e.greatest, 1))),
                ("input_bytes", Value::from(size(samples))),
                ("bytes", encoded.map_or(Value::Nothing, |encoded| Value::from(size(&encoded.made.samples)))),
                ("average_bit_rate", encoded.map_or(Value::Nothing, bits)),
            ],
            row_per_field: false,
        }
    }
}

/// The pictures that were encoded.
pub struct Encoded {
    made: Made,
    config: Config,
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
