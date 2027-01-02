//! Filters for the pictures of a movie: how a request names them, when they work, and in
//! which form they get the samples (filters specification).
//!
//! The filters for colours take R, G and B with the full range and 16 bits. What a movie
//! states about its matrix and its range is applied in front of them and behind them, so
//! that black stays black. Filters that compare neighbouring samples take the planes as
//! they are. Samples that no filter has changed keep their exact values.

use super::compose::{self, Paint};
use super::{effects, planes, Arg, Config, Format, Frame, Kind, Layout};
use crate::decimal::Dec;
use crate::h264::ColorInfo;
use crate::input::Input;
use crate::{corrupt, json_escape, picture, rgb, unsupported, PErr, R};
use std::borrow::Cow;
use std::sync::Arc;

/// The form in which a filter gets the samples.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Form {
    Rgb,
    Planes,
}

/// The filters that take one picture and return one of the same size.
const ALONE: [(&str, Form); 49] = [
    ("balance", Form::Rgb),
    ("bilateral", Form::Planes),
    ("bm3d", Form::Planes),
    ("border", Form::Rgb),
    ("box_blur", Form::Rgb),
    ("brightness", Form::Rgb),
    ("contrast", Form::Rgb),
    ("convolve", Form::Rgb),
    ("curve", Form::Rgb),
    ("dct", Form::Planes),
    ("deband", Form::Planes),
    ("deblock", Form::Planes),
    ("denoise", Form::Planes),
    ("despill", Form::Rgb),
    ("dilate", Form::Rgb),
    ("erode", Form::Rgb),
    ("exposure", Form::Rgb),
    ("fade", Form::Rgb),
    ("gamma", Form::Rgb),
    ("gaussian_blur", Form::Rgb),
    ("grid", Form::Rgb),
    ("haar", Form::Planes),
    ("hue", Form::Rgb),
    ("keep_hsv", Form::Rgb),
    ("keep_luma", Form::Rgb),
    ("lens", Form::Rgb),
    ("levels", Form::Rgb),
    ("lut", Form::Rgb),
    ("median", Form::Planes),
    ("miniature", Form::Rgb),
    ("mixer", Form::Rgb),
    ("monochrome", Form::Planes),
    ("mosaic", Form::Rgb),
    ("noise", Form::Rgb),
    ("non_local_means", Form::Planes),
    ("perspective", Form::Rgb),
    ("pseudocolor", Form::Rgb),
    ("remove_logo", Form::Planes),
    ("rotate", Form::Rgb),
    ("saturation", Form::Rgb),
    ("scroll", Form::Rgb),
    ("sharpen", Form::Rgb),
    ("shear", Form::Rgb),
    ("sobel", Form::Rgb),
    ("stretch", Form::Rgb),
    ("temperature", Form::Rgb),
    ("vibrance", Form::Rgb),
    ("vignette", Form::Rgb),
    ("zoom", Form::Rgb),
];

/// Arguments that a movie answers, or that have another name here.
const ANSWERED: [&str; 2] = ["matrix", "range"];
const RENAMED: [(&str, &str); 3] = [("fill0", "red"), ("fill1", "green"), ("fill2", "blue")];

pub(crate) fn wrong(message: String) -> PErr {
    PErr::new("invalid_argument", "invalid_filter", message)
}

/// An error of a filter is about its arguments. The pictures were decoded, and are right.
pub(crate) fn of_filter(error: PErr) -> PErr {
    match error.category.as_str() {
        "corrupt_file" => wrong(error.message),
        _ => error,
    }
}

/// The text of a colour table.
fn table(path: &str) -> R<String> {
    let input = Input::open(path)?;
    if input.length_now()?.is_none_or(|length| length > 64 << 20) {
        return Err(unsupported("unsupported_format", "a colour table of more than 64 MiB"));
    }
    String::from_utf8(input.read_all()?).map_err(|_| corrupt("invalid_bitstream", "the colour table is not text"))
}

/// A picture that is laid over those of the movie.
#[derive(Clone)]
struct Still {
    frame: Frame,
    alpha: Option<Vec<u16>>,
}

impl Still {
    fn read(path: &str) -> R<Arc<Still>> {
        let (movie, index) = picture::open_any(Input::open(path)?, 1)?;
        let line = picture::timeline(&movie, index)?;
        let picture = rgb::picture_at(&movie, index, &line, &Dec::whole(0))?;
        let (width, height) = picture.size;
        let format = Format { width, height, depth: 16, layout: Layout::Rgb };
        let channel = |at: usize| picture.pixels.iter().skip(at).step_by(picture.channels).map(|&value| value as u16 * 257).collect();
        Ok(Arc::new(Still { frame: Frame { format, planes: std::array::from_fn(channel) }, alpha: (picture.channels > 3).then(|| channel(3)) }))
    }
}

#[derive(Clone)]
enum Work {
    Alone(Config, Form),
    Table(Arc<[Vec<u16>; 3]>),
    /// The colour, the length in seconds, and whether the movie goes into the colour.
    Fade { color: [f64; 3], length: f64, is_out: bool },
    Overlay { still: Arc<Still>, mode: compose::Blend, opacity: f64, place: (i32, i32) },
    /// The picture is the background of the movie.
    ChromaKey { still: Arc<Still>, color: [f64; 3], inner: f64, outer: f64, spill: f64 },
}

/// A filter, and from when to when it works, in seconds.
#[derive(Clone)]
struct Step {
    name: String,
    work: Work,
    from: f64,
    to: f64,
}

/// What is to be done with each picture, in this order.
pub struct Recipe {
    steps: Vec<Step>,
}

