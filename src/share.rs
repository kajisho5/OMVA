//! share: divides one job among several agents that work at the same time.
//! Specification: docs/share-spec.md.

use omva::digest::Digest;
use omva::input::{Input, Source};
use omva::job::{self, Claim, Folder, History, Plan, Received, State, Store};
use omva::measure::wav::Pcm;
use omva::movie::Movie;
use omva::mux::report::{Fields, Item, Listing, Value};
use omva::output::{differs_from, is_free, write_failed, Temporary};
use omva::probe::{self, Kind};
use omva::sections::{missed, Levels, Section};
use omva::sound::{quantized, Sound};
use omva::subtitles::{self, Cue};
use omva::{wav, PErr, R};
use std::io::Write;
use std::ops::Range;
use std::time::SystemTime;

#[path = "component.rs"]
mod component;

const ARGUMENTS: &str = "plan <input> --job <folder> [--seconds <n>] [--lease <n>] [--track <n>] [--language <code>] [--notes <path>] [--threshold <dB>] \
    | take <folder> [--worker <name>] [--second] | done <folder> --claim <claim> (--subtitles <path> | --no-speech) \
    | give-up <folder> --claim <claim> --reason <text> | reopen <folder> --section <n> --reason <text> [--discard-result] | status <folder> \
    | merge <folder> --output <path> [--overwrite]; each also with [--format json|xml|csv]";
const OPTIONS: [&str; 18] = [
    "--format", "--job", "--seconds", "--lease", "--track", "--language", "--notes", "--threshold", "--worker", "--second", "--claim",
    "--subtitles", "--no-speech", "--reason", "--section", "--discard-result", "--output", "--overwrite",
];

fn main() {
    let component = component::Component { name: "share", options: &OPTIONS, arguments: ARGUMENTS };
    component::main(component, parse, files, |options| Ok(run(options)?.text(&options.format)));
}

fn files(options: &Options) -> Vec<&str> {
    match &options.command {
        Command::Merge { output, .. } => vec![&options.path, output],
        _ => vec![&options.path],
    }
}

// ===================== The arguments =====================

struct Options {
    format: String,
    /// The input of `plan`, otherwise the folder of the job.
    path: String,
    command: Command,
}

enum Command {
    Plan { job: String, seconds: f64, lease: u64, track: usize, language: String, notes: Option<String>, threshold: Option<f64> },
    Take { worker: String, second: bool },
    /// Without a file, there is no speech.
    Done { claim: String, subtitles: Option<String> },
    GiveUp { claim: String, reason: String },
    Reopen { section: u32, reason: String, discard: bool },
    Status,
    Merge { output: String, overwrite: bool },
}

fn parse(args: &[String]) -> Option<Options> {
    let (command, args) = args.split_first()?;
    let (takes, flags): (&[&str], &[&str]) = match command.as_str() {
        "plan" => (&["--job", "--seconds", "--lease", "--track", "--language", "--notes", "--threshold"], &[]),
        "take" => (&["--worker"], &["--second"]),
        "done" => (&["--claim", "--subtitles"], &["--no-speech"]),
        "give-up" => (&["--claim", "--reason"], &[]),
        "reopen" => (&["--section", "--reason"], &["--discard-result"]),
        "status" => (&[], &[]),
        "merge" => (&["--output"], &["--overwrite"]),
        _ => return None,
    };
    let (mut values, mut path) = (Vec::new(), None);
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        let name = argument.as_str();
        if takes.contains(&name) || name == "--format" {
            values.push((name, args.next()?.clone()));
        } else if flags.contains(&name) {
            values.push((name, String::new()));
        } else if name.starts_with("--") || path.replace(argument.clone()).is_some() {
            return None;
        }
    }
    let value = |name: &str| values.iter().rfind(|value| value.0 == name).map(|value| value.1.clone());
    let is_set = |name: &str| value(name).is_some();
    // A number, or what holds without the option.
    fn number<T: std::str::FromStr>(value: Option<String>, otherwise: T) -> Option<T> {
        value.map_or(Some(otherwise), |value| value.parse().ok())
    }
    let format = value("--format").unwrap_or("json".to_string());
    let command = match command.as_str() {
        "plan" => Command::Plan {
            job: value("--job")?,
            seconds: number(value("--seconds"), 300.0)?,
            lease: number(value("--lease"), 900)?,
            track: number(value("--track"), 1)?,
            language: value("--language").unwrap_or("und".to_string()),
            notes: value("--notes"),
            threshold: value("--threshold").map_or(Some(None), |value| value.parse().ok().map(Some))?,
        },
        "take" => Command::Take { worker: value("--worker").unwrap_or_default(), second: is_set("--second") },
        "done" if is_set("--subtitles") == is_set("--no-speech") => return None,
        "done" => Command::Done { claim: value("--claim")?, subtitles: value("--subtitles") },
        "give-up" => Command::GiveUp { claim: value("--claim")?, reason: value("--reason")? },
        "reopen" => Command::Reopen { section: value("--section")?.parse().ok()?, reason: value("--reason")?, discard: is_set("--discard-result") },
        "status" => Command::Status,
        _ => Command::Merge { output: value("--output")?, overwrite: is_set("--overwrite") },
    };
    let language_is_known = match &command {
        Command::Plan { language, .. } => language.len() == 3 && language.bytes().all(|b| b.is_ascii_lowercase()),
        _ => true,
    };
    (["json", "xml", "csv"].contains(&format.as_str()) && language_is_known).then_some(Options { format, path: path?, command })
}

