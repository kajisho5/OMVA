//! What the command lines of the four components have in common.

use super::matroska::Format;
use super::text::obstacle;
use super::{check_input, Report};
use crate::input::Input;
use crate::movie::{Movie, Track};
use crate::output::{differs_from, is_free};
use crate::{json_escape, unsupported, PErr, R};

/// Endings of other formats. A file with an unknown ending, or none, is an MP4, but under
/// one of these names it would be taken for something else.
const OTHER_FORMATS: [&str; 24] = [
    "m2ts", "mts", "vob", "wmv", "asf", "wma", "ogv", "spx", "mp2", "dts", "flac", "wav", "w64", "h266", "266", "vvc", "gif", "png", "apng", "webp", "jpg", "jpeg", "srt", "vtt",
];

/// The options that have no value. All others have one.
const SWITCHES: [&str; 5] = ["--faststart", "--no-faststart", "--overwrite", "--mirror", "--upright"];

/// The notations of a report.
const FORMATS: [(&str, fn(&Report) -> String); 3] = [("json", Report::json), ("xml", Report::xml), ("csv", Report::csv)];

/// The arguments of a component.
pub struct Options {
    pub inputs: Vec<String>,
    pub output: String,
    pub faststart: bool,
    pub overwrite: bool,
    /// Whether the component has several inputs.
    pub(super) several: bool,
    /// Writes the report in the notation that was chosen.
    pub render: fn(&Report) -> String,
    values: Vec<(String, String)>,
}

impl Options {
    /// Read the arguments of a component that has the options `known`. `None`
    /// if one of them is unknown, wrong or missing.
    pub fn parse(args: &[String], known: &[&str], several: bool) -> Option<Options> {
        let (mut inputs, mut values) = (Vec::new(), Vec::new());
        let (mut faststart, mut overwrite) = (true, false);
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--faststart" => faststart = true,
                "--no-faststart" => faststart = false,
                "--overwrite" => overwrite = true,
                switch if SWITCHES.contains(&switch) => match known.contains(&switch) {
                    true => values.push((switch.to_string(), String::new())),
                    false => return None,
                },
                option if option.starts_with('-') => {
                    let (name, value) = match option.split_once('=') {
                        Some((name, value)) => (name, value),
                        None => (option, args.next()?.as_str()),
                    };
                    if !known.contains(&name) || SWITCHES.contains(&name) {
                        return None;
                    }
                    values.push((name.to_string(), value.to_string()));
                }
                input => inputs.push(input.to_string()),
            }
        }
        if inputs.is_empty() || (inputs.len() > 1 && !several) {
            return None;
        }
        let mut options = Options { inputs, output: String::new(), faststart, overwrite, several, render: Report::json, values };
        let format = |value: &str| FORMATS.iter().find(|f| f.0 == value).map(|f| f.1);
        options.render = options.value("--format", format)?.unwrap_or(options.render);
        options.output = options.value("--output", |path| Some(path.to_string()))??;
        Some(options)
    }

    /// The value of the option `name`, read by `read`. The last one counts if
    /// there are several. `None` if one of them is wrong, `Some(None)` if the
    /// option is not given.
    pub fn value<T>(&self, name: &str, read: impl Fn(&str) -> Option<T>) -> Option<Option<T>> {
        let mut given = self.values.iter().filter(|v| v.0 == name);
        given.try_fold(None, |_, v| read(&v.1).map(Some))
    }

    /// All values of an option that can be given more than once.
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.values.iter().filter(move |value| value.0 == name).map(|value| value.1.as_str())
    }

    /// Whether an option that has no value is given.
    pub fn is_given(&self, name: &str) -> bool {
        self.values.iter().any(|value| value.0 == name)
    }

    /// The paths of all files.
    pub fn files(&self) -> Vec<&str> {
        self.inputs.iter().chain([&self.output]).map(String::as_str).collect()
    }

    /// Refuse an output that is an input, one that exists unless it can be replaced,
    /// and one whose name belongs to another format than those that are written.
    pub fn check_output(&self) -> R<()> {
        let name = self.output.rsplit(['/', '\\']).next().unwrap_or_default();
        let ending = name.rsplit_once('.').map(|(_, ending)| ending.to_ascii_lowercase()).unwrap_or_default();
        if OTHER_FORMATS.contains(&&*ending) {
            if matches!(&*ending, "gif" | "apng" | "webp") {
                let message = format!("files of the kind .{ending} have pictures of their own and no copies; convert writes them");
                return Err(PErr::new("unsupported_format", "unsupported_output", message));
            }
            let message = format!("files of the kind .{ending} are not written; what is written is MP4 and MOV (.mp4, .m4a, .mov), Matroska (.mkv, .mka), WebM (.webm), AVI (.avi), FLV (.flv), Ogg (.ogg, .oga, .opus), MPEG streams (.ts, .mpg), MXF (.mxf), and for uncompressed sound AIFF (.aiff, .aifc), CAF (.caf), AU (.au), RF64 (.rf64) and BW64 (.bw64), and for a single stream without a container .h264, .h265, .m1v, .m2v, .obu, .ivf, .aac, .ac3, .eac3 and .mp3");
            return Err(PErr::new("unsupported_format", "unsupported_output", message));
        }
        self.check_place()
    }

    /// Whether a file may be written there, whatever its format is.
    pub fn check_place(&self) -> R<()> {
        differs_from(&self.output, &self.inputs)?;
        if !self.overwrite {
            is_free(&self.output)?;
        }
        Ok(())
    }

    /// Open the inputs. Their samples have to be of a kind that can be copied,
    /// at least in the tracks for which `is_copied` holds. `moves` tells
    /// whether the output plays them at other times.
    pub fn open(&self, moves: bool, is_copied: impl Fn(&Movie, usize) -> bool) -> R<Vec<Movie>> {
        let open = |path: &String| {
            let rate = self.value("--input-rate", rate).flatten();
            let movie = match rate {
                Some(rate) => Movie::open_with_rate(path, rate)?,
                None => Movie::open(path).or_else(|e| if e.code == "unsupported_format" && is_mpeg_audio(path)? { Movie::open_mpeg_audio(Input::open(path)?) } else { Err(e) })?,
            };
            self.check_tracks(&movie, moves, &is_copied)?;
            Ok(movie)
        };
        self.inputs.iter().map(open).collect()
    }

    /// What `open` says about the samples of a movie.
    pub fn check_tracks(&self, movie: &Movie, moves: bool, is_copied: impl Fn(&Movie, usize) -> bool) -> R<()> {
        for (index, track) in movie.tracks.iter().enumerate() {
            if let Some(obstacle) = obstacle(track, moves).filter(|_| is_copied(movie, index)) {
                return Err(PErr {
                    details: Some(describe_tracks(movie)),
                    ..unsupported("unsupported_track_type", &format!("track {index} {obstacle}"))
                });
            }
        }
        if movie.tracks.is_empty() {
            return Err(unsupported("no_streams", "no video or audio track found"));
        }
        check_input(movie, Format::of(&self.output), is_copied)
    }
}

