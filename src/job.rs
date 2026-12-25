//! A job on which several agents work at the same time: a folder in which files are
//! only ever added. The rules are those of the share specification, §4 and §5.

use crate::digest::Digest;
use crate::input::{Input, Source};
use crate::output::{write_failed, Temporary};
use crate::sections::Section;
use crate::{corrupt, PErr, R};
use std::ops::Range;
use std::time::SystemTime;

/// No section has as many claims.
const NUMBERS: u32 = 1_000_000;

/// A section with so many claims and no result is set aside.
const CLAIMS: usize = 3;
/// The folders for claims, for reasons to give up, for reasons to begin again, and for
/// results.
const FOLDERS: [&str; 4] = ["claims", "given-up", "reopened", "results"];
/// What the first line of each file begins with.
const SEAL: &str = "omva share 1 ";

/// What `plan` has decided.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub input: String,
    pub rate: u32,
    pub channels: u32,
    /// When the movie plays the first frame, in millionths of a second.
    pub start: u64,
    /// In seconds.
    pub lease: u64,
    pub language: String,
    /// Whether the input is a movie with pictures, to which subtitles can be added.
    pub has_pictures: bool,
    pub sections: Vec<Section>,
    /// Where there is sound, in frames.
    pub spans: Vec<Range<u64>>,
}

/// The number of a claim: the section, and which claim to it. Both count from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Claim {
    pub section: u32,
    pub number: u32,
}

impl std::fmt::Display for Claim {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}.{}", self.section, self.number)
    }
}

impl Claim {
    pub fn parse(text: &str) -> Option<Claim> {
        let (section, number) = text.split_once('.')?;
        let claim = Claim { section: section.parse().ok()?, number: number.parse().ok()? };
        // Exactly one name for each.
        (claim.to_string() == text && claim.number <= NUMBERS).then_some(claim)
    }
}

/// The names of the files in the four folders. A claim has its age in seconds.
#[derive(Debug, Default, Clone)]
pub struct Names {
    pub claims: Vec<(Claim, u64)>,
    pub given_up: Vec<Claim>,
    pub reopened: Vec<Claim>,
    pub results: Vec<Claim>,
}

/// Where the files of a job lie.
pub trait Store {
    fn names(&self) -> R<Names>;
    /// Add a file, unless its name exists. Of several that add the same name at the same
    /// time, one succeeds.
    fn add(&self, folder: usize, name: Claim, content: &str) -> R<bool>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Free,
    /// The seconds after which the last lease ends.
    InWork(u64),
    SetAside,
    Done,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Free => "free",
            State::InWork(_) => "in_work",
            State::SetAside => "set_aside",
            State::Done => "done",
        }
    }
}

/// What has happened to a section.
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    pub section: u32,
    /// The claims up to this one are void.
    pub void: u32,
    /// The highest number of all claims.
    pub last: u32,
    /// Those that count.
    pub claims: usize,
    /// The ages of those that are neither given up nor too old.
    pub in_work: Vec<u64>,
    pub state: State,
}

/// The histories of all sections.
pub fn histories(names: &Names, sections: usize, lease: u64) -> Vec<History> {
    let of = |section: u32| {
        let highest = |list: &[Claim]| list.iter().filter(|name| name.section == section).map(|name| name.number).max().unwrap_or(0);
        let void = highest(&names.reopened);
        let all: Vec<&(Claim, u64)> = names.claims.iter().filter(|claim| claim.0.section == section).collect();
        let counted = all.iter().filter(|claim| claim.0.number > void);
        let in_work: Vec<u64> = counted.clone().filter(|claim| claim.1 < lease && !names.given_up.contains(&claim.0)).map(|claim| claim.1).collect();
        let claims = counted.count();
        let state = match in_work.iter().min() {
            _ if names.results.contains(&Claim { section, number: void }) => State::Done,
            Some(youngest) => State::InWork(lease - youngest),
            None if claims >= CLAIMS => State::SetAside,
            None => State::Free,
        };
        // A claim can be missing if someone has deleted it. Its number stays void.
        let last = all.iter().map(|claim| claim.0.number).max().unwrap_or(0).max(void);
        History { section, void, last, claims, in_work, state }
    };
    (1..=sections as u32).map(of).collect()
}