fn run(options: &Options) -> R<Listing> {
    let folder = Folder(options.path.trim_end_matches(['/', std::path::MAIN_SEPARATOR]).to_string());
    match &options.command {
        Command::Plan { job, seconds, lease, track, language, notes, threshold } => {
            let wanted = Wanted { seconds: *seconds, lease: *lease, track: *track, language, threshold: *threshold };
            plan(&options.path, Folder(job.trim_end_matches(['/', std::path::MAIN_SEPARATOR]).to_string()), &wanted, notes.as_deref())
        }
        Command::Take { worker, second } => take(&folder, worker, *second),
        Command::Done { claim, subtitles } => done(&folder, claim_of(claim)?, subtitles.as_deref()),
        Command::GiveUp { claim, reason } => {
            let claim = claim_of(claim)?;
            let plan = folder.open()?;
            job::give_up(&folder, claim, text_of("--reason", reason)?)?;
            let state = history(&folder, &plan, claim.section)?.state;
            Ok(listing(vec![
                ("claim", claim.to_string().into()),
                ("section", (claim.section as usize).into()),
                ("section_state", state.name().into()),
                ("next", Item::Object(vec![("take", next(&folder, "take", "").into())])),
            ]))
        }
        Command::Reopen { section, reason, discard } => {
            let plan = folder.open()?;
            let discarded = job::reopen(&folder, &plan, *section, text_of("--reason", reason)?, *discard)?;
            let state = history(&folder, &plan, *section)?.state;
            Ok(listing(vec![
                ("section", (*section as usize).into()),
                ("section_state", state.name().into()),
                ("discarded_result", discarded.map_or(Value::Nothing, |name| folder.path(&format!("results/{name}")).into()).into()),
                ("next", Item::Object(vec![("take", next(&folder, "take", "").into())])),
            ]))
        }
        Command::Status => status(&folder),
        Command::Merge { output, overwrite } => merge(&folder, output, *overwrite),
    }
}

/// What the times of an agent count from.
const FROM: &str = "the beginning of the sound file";

fn listing(items: Vec<(&'static str, Item)>) -> Listing {
    Listing { root: "share", items }
}

fn argument_error(code: &str, message: String) -> PErr {
    PErr::new("invalid_argument", code, message)
}

fn claim_of(text: &str) -> R<Claim> {
    Claim::parse(text).ok_or_else(|| argument_error("unknown_claim", format!("\"{text}\" is not the name of a claim, such as 3.1")))
}

/// A text that others will read. It says something, and is no larger than such texts are.
fn text_of<'a>(name: &str, text: &'a str) -> R<&'a str> {
    match text.trim().is_empty() || text.len() > 10_000 {
        true => Err(argument_error("invalid_request", format!("{name} needs a text of at most 10000 bytes"))),
        false => Ok(text),
    }
}

/// A command that can be copied into a shell.
fn next(folder: &Folder, command: &str, options: &str) -> String {
    let space = if options.is_empty() { "" } else { " " };
    format!("share {command} {}{space}{options}", quoted(&folder.0))
}

fn quoted(path: &str) -> String {
    let is_plain = |c: char| c.is_alphanumeric() || "_-./\\:".contains(c);
    match path.chars().all(is_plain) && !path.starts_with('-') && (cfg!(windows) || !path.contains('\\')) {
        true => path.to_string(),
        false if cfg!(windows) => format!("\"{path}\""),
        false => format!("'{}'", path.replace('\'', "'\\''")),
    }
}

fn milliseconds(at: u64) -> Value {
    Value::from(at as f64 / 1000.0)
}

fn history(folder: &Folder, plan: &Plan, section: u32) -> R<History> {
    let histories = job::histories(&folder.names()?, plan.sections.len(), plan.lease);
    Ok(histories[section as usize - 1].clone())
}

// ===================== plan =====================

struct Wanted<'a> {
    seconds: f64,
    lease: u64,
    track: usize,
    language: &'a str,
    threshold: Option<f64>,
}

/// The sound of a file, as integers of 16 bits.
enum Reading {
    /// Also whether the file has pictures.
    Coded(Sound, bool),
    Pcm(Pcm<Input>),
}

impl Reading {
    fn open(path: &str, track: usize) -> R<Reading> {
        let input = Input::open(path)?;
        let kind = probe::kind(&input)?;
        if !matches!(kind, Kind::Wav) {
            let has_pictures = matches!(kind, Kind::Movie) && Movie::read_input(input)?.tracks.iter().any(|track| track.kind == "video");
            let sound = Sound::open(path, track)?;
            sound.is_mono_or_stereo("share")?;
            sound.check_times()?;
            return Ok(Reading::Coded(sound, has_pictures));
        }
        if track != 1 {
            return Err(argument_error("track_out_of_range", format!("--track {track} out of range (1..=1)")));
        }
        Ok(Reading::Pcm(Pcm::open(input, "share")?))
    }

