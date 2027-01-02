//! What the components do with inputs and arguments that they cannot use, and
//! with the files and the reader around them. No component may wait or take all
//! memory, and each states a failure as the error taxonomy registry demands,
//! §2.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const COMPONENTS: [(&str, &str, &[&str]); 14] = [
    ("probe", env!("CARGO_BIN_EXE_probe"), &[]),
    ("analyze", env!("CARGO_BIN_EXE_analyze"), &[]),
    ("loudness", env!("CARGO_BIN_EXE_loudness"), &[]),
    ("silence", env!("CARGO_BIN_EXE_silence"), &[]),
    ("black", env!("CARGO_BIN_EXE_black"), &[]),
    ("faults", env!("CARGO_BIN_EXE_faults"), &[]),
    ("frame", env!("CARGO_BIN_EXE_frame"), &["--output", "out.png"]),
    ("decode", env!("CARGO_BIN_EXE_decode"), &["--output", "out.wav"]),
    ("remux", env!("CARGO_BIN_EXE_remux"), &["--output", "out.mp4"]),
    ("cut", env!("CARGO_BIN_EXE_cut"), &["--start", "0", "--output", "out.mp4"]),
    ("extract", env!("CARGO_BIN_EXE_extract"), &["--output", "out.m4a"]),
    ("join", env!("CARGO_BIN_EXE_join"), &["other.mp4", "--output", "out.mp4"]),
    ("convert", env!("CARGO_BIN_EXE_convert"), &["--gain", "-3", "--output", "out.mp4"]),
    ("share", env!("CARGO_BIN_EXE_share"), &["--job", "job"]),
];

/// Inputs that are no regular files. Windows has names that stand for devices
/// in every folder.
#[cfg(unix)]
const NO_FILES: [&str; 3] = ["folder.mp4", "missing.mp4", "pipe.mp4"];
#[cfg(windows)]
const NO_FILES: [&str; 5] = ["folder.mp4", "missing.mp4", "NUL", "CON", "COM1"];

/// A name that is not Unicode text.
#[cfg(unix)]
fn not_unicode() -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(b"\x93\xFA\x96\x7B.mp4".to_vec())
}
#[cfg(windows)]
fn not_unicode() -> OsString {
    use std::os::windows::ffi::OsStringExt;
    OsString::from_wide(&[0xD800, 0x002E, 0x006D, 0x0070, 0x0034])
}

/// A folder of its own for a test, which is deleted afterwards.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let folder = std::env::temp_dir().join(format!("omva-test-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        Folder(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Run each component with this input, and describe those that do not fail
/// with this code within 20 seconds.
fn without_code(folder: &Path, input: &OsStr, code: &str) -> Vec<String> {
    let mut failures = Vec::new();
    for (component, program, arguments) in COMPONENTS {
        let mut child = Command::new(program)
            .args((component == "share").then_some("plan"))
            .arg(input)
            .args(arguments)
            .current_dir(folder)
            .env_remove("OMVA_USAGE_LOG")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let started = Instant::now();
        let status = loop {
            match child.try_wait().unwrap() {
                None if started.elapsed() < Duration::from_secs(20) => std::thread::sleep(Duration::from_millis(5)),
                status => break status,
            }
        };
        let Some(status) = status else {
            child.kill().unwrap();
            child.wait().unwrap();
            failures.push(format!("{component} with {input:?} does not end"));
            continue;
        };
        let mut error = String::new();
        child.stderr.take().unwrap().read_to_string(&mut error).unwrap();
        let head = format!("}},\"omva\":{{\"component\":\"{component}\",\"version\":\"0.1.0\",\"output_version\":1}}}}\n");
        let is_stated = error.starts_with("{\"error\":{") && error.contains(code) && error.ends_with(&head) && error.lines().count() == 1;
        if status.code() != Some(1) || !is_stated {
            failures.push(format!("{component} with {input:?}: {status}, {error}"));
        }
    }
    failures
}