/// The section that `take` gives, and whether somebody else has it. The rules are those
/// of the specification, §5.2.
pub fn choose(histories: &[History], second: bool) -> Option<(&History, bool)> {
    let free = histories.iter().filter(|history| history.state == State::Free);
    let free = free.min_by_key(|history| (history.claims, history.section)).map(|history| (history, false));
    free.or_else(|| {
        let others = histories.iter().filter(|history| second && matches!(history.state, State::InWork(_)));
        let oldest = |history: &History| history.in_work.iter().max().copied().unwrap_or(0);
        others.min_by_key(|history| (history.in_work.len(), u64::MAX - oldest(history), history.section)).map(|history| (history, true))
    })
}

/// Take a section for `worker`. Also returns whether somebody else has it.
pub fn take(store: &impl Store, plan: &Plan, worker: &str, second: bool) -> R<Option<(Claim, bool)>> {
    // Each time around, another agent has been faster. There are never that many.
    for _ in 0..1000 {
        let histories = histories(&store.names()?, plan.sections.len(), plan.lease);
        let Some((history, is_second)) = choose(&histories, second) else { return Ok(None) };
        let claim = Claim { section: history.section, number: history.last + 1 };
        if claim.number > NUMBERS {
            return Err(invalid("claims", "there is a claim with a number that is too large"));
        }
        if store.add(0, claim, &format!("worker {worker}\n"))? && !is_done(store, claim)? {
            return Ok(Some((claim, is_second)));
        }
    }
    Err(crate::io_err("io_error", "the folder does not show the claims that it refuses as existing"))
}

/// Whether the section has a result, or the claim is void.
fn is_done(store: &impl Store, claim: Claim) -> R<bool> {
    let names = store.names()?;
    let void = names.reopened.iter().filter(|name| name.section == claim.section).map(|name| name.number).max().unwrap_or(0);
    Ok(void >= claim.number || names.results.contains(&Claim { number: void, ..claim }))
}

/// How a result was received.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Received {
    Accepted,
    /// The section has the result with this name.
    TooLate(Claim),
    /// The section has been reopened since the claim.
    Void,
}

/// Hand in the result for a claim.
pub fn finish(store: &impl Store, claim: Claim, content: &str) -> R<Received> {
    let void = |names: &Names| names.reopened.iter().filter(|name| name.section == claim.section).map(|name| name.number).max().unwrap_or(0);
    let names = store.names()?;
    if !names.claims.iter().any(|(name, _)| *name == claim) {
        return Err(PErr::new("invalid_argument", "unknown_claim", format!("nobody has made the claim {claim}")));
    }
    let number = void(&names);
    if number >= claim.number {
        return Ok(Received::Void);
    }
    let result = Claim { number, ..claim };
    let is_new = store.add(3, result, content)?;
    Ok(match (void(&store.names()?) == number, is_new) {
        (false, _) => Received::Void,
        (true, true) => Received::Accepted,
        (true, false) => Received::TooLate(result),
    })
}

/// Give up a claim.
pub fn give_up(store: &impl Store, claim: Claim, reason: &str) -> R<()> {
    if !store.names()?.claims.iter().any(|(name, _)| *name == claim) {
        return Err(PErr::new("invalid_argument", "unknown_claim", format!("nobody has made the claim {claim}")));
    }
    store.add(1, claim, reason).map(|_| ())
}