    fn rate(&self) -> u32 {
        match self {
            Reading::Coded(sound, _) => sound.sample_rate,
            Reading::Pcm(pcm) => pcm.wav.sample_rate,
        }
    }

    fn channels(&self) -> usize {
        match self {
            Reading::Coded(sound, _) => sound.channels,
            Reading::Pcm(pcm) => pcm.wav.channels as usize,
        }
    }

    /// When the movie plays the first frame, in millionths of a second.
    fn start(&self) -> u64 {
        match self {
            Reading::Coded(sound, _) => (sound.start_time * 1e6).round() as u64,
            Reading::Pcm(_) => 0,
        }
    }

    /// Hand all samples to `sink`, interleaved, in whole frames.
    fn read(&self, mut sink: impl FnMut(&[i16]) -> R<()>) -> R<()> {
        let mut samples = Vec::new();
        match self {
            Reading::Coded(sound, _) if sound.bits.is_some() => {
                let bits = sound.bits.unwrap_or_default();
                sound.decode_exact(|block| {
                    let channels = block.len();
                    samples.resize(channels * block[0].len(), 0);
                    for (channel, values) in block.iter().enumerate() {
                        samples[channel..].iter_mut().step_by(channels).zip(values).for_each(|(to, &from)| *to = sixteen(from, bits));
                    }
                    sink(&samples)
                })?;
            }
            Reading::Coded(sound, _) => {
                sound.decode(|block| {
                    let channels = block.len();
                    samples.resize(channels * block[0].len(), 0);
                    for (channel, values) in block.iter().enumerate() {
                        samples[channel..].iter_mut().step_by(channels).zip(values).for_each(|(to, &from)| *to = quantized(from));
                    }
                    sink(&samples)
                })?;
            }
            Reading::Pcm(pcm) => {
                let bits = pcm.wav.sample_width() * 8;
                for part in pcm.parts() {
                    samples.clear();
                    samples.extend(part?.iter().map(|&x| sixteen(x, bits)));
                    sink(&samples)?;
                }
            }
        }
        Ok(())
    }
}

/// A sample of `bits` bits as the nearest one of 16 bits.
fn sixteen(x: i32, bits: u32) -> i16 {
    match bits {
        ..=16 => (x << (16 - bits)) as i16,
        _ => ((x as i64 + (1 << (bits - 17))) >> (bits - 16)).min(i16::MAX as i64) as i16,
    }
}

/// A new folder that is deleted unless the plan is finished.
struct NewFolder(Folder, bool);

impl Drop for NewFolder {
    fn drop(&mut self) {
        if !self.1 {
            let _ = std::fs::remove_dir_all(&self.0 .0);
        }
    }
}

/// The digest of the samples as they lie in the files.
fn add_to(digest: &mut Digest, samples: &[i16], bytes: &mut Vec<u8>) {
    bytes.clear();
    bytes.extend(samples.iter().flat_map(|x| x.to_le_bytes()));
    digest.update(bytes);
}

fn plan(input: &str, folder: Folder, wanted: &Wanted, notes: Option<&str>) -> R<Listing> {
    let Wanted { seconds, lease, track, language, threshold } = *wanted;
    for (name, value, range) in [("--seconds", seconds, 1.0..=86_400.0), ("--lease", lease as f64, 1.0..=31_536_000.0), ("--threshold", threshold.unwrap_or(-60.0), -200.0..=0.0)] {
        if !range.contains(&value) {
            let message = format!("{name} {value} out of range ({}..={})", range.start(), range.end());
            return Err(argument_error("invalid_range", message));
        }
    }
    is_free(&folder.0)?;
    let notes = notes.map(|path| read_notes(path)).transpose()?;
    let reading = Reading::open(input, track)?;
    let (rate, channels) = (reading.rate(), reading.channels());
    let mut levels = Levels::new(rate, channels);
    let (mut digest, mut bytes) = (Digest::new(), Vec::new());
    reading.read(|samples| {
        levels.push(samples);
        add_to(&mut digest, samples, &mut bytes);
        Ok(())
    })?;
    let (measured, digest) = (levels.finish(threshold), digest.finish());
    if measured.frames == 0 {
        return Err(omva::unsupported("no_samples", "the sound of the file is empty"));
    }
    let plan = Plan {
        input: input.to_string(),
        rate,
        channels: channels as u32,
        start: reading.start(),
        lease,
        language: language.to_string(),
        has_pictures: matches!(reading, Reading::Coded(_, true)),
        sections: measured.divide(seconds),
        spans: measured.spans(),
    };

    std::fs::create_dir(&folder.0).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => PErr::new("io_error", "output_exists", format!("output file already exists: {}", folder.0)),
        _ => write_failed(e),
    })?;
    let mut new = NewFolder(folder, false);
    let folder = &new.0;
    folder.prepare()?;
    let size = write_sounds(folder, &plan, &reading)?;
    let checks = verify_sounds(folder, &plan, measured.frames, &digest)?;
    if let Some(notes) = notes {
        folder.write("notes.txt", &notes)?;
    }
    folder.write("job.txt", &plan.text())?;

    let length = |frames: u64| Value::from(frames as f64 / rate as f64);
    let longest = plan.sections.iter().map(|section| section.frames.end - section.frames.start).max().unwrap_or(1);
    let rows = (1..).zip(&plan.sections).map(|(number, section)| section_row(&plan, number, section)).collect();
    let items = vec![
        ("job", folder.0.as_str().into()),
        ("input", input.into()),
        ("duration", length(measured.frames).into()),
        ("start_time", Value::from(plan.start as f64 / 1e6).into()),
        ("sample_rate", (rate as usize).into()),
        ("channels", channels.into()),
        ("language", language.into()),
        ("threshold_db", Value::Plain(format!("{:.2}", measured.threshold())).into()),
        ("sound_duration", length(plan.spans.iter().map(|span| span.end - span.start).sum()).into()),
        ("size", size.into()),
        ("lease", lease.into()),
        ("speedup_at_most", Value::Plain(format!("{:.2}", measured.frames as f64 / longest as f64)).into()),
        ("sections", Item::Rows("section", rows)),
        ("next", Item::Object(vec![("take", next(folder, "take", "").into()), ("status", next(folder, "status", "").into())])),
        ("verified", true.into()),
        ("checks", Item::Rows("check", checks)),
    ];
    new.1 = true;
    Ok(listing(items))
}

