//! What kind of file an input is, and which streams it has. The rules are
//! those of the probe specification.

mod formats;
pub mod picture;

use crate::input::{Input, Source};
use crate::movie::{is_recognized, Movie, Samples};
use crate::{csv_escape, json_escape, mpeg_audio, wav, xml_escape, PErr, R};
use std::collections::BTreeSet;

/// The value of a field: text, or what stands for itself in JSON.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    Plain(String),
    List(Vec<String>),
}

impl Value {
    pub fn json(&self) -> String {
        match self {
            Value::Text(text) => format!("\"{}\"", json_escape(text)),
            Value::Plain(value) => value.clone(),
            Value::List(values) => {
                let values: Vec<String> = values.iter().map(|value| format!("\"{}\"", json_escape(value))).collect();
                format!("[{}]", values.join(", "))
            }
        }
    }

    pub fn plain(&self) -> String {
        match self {
            Value::Text(value) | Value::Plain(value) => value.clone(),
            Value::List(values) => values.join("; "),
        }
    }
}

/// The names of the fields of a stream or file in their order. A field without
/// a value is left out, except in CSV.
pub type Fields = Vec<(&'static str, Option<Value>)>;

pub fn text(value: &str) -> Option<Value> {
    Some(Value::Text(value.to_string()))
}

pub fn plain<T: ToString>(value: T) -> Option<Value> {
    Some(Value::Plain(value.to_string()))
}

/// A number with six decimals, as for all times.
pub fn seconds(value: f64) -> Option<Value> {
    plain(format!("{value:.6}"))
}

/// At most three decimals.
fn short(value: f64) -> Option<Value> {
    let text = format!("{:.3}", (value * 1000.0).round() / 1000.0);
    plain(text.trim_end_matches('0').trim_end_matches('.'))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stream {
    pub index: usize,
    pub codec_name: String,
    pub codec_type: &'static str,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub avg_frame_rate: Option<f64>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub bit_rate: Option<u64>,
    pub duration: Option<f64>,
    pub start_time: Option<f64>,
    /// The size of the picture in square pixels, as it is shown.
    pub display: Option<(u32, u32)>,
    pub turn: Option<picture::Turn>,
    pub sample_entries: Option<usize>,
}

impl Stream {
    pub fn fields(&self) -> Fields {
        vec![
            ("index", plain(self.index)),
            ("codec_name", text(&self.codec_name)),
            ("codec_type", text(self.codec_type)),
            ("width", self.width.and_then(plain)),
            ("height", self.height.and_then(plain)),
            ("avg_frame_rate", self.avg_frame_rate.and_then(short)),
            ("sample_rate", self.sample_rate.and_then(plain)),
            ("channels", self.channels.and_then(plain)),
            ("bit_rate", self.bit_rate.and_then(plain)),
            ("duration", self.duration.and_then(seconds)),
            ("start_time", self.start_time.and_then(seconds)),
            ("display_width", self.display.and_then(|d| plain(d.0))),
            ("display_height", self.display.and_then(|d| plain(d.1))),
            ("rotation", self.turn.and_then(|t| short(t.rotation))),
            ("mirrored", self.turn.and_then(|t| plain(t.mirrored))),
            ("sample_entries", self.sample_entries.and_then(plain)),
        ]
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Format {
    pub format_name: &'static str,
    pub duration: Option<f64>,
    pub size: u64,
    pub start_time: f64,
    pub unrecognized_bytes: u64,
    pub missing_frames: Option<u64>,
    /// What the file contains and the streams do not.
    pub left_out: Vec<String>,
}

impl Format {
    /// The field of this name, if there is anything to state.
    pub fn left_out(&self) -> Option<Value> {
        (!self.left_out.is_empty()).then(|| Value::List(self.left_out.clone()))
    }

    pub fn fields(&self) -> Fields {
        let bit_rate = self.duration.and_then(|duration| bit_rate(self.size, duration));
        vec![
            ("format_name", text(self.format_name)),
            ("duration", self.duration.and_then(seconds)),
            ("size", plain(self.size)),
            ("bit_rate", bit_rate.and_then(plain)),
            ("start_time", seconds(self.start_time)),
            ("unrecognized_bytes", plain(self.unrecognized_bytes)),
            ("missing_frames", self.missing_frames.and_then(plain)),
            ("left_out", self.left_out()),
        ]
    }
}

/// `bytes` in `seconds` in bit/s, rounded to an integer. `None` if they take
/// no time.
pub(crate) fn bit_rate(bytes: u64, seconds: f64) -> Option<u64> {
    (seconds > 0.0).then(|| (bytes as f64 * 8.0 / seconds).round() as u64)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub streams: Vec<Stream>,
    pub format: Format,
    /// What [`probe`] checked at the end.
    pub checks: Vec<Check>,
}

/// Two numbers that have to be equal.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub name: &'static str,
    pub expected: u64,
    pub actual: u64,
}

impl Check {
    fn fields(&self) -> Fields {
        vec![
            ("name", text(self.name)),
            ("expected", text(&self.expected.to_string())),
            ("actual", text(&self.actual.to_string())),
            ("ok", plain(self.expected == self.actual)),
        ]
    }
}

fn refused(message: &str) -> PErr {
    crate::unsupported("unsupported_format", message)
}

/// The formats that can be read.
pub enum Kind {
    Wav,
    /// MP4, MOV and their relatives.
    Movie,
    MpegAudio(mpeg_audio::Stream),
}

/// Decide the format of `source`. A format that cannot be read is an error.
pub fn kind<S: Source + ?Sized>(source: &S) -> R<Kind> {
    if wav::is_wav(&source.bytes(0, 12)?) && !crate::adpcm_file::is_adpcm(source)? {
        return Ok(Kind::Wav);
    }
    if is_recognized(source)? {
        return Ok(Kind::Movie);
    }
    if let Some(name) = formats::unsupported(source)? {
        let details = format!("{{\"format\":\"{name}\"}}");
        return Err(PErr { details: Some(details), ..refused(&format!("the format of the file is not supported: {name}")) });
    }
    match mpeg_audio::scan(source, |_, _, _| Ok(()))? {
        Some(audio) => Ok(Kind::MpegAudio(audio)),
        None if source.bytes(0, 3)? == b"ID3" => {
            Err(crate::corrupt("no_audio_frames", "there is no MPEG audio behind the ID3 tag"))
        }
        None => Err(refused("unsupported or unrecognized media format")),
    }
}

/// Read the file at `path`, and check what can be checked (specification §8.5).
pub fn probe(path: &str) -> R<Report> {
    let input = Input::open(path)?;
    let (report, movie) = open(input.clone())?;
    let samples = movie.iter().flat_map(|movie| &movie.tracks).map(|track| &track.samples);
    let inside = movie.as_ref().map(|movie| Check {
        name: "samples_in_file",
        expected: samples.clone().map(|samples| samples.sizes().count()).sum(),
        actual: samples.map(|samples| samples_inside(samples, movie.len)).sum(),
    });
    let now = input.length_now()?.map(|actual| Check { name: "file_size", expected: report.format.size, actual });
    checked(Report { checks: inside.into_iter().chain(now).collect(), ..report })
}

/// The number of samples whose chunk ends within the first `length` bytes.
fn samples_inside(samples: &Samples, length: u64) -> u64 {
    let chunks = samples.chunks();
    let counts = (0..chunks.len()).map(|i| chunks.get(i + 1).map_or(samples.count(), |next| next.first) - chunks[i].first);
    counts.zip(samples.extents()).filter(|(_, extent)| extent.end <= length).map(|(count, _)| count as u64).sum()
}

fn checked(report: Report) -> R<Report> {
    let wrong = |check: &&Check| check.expected != check.actual;
    // Somebody may still be writing the file.
    if let Some(size) = report.checks.iter().filter(wrong).find(|check| check.name == "file_size") {
        let message = format!("the file had {} bytes when it was opened, and has {} now", size.expected, size.actual);
        return Err(crate::io_err("input_changed", &message));
    }
    let wrong: Vec<String> = report.checks.iter().filter(wrong).map(|c| format!("{} is {}, not {}", c.name, c.actual, c.expected)).collect();
    match wrong.is_empty() {
        true => Ok(report),
        false => Err(PErr::new("verification_failed", "mismatch", format!("verification failed: {}", wrong.join("; ")))),
    }
}

pub fn read(input: Input) -> R<Report> {
    Ok(open(input)?.0)
}

/// Read a file, and return the movie with the report if it is one.
pub fn open(input: Input) -> R<(Report, Option<Movie>)> {
    let size = input.length();
    match kind(&input)? {
        Kind::Wav => Ok((of_wav(&wav::read(&input)?, size), None)),
        Kind::Movie => {
            let movie = Movie::read_any(input)?;
            Ok((of_movie(&movie)?, Some(movie)))
        }
        Kind::MpegAudio(audio) => Ok((of_mpeg_audio(&audio, size), None)),
    }
}

/// The report on a file with a single stream of sound that starts at 0.
fn of_sound(stream: Stream, format: Format) -> Report {
    let duration = stream.duration;
    let stream = Stream { codec_type: "audio", start_time: duration.map(|_| 0.0), ..stream };
    Report { streams: vec![stream], format: Format { duration, ..format }, checks: Vec::new() }
}

fn of_wav(wav: &wav::Wav, size: u64) -> Report {
    let stream = Stream {
        codec_name: wav.codec(),
        sample_rate: Some(wav.sample_rate),
        channels: Some(wav.channels as u32),
        bit_rate: wav.bit_rate(),
        duration: wav.duration(),
        ..Stream::default()
    };
    let format = Format { format_name: "wav", size, unrecognized_bytes: wav.unrecognized(), ..Format::default() };
    of_sound(stream, format)
}

fn of_mpeg_audio(audio: &mpeg_audio::Stream, size: u64) -> Report {
    let first = &audio.header;
    let length = |samples: u64| samples as f64 / first.sample_rate as f64;
    let average = || bit_rate(audio.frame_bytes, length(audio.frames * first.samples() as u64));
    let stream = Stream {
        codec_name: first.codec().to_string(),
        sample_rate: Some(first.sample_rate),
        channels: Some(first.channels as u32),
        bit_rate: audio.bit_rate.map(u64::from).or_else(average),
        duration: Some(length(audio.samples())),
        ..Stream::default()
    };
    let format = Format {
        format_name: "mp3",
        size,
        unrecognized_bytes: audio.unrecognized,
        missing_frames: audio.missing_frames(),
        ..Format::default()
    };
    of_sound(stream, format)
}

fn of_movie(movie: &Movie) -> R<Report> {
    let clock = movie.clock;
    // A picture is there, but has no length in time.
    let has_times = !movie.is_still();
    let (mut streams, mut end) = (Vec::new(), None);
    for (index, track) in movie.tracks.iter().enumerate() {
        let line = movie.timeline(index, clock);
        let (samples, media) = (&track.samples, track.samples.length());
        let first = samples.chunks().first().map_or(0, |chunk| chunk.entry);
        let entry = movie.describe(index, first as usize)?;
        let used: BTreeSet<u32> = samples.entries().runs().iter().map(|run| run.1).collect();
        end = end.max(line.pieces.iter().map(|p| p.end).max());

        let is_video = track.kind == "video";
        let per_second = |amount: u64| amount as f64 * track.timescale as f64 / media as f64;
        let size = entry.width.zip(entry.height).filter(|s| s.0 > 0 && s.1 > 0);
        let shown = size.map(|size| picture::shown(size, entry.pixel, movie.display(index)));
        streams.push(Stream {
            index,
            codec_name: entry.codec,
            codec_type: track.kind,
            width: entry.width,
            height: entry.height,
            avg_frame_rate: (is_video && has_times && media > 0).then(|| per_second(samples.count() as u64)),
            sample_rate: entry.sample_rate,
            channels: entry.channels,
            bit_rate: (has_times && media > 0).then(|| per_second(samples.bytes(0..samples.count()) * 8).round() as u64),
            duration: line.pieces.first().filter(|_| has_times).map(|_| clock.seconds(line.played())),
            start_time: line.pieces.iter().map(|p| p.start).min().map(|start| clock.seconds(start)),
            display: shown.map(|s| s.0),
            turn: shown.and_then(|s| s.1),
            sample_entries: Some(used.len()),
        });
    }
    let last = movie.boxes.last().map_or(0, |b| b.end);
    let format = Format {
        format_name: movie.format_name(),
        duration: end.filter(|_| has_times).map(|end| clock.seconds(end)),
        size: movie.file_size(),
        start_time: clock.seconds(movie.start),
        unrecognized_bytes: movie.foreign.as_ref().map_or(movie.len - last, |foreign| foreign.unrecognized),
        missing_frames: None,
        left_out: movie.foreign.as_ref().map_or_else(Vec::new, |foreign| foreign.left_out.clone()),
    };
    Ok(Report { streams, format, checks: Vec::new() })
}

// ===================== Output =====================

/// The fields as an object of JSON whose further lines begin with `indent`.
pub fn json(fields: &Fields, indent: &str) -> String {
    let line = |(name, value): &(&str, Option<Value>)| Some(format!("{indent}  \"{name}\": {}", value.as_ref()?.json()));
    format!("{{\n{}\n{indent}}}", fields.iter().filter_map(line).collect::<Vec<_>>().join(",\n"))
}

/// The fields as an object of JSON on one line, as in the details of an error.
pub fn object(fields: &Fields) -> String {
    let member = |(name, value): &(&str, Option<Value>)| Some(format!("\"{name}\":{}", value.as_ref()?.json()));
    format!("{{{}}}", fields.iter().filter_map(member).collect::<Vec<_>>().join(","))
}

/// The fields as attributes of an element of XML, each with a space in front.
pub fn xml(fields: &Fields) -> String {
    let attribute = |(name, value): &(&str, Option<Value>)| Some(format!(" {name}=\"{}\"", xml_escape(&value.as_ref()?.plain())));
    fields.iter().filter_map(attribute).collect()
}

/// The fields as columns of CSV, each with a comma in front.
pub fn csv(fields: &Fields) -> String {
    let column = |(_, value): &(&str, Option<Value>)| format!(",{}", csv_escape(&value.as_ref().map_or_else(String::new, Value::plain)));
    fields.iter().map(column).collect()
}

impl Report {
    /// The report in `format`: json, xml or csv.
    pub fn render(&self, format: &str) -> String {
        let (streams, format_fields) = (self.streams.iter().map(Stream::fields), self.format.fields());
        let checks = self.checks.iter().map(Check::fields);
        match format {
            "xml" => {
                let streams: String = streams.map(|s| format!("        <stream{}/>\n", xml(&s))).collect();
                let checks: String = checks.map(|c| format!("        <check{}/>\n", xml(&c))).collect();
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<omva verified=\"true\">\n    <streams>\n{streams}    </streams>\n    <format{}/>\n    <checks>\n{checks}    </checks>\n</omva>\n",
                    xml(&format_fields)
                )
            }
            "csv" => {
                let streams: String = streams.map(|s| format!("stream{}\n", csv(&s))).collect();
                let checks: String = checks.map(|c| format!("check{}\n", csv(&c))).collect();
                format!("{streams}format{}\n{checks}verified,true\n", csv(&format_fields))
            }
            _ => {
                let checks: Vec<String> = checks.map(|c| format!("    {}", object(&c))).collect();
                format!(
                    "{{\n  \"streams\": {},\n  \"format\": {},\n  \"verified\": true,\n  \"checks\": [\n{}\n  ]\n}}\n",
                    self.json_streams("  "),
                    json(&format_fields, "  "),
                    checks.join(",\n")
                )
            }
        }
    }

    /// The streams as an array of JSON whose further lines begin with `indent`.
    pub fn json_streams(&self, indent: &str) -> String {
        let inner = format!("{indent}  ");
        let streams: Vec<String> = self.streams.iter().map(|s| format!("{inner}{}", json(&s.fields(), &inner))).collect();
        match streams.is_empty() {
            true => "[]".to_string(),
            false => format!("[\n{}\n{indent}]", streams.join(",\n")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::*;

    fn probe_bytes(content: &[u8]) -> R<Report> {
        probe(TestFile::new(content).path())
    }

    /// The code of the error, and the format that it names.
    fn refusal(content: &[u8]) -> (String, String) {
        let e = kind(content).err().expect("the format is read");
        let named = e.details.unwrap_or_default().replace("{\"format\":\"", "").replace("\"}", "");
        (e.code, named)
    }

    /// Frames of layer III with 417 bytes.
    fn mp3(count: usize) -> Vec<u8> {
        [&[0xFF, 0xFB, 0x90, 0][..], &[0x55; 413]].concat().repeat(count)
    }

    #[test]
    fn a_format_that_is_not_read_is_named() {
        let packets = |start: usize, size: usize| {
            let packet = [vec![0; start], vec![0x47], vec![0xFF; size - start - 1]].concat();
            packet.repeat(5)
        };
        let tar = [vec![b'a'; 257], b"ustar\x0000".to_vec(), vec![0; 247]].concat();
        for (name, start) in [
            ("matroska", &b"\x1A\x45\xDF\xA3"[..]), ("avi", b"RIFF\0\0\0\0AVI "), ("webp", b"RIFF\0\0\0\0WEBP"),
            ("rifx", b"RIFX\0\0\0\0WAVE"), ("flv", b"FLV\x01"), ("mpegps", b"\0\0\x01\xBA"), ("ogg", b"OggS"),
            ("ac3", b"\x0B\x77"), ("aiff", b"FORM\0\0\0\0AIFC"), ("caf", b"caff"),
            ("png", b"\x89PNG\r\n\x1A\n"), ("jpeg", b"\xFF\xD8\xFF\xE0"), ("tiff", b"MM\0*"), ("zip", b"PK\x03\x04"),
            ("gzip", b"\x1F\x8B\x08"), ("tar", &tar), ("mpegts", &packets(0, 188)),
            ("mpegts", &packets(4, 192)), ("mpegts", &packets(0, 204)), ("wave64", b"riff\x2E\x91\xCF\x11"),
            ("mxf", b"\x06\x0E\x2B\x34\x02\x05\x01\x01\x0D\x01\x02"), ("dts", b"\x7F\xFE\x80\x01"),
            ("asf", b"\x30\x26\xB2\x75\x8E\x66\xCF\x11"), ("au", b".snd"), ("wavpack", b"wvpk"), ("gif", b"GIF89a"),
            ("tiff", b"II*\0"), ("pdf", b"%PDF-1.7"),
        ] {
            // What it contains does not matter, and neither does a tag.
            let named = ("unsupported_format".to_string(), name.to_string());
            let ape = [&b"APETAGEX"[..], &[208, 7, 0, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xA0], &[0; 8], &[0; 32]].concat();
            for tag in [&b""[..], b"ID3\x04\0\0\0\0\0\x05abcde", &ape] {
                // Without a tag, it is read.
                if matches!(name, "mpegts" | "png" | "jpeg" | "gif" | "webp" | "avi" | "flv" | "mpegps" | "ogg" | "aiff" | "caf" | "mxf" | "au" | "tiff") && tag.is_empty() {
                    continue;
                }
                assert_eq!(refusal(&[tag, start, &mp3(20)].concat()), named);
            }
        }
        let unknown = ("unsupported_format".to_string(), String::new());
        for content in [&b""[..], b"RIFF\0\0\0\0SMPL", b"a line of text\n", &[0; 5000], &[0xFF; 5000], &mp3(1)[..400]] {
            assert_eq!(refusal(content), unknown);
        }
        assert_eq!(refusal(b"ID3").0, "no_audio_frames");
        assert!(matches!(kind(&mp3(3)[..]), Ok(Kind::MpegAudio(_))));
        assert!(matches!(kind(&ftyp()[..]), Ok(Kind::Movie)));
        // One of the first eight boxes has to be known.
        let behind = |count: usize| [boxed(b"what", &[]).repeat(count), ftyp()].concat();
        assert!(matches!(kind(&behind(7)[..]), Ok(Kind::Movie)));
        assert_eq!(refusal(&behind(8)), unknown);
        // An image of HEIF has no movie, and a file without either is broken.
        let code = |content: Vec<u8>| probe_bytes(&content).unwrap_err().code;
        assert_eq!(code([ftyp(), full(b"meta", 0, 0, &[])].concat()), "unsupported_format");
        assert_eq!(code(ftyp()), "missing_required_box");
    }

    const REPORT: &str = r#"{
  "streams": [
    {
      "index": 0,
      "codec_name": "h264",
      "codec_type": "video",
      "width": 320,
      "height": 180,
      "avg_frame_rate": 30,
      "bit_rate": 10440,
      "duration": 0.266667,
      "start_time": 0.000000,
      "display_width": 320,
      "display_height": 180,
      "rotation": 0,
      "mirrored": false,
      "sample_entries": 1
    },
    {
      "index": 1,
      "codec_name": "aac",
      "codec_type": "audio",
      "sample_rate": 48000,
      "channels": 2,
      "bit_rate": 8156,
      "duration": 0.256000,
      "start_time": 0.000000,
      "sample_entries": 1
    }
  ],
  "format": {
    "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
    "duration": 0.266667,
    "size": SIZE,
    "bit_rate": RATE,
    "start_time": 0.000000,
    "unrecognized_bytes": 0
  },
  "verified": true,
  "checks": [
    {"name":"samples_in_file","expected":"20","actual":"20","ok":true},
    {"name":"file_size","expected":"SIZE","actual":"SIZE","ok":true}
  ]
}
"#;

    #[test]
    fn all_notations_state_the_same_fields() {
        // 8 pictures of 40 to 47 bytes and 12 frames of 20 to 24 bytes.
        let content = progressive(&[video(8), sound(12)]);
        let report = probe_bytes(&content).unwrap();
        let (size, rate) = (content.len().to_string(), (content.len() * 30).to_string());
        assert_eq!(report.render("json"), REPORT.replace("SIZE", &size).replace("RATE", &rate));
        let csv = "stream,0,h264,video,320,180,30,,,10440,0.266667,0.000000,320,180,0,false,1\n\
                   stream,1,aac,audio,,,,48000,2,8156,0.256000,0.000000,,,,,1\n\
                   format,\"mov,mp4,m4a,3gp,3g2,mj2\",0.266667,SIZE,RATE,0.000000,0,,\n\
                   check,samples_in_file,20,20,true\ncheck,file_size,SIZE,SIZE,true\nverified,true\n";
        assert_eq!(report.render("csv"), csv.replace("SIZE", &size).replace("RATE", &rate));
        let xml = report.render("xml");
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<omva verified=\"true\">\n    <streams>\n        <stream index=\"0\" codec_name=\"h264\""));
        assert!(xml.contains(" bit_rate=\"8156\" duration=\"0.256000\" start_time=\"0.000000\" sample_entries=\"1\"/>\n    </streams>\n"));
        assert!(xml.contains(" start_time=\"0.000000\" unrecognized_bytes=\"0\"/>\n    <checks>\n        <check name=\"samples_in_file\""));
        assert!(xml.ends_with(&format!(" expected=\"{size}\" actual=\"{size}\" ok=\"true\"/>\n    </checks>\n</omva>\n")));
    }

    #[test]
    fn a_report_with_a_wrong_number_is_no_report() {
        let content = progressive(&[video(8), sound(12)]);
        let file = TestFile::new(&content);
        // Of a WAV file or MPEG audio, only the size is checked.
        assert_eq!(probe_bytes(&mp3(20)).unwrap().checks.len(), 1);
        let report = probe(file.path()).unwrap();
        let code = |change: fn(&mut [Check])| {
            let mut report = report.clone();
            change(&mut report.checks);
            checked(report).err().map(|e| format!("{}/{}", e.category, e.code)).unwrap_or_default()
        };
        assert_eq!(code(|_| ()), "");
        assert_eq!(code(|checks| checks[0].actual -= 1), "verification_failed/mismatch");
        assert_eq!(code(|checks| checks[1].actual += 1), "io_error/input_changed");
        assert_eq!(code(|checks| checks[1].actual -= 1), "io_error/input_changed");
        // The file becomes longer after it was opened.
        let input = Input::open(file.path()).unwrap();
        assert_eq!(input.length_now().unwrap(), Some(input.length()));
        std::fs::write(file.path(), [&content[..], b"more"].concat()).unwrap();
        assert_eq!((input.length(), input.length_now().unwrap()), (content.len() as u64, Some(content.len() as u64 + 4)));
        assert_eq!(Input::from(content).length_now().unwrap(), None);
    }

    #[test]
    fn samples_behind_the_end_are_not_counted() {
        let movie = open(Input::from(progressive(&[video(8), sound(12)]))).unwrap().1.unwrap();
        for track in &movie.tracks {
            let (samples, all) = (&track.samples, track.samples.count() as u64);
            let end = samples.extents().last().unwrap().end;
            let last = (all as usize - samples.chunks().last().unwrap().first) as u64;
            assert_eq!([end + 1, end, end - 1, 0].map(|length| samples_inside(samples, length)), [all, all, all - last, 0]);
        }
    }

    #[test]
    fn times_are_those_at_which_the_movie_plays() {
        // The sound begins half a second after the pictures and is cut.
        let mut late = sound(12);
        late.edits = vec![(24000, -1, NORMAL), (4800, 1024, NORMAL)];
        let report = probe_bytes(&progressive(&[video(8), late])).unwrap();
        let times = |s: &Stream| (s.start_time.unwrap(), s.duration.unwrap());
        assert_eq!(times(&report.streams[1]), (0.5, 0.1));
        assert_eq!((report.streams[0].start_time, report.format.duration), (Some(0.0), Some(0.6)));
        assert_eq!(report.streams[1].bit_rate, Some(8156));
        // A track without samples, and a movie without tracks.
        let report = probe_bytes(&progressive(&[video(0)])).unwrap();
        let nothing = Stream { codec_name: "h264".to_string(), codec_type: "video", ..report.streams[0].clone() };
        assert_eq!((nothing.duration, nothing.start_time, nothing.bit_rate, nothing.avg_frame_rate), (None, None, None, None));
        assert_eq!((nothing.sample_entries, report.format.duration), (Some(0), None));
        let empty = probe_bytes(&progressive(&[])).unwrap();
        assert!(empty.streams.is_empty() && empty.render("json").starts_with("{\n  \"streams\": [],\n  \"format\": {"));
        assert_eq!(empty.format.fields().iter().filter(|f| f.1.is_some()).count(), 4);
    }

    #[test]
    fn the_entry_of_the_first_sample_describes_the_track() {
        let mut large = avc1(&SPS, &PPS);
        large[32..36].copy_from_slice(&[7, 128, 4, 56]);
        let mut track = video(8);
        track.entries.push(large);
        let read = |second_from: usize| {
            let track = TestTrack { second_from, ..track.clone() };
            let stream = probe_bytes(&progressive(&[track])).unwrap().streams.remove(0);
            (stream.width.unwrap(), stream.sample_entries.unwrap())
        };
        assert_eq!([read(8), read(4)], [(320, 1), (320, 2)]);
        // An unused first entry.
        track.entries.swap(0, 1);
        let mut content = progressive(&[track]);
        let stsc = content.windows(4).position(|w| w == b"stsc").unwrap();
        content[stsc + 23] = 2;
        let stream = &probe_bytes(&content).unwrap().streams[0];
        assert_eq!((stream.width, stream.sample_entries), (Some(320), Some(1)));
    }

    #[test]
    fn mpeg_audio_in_a_movie_is_described_by_its_first_frame() {
        let mut track = sound(4);
        let at = track.entries[0].windows(2).position(|w| w == [0x40, 0x15]).unwrap();
        track.entries[0][at] = 0x6B;
        let of = |header: &[u8]| {
            let mut content = progressive(&[track.clone()]);
            let start = ftyp().len() + 8;
            content[start..start + header.len()].copy_from_slice(header);
            let stream = probe_bytes(&content).unwrap().streams.remove(0);
            (stream.codec_name, stream.sample_rate.unwrap(), stream.channels.unwrap())
        };
        assert_eq!(of(&[0xFF, 0xFD, 0x80, 0xC0]), ("mp2".to_string(), 44100, 1));
        assert_eq!(of(&[0xFF, 0xFB, 0x94, 0x00]), ("mp3".to_string(), 48000, 2));
        assert_eq!(of(&[0x00]), ("mp4a.6b".to_string(), 48000, 2));
    }

    #[test]
    fn the_matrix_of_the_movie_applies_to_the_track() {
        let mut content = progressive(&[video(4)]);
        let turned = words(&[0, NORMAL, 0, NORMAL.wrapping_neg(), 0, 0, 0, 0, 1 << 30]);
        let mvhd = content.windows(4).position(|w| w == b"mvhd").unwrap() + 4;
        content[mvhd + 36..mvhd + 72].copy_from_slice(&turned);
        let once = probe_bytes(&content).unwrap().streams.remove(0);
        assert_eq!((once.turn.unwrap().rotation, once.display), (90.0, Some((180, 320))));
        let tkhd = content.windows(4).position(|w| w == b"tkhd").unwrap() + 4;
        content[tkhd + 40..tkhd + 76].copy_from_slice(&turned);
        let twice = probe_bytes(&content).unwrap().streams.remove(0);
        assert_eq!((twice.turn.unwrap().rotation, twice.display), (180.0, Some((320, 180))));
    }

    #[test]
    fn bytes_without_a_use_are_counted() {
        let content = progressive(&[sound(3)]);
        let report = probe_bytes(&[&content[..], b"1234567"].concat()).unwrap();
        assert_eq!((report.format.unrecognized_bytes, report.format.size), (7, content.len() as u64 + 7));
        let report = probe_bytes(&[&mp3(5)[..], b"remains"].concat()).unwrap();
        assert_eq!((report.format.unrecognized_bytes, report.format.missing_frames), (7, None));
        let csv = "stream,0,mp3,audio,,,,44100,2,128000,0.130612,0.000000,,,,,\nformat,mp3,0.130612,2092,128135,0.000000,7,,\ncheck,file_size,2092,2092,true\nverified,true\n";
        assert_eq!(report.render("csv"), csv);
    }

    #[test]
    fn numbers_are_rounded_as_the_specification_states() {
        let text = |value: Option<Value>| value.unwrap().plain();
        let decimals = [30.0, 30000.0 / 1001.0, 23.9764, 0.0004, 0.0005, 100.0].map(|v| text(short(v)));
        assert_eq!(decimals, ["30", "29.97", "23.976", "0", "0.001", "100"]);
        assert_eq!([0.0078125, 0.0234375, 10.0].map(|v| text(seconds(v))), ["0.007812", "0.023438", "10.000000"]);
        assert_eq!([bit_rate(1, 16.0), bit_rate(1, 0.0)], [Some(1), None]);
    }
}