/// `<name> [<argument>=<value> ...]`. A value with spaces stands in quotation marks.
pub(crate) fn words(text: &str) -> R<(String, Vec<(String, String)>)> {
    let text = text.trim();
    let (name, mut rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let mut arguments: Vec<(String, String)> = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let Some((argument, behind)) = rest.split_once('=').filter(|(argument, _)| !argument.contains(char::is_whitespace)) else {
            return Err(wrong(format!("the filter {name} needs arguments of the form name=value, but has {rest:?}")));
        };
        let value;
        (value, rest) = match behind.strip_prefix('"') {
            Some(quoted) => {
                let end = quoted.split_once('"').filter(|(_, rest)| rest.is_empty() || rest.starts_with(char::is_whitespace));
                end.ok_or_else(|| wrong(format!("the value of {name}.{argument} has no quotation mark at its end")))?
            }
            None => behind.split_once(char::is_whitespace).unwrap_or((behind, "")),
        };
        if arguments.iter().any(|(other, _)| other == argument) {
            return Err(wrong(format!("the filter {name} has the argument {argument} twice")));
        }
        arguments.push((argument.to_string(), value.to_string()));
    }
    Ok((name.to_string(), arguments))
}

/// The files that a filter reads.
pub fn files(text: &str) -> R<Vec<String>> {
    let (_, arguments) = words(text)?;
    Ok(arguments.into_iter().filter(|(name, _)| name == "input" || name == "file").map(|(_, path)| path).collect())
}

/// Takes the argument `name` out of the others.
pub(crate) fn take(arguments: &mut Vec<(String, String)>, name: &str) -> Option<String> {
    let at = arguments.iter().position(|(other, _)| other == name)?;
    Some(arguments.remove(at).1)
}

/// The time in seconds, if it is given.
pub(crate) fn seconds(filter: &str, arguments: &mut Vec<(String, String)>, name: &str) -> R<Option<f64>> {
    let Some(text) = take(arguments, name) else { return Ok(None) };
    let value = text.parse::<f64>().ok().filter(|value| value.is_finite() && *value >= 0.0);
    value.map(Some).ok_or_else(|| wrong(format!("{filter}.{name} = {text:?} must be a number of seconds, and at least 0")))
}

/// From when to when a filter works.
pub(crate) fn times(filter: &str, arguments: &mut Vec<(String, String)>) -> R<(f64, f64)> {
    let from = seconds(filter, arguments, "from")?;
    let to = seconds(filter, arguments, "to")?;
    match (filter, from, to) {
        ("fade_in", _, Some(_)) => return Err(wrong("the filter fade_in has no argument \"to\": it ends after its length".to_string())),
        ("fade_out", Some(_), _) => return Err(wrong("the filter fade_out has no argument \"from\": it begins so long before `to` as its length says".to_string())),
        (_, Some(from), Some(to)) if from >= to => return Err(wrong(format!("the filter {filter} would end at {to} s, not behind its beginning at {from} s"))),
        _ => {}
    }
    Ok((from.unwrap_or(0.0), to.unwrap_or(f64::INFINITY)))
}

/// How long a fade takes.
pub(crate) fn length(filter: &str, arguments: &mut Vec<(String, String)>) -> R<f64> {
    let length = seconds(filter, arguments, "length")?.filter(|&length| length > 0.0);
    length.ok_or_else(|| wrong(format!("the filter {filter} needs its length in seconds: {filter} length=1")))
}

/// Checks the arguments against those of the filter `like`, which may have other ones than
/// the filter `name` that is asked for.
fn configured(name: &str, like: &str, arguments: &[(String, String)]) -> R<Config> {
    let mut given = Vec::new();
    for (argument, value) in arguments {
        let spec = spec_of(like);
        let inner = spec.args.iter().find(|arg| is_open(arg) && outer_name(arg) == argument);
        let Some(inner) = inner else {
            let known: Vec<&str> = spec.args.iter().filter(|arg| is_open(arg)).map(outer_name).chain(extra(name).iter().copied()).collect();
            return Err(wrong(format!("the filter {name} has no argument {argument:?}, but: {}", known.join(", "))));
        };
        if let Some(most) = most_of(name, inner).filter(|&most| value.parse::<i64>().is_ok_and(|value| value > most)) {
            return Err(wrong(format!("{name}.{argument} = {value} must not be more than {most}")));
        }
        given.push((inner.name, value.as_str()));
    }
    for arg in spec_of(like).args.iter().filter(|arg| RENAMED.iter().any(|name| name.0 == arg.name)) {
        // Black, where the planes would have a grey or green of their own.
        if !given.iter().any(|(name, _)| *name == arg.name) {
            given.push((arg.name, "0"));
        }
    }
    Config::new(like, &given).map_err(of_filter)
}

fn spec_of(name: &str) -> &'static super::Spec {
    super::catalog().iter().find(|spec| spec.name == name).expect("a filter of the catalogue")
}

/// The greatest value of an argument that means codes of 8 bits here, and not of 16.
fn most_of(filter: &str, arg: &Arg) -> Option<i64> {
    (filter == "noise" && arg.name == "amplitude").then_some(255)
}

fn is_open(arg: &Arg) -> bool {
    !ANSWERED.contains(&arg.name)
}

fn outer_name(arg: &Arg) -> &'static str {
    RENAMED.iter().find(|name| name.0 == arg.name).map_or(arg.name, |name| name.1)
}

/// The arguments that only this module knows.
pub(crate) fn extra(name: &str) -> &'static [&'static str] {
    match name {
        "fade_in" => &["length", "from"],
        "fade_out" => &["length", "to"],
        "overlay" | "chroma_key" | "mix" => &["input", "from", "to"],
        "lut" => &["file", "from", "to"],
        _ => &["from", "to"],
    }
}