fn section_row(plan: &Plan, number: u32, section: &Section) -> Fields {
    let times = plan.times(number);
    vec![
        ("number", (number as usize).into()),
        ("start", milliseconds(times.start)),
        ("end", milliseconds(times.end)),
        ("in_sound", section.in_sound.into()),
    ]
}

/// The text that everybody gets.
fn read_notes(path: &str) -> R<String> {
    let too_long = || argument_error("invalid_request", format!("{path} has more than 100000 bytes in UTF-8, which nobody would read"));
    let input = Input::open(path)?;
    if input.length() > 1_000_000 {
        return Err(too_long());
    }
    let text = subtitles::decoded(&input.bytes(0, input.length() as usize)?)?;
    if text.len() > 100_000 { Err(too_long()) } else { Ok(text) }
}

fn sound_path(folder: &Folder, section: usize) -> String {
    folder.path(&format!("sounds/{section}.wav"))
}

/// Write the sound of each section. Returns the size of all files.
fn write_sounds(folder: &Folder, plan: &Plan, reading: &Reading) -> R<u64> {
    let channels = plan.channels as usize;
    let (mut size, mut section, mut left) = (0, 0, 0);
    let mut file: Option<Temporary> = None;
    let mut bytes = Vec::new();
    reading.read(|mut samples| {
        while !samples.is_empty() {
            if left == 0 {
                let Some(Section { frames, .. }) = plan.sections.get(section) else { break };
                left = frames.end - frames.start;
                let new = Temporary::create(&sound_path(folder, section + 1))?;
                let header = wav::header(plan.rate, plan.channels as u16, 16, left);
                size += header.len() as u64;
                file.insert(new).file.write_all(&header).map_err(write_failed)?;
            }
            let (now, rest) = samples.split_at(samples.len().min((left * channels as u64).min(usize::MAX as u64) as usize));
            bytes.clear();
            bytes.extend(now.iter().flat_map(|x| x.to_le_bytes()));
            size += bytes.len() as u64;
            if let Some(file) = &mut file {
                file.file.write_all(&bytes).map_err(write_failed)?;
            }
            samples = rest;
            left -= (now.len() / channels) as u64;
            if left == 0 {
                section += 1;
                if let Some(file) = file.take() {
                    file.put_in_place(&sound_path(folder, section), false)?;
                }
            }
        }
        Ok(())
    })?;
    Ok(size)
}

fn check(name: &'static str, expected: String, actual: String) -> (bool, Fields) {
    let ok = expected == actual;
    (ok, vec![("name", name.into()), ("expected", expected.as_str().into()), ("actual", actual.as_str().into()), ("ok", ok.into())])
}

/// The rows of the checks, or the error for those that have failed.
fn passed(checks: Vec<(bool, Fields)>) -> R<Vec<Fields>> {
    let failed: Vec<String> = checks.iter().filter(|check| !check.0).map(|(_, fields)| Listing { root: "", items: vec![("check", Item::Object(fields.clone()))] }.text("csv").replace('\n', "; ")).collect();
    match failed.is_empty() {
        true => Ok(checks.into_iter().map(|check| check.1).collect()),
        false => Err(PErr::new("verification_failed", "mismatch", format!("verification failed: {}", failed.concat()))),
    }
}