/// Make a section free that is set aside or, with `discard`, done. Returns the name of
/// the result that does not count any more. This can also be one that has come just now.
pub fn reopen(store: &impl Store, plan: &Plan, section: u32, reason: &str, discard: bool) -> R<Option<Claim>> {
    let histories = histories(&store.names()?, plan.sections.len(), plan.lease);
    let Some(history) = histories.iter().find(|history| history.section == section) else {
        let message = format!("--section {section} out of range (1..={})", plan.sections.len());
        return Err(PErr::new("invalid_argument", "invalid_range", message));
    };
    if !matches!(history.state, State::Done | State::SetAside) {
        let message = format!("section {section} is {}, so there is nothing to reopen", history.state.name());
        return Err(PErr::new("invalid_argument", "invalid_request", message));
    }
    if history.state == State::Done && !discard {
        let message = format!("section {section} has a result; to begin it again and leave the result out, use --discard-result");
        return Err(PErr::new("invalid_argument", "invalid_request", message));
    }
    store.add(2, Claim { section, number: history.last }, reason)?;
    let result = Claim { section, number: history.void };
    Ok(store.names()?.results.contains(&result).then_some(result))
}

// ===================== The files =====================

fn invalid(name: &str, message: &str) -> PErr {
    corrupt("invalid_job", &format!("{name}: {message}"))
}

/// A folder with the files of a job.
pub struct Folder(pub String);

/// A digest in front of a text.
fn sealed(content: &str) -> String {
    let mut digest = Digest::new();
    digest.update(content.as_bytes());
    format!("{SEAL}{}\n{content}", digest.finish())
}

impl Folder {
    pub fn path(&self, name: &str) -> String {
        format!("{}/{name}", self.0)
    }

    /// Make the folders in a new folder.
    pub fn prepare(&self) -> R<()> {
        ["sounds", "drafts"].iter().chain(&FOLDERS).try_for_each(|name| std::fs::create_dir(self.path(name))).map_err(write_failed)?;
        // Find out now whether the drive can do what the job needs.
        self.write("claims/test", "")?;
        std::fs::remove_file(self.path("claims/test")).map_err(write_failed)
    }

    /// Add a file with a digest. False if the name exists.
    pub fn write(&self, name: &str, content: &str) -> R<bool> {
        let path = self.path(name);
        let temporary = Temporary::containing(&path, sealed(content).as_bytes())?;
        match temporary.put_at_once(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.code == "output_exists" => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Read a file with a digest.
    pub fn read(&self, name: &str) -> R<String> {
        let input = Input::open(&self.path(name))?;
        let bytes = input.bytes(0, input.length() as usize)?;
        let text = String::from_utf8(bytes.to_vec()).map_err(|_| invalid(name, "the file is not UTF-8"))?;
        match text.split_once('\n') {
            Some((_, content)) if sealed(content) == text => Ok(content.to_string()),
            _ => Err(invalid(name, "the file is not complete, or it has been changed")),
        }
    }

    pub fn open(&self) -> R<Plan> {
        // An error about the folder itself.
        let is_folder = std::fs::metadata(&self.0).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => crate::io_err("file_not_found", &format!("no such folder: {}", self.0)),
            _ => crate::io_err("io_error", &format!("{}: {e}", self.0)),
        })?;
        if !is_folder.is_dir() || !std::path::Path::new(&self.path("job.txt")).exists() {
            return Err(invalid(&self.0, "this is not the folder of a job, or its plan has not been finished"));
        }
        Plan::parse(&self.read("job.txt")?).ok_or_else(|| invalid("job.txt", "the plan cannot be read"))
    }

    /// The time of the drive on which the folder lies.
    fn now(&self) -> R<SystemTime> {
        let file = Temporary::create(&self.path("claims/now"))?;
        file.file.metadata().and_then(|metadata| metadata.modified()).map_err(write_failed)
    }

    /// The names of the files. The ages of the claims are those at the time `now`.
    pub fn names_at(&self, now: SystemTime) -> R<Names> {
        let mut names = Names::default();
        for (number, folder) in FOLDERS.iter().enumerate() {
            let failed = |e: std::io::Error| crate::io_err("io_error", &format!("{}: {e}", self.path(folder)));
            for entry in std::fs::read_dir(self.path(folder)).map_err(failed)? {
                let entry = entry.map_err(failed)?;
                // Files that are being written have other names.
                let Some(claim) = entry.file_name().to_str().and_then(Claim::parse) else { continue };
                match number {
                    0 => {
                        let made = entry.metadata().and_then(|metadata| metadata.modified()).map_err(failed)?;
                        names.claims.push((claim, now.duration_since(made).map_or(0, |age| age.as_secs())));
                    }
                    1 => names.given_up.push(claim),
                    2 => names.reopened.push(claim),
                    _ => names.results.push(claim),
                }
            }
        }
        Ok(names)
    }