fn is_mpeg_audio(path: &str) -> R<bool> {
    Ok(matches!(crate::probe::kind(&Input::open(path)?)?, crate::probe::Kind::MpegAudio(_)))
}

/// The rates of television are written with two or three digits, but mean these fractions.
const TELEVISION: [(&str, u32); 8] = [
    ("23.976", 24),
    ("23.98", 24),
    ("29.97", 30),
    ("47.95", 48),
    ("47.952", 48),
    ("59.94", 60),
    ("119.88", 120),
    ("239.76", 240),
];

/// Pictures per second: `<N>`, `<N>/<D>` or a decimal number.
pub fn rate(text: &str) -> Option<(u32, u32)> {
    if let Some((_, whole)) = TELEVISION.iter().find(|rate| rate.0 == text) {
        return Some((whole * 1000, 1001));
    }
    let read = |text: &str| text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse::<u32>().ok())?;
    if let Some((whole, digits)) = text.split_once('.') {
        let parts = 10u32.checked_pow(digits.len() as u32)?;
        return Some((read(whole)?.checked_mul(parts)?.checked_add(read(digits)?)?, parts));
    }
    let (number, parts) = text.split_once('/').unwrap_or((text, "1"));
    Some((read(number)?, read(parts)?))
}

/// The tracks of a movie, for the details of an error.
pub fn describe_tracks(movie: &Movie) -> String {
    let describe = |(index, track): (usize, &Track)| {
        format!(
            "{{\"index\":{index},\"handler\":\"{}\",\"codec_type\":\"{}\",\"codec_name\":\"{}\"}}",
            json_escape(&String::from_utf8_lossy(&track.handler)),
            track.kind,
            json_escape(&track.codec)
        )
    };
    let tracks: Vec<String> = movie.tracks.iter().enumerate().map(describe).collect();
    format!("{{\"tracks\":[{}]}}", tracks.join(","))
}