fn form_of(name: &str) -> Option<Form> {
    ALONE.iter().find(|filter| filter.0 == name).map(|filter| filter.1)
}

/// The names of all filters, in order.
pub fn names() -> Vec<&'static str> {
    let mut names: Vec<&str> = ALONE.iter().map(|filter| filter.0).collect();
    names.extend(["chroma_key", "fade_in", "fade_out", "overlay"]);
    names.sort_unstable();
    names
}

impl Step {
    /// The files that the filter reads are opened here.
    fn read(text: &str) -> R<Step> {
        let (name, mut arguments) = words(text)?;
        let (from, to) = times(&name, &mut arguments)?;
        let file = |arguments: &mut Vec<(String, String)>| {
            take(arguments, "input").ok_or_else(|| wrong(format!("the filter {name} needs the path of a picture: {name} input=<path>")))
        };
        let color = |config: &Config| ["red", "green", "blue"].map(|name| config.f(name));
        let work = match name.as_str() {
            "fade_in" | "fade_out" => {
                let length = length(&name, &mut arguments)?;
                if arguments.iter().any(|(argument, _)| argument == "amount") {
                    return Err(wrong(format!("the filter {name} has no argument \"amount\", because it goes from 0 to 1")));
                }
                let config = configured(&name, "fade", &arguments)?;
                Work::Fade { color: color(&config), length, is_out: name == "fade_out" }
            }
            "overlay" => {
                let still = Still::read(&file(&mut arguments)?)?;
                let config = configured(&name, "overlay", &arguments)?;
                let mode = effects::mode(config.s("mode"))?;
                Work::Overlay { still, mode, opacity: config.f("opacity"), place: (config.signed("x") as i32, config.signed("y") as i32) }
            }
            "chroma_key" => {
                let still = Still::read(&file(&mut arguments)?)?;
                if still.alpha.is_some() {
                    return Err(unsupported("unsupported_format", "the background is transparent in parts"));
                }
                let config = configured(&name, "chroma_key", &arguments)?;
                Work::ChromaKey { still, color: color(&config), inner: config.f("inner"), outer: config.f("outer"), spill: config.f("spill") }
            }
            _ => {
                let Some(form) = form_of(&name) else {
                    return Err(wrong(format!("there is no filter {name:?}; the filters are: {}", names().join(", "))));
                };
                if name == "lut" {
                    let path = take(&mut arguments, "file");
                    let path = path.ok_or_else(|| wrong("the filter lut needs the path of a table: lut file=<path>".to_string()))?;
                    arguments.push(("cube".to_string(), table(&path)?));
                }
                Work::Alone(configured(&name, &name, &arguments)?, form)
            }
        };
        Ok(Step { name, work, from, to })
    }

    /// Whether the filter changes a picture that is shown from `time` on.
    fn is_at_work(&self, time: f64) -> bool {
        match self.work {
            // A fade holds its colour in front of it or behind it.
            Work::Fade { length, is_out: false, .. } => time < self.from + length,
            Work::Fade { length, is_out: true, .. } => time > self.to - length,
            _ => (self.from..self.to).contains(&time),
        }
    }

    /// How far a fade has gone into its colour.
    fn amount(&self, time: f64, length: f64, is_out: bool) -> f64 {
        let amount = if is_out { (time - (self.to - length)) / length } else { 1.0 - (time - self.from) / length };
        amount.clamp(0.0, 1.0)
    }

    /// A number that is the same for two pictures if the filter does the same with both.
    fn state(&self, number: usize, time: f64) -> f64 {
        match self.work {
            _ if !self.is_at_work(time) => -1.0,
            Work::Fade { length, is_out, .. } => self.amount(time, length, is_out),
            _ if self.name == "noise" => number as f64,
            _ => 1.0,
        }
    }

    fn form(&self) -> Form {
        match self.work {
            Work::Alone(_, form) => form,
            _ => Form::Rgb,
        }
    }

    fn apply(&self, mut frame: Frame, (time, number): (f64, usize), matrix: &'static str) -> R<Frame> {
        match &self.work {
            Work::Table(tables) => {
                for (plane, table) in frame.planes.iter_mut().zip(tables.iter()) {
                    plane.iter_mut().for_each(|value| *value = table[*value as usize]);
                }
                Ok(frame)
            }
            Work::Alone(config, _) => {
                let config = config.with("matrix", matrix);
                let config = match self.name.as_str() {
                    // An amplitude in codes of 8 bits, and other noise in each picture.
                    "noise" => {
                        let amplitude = (config.i("amplitude") * 257).to_string();
                        let seed = (config.i("seed") as u32).wrapping_add((number as u32).wrapping_mul(0x9E37_79B9)).to_string();
                        Cow::Owned(config.with("amplitude", &amplitude).with("seed", &seed).into_owned())
                    }
                    _ => config,
                };
                alone(&config, frame)
            }
            &Work::Fade { color, length, is_out } => {
                compose::paint(&frame, color, Paint::Fade(self.amount(time, length, is_out)))
            }
            Work::Overlay { still, mode, opacity, place } => compose::overlay(&frame, &still.frame, *place, still.alpha.as_deref(), *opacity, *mode),
            Work::ChromaKey { still, color, inner, outer, spill } => {
                let (front, alpha) = compose::key(&frame, *color, *inner, *outer, *spill)?;
                compose::overlay(&still.frame, &front, (0, 0), Some(&alpha), 1.0, compose::Blend::Normal)
            }
        }
    }
}

/// How the samples of a movie become R, G and B with 16 bits, and back.
#[derive(Clone, Copy, Debug)]
struct Samples {
    width: usize,
    height: usize,
    /// The share of R and of B in Y.
    weights: (f64, f64),
    is_full: bool,
    matrix: &'static str,
}

