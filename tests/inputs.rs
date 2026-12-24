//! What every component does with inputs that are no regular files. A pipe to
//! which nobody writes, or a console, must not keep it waiting.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const COMPONENTS: [(&str, &str, &[&str]); 11] = [
    ("probe", env!("CARGO_BIN_EXE_probe"), &[]),
    ("analyze", env!("CARGO_BIN_EXE_analyze"), &[]),
    ("loudness", env!("CARGO_BIN_EXE_loudness"), &[]),
    ("silence", env!("CARGO_BIN_EXE_silence"), &[]),
    ("black", env!("CARGO_BIN_EXE_black"), &[]),
    ("frame", env!("CARGO_BIN_EXE_frame"), &["--output", "out.png"]),
    ("decode", env!("CARGO_BIN_EXE_decode"), &["--output", "out.wav"]),
    ("remux", env!("CARGO_BIN_EXE_remux"), &["--output", "out.mp4"]),
    ("cut", env!("CARGO_BIN_EXE_cut"), &["--start", "0", "--output", "out.mp4"]),
    ("extract", env!("CARGO_BIN_EXE_extract"), &["--output", "out.m4a"]),
    ("join", env!("CARGO_BIN_EXE_join"), &["other.mp4", "--output", "out.mp4"]),
];

/// Inputs that are no regular files. Windows has names that stand for devices
/// in every folder.
#[cfg(unix)]
const INPUTS: [&str; 3] = ["folder.mp4", "missing.mp4", "pipe.mp4"];
#[cfg(windows)]
const INPUTS: [&str; 5] = ["folder.mp4", "missing.mp4", "NUL", "CON", "COM1"];

#[test]
fn only_a_regular_file_is_read() {
    let folder = std::env::temp_dir().join(format!("omva-test-inputs-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("folder.mp4")).unwrap();
    #[cfg(unix)]
    assert!(Command::new("mkfifo").arg(folder.join("pipe.mp4")).status().unwrap().success());

    let mut failures = Vec::new();
    for (component, program, arguments) in COMPONENTS {
        for input in INPUTS {
            let mut child = Command::new(program)
                .arg(input)
                .args(arguments)
                .current_dir(&folder)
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
                failures.push(format!("{component} waits for {input}"));
                continue;
            };
            let mut error = String::new();
            child.stderr.take().unwrap().read_to_string(&mut error).unwrap();
            if status.code() != Some(1) || !error.contains("io_error") {
                failures.push(format!("{component} with {input}: {status}, {error}"));
            }
        }
    }
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(failures.is_empty(), "{failures:#?}");
}