/// Read all sounds again: together they have to be the sound of the input.
fn verify_sounds(folder: &Folder, plan: &Plan, frames: u64, expected: &str) -> R<Vec<Fields>> {
    let unreadable = |e: PErr| PErr::new("verification_failed", "mismatch", format!("a sound that was written cannot be read: {}", e.message));
    let (mut count, mut files, mut digest) = (0, 0, Digest::new());
    for (number, section) in plan.sections.iter().enumerate() {
        let pcm = Pcm::written(Input::open(&sound_path(folder, number + 1)).map_err(unreadable)?, "share").map_err(unreadable)?;
        count += pcm.frames();
        let is_right = pcm.frames() == section.frames.end - section.frames.start && pcm.wav.sample_rate == plan.rate && pcm.wav.channels as u32 == plan.channels;
        files += is_right as usize;
        for part in pcm.parts() {
            let bytes: Vec<u8> = part.map_err(unreadable)?.iter().flat_map(|&x| (x as i16).to_le_bytes()).collect();
            digest.update(&bytes);
        }
    }
    passed(vec![
        check("sound_files", plan.sections.len().to_string(), files.to_string()),
        check("samples", frames.to_string(), count.to_string()),
        check("digest", expected.to_string(), digest.finish()),
    ])
}

// ===================== take =====================

fn take(folder: &Folder, worker: &str, second: bool) -> R<Listing> {
    if worker.chars().any(char::is_control) || worker.len() > 200 {
        return Err(argument_error("invalid_request", "--worker needs a name of one line and at most 200 bytes".to_string()));
    }
    let plan = folder.open()?;
    // Whatever cannot be read has to fail before the claim is made.
    let notes = match std::path::Path::new(&folder.path("notes.txt")).exists() {
        true => Value::Text(folder.read("notes.txt")?),
        false => Value::Nothing,
    };
    let Some((claim, is_second)) = job::take(folder, &plan, worker, second)? else {
        let histories = job::histories(&folder.names()?, plan.sections.len(), plan.lease);
        let count = |name: &str| histories.iter().filter(|history| history.state.name() == name).count();
        let state = match () {
            _ if count("done") == histories.len() => "finished",
            _ if count("in_work") + count("free") == 0 => "all_set_aside",
            _ => "nothing_free",
        };
        let soonest = histories.iter().filter_map(|history| match history.state {
            State::InWork(left) => Some(left),
            _ => None,
        });
        let mut commands: Vec<(&str, Value)> = Vec::new();
        if count("in_work") > 0 && !second {
            commands.push(("take_a_second_time", next(folder, "take", "--second").into()));
        }
        if count("set_aside") > 0 {
            commands.push(("reopen", next(folder, "reopen", "--section <n> --reason <text>").into()));
        }
        commands.push(match state {
            "finished" => ("merge", next(folder, "merge", "--output <path>").into()),
            _ => ("status", next(folder, "status", "").into()),
        });
        return Ok(listing(vec![
            ("state", state.into()),
            ("claim", Value::Nothing.into()),
            ("done", count("done").into()),
            ("in_work", count("in_work").into()),
            ("set_aside", count("set_aside").into()),
            ("free_in_seconds", soonest.min().map_or(Value::Nothing, Value::from).into()),
            ("next", Item::Object(commands)),
        ]));
    };
    let section = &plan.sections[claim.section as usize - 1];
    let frames = &section.frames;
    let has_sound = plan.spans.iter().map(|span| span.end.min(frames.end).saturating_sub(span.start.max(frames.start))).sum::<u64>();
    let draft = folder.path(&format!("drafts/{claim}.srt"));
    let reason = folder.names().and_then(|names| folder.reason(&names, claim.section));
    let reason = reason.map_or_else(|e| Value::Text(e.message), |reason| reason.map_or(Value::Nothing, Value::Text));
    let command = |command: &str, options: String| Value::from(next(folder, command, &options));
    let mut fields = section_row(&plan, claim.section, section);
    fields.extend([
        ("duration", Value::from((frames.end - frames.start) as f64 / plan.rate as f64)),
        ("sound_duration", Value::from(has_sound as f64 / plan.rate as f64)),
    ]);
    Ok(listing(vec![
        ("state", "taken".into()),
        ("claim", claim.to_string().into()),
        ("second", is_second.into()),
        ("lease", plan.lease.into()),
        ("section", Item::Object(fields)),
        ("sections", plan.sections.len().into()),
        ("sound", sound_path(folder, claim.section as usize).as_str().into()),
        ("language", plan.language.as_str().into()),
        ("notes", notes.into()),
        ("reason_of_the_last_one", reason.into()),
        ("write_subtitles_to", draft.as_str().into()),
        ("times_count_from", FROM.into()),
        (
            "next",
            Item::Object(vec![
                ("done", command("done", format!("--claim {claim} --subtitles {}", quoted(&draft)))),
                ("no_speech", command("done", format!("--claim {claim} --no-speech"))),
                ("give_up", command("give-up", format!("--claim {claim} --reason <text>"))),
            ]),
        ),
    ]))
}

// ===================== done =====================

/// The result of a section. Its times are those of the movie, in milliseconds.
struct Outcome {
    claim: String,
    worker: String,
    cues: Vec<Cue>,
}