const PEAK: f64 = 65535.0;

impl Samples {
    fn of((width, height): (u32, u32), color: &ColorInfo, is_709_if_unstated: bool) -> R<Samples> {
        if matches!(color.transfer_characteristics, Some(16 | 18)) {
            return Err(unsupported("unsupported_format", "the pictures have a high dynamic range (PQ or HLG), which the filters do not know yet"));
        }
        let (weights, matrix) = match color.matrix_coefficients {
            Some(1) => ((0.2126, 0.0722), "bt709"),
            Some(5 | 6) => ((0.299, 0.114), "bt601"),
            Some(9) => ((0.2627, 0.0593), "bt2020"),
            None | Some(2) if is_709_if_unstated => ((0.2126, 0.0722), "bt709"),
            None | Some(2) => ((0.299, 0.114), "bt601"),
            Some(other) => {
                let message = format!("the filters do not know the matrix {other} of Rec. ITU-T H.273");
                return Err(PErr::new("unsupported_format", "unsupported_color_matrix", message));
            }
        };
        Ok(Samples { width: width as usize, height: height as usize, weights, is_full: color.full_range, matrix })
    }

    /// Black, and the steps from black to white and of the colour differences, in codes of
    /// 8 bits.
    fn range(&self) -> (f64, f64, f64) {
        if self.is_full { (0.0, 255.0, 255.0) } else { (16.0, 219.0, 224.0) }
    }

    fn to_rgb(self, planes: &[Vec<u8>; 3]) -> Frame {
        let (kr, kb) = self.weights;
        let (black, white, span) = self.range();
        // In units of 1/4096, so that every sum has less than 31 bits.
        let table = |value: &dyn Fn(f64) -> f64| -> Vec<i32> { (0..256).map(|code| (value(code as f64) * PEAK * 4096.0).round() as i32).collect() };
        let luma = table(&|code| (code - black) / white);
        let red = table(&|code| (code - 128.0) / span * 2.0 * (1.0 - kr));
        let blue = table(&|code| (code - 128.0) / span * 2.0 * (1.0 - kb));
        let red_in_green = table(&|code| (code - 128.0) / span * 2.0 * (1.0 - kr) * -kr / (1.0 - kr - kb));
        let blue_in_green = table(&|code| (code - 128.0) / span * 2.0 * (1.0 - kb) * -kb / (1.0 - kr - kb));
        let value = |sum: i32| ((sum + 2048) >> 12).clamp(0, PEAK as i32) as u16;
        let across = self.width.div_ceil(2);
        let mut rgb: [Vec<u16>; 3] = std::array::from_fn(|_| vec![0; self.width * self.height]);
        let [r, g, b] = &mut rgb;
        let rows = r.chunks_mut(self.width).zip(g.chunks_mut(self.width)).zip(b.chunks_mut(self.width));
        for (y, (((r, g), b), lumas)) in rows.zip(planes[0].chunks(self.width)).enumerate() {
            let cells = y / 2 * across..(y / 2 + 1) * across;
            let cells = planes[1][cells.clone()].iter().zip(&planes[2][cells]);
            let pixels = r.chunks_mut(2).zip(g.chunks_mut(2)).zip(b.chunks_mut(2)).zip(lumas.chunks(2));
            for ((((r, g), b), lumas), (&cb, &cr)) in pixels.zip(cells) {
                let more = [red[cr as usize], red_in_green[cr as usize] + blue_in_green[cb as usize], blue[cb as usize]];
                for (((r, g), b), &y) in r.iter_mut().zip(g).zip(b).zip(lumas) {
                    let y = luma[y as usize];
                    (*r, *g, *b) = (value(y + more[0]), value(y + more[1]), value(y + more[2]));
                }
            }
        }
        Frame { format: Format { width: self.width, height: self.height, depth: 16, layout: Layout::Rgb }, planes: rgb }
    }

    /// What is as it was in `old` keeps the samples of `planes`.
    fn from_rgb(self, new: &Frame, old: &Frame, planes: &mut [Vec<u8>; 3]) {
        let (kr, kb) = self.weights;
        let (black, white, span) = self.range();
        // With these units, every sum has less than 31 bits.
        const ONE: f64 = (1 << 23) as f64;
        // The factors of R, G and B. The one of G is what is left, so that gray stays gray.
        let factors = |r: f64, b: f64, all: f64| {
            let whole = |factor: f64| (factor * ONE / PEAK).round() as i32;
            [whole(r), whole(all) - whole(r) - whole(b), whole(b)]
        };
        let code = |[r, g, b]: [i32; 3], [kr, kg, kb]: [i32; 3], zero: i32| ((kr * r + kg * g + kb * b + (1 << 22)) >> 23) + zero;
        let luma = factors(white * kr, white * kb, white);
        // For the sum of four pixels.
        let (to_cb, to_cr) = (span / 8.0 / (1.0 - kb), span / 8.0 / (1.0 - kr));
        let cb = factors(-kr * to_cb, (1.0 - kb) * to_cb, 0.0);
        let cr = factors((1.0 - kr) * to_cr, -kb * to_cr, 0.0);
        let (width, across) = (self.width, self.width.div_ceil(2));
        let [lumas, cbs, crs] = planes;
        let mut is_changed = vec![false; width];
        let mut sums = vec![[0i32; 3]; across];
        for y in (0..self.height).step_by(2) {
            let rows = y * width..(y + 2).min(self.height) * width;
            if (0..3).all(|plane| new.planes[plane][rows.clone()] == old.planes[plane][rows.clone()]) {
                continue;
            }
            is_changed.fill(false);
            sums.fill([0; 3]);
            // At an odd edge, one or two pixels stand for all four.
            let weight = (2 * width / rows.len()) as i32;
            for row in rows.step_by(width) {
                let row = row..row + width;
                let [r, g, b] = new.planes.each_ref().map(|plane| &plane[row.clone()]);
                let [r_old, g_old, b_old] = old.planes.each_ref().map(|plane| &plane[row.clone()]);
                let lumas = &mut lumas[row];
                for x in 0..width {
                    let is_new = (r[x] != r_old[x]) | (g[x] != g_old[x]) | (b[x] != b_old[x]);
                    let value = code([r[x] as i32, g[x] as i32, b[x] as i32], luma, black as i32) as u8;
                    lumas[x] = if is_new { value } else { lumas[x] };
                    is_changed[x] |= is_new;
                }
                let pixels = r.chunks(2).zip(g.chunks(2)).zip(b.chunks(2));
                for (sum, ((r, g), b)) in sums.iter_mut().zip(pixels) {
                    for (sum, pair) in sum.iter_mut().zip([r, g, b]) {
                        *sum += (pair[0] as i32 + pair[pair.len() - 1] as i32) * weight;
                    }
                }
            }
            let cells = y / 2 * across..(y / 2 + 1) * across;
            let cells = cbs[cells.clone()].iter_mut().zip(&mut crs[cells]);
            for (((to_cb, to_cr), &sum), is_changed) in cells.zip(&sums).zip(is_changed.chunks(2)) {
                if is_changed.contains(&true) {
                    *to_cb = code(sum, cb, 128).clamp(0, 255) as u8;
                    *to_cr = code(sum, cr, 128).clamp(0, 255) as u8;
                }
            }
        }
    }
}