    /// Why a section is not done, by whoever has said so last.
    pub fn reason(&self, names: &Names, section: u32) -> R<Option<String>> {
        let reasons = names.given_up.iter().map(|name| (name.number, 1)).zip(&names.given_up);
        let reasons = reasons.chain(names.reopened.iter().map(|name| (name.number, 2)).zip(&names.reopened));
        let last = reasons.filter(|(_, name)| name.section == section).max();
        last.map(|((_, folder), name)| self.read(&format!("{}/{name}", FOLDERS[folder]))).transpose()
    }

    /// Who made a claim.
    pub fn worker(&self, claim: Claim) -> R<String> {
        let name = format!("claims/{claim}");
        let text = self.read(&name)?;
        text.strip_prefix("worker ").map(|worker| worker.trim_end().to_string()).ok_or_else(|| invalid(&name, "the claim cannot be read"))
    }
}

impl Store for Folder {
    fn names(&self) -> R<Names> {
        self.names_at(self.now()?)
    }

    fn add(&self, folder: usize, name: Claim, content: &str) -> R<bool> {
        self.write(&format!("{}/{name}", FOLDERS[folder]), content)
    }
}

impl Plan {
    pub fn text(&self) -> String {
        let mut text = format!(
            "input {}\nrate {}\nchannels {}\nstart {}\nlease {}\nlanguage {}\npictures {}\n",
            self.input.replace(['\n', '\r'], " "), self.rate, self.channels, self.start, self.lease, self.language, self.has_pictures
        );
        for Section { frames, in_sound } in &self.sections {
            text += &format!("section {} {} {}\n", frames.start, frames.end, if *in_sound { "sound" } else { "pause" });
        }
        self.spans.iter().for_each(|span| text += &format!("sound {} {}\n", span.start, span.end));
        text
    }

    pub fn parse(text: &str) -> Option<Plan> {
        let mut lines = text.lines().peekable();
        let mut value = |name: &str| lines.next()?.strip_prefix(name)?.strip_prefix(' ').map(str::to_string);
        let mut plan = Plan {
            input: value("input")?,
            rate: value("rate")?.parse().ok().filter(|&rate| rate > 0)?,
            channels: value("channels")?.parse().ok()?,
            start: value("start")?.parse().ok()?,
            lease: value("lease")?.parse().ok()?,
            language: value("language")?,
            has_pictures: value("pictures")?.parse().ok()?,
            sections: Vec::new(),
            spans: Vec::new(),
        };
        for line in lines {
            let words: Vec<&str> = line.split(' ').collect();
            let range = |start: &str, end: &str| Some(start.parse().ok()?..end.parse().ok()?);
            match words[..] {
                ["section", start, end, begin] => plan.sections.push(Section { frames: range(start, end)?, in_sound: begin == "sound" }),
                ["sound", start, end] => plan.spans.push(range(start, end)?),
                _ => return None,
            }
        }
        (!plan.sections.is_empty()).then_some(plan)
    }

    /// When the movie plays a frame, in milliseconds.
    pub fn time_of(&self, frame: u64) -> u64 {
        let (rate, frame) = (self.rate as u128, frame as u128);
        ((self.start as u128 * rate + frame * 1_000_000 + 500 * rate) / (1000 * rate)) as u64
    }

    /// The times of a section, in milliseconds of the movie.
    pub fn times(&self, section: u32) -> Range<u64> {
        let frames = &self.sections[section as usize - 1].frames;
        self.time_of(frames.start)..self.time_of(frames.end)
    }
}

#[cfg(test)]
#[path = "job_tests.rs"]
mod tests;