impl Outcome {
    fn text(&self) -> String {
        let cues = if self.cues.is_empty() { String::new() } else { subtitles::write(&self.cues, "webvtt") };
        format!("claim {}\nworker {}\nsubtitles {}\n{cues}", self.claim, self.worker, self.cues.len())
    }

    fn parse(text: &str) -> Option<Outcome> {
        let mut parts = text.splitn(4, '\n');
        let mut value = |name: &str| Some(parts.next()?.strip_prefix(name)?.strip_prefix(' ')?.to_string());
        let (claim, worker, count) = (value("claim")?, value("worker")?, value("subtitles")?.parse::<usize>().ok()?);
        let cues = match parts.next()? {
            "" => Vec::new(),
            cues => subtitles::parse(cues.as_bytes()).ok()?.cues,
        };
        (cues.len() == count).then_some(Outcome { claim, worker, cues })
    }

    fn read(folder: &Folder, name: Claim) -> R<Outcome> {
        let name = format!("results/{name}");
        Outcome::parse(&folder.read(&name)?).ok_or_else(|| PErr::new("corrupt_file", "invalid_job", format!("{name}: the result cannot be read")))
    }
}

/// Whether both have the same subtitles, wherever their files state them.
fn are_same(a: &[Cue], b: &[Cue]) -> bool {
    let of = |cue: &Cue| (cue.start, cue.end, cue.text.clone(), cue.styles.clone());
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| of(a) == of(b))
}

/// Where there is sound, in milliseconds of the movie.
fn sound_times(plan: &Plan, within: &Range<u64>) -> Vec<Range<u64>> {
    let times = plan.spans.iter().map(|span| plan.time_of(span.start).max(within.start)..plan.time_of(span.end).min(within.end));
    times.filter(|span| span.start < span.end).collect()
}

/// The parts with sound but without a subtitle. Their times count from `zero`.
fn missed_rows(plan: &Plan, within: &Range<u64>, cues: &[Cue], zero: u64) -> Item {
    let shown: Vec<Range<u64>> = cues.iter().map(|cue| cue.start..cue.end).collect();
    let row = |range: &Range<u64>| vec![("start", milliseconds(range.start - zero)), ("end", milliseconds(range.end - zero))];
    Item::Rows("part", missed(&sound_times(plan, within), &shown, 1000).iter().map(row).collect())
}

fn done(folder: &Folder, claim: Claim, path: Option<&str>) -> R<Listing> {
    let plan = folder.open()?;
    if claim.section as usize > plan.sections.len() || claim.section == 0 {
        return Err(argument_error("unknown_claim", format!("nobody has made the claim {claim}")));
    }
    let times = plan.times(claim.section);
    let (mut cues, mut shortened, mut left_out, mut markup_removed) = (Vec::new(), 0, 0, 0);
    if let Some(path) = path {
        let input = Input::open(path)?;
        let read = subtitles::parse(&input.bytes(0, input.length() as usize)?).map_err(|e| match e.message.contains("no subtitle") {
            true => PErr { message: format!("{}. If nobody speaks in this section, use --no-speech", e.message), ..e },
            false => e,
        })?;
        (left_out, markup_removed) = (read.left_out, read.markup_removed);
        let length = times.end - times.start;
        for cue in read.cues {
            if cue.start >= length {
                let seconds = |at: u64| at as f64 / 1000.0;
                let message = format!(
                    "line {} of the subtitle file: the subtitle begins at {:.3} s, but the section is only {:.3} s long. Its times count from the beginning of the sound file",
                    cue.line, seconds(cue.start), seconds(length)
                );
                return Err(argument_error("range_out_of_bounds", message));
            }
            shortened += (cue.end > length) as usize;
            cues.push(Cue { start: times.start + cue.start, end: times.start + cue.end.min(length), ..cue });
        }
    }
    let worker = match folder.worker(claim) {
        Err(e) if e.code == "file_not_found" => return Err(argument_error("unknown_claim", format!("nobody has made the claim {claim}"))),
        worker => worker?,
    };
    let outcome = Outcome { claim: claim.to_string(), worker, cues };
    let text = outcome.text();
    if !Outcome::parse(&text).is_some_and(|read| are_same(&read.cues, &outcome.cues)) {
        return Err(PErr::new("verification_failed", "mismatch", "the subtitles are not the same after writing and reading them".to_string()));
    }
    let received = job::finish(folder, claim, &text)?;
    let (accepted, why) = match received {
        Received::Accepted => (true, Value::Nothing),
        Received::TooLate(name) if Outcome::read(folder, name)?.text() == text => (true, Value::Nothing),
        Received::TooLate(_) => (false, "another result was there first".into()),
        Received::Void => (false, "the section has been reopened since the claim".into()),
    };
    let histories = job::histories(&folder.names()?, plan.sections.len(), plan.lease);
    let left = histories.iter().filter(|history| history.state != State::Done).count();
    let command = if left > 0 { ("take", next(folder, "take", "")) } else { ("merge", next(folder, "merge", "--output <path>")) };
    Ok(listing(vec![
        ("claim", claim.to_string().into()),
        ("accepted", accepted.into()),
        ("why_not", why.into()),
        ("subtitles", outcome.cues.len().into()),
        ("shortened", shortened.into()),
        ("left_out", left_out.into()),
        ("markup_removed", markup_removed.into()),
        ("times_count_from", FROM.into()),
        ("sound_without_subtitles", missed_rows(&plan, &times, &outcome.cues, times.start)),
        ("sections_left", left.into()),
        ("next", Item::Object(vec![(command.0, command.1.into())])),
    ]))
}