impl Recipe {
    pub fn read(texts: &[&str]) -> R<Recipe> {
        if texts.len() > 64 {
            return Err(wrong(format!("{} filters are more than the 64 that are possible", texts.len())));
        }
        Ok(Recipe { steps: texts.iter().map(|text| Step::read(text)).collect::<R<_>>()? })
    }

    /// What the report says about the filters.
    pub fn names(&self) -> Vec<String> {
        self.steps.iter().map(|step| step.name.clone()).collect()
    }

    /// For pictures of this size in 4:2:0 with 8 bits. `times` says when the movie begins and
    /// ends to show each of them, in seconds.
    pub fn prepared(&self, size: (u32, u32), color: &ColorInfo, is_709_if_unstated: bool, times: impl Iterator<Item = (f64, f64)> + Clone) -> R<Prepared> {
        let end = times.clone().map(|(_, end)| end).fold(0.0, f64::max);
        let format = Format { width: size.0 as usize, height: size.1 as usize, depth: 8, layout: Layout::Yuv420 };
        format.check()?;
        let mut steps = self.steps.clone();
        for step in &mut steps {
            if step.from >= end {
                return Err(wrong(format!("the filter {} would begin at {} s, but the pictures end at {end:.3} s", step.name, step.from)));
            }
            if let Work::Fade { length, is_out: true, .. } = step.work {
                step.to = step.to.min(end);
                if length > step.to {
                    return Err(wrong(format!("the filter {} lasts {length} s, but ends {:.3} s behind the beginning", step.name, step.to)));
                }
            }
            if let Work::Fade { length, is_out: false, .. } = step.work {
                if step.from + length > end {
                    return Err(wrong(format!("the filter {} would last until {} s, but the pictures end at {end:.3} s", step.name, step.from + length)));
                }
            }
            if !times.clone().any(|(start, _)| step.is_at_work(start)) {
                return Err(wrong(format!("the filter {} would change nothing, because no picture begins while it works", step.name)));
            }
            if let Work::Overlay { still, place: (x, y), .. } = &step.work {
                let is_within = |at: i32, length: usize, size: u32| (at as i64) < size as i64 && at as i64 + length as i64 > 0;
                if !is_within(*x, still.frame.format.width, size.0) || !is_within(*y, still.frame.format.height, size.1) {
                    return Err(wrong(format!("the picture of overlay would lie beside those of the movie, which have {}x{} pixels", size.0, size.1)));
                }
            }
            if let Work::ChromaKey { still, .. } = &step.work {
                let of_still = (still.frame.format.width, still.frame.format.height);
                if of_still != (size.0 as usize, size.1 as usize) {
                    let message = format!("the background of chroma_key has {}x{} pixels, but the pictures have {}x{}", of_still.0, of_still.1, size.0, size.1);
                    return Err(wrong(message));
                }
            }
        }
        for step in &mut steps {
            // What the size makes impossible is found before the long work.
            if let Work::Alone(config, form) = &step.work {
                match step.name.as_str() {
                    "perspective" | "remove_logo" => {
                        let format = if *form == Form::Rgb { Format { depth: 16, layout: Layout::Rgb, ..format } } else { format };
                        let blank = std::array::from_fn(|plane| {
                            let (width, height) = format.shape(plane);
                            vec![0; width * height]
                        });
                        alone(config, Frame { format, planes: blank }).map_err(of_filter)?;
                    }
                    "bm3d" if size.0 < 4 || size.1 < 4 || size.0 as u64 * size.1 as u64 > 4 << 20 => {
                        return Err(wrong(format!("the filter bm3d is for pictures with 4x4 to 4 Mi pixels, and not for {}x{}", size.0, size.1)));
                    }
                    _ => {}
                }
            }
            if let Work::Alone(config, Form::Rgb) = &step.work {
                if let Some(table) = by_table(config).map_err(of_filter)? {
                    step.work = Work::Table(table);
                }
            }
        }
        Ok(Prepared { steps, samples: Samples::of(size, color, is_709_if_unstated)? })
    }
}