#[test]
fn only_a_regular_file_is_read() {
    let folder = Folder::new("no-files");
    std::fs::create_dir_all(folder.0.join("folder.mp4")).unwrap();
    #[cfg(unix)]
    assert!(Command::new("mkfifo").arg(folder.0.join("pipe.mp4")).status().unwrap().success());
    let failures: Vec<String> =
        NO_FILES.iter().flat_map(|input| without_code(&folder.0, input.as_ref(), "io_error")).collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn an_argument_that_is_not_text_is_refused() {
    let folder = Folder::new("not-unicode");
    let failures = without_code(&folder.0, &not_unicode(), "\"not_unicode\",\"category\":\"invalid_argument\"");
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Registry, §3.1: a program learns the form of a call from the error.
#[test]
fn wrong_arguments_are_an_error_like_any_other() {
    for (component, program, _) in COMPONENTS {
        for (arguments, reason) in [
            (&[][..], "there are no arguments".to_string()),
            (&["a.mp4", "--no-such-option=1"], format!("{component} has no option --no-such-option")),
            (&["a.mp4", "--format", "--no-such-option"], "the arguments do not have the form that the usage states".to_string()),
            (&["--format=json", "--no-such-option"], format!("{component} has no option --no-such-option")),
            (&["--format"], "the arguments do not have the form that the usage states".to_string()),
        ] {
            let run = Command::new(program).args(arguments).env_remove("OMVA_USAGE_LOG").output().unwrap();
            let error = String::from_utf8(run.stderr).unwrap();
            let front = format!("{{\"error\":{{\"code\":\"usage\",\"category\":\"usage\",\"message\":\"{reason}\",\"details\":{{\"usage\":\"{component} ");
            let head = format!("}}}},\"omva\":{{\"component\":\"{component}\",\"version\":\"0.1.0\",\"output_version\":1}}}}\n");
            assert!(error.starts_with(&front) && error.ends_with(&head), "{error}");
            assert_eq!((run.status.code(), run.stdout.len(), error.lines().count()), (Some(2), 0, 1), "{error}");
        }
    }
}

/// Registry, §2.5.
#[test]
fn a_report_says_who_wrote_it_and_what_was_verified() {
    let folder = Folder::new("heads");
    std::fs::write(folder.0.join("tone.wav"), tone()).unwrap();
    for (component, program, _) in COMPONENTS.iter().filter(|c| ["probe", "analyze", "loudness", "silence", "share"].contains(&c.0)) {
        for (notation, head, verified, check) in [
            ("json", format!("{{\n  \"omva\": {{ \"component\": \"{component}\", \"version\": \"0.1.0\", \"output_version\": 1 }},\n"), "\"verified\": true", "\"checks\": [\n"),
            ("xml", format!(" component=\"{component}\" version=\"0.1.0\" output_version=\"1\""), " verified=\"true\"", "<check "),
            ("csv", format!("omva,{component},0.1.0,1\n"), "\nverified,true\n", "\ncheck,"),
        ] {
            let job = ["--job", notation];
            let run = Command::new(program)
                .args((*component == "share").then_some("plan"))
                .args(["tone.wav", "--format", notation])
                .args(job.iter().filter(|_| *component == "share"))
                .current_dir(&folder.0)
                .env_remove("OMVA_USAGE_LOG")
                .output()
                .unwrap();
            let report = String::from_utf8(run.stdout).unwrap();
            let front = if notation == "xml" { report.split_once("?>\n").unwrap().1.split_once('>').unwrap().0 } else { &report };
            let has_head = if notation == "xml" { front.contains(&head) } else { front.starts_with(&head) };
            let states = if notation == "xml" { front.contains(verified) } else { report.contains(verified) };
            assert!(has_head && states && report.contains(check), "{component} {notation}: {report}{}", String::from_utf8_lossy(&run.stderr));
        }
    }
}

/// The file that `--output` names holds the same report.
#[test]
fn a_report_in_a_file_says_who_wrote_it() {
    let folder = Folder::new("heads-in-files");
    std::fs::write(folder.0.join("tone.wav"), tone()).unwrap();
    let program = COMPONENTS.iter().find(|c| c.0 == "analyze").unwrap().1;
    let run = |more: &[&str]| {
        let run = Command::new(program).arg("tone.wav").args(more).current_dir(&folder.0).env_remove("OMVA_USAGE_LOG").output().unwrap();
        String::from_utf8(run.stdout).unwrap()
    };
    let printed = run(&[]);
    assert_eq!(run(&["--output", "report.json"]), "");
    assert!(printed.starts_with("{\n  \"omva\": { \"component\": \"analyze\""), "{printed}");
    assert_eq!(std::fs::read_to_string(folder.0.join("report.json")).unwrap(), printed);
}

/// The end of the second box is calculated from a size near 2⁶⁴. If that wraps
/// around, it is the start of the first one, and a scan never ends.
#[test]
fn a_box_that_leads_back_does_not_keep_a_component_busy() {
    let folder = Folder::new("wrapping-box");
    let first = [&24u32.to_be_bytes()[..], b"free", &[0; 16]].concat();
    let second = [&1u32.to_be_bytes()[..], b"free", &(0u64.wrapping_sub(24)).to_be_bytes(), &[0; 16]].concat();
    let boxes = [first, second].concat();
    let ftyp = b"\0\0\0\x14ftypisom\0\0\x02\0mp41";
    let file = [&ftyp[..], &(8 + boxes.len() as u32).to_be_bytes(), b"moov", &boxes].concat();
    std::fs::write(folder.0.join("wrapping.mp4"), &file).unwrap();
    let failures = without_code(&folder.0, "wrapping.mp4".as_ref(), "\"category\":\"");
    assert!(failures.is_empty(), "{failures:#?}");
}

/// One second of a tone of 1 kHz.
fn tone() -> Vec<u8> {
    let sample = |i: u32| ((i as f64 / 48.0 * std::f64::consts::TAU).sin() * 8000.0) as i16;
    let samples: Vec<u8> = (0..48000).flat_map(|i| sample(i).to_le_bytes()).collect();
    let format = [&b"fmt \x10\0\0\0\x01\0\x01\0"[..], &48000u32.to_le_bytes(), &96000u32.to_le_bytes(), b"\x02\0\x10\0"];
    [b"RIFF\xA4\x77\x01\0WAVE", &format.concat()[..], b"data", &96000u32.to_le_bytes(), &samples].concat()
}

/// The names of the temporary files must not meet files that exist.
#[test]
fn a_file_next_to_the_output_stays() {
    for (component, options) in [("analyze", &["--output", "out"][..]), ("loudness", &["--output", "out", "--target", "-20"])] {
        let folder = Folder::new(&format!("neighbours-of-{component}"));
        std::fs::write(folder.0.join("tone.wav"), tone()).unwrap();
        std::fs::write(folder.0.join("out.part"), "mine").unwrap();
        let program = COMPONENTS.iter().find(|c| c.0 == component).unwrap().1;
        let run = Command::new(program).arg("tone.wav").args(options).current_dir(&folder.0).env_remove("OMVA_USAGE_LOG").output();
        let error = String::from_utf8(run.unwrap().stderr).unwrap();
        let mut names: Vec<_> = std::fs::read_dir(&folder.0).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["out", "out.part", "tone.wav"], "{component}: {error}");
        assert_eq!(std::fs::read(folder.0.join("out.part")).unwrap(), b"mine", "{component}");
    }
}

/// Nobody reads what the component prints.
#[test]
fn a_report_that_cannot_be_written_is_a_failure() {
    let folder = Folder::new("unread");
    let path = folder.0.join("tone.wav");
    std::fs::write(&path, tone()).unwrap();
    let probe = |output: Stdio| Command::new(COMPONENTS[0].1).arg(&path).env_remove("OMVA_USAGE_LOG").stdout(output).output();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let unread = probe(writer.into()).unwrap();
    let error = String::from_utf8(unread.stderr).unwrap();
    assert!(error.starts_with("{\"error\":{\"code\":\"write_failed\""), "{error}");
    assert_eq!(unread.status.code(), Some(1));
    assert_eq!(probe(Stdio::piped()).unwrap().status.code(), Some(0));
}