// ===================== status =====================

/// The sections with their states. Returns also how many have which one.
fn state_rows(folder: &Folder, plan: &Plan) -> R<(Vec<Fields>, Vec<History>)> {
    // If nothing can be written, there is only the clock of this computer.
    let names = folder.names().or_else(|_| folder.names_at(SystemTime::now()))?;
    let histories = job::histories(&names, plan.sections.len(), plan.lease);
    let row = |history: &History| -> R<Fields> {
        let last = names.claims.iter().filter(|(claim, _)| claim.section == history.section).max_by_key(|(claim, _)| claim.number);
        let worker = match last {
            Some((claim, _)) => folder.worker(*claim)?.as_str().into(),
            None => Value::Nothing,
        };
        let left = match history.state {
            State::InWork(left) => left.into(),
            _ => Value::Nothing,
        };
        let mut fields = section_row(plan, history.section, &plan.sections[history.section as usize - 1]);
        fields.extend([
            ("state", history.state.name().into()),
            ("claims", history.claims.into()),
            ("last_worker", worker),
            ("seconds_since_claim", last.map_or(Value::Nothing, |last| last.1.into())),
            ("seconds_left", left),
            ("last_reason", folder.reason(&names, history.section)?.map_or(Value::Nothing, Value::Text)),
        ]);
        Ok(fields)
    };
    Ok((histories.iter().map(row).collect::<R<_>>()?, histories))
}