fn alone(config: &Config, frame: Frame) -> R<Frame> {
    let format = frame.format;
    match config.group {
        super::Group::Planes => planes::apply(config, &[frame]),
        _ => effects::apply(config, &[frame], format),
    }
}

/// The results of a filter that changes each of R, G and B by itself, for each value. The
/// filter itself is asked for them once.
fn by_table(config: &Config) -> R<Option<Arc<[Vec<u16>; 3]>>> {
    if !matches!(config.name.as_str(), "balance" | "brightness" | "contrast" | "curve" | "exposure" | "gamma" | "levels") {
        return Ok(None);
    }
    let format = Format { width: 256, height: 256, depth: 16, layout: Layout::Rgb };
    let all = Frame { format, planes: std::array::from_fn(|_| (0..=u16::MAX).collect()) };
    Ok(Some(Arc::new(alone(config, all)?.planes)))
}

/// Filters that know the pictures to which they are applied.
pub struct Prepared {
    steps: Vec<Step>,
    samples: Samples,
}

impl Prepared {
    /// Filter the picture with this number, which is shown from `time` on, in seconds.
    /// Whether two pictures with the same samples, with these numbers and times, become the
    /// same.
    pub fn is_same(&self, a: (usize, f64), b: (usize, f64)) -> bool {
        self.steps.iter().all(|step| step.state(a.0, a.1) == step.state(b.0, b.1))
    }

    pub fn apply(&self, mut planes: [Vec<u8>; 3], number: usize, time: f64) -> R<[Vec<u8>; 3]> {
        let Samples { width, height, matrix, .. } = self.samples;
        let mut steps = self.steps.iter().filter(|step| step.is_at_work(time)).peekable();
        while let Some(form) = steps.peek().map(|step| step.form()) {
            let old = match form {
                Form::Rgb => self.samples.to_rgb(&planes),
                Form::Planes => Frame {
                    format: Format { width, height, depth: 8, layout: Layout::Yuv420 },
                    planes: std::array::from_fn(|plane| planes[plane].iter().map(|&sample| sample as u16).collect()),
                },
            };
            let mut new = old.clone();
            while let Some(step) = steps.next_if(|step| step.form() == form) {
                new = step.apply(new, (time, number), matrix).map_err(of_filter)?;
                if new.format != old.format {
                    return Err(PErr::new("verification_failed", "internal_error", format!("the filter {} has changed the size of the picture", step.name)));
                }
            }
            match form {
                Form::Rgb => self.samples.from_rgb(&new, &old, &mut planes),
                Form::Planes => {
                    let bytes = |plane: &Vec<u16>| plane.iter().map(|&sample| sample as u8).collect();
                    planes = new.planes.each_ref().map(bytes);
                }
            }
        }
        Ok(planes)
    }
}

/// All filters with their arguments, for a program that has to choose one.
pub fn listed() -> String {
    let filters = names().into_iter().map(|name| {
        let like = match name {
            "fade_in" | "fade_out" => "fade",
            _ => name,
        };
        let spec = spec_of(like);
        let description = match name {
            "fade_in" => "Come out of a colour within the given length, from the time `from` on",
            "fade_out" => "Go into a colour within the given length, which ends at the time `to` or with the pictures",
            "overlay" => "Lay a picture from a file over the movie, with its transparency. x and y are the place of its upper left corner",
            "chroma_key" => "Put a picture from a file behind the movie, where the movie has the given colour",
            "lut" => "Change the colours by a table from a file. Three dimensions are interpolated in tetrahedra",
            _ => spec.description,
        };
        let own = spec.args.iter().filter(|arg| is_open(arg) && !matches!((like, arg.name), ("fade", "amount") if like != name) && arg.name != "cube");
        let own = own.map(|arg| match (arg.kind, most_of(name, arg)) {
            (Kind::Integer { min, default, .. }, Some(max)) => Arg { kind: Kind::Integer { min, max, default }, ..*arg },
            _ => *arg,
        });
        let mut arguments: Vec<String> = own.map(|arg| listed_argument(outer_name(&arg), &arg)).collect();
        arguments.extend(listed_extra(name));
        format!("    {{ \"name\": \"{name}\", \"description\": \"{}\", \"arguments\": [\n      {}\n    ] }}", json_escape(description), arguments.join(",\n      "))
    });
    let sound = crate::filters_sound::recipe::listed();
    format!("{{\n  \"filters\": [\n{}\n  ],\n  \"sound_filters\": [\n{}\n  ]\n}}\n", filters.collect::<Vec<_>>().join(",\n"), sound.join(",\n"))
}

/// The arguments of the filter `name` that the catalogues do not have.
pub(crate) fn listed_extra(name: &str) -> impl Iterator<Item = String> + '_ {
    extra(name).iter().map(move |&argument| {
        let (kind, text) = match argument {
            "input" if name == "mix" => ("path", "the file with the sound, which is required"),
            "input" => ("path", "the picture, which is required"),
            "file" => ("path", "a table in the form of Adobe (.cube), which is required"),
            "length" => ("seconds", "required"),
            "from" => ("seconds", "when the filter begins, or 0"),
            _ => ("seconds", "when the filter ends, or the end of the movie"),
        };
        format!(r#"{{ "name": "{argument}", "type": "{kind}", "description": "{text}" }}"#)
    })
}

pub(crate) fn listed_argument(name: &str, arg: &Arg) -> String {
    let text = |text: &str| format!("\"{}\"", json_escape(text));
    let (kind, range, default) = match arg.kind {
        Kind::Integer { min, max, default } => ("integer", format!("\"minimum\": {min}, \"maximum\": {max}"), default.to_string()),
        Kind::Real { min, max, default } if RENAMED.iter().any(|renamed| renamed.0 == arg.name) => ("number", format!("\"minimum\": {min:?}, \"maximum\": {max:?}"), format!("{:?}", default * 0.0)),
        Kind::Real { min, max, default } => ("number", format!("\"minimum\": {min:?}, \"maximum\": {max:?}"), format!("{default:?}")),
        Kind::Choice { options, default } => ("choice", format!("\"choices\": [{}]", options.split('|').map(text).collect::<Vec<_>>().join(", ")), text(default)),
        Kind::Text { format, default } => ("text", format!("\"form\": {}", text(format)), text(default)),
    };
    let unit = if arg.unit.is_empty() { String::new() } else { format!(", \"unit\": {}", text(arg.unit)) };
    format!(r#"{{ "name": "{name}", "type": "{kind}", {range}, "default": {default}{unit} }}"#)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(texts: &[&str], size: (u32, u32), color: &ColorInfo) -> Prepared {
        let recipe = Recipe::read(texts).unwrap_or_else(|e| panic!("{}", e.message));
        recipe.prepared(size, color, true, times()).unwrap_or_else(|e| panic!("{}", e.message))
    }

    /// 25 pictures in each of 10 seconds.
    fn times() -> impl Iterator<Item = (f64, f64)> + Clone {
        (0..250).map(|number| (number as f64 / 25.0, (number + 1) as f64 / 25.0))
    }

    fn message(result: R<impl Sized>) -> String {
        result.err().map(|e| format!("{}: {}", e.code, e.message)).expect("an error")
    }

    /// Samples without any order.
    fn picture(width: usize, height: usize) -> [Vec<u8>; 3] {
        let mut state = 1u32;
        let mut plane = |count: usize| {
            (0..count).map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as u8
            }).collect()
        };
        let cells = width.div_ceil(2) * height.div_ceil(2);
        [plane(width * height), plane(cells), plane(cells)]
    }

    #[test]
    fn words_are_read_as_they_are_written() {
        let read = |text: &str| words(text).map(|(name, arguments)| (name, arguments.into_iter().map(|(a, b)| format!("{a}|{b}")).collect::<Vec<_>>())).ok();
        let pair = |name: &str, arguments: &[&str]| Some((name.to_string(), arguments.iter().map(|a| a.to_string()).collect::<Vec<_>>()));
        assert_eq!(read(" blur "), pair("blur", &[]));
        assert_eq!(read("overlay x=1\t input=\"a b=c.png\"  y="), pair("overlay", &["x|1", "input|a b=c.png", "y|"]));
        for text in ["blur a", "blur a=\"b", "blur a=\"b\"c", "blur a=1 a=2", "blur a =1"] {
            assert!(words(text).is_err(), "{text}");
        }
    }

    #[test]
    fn samples_that_no_filter_changes_are_kept() {
        for (width, height) in [(16, 8), (17, 9), (2, 2)] {
            for full_range in [false, true] {
                for matrix in [1, 5, 6, 9] {
                    let color = ColorInfo { matrix_coefficients: Some(matrix), full_range, ..Default::default() };
                    let size = (width as u32, height as u32);
                    let before = picture(width, height);
                    let of = |texts: &[&str], time| prepared(texts, size, &color).apply(before.clone(), 0, time).unwrap_or_else(|e| panic!("{}", e.message));
                    // None of them does anything, and the last one is not at work.
                    let texts = ["brightness", "gamma", "median from=5", "levels", "rotate", "zoom", "mixer"];
                    assert!(of(&texts, 1.0) == before, "{width}x{height} {matrix} {full_range}");
                    assert!(of(&["brightness offset=0.5", "median from=5"], 1.0) != before);
                }
            }
        }
    }

    #[test]
    fn a_change_of_one_pixel_changes_its_cell_only() {
        // Black with a white line of one pixel at the left edge.
        let color = ColorInfo { matrix_coefficients: Some(1), ..Default::default() };
        let samples = prepared(&["brightness"], (8, 4), &color).samples;
        let mut planes = [vec![77u8; 32], (0..8).map(|i| 100 + i).collect::<Vec<u8>>(), vec![140; 8]];
        let was = planes.clone();
        let old = samples.to_rgb(&planes);
        let mut new = old.clone();
        new.planes[0][8 + 5] = 0;
        samples.from_rgb(&new, &old, &mut planes);
        let changed: Vec<Vec<usize>> = (0..3).map(|p| (0..was[p].len()).filter(|&i| was[p][i] != planes[p][i]).collect()).collect();
        assert_eq!(changed, [vec![13], vec![2], vec![2]]);
    }

    #[test]
    fn colours_come_back_through_16_bits() {
        for full_range in [false, true] {
            for matrix in [1, 6, 9] {
                let color = ColorInfo { matrix_coefficients: Some(matrix), full_range, ..Default::default() };
                // With an odd edge on both sides.
                let samples = prepared(&["brightness"], (3, 3), &color).samples;
                for code in 0..4096u32 {
                    // Colours near gray, which are within R, G and B.
                    let [y, b, r] = [60 + (code & 15) * 8, 110 + (code >> 4 & 15) * 2, 110 + (code >> 8) * 2].map(|value| value as u8);
                    let planes = [vec![y; 9], vec![b; 4], vec![r; 4]];
                    let rgb = samples.to_rgb(&planes);
                    let mut nothing = rgb.clone();
                    nothing.planes.iter_mut().for_each(|plane| plane.iter_mut().for_each(|value| *value ^= 0x8000));
                    let mut back = [vec![0; 9], vec![0; 4], vec![0; 4]];
                    samples.from_rgb(&rgb, &nothing, &mut back);
                    assert_eq!(back, planes, "{matrix} {full_range}");
                }
            }
        }
    }

    #[test]
    fn filters_work_from_when_to_when_they_should() {
        let color = ColorInfo { matrix_coefficients: Some(1), ..Default::default() };
        let white = || [vec![235u8; 4], vec![128], vec![128]];
        let luma = |text: &str, time: f64| prepared(&[text], (2, 2), &color).apply(white(), 0, time).unwrap_or_else(|e| panic!("{}", e.message))[0][0];
        let all = |text: &str| [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 9.0, 9.5].map(|time| luma(text, time));
        assert_eq!(all("fade amount=1 from=0.5 to=2"), [235, 16, 16, 16, 235, 235, 235, 235]);
        assert_eq!(all("fade_in length=2 from=0.5"), [16, 16, 71, 126, 180, 235, 235, 235]);
        assert_eq!(all("fade_out length=2 to=2"), [235, 180, 126, 71, 16, 16, 16, 16]);
        assert_eq!(all("fade_out length=1"), [235, 235, 235, 235, 235, 235, 235, 126]);
    }

    #[test]
    fn a_matrix_that_is_not_stated_is_the_one_that_players_take() {
        let recipe = Recipe::read(&["brightness"]).unwrap_or_else(|e| panic!("{}", e.message));
        let matrix = |stated, is_709| recipe.prepared((2, 2), &ColorInfo { matrix_coefficients: stated, ..Default::default() }, is_709, times()).map(|prepared| prepared.samples.matrix).ok();
        assert_eq!([None, Some(2), Some(1)].map(|stated| matrix(stated, true)), [Some("bt709"); 3]);
        assert_eq!([None, Some(2), Some(6)].map(|stated| matrix(stated, false)), [Some("bt601"); 3]);
        assert_eq!([matrix(Some(0), true), matrix(Some(10), true)], [None; 2]);
    }

    #[test]
    fn pictures_that_are_shown_again_are_the_same_unless_a_filter_goes_on() {
        let filters = |text: &str| prepared(&[text], (2, 2), &ColorInfo::default());
        let same = |text: &str| filters(text).is_same((3, 0.5), (4, 0.6));
        assert_eq!(["gamma", "fade_in length=2", "fade_in length=0.5", "fade_out length=1", "noise", "noise to=0.5", "gamma from=0.55", "fade amount=0.5"].map(same), [true, false, true, true, false, true, false, true]);
    }

    #[test]
    fn what_the_size_makes_impossible_is_found_before_the_work() {
        let error = |text: &str, size| Recipe::read(&[text]).and_then(|recipe| recipe.prepared(size, &ColorInfo::default(), true, times())).err().map(|e| e.code);
        for (text, size) in [("remove_logo x=10 y=0 width=8 height=8 from=9", (16, 16)), ("perspective m20=-0.1 from=9", (16, 16)), ("bm3d from=9", (4096, 2160)), ("bm3d from=9", (2, 2))] {
            assert_eq!(error(text, size).as_deref(), Some("invalid_filter"), "{text}");
        }
        assert_eq!([error("remove_logo x=8 y=0 width=8 height=8", (16, 16)), error("bm3d", (1920, 1080))], [None, None]);
    }

    #[test]
    fn tables_give_what_the_filters_give() {
        let color = ColorInfo { matrix_coefficients: Some(1), ..Default::default() };
        let mut count = 0;
        for text in ["balance red=0.1 blue=-0.2", "brightness offset=0.1", "contrast factor=1.7", "curve points=0:0.1,0.4:0.9,1:0.3", "exposure stops=0.6", "gamma gamma=2.2", "levels black=0.2 high=0.8"] {
            let step = Step::read(text).unwrap_or_else(|e| panic!("{}", e.message));
            let filters = prepared(&[text], (16, 8), &color);
            let Work::Table(_) = filters.steps[0].work else { panic!("{text}") };
            let frame = filters.samples.to_rgb(&picture(16, 8));
            let [a, b] = [&step, &filters.steps[0]].map(|step| step.apply(frame.clone(), (0.0, 0), "bt709").unwrap_or_else(|e| panic!("{}", e.message)));
            assert!(a == b && a != frame, "{text}");
            count += 1;
        }
        assert_eq!(count, 7);
    }

    #[test]
    fn what_cannot_be_meant_is_refused() {
        let color = ColorInfo::default();
        for text in ["brightness from=10", "fade_out length=11", "fade_out length=3 to=2"] {
            let error = message(Recipe::read(&[text]).and_then(|recipe| recipe.prepared((2, 2), &color, true, times())));
            assert!(error.starts_with("invalid_filter: "), "{text}: {error}");
        }
        for transfer in [16, 18] {
            let color = ColorInfo { transfer_characteristics: Some(transfer), ..Default::default() };
            assert!(message(Recipe::read(&["gamma"]).and_then(|recipe| recipe.prepared((2, 2), &color, true, times()))).starts_with("unsupported_format"));
        }
        let color = ColorInfo { matrix_coefficients: Some(8), ..Default::default() };
        assert!(message(Recipe::read(&["gamma"]).and_then(|recipe| recipe.prepared((2, 2), &color, true, times()))).starts_with("unsupported_color_matrix"));
        assert!(Recipe::read(&["gamma"; 65]).is_err());
    }

    #[test]
    fn the_names_are_those_of_the_catalogue() {
        assert!(ALONE.is_sorted_by(|a, b| a.0 < b.0));
        for (name, _) in ALONE {
            assert_eq!(spec_of(name).frames, 1, "{name}");
        }
        assert_eq!(listed().matches("\"arguments\"").count(), names().len() + crate::filters_sound::recipe::names().len());
    }
}