fn status(folder: &Folder) -> R<Listing> {
    let plan = folder.open()?;
    let (rows, histories) = state_rows(folder, &plan)?;
    let count = |name: &str| Item::from(histories.iter().filter(|history| history.state.name() == name).count());
    let is_finished = histories.iter().all(|history| history.state == State::Done);
    let mut commands: Vec<(&'static str, Value)> = Vec::new();
    match is_finished {
        true => commands.push(("merge", next(folder, "merge", "--output <path>").into())),
        false => commands.push(("take", next(folder, "take", "").into())),
    }
    if histories.iter().any(|history| history.state == State::SetAside) {
        commands.push(("reopen", next(folder, "reopen", "--section <n> --reason <text>").into()));
    }
    Ok(listing(vec![
        ("job", folder.0.as_str().into()),
        ("input", plan.input.as_str().into()),
        ("done", count("done")),
        ("in_work", count("in_work")),
        ("free", count("free")),
        ("set_aside", count("set_aside")),
        ("sections", Item::Rows("section", rows)),
        ("next", Item::Object(commands)),
    ]))
}

// ===================== merge =====================

fn merge(folder: &Folder, output: &str, overwrite: bool) -> R<Listing> {
    let syntax = match output.rsplit_once('.').map(|(_, ending)| ending.to_ascii_lowercase()).as_deref() {
        Some("srt") => "subrip",
        Some("vtt") => "webvtt",
        _ => return Err(omva::unsupported("unsupported_output", "the name of the output has to end in .srt or .vtt")),
    };
    let plan = folder.open()?;
    differs_from(output, &["job.txt", "notes.txt"].map(|name| folder.path(name)))?;
    if !overwrite {
        is_free(output)?;
    }
    let (rows, histories) = state_rows(folder, &plan)?;
    let open: Vec<(&History, &Fields)> = histories.iter().zip(&rows).filter(|(history, _)| history.state != State::Done).collect();
    if !open.is_empty() {
        let names: Vec<String> = open.iter().map(|(history, _)| format!("{} ({})", history.section, history.state.name())).collect();
        let details = Listing { root: "", items: vec![("sections", Item::Rows("section", open.iter().map(|(_, row)| (*row).clone()).collect()))] };
        let details = details.text("json").lines().map(str::trim).collect::<String>();
        let message = format!("{} of {} sections have no result: {}", open.len(), histories.len(), names.join(", "));
        return Err(PErr::with_details("invalid_argument", "job_not_finished", message, details));
    }

    let outcomes = histories.iter().map(|history| Outcome::read(folder, Claim { section: history.section, number: history.void })).collect::<R<Vec<_>>>()?;
    let in_order = (1..).zip(&outcomes).all(|(section, outcome)| {
        let times = plan.times(section);
        outcome.cues.iter().all(|cue| times.start <= cue.start && cue.start < cue.end && cue.end <= times.end)
    });
    let cues: Vec<Cue> = outcomes.iter().flat_map(|outcome| outcome.cues.iter().cloned()).collect();
    if cues.is_empty() {
        return Err(argument_error("invalid_request", "all sections are without speech, so there is no subtitle to write".to_string()));
    }
    let temporary = Temporary::containing(output, subtitles::write(&cues, syntax).as_bytes())?;
    let written = Input::open(&temporary.path)?;
    let read = subtitles::parse(&written.bytes(0, written.length() as usize)?).map(|read| read.cues).unwrap_or_default();
    if syntax == "subrip" && !are_same(&read, &cues) {
        let other = cues.iter().zip(&read).find(|(a, b)| !are_same(std::slice::from_ref(a), std::slice::from_ref(b))).map(|(cue, _)| cue.start);
        let place = other.map_or(String::new(), |at| format!(" at {:.3} s", at as f64 / 1000.0));
        let message = format!("SubRip cannot state the text of the subtitle{place}, which has something that looks like its markup or like an empty line. WebVTT can: use a name that ends in .vtt");
        return Err(omva::unsupported("unsupported_output", &message));
    }
    let same = cues.iter().zip(&read).filter(|(a, b)| are_same(std::slice::from_ref(a), std::slice::from_ref(b))).count();
    let checks = passed(vec![
        check("subtitles", cues.len().to_string(), if read.len() == cues.len() { same.to_string() } else { format!("{} of {}", same, read.len()) }),
        check("order", "true".to_string(), in_order.to_string()),
    ])?;
    let size = written.length();
    drop(written);
    temporary.put_in_place(output, overwrite)?;

    let mut workers: Vec<(String, usize)> = Vec::new();
    for outcome in &outcomes {
        match workers.iter_mut().find(|worker| worker.0 == outcome.worker) {
            Some(worker) => worker.1 += 1,
            None => workers.push((outcome.worker.clone(), 1)),
        }
    }
    let worker_row = |(name, count): &(String, usize)| vec![("name", name.as_str().into()), ("sections", (*count).into())];
    let silent = (1..).zip(&outcomes).filter(|(_, outcome)| outcome.cues.is_empty());
    let joints = (2..).zip(plan.sections.iter().skip(1)).filter(|(_, section)| section.in_sound).map(|(number, _)| {
        let text = |cue: Option<&Cue>| cue.map_or(Value::Nothing, |cue| cue.text.as_str().into());
        vec![
            ("section", (number as usize).into()),
            ("at", milliseconds(plan.times(number).start)),
            ("text_before", text(outcomes[number as usize - 2].cues.last())),
            ("text_behind", text(outcomes[number as usize - 1].cues.first())),
        ]
    });
    let whole = plan.times(1).start..plan.times(plan.sections.len() as u32).end;
    let language = if plan.language == "und" { String::new() } else { format!(" --language {}", plan.language) };
    let add = format!("convert {} --subtitles {}{language} --output <path>", quoted(&plan.input), quoted(output));
    let commands = if plan.has_pictures { vec![("add_to_the_movie", add.into())] } else { Vec::new() };
    Ok(listing(vec![
        ("output", Item::Object(vec![("path", output.into()), ("syntax", syntax.into()), ("size", size.into())])),
        ("subtitles", cues.len().into()),
        ("sections", outcomes.len().into()),
        ("workers", Item::Rows("worker", workers.iter().map(worker_row).collect())),
        ("without_speech", Item::Rows("section", silent.map(|(number, _)| section_row(&plan, number, &plan.sections[number as usize - 1])).collect())),
        ("sound_without_subtitles", missed_rows(&plan, &whole, &cues, 0)),
        ("joints_in_sound", Item::Rows("joint", joints.collect())),
        ("next", Item::Object(commands)),
        ("verified", true.into()),
        ("checks", Item::Rows("check", checks)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_become_the_nearest_of_16_bits() {
        assert_eq!([-128, 0, 127].map(|x| sixteen(x, 8)), [-32768, 0, 32512]);
        assert_eq!([-32768, -1, 32767].map(|x| sixteen(x, 16)), [-32768, -1, 32767]);
        assert_eq!([-8_388_608, -129, -128, 127, 128, 8_388_607].map(|x| sixteen(x, 24)), [-32768, -1, 0, 0, 1, 32767]);
        assert_eq!([i32::MIN, 32_767, 32_768, i32::MAX].map(|x| sixteen(x, 32)), [-32768, 0, 1, 32767]);
    }

    #[test]
    fn sound_without_loss_stays_as_it_is() {
        // STREAMINFO of RFC 9639, appendix D.1, and its frame: 25588 and 10416.
        let d = "664c6143800000221000100000000f00000f0ac442f0000000013e84b41807dc690307586a3dad1a2e0ffff869180000bf0358fd03128baa9a";
        let d: Vec<u8> = (0..d.len()).step_by(2).map(|i| u8::from_str_radix(&d[i..i + 2], 16).unwrap()).collect();
        let path = std::env::temp_dir().join(format!("omva-share-{}.flac", std::process::id()));
        std::fs::write(&path, d).unwrap();
        let mut found = Vec::new();
        let read = Reading::open(path.to_str().unwrap(), 1).and_then(|reading| reading.read(|samples| {
            found.extend_from_slice(samples);
            Ok(())
        }));
        std::fs::remove_file(&path).unwrap();
        read.unwrap();
        assert_eq!(found, [25588, 10416]);
    }
}
