//! Runs share as several agents would do it at the same time, each as a program of its
//! own. No other program is needed.

use omva::math::sin_pi;
use std::path::PathBuf;
use std::process::Command;

// Not every test program needs all of it.
#[allow(dead_code)]
#[path = "../src/test_files.rs"]
mod test_files;
use test_files::{aac, progressive, sound, video, Stated, TestTrack, NORMAL};

const RATE: usize = 8000;

/// A folder of its own for a test, which is deleted afterwards.
struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Place {
        let folder = std::env::temp_dir().join(format!("omva-share-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        Place(folder)
    }

    fn run(&self, arguments: &[&str]) -> Result<String, String> {
        let output = Command::new(env!("CARGO_BIN_EXE_share")).args(arguments).current_dir(&self.0).env_remove("OMVA_USAGE_LOG").output().unwrap();
        let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
        match output.status.code() {
            Some(0) => Ok(text(output.stdout).replace(": ", ":")),
            code => Err(format!("{code:?} {}", text(output.stderr))),
        }
    }

    fn succeed(&self, arguments: &[&str]) -> String {
        self.run(arguments).unwrap_or_else(|e| panic!("{arguments:?}: {e}"))
    }

    /// The request has to fail with this code and a message that contains `about`.
    fn fail(&self, arguments: &[&str], code: &str, about: &str) {
        let error = self.run(arguments).expect_err(&format!("{arguments:?}"));
        assert!(error.starts_with("Some(1) {\"error\":{") && error.lines().count() == 1, "{arguments:?}: {error}");
        assert!(error.contains(&format!("\"code\":\"{code}\"")) && error.contains(about), "{arguments:?}: {error}");
    }

    fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        std::fs::write(self.0.join(name), content).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap()
    }

    /// Tones of 1.5 s with pauses of 0.5 s in between.
    fn write_sound(&self, name: &str, seconds: usize) {
        let sample = |i: usize| if i % (2 * RATE) < 3 * RATE / 2 { (sin_pi(i as f64 * 880.0 / RATE as f64) * 9000.0) as i16 } else { 0 };
        let samples: Vec<u8> = (0..seconds * RATE).flat_map(|i| sample(i).to_le_bytes()).collect();
        self.write(name, [omva::wav::header(RATE as u32, 1, 16, (seconds * RATE) as u64), samples].concat());
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The value of a field in a report.
fn field<'a>(report: &'a str, name: &str) -> &'a str {
    let rest = report.split_once(&format!("\"{name}\":")).unwrap_or_else(|| panic!("no {name} in {report}")).1;
    match rest.strip_prefix('"') {
        Some(text) => text.split('"').next().unwrap(),
        None => rest.split([',', '\n', ' ']).next().unwrap(),
    }
}

/// Five agents work at the same time. One of them takes a section and is never heard of
/// again.
#[test]
fn agents_divide_a_job() {
    const AGENTS: usize = 5;
    let place = Place::new("agents");
    place.write_sound("talk.wav", 60);
    let plan = place.succeed(&["plan", "talk.wav", "--job", "job", "--seconds", "3", "--lease", "3", "--language", "jpn"]);
    assert!(plan.contains("\"verified\":true") && plan.contains("{ \"number\":20,"), "{plan}");
    let lost = place.succeed(&["take", "job", "--worker", "lost"]);
    assert_eq!([field(&lost, "claim"), field(&lost, "language")], ["1.1", "jpn"]);

    let work = |name: usize| {
        let name = format!("agent {name}");
        let mut mine = Vec::new();
        loop {
            let got = place.succeed(&["take", "job", "--worker", &name]);
            match field(&got, "state") {
                "taken" => {}
                "finished" => return mine,
                _ => {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    continue;
                }
            }
            let (claim, draft) = (field(&got, "claim"), field(&got, "write_subtitles_to"));
            let section = claim.split('.').next().unwrap();
            place.write(draft, format!("1\n00:00:00,100 --> 00:00:01,000\nsection {section}\n\n2\n00:00:01,000 --> 00:00:01,200\n二 {name}\n"));
            let done = place.succeed(&["done", "job", "--claim", claim, "--subtitles", draft]);
            if field(&done, "accepted") == "true" {
                mine.push(section.parse::<usize>().unwrap());
            }
        }
    };
    let shares: Vec<Vec<usize>> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..AGENTS).map(|name| scope.spawn(move || work(name))).collect();
        threads.into_iter().map(|thread| thread.join().unwrap()).collect()
    });
    let mut all = shares.concat();
    all.sort();
    // Each section has one result, also the one of the agent that is lost.
    assert_eq!(all, (1..=20).collect::<Vec<_>>());

    let merged = place.succeed(&["merge", "job", "--output", "all.srt"]);
    assert_eq!([field(&merged, "subtitles"), field(&merged, "verified")], ["40", "true"]);
    let text = place.read("all.srt");
    let sections: Vec<&str> = text.lines().filter(|line| line.starts_with("section")).collect();
    assert_eq!(sections, (1..=20).map(|n| format!("section {n}")).collect::<Vec<_>>());
    // Nothing of what the agents have written is left behind under another name.
    for folder in ["claims", "results", "sounds"] {
        let names = std::fs::read_dir(place.0.join("job").join(folder)).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned());
        assert_eq!(names.filter(|name| name.contains("part") || name.contains("now")).collect::<Vec<_>>(), Vec::<String>::new());
    }
}

#[test]
fn every_state_and_every_mistake_has_an_answer() {
    let place = Place::new("states");
    place.write_sound("talk.wav", 12);
    place.write("names.txt", "\u{FEFF}鈴木 (not 鈴気)\n");
    place.fail(&["plan", "talk.wav", "--job", "job", "--seconds", "0.5"], "invalid_range", "--seconds 0.5");
    place.fail(&["plan", "talk.wav", "--job", "job", "--track", "2"], "track_out_of_range", "--track 2");
    place.fail(&["plan", "names.txt", "--job", "job"], "unsupported_format", "");
    place.fail(&["take", "job"], "file_not_found", "no such folder: job");
    let plan = place.succeed(&["plan", "talk.wav", "--job", "job/", "--seconds", "4", "--notes", "names.txt"]);
    assert_eq!([field(&plan, "job"), field(&plan, "speedup_at_most")], ["job", "2.82"]);
    place.fail(&["plan", "talk.wav", "--job", "job"], "output_exists", "job");
    place.fail(&["take", "."], "invalid_job", "not the folder of a job");

    let first = place.succeed(&["take", "job", "--worker", "anna"]);
    assert_eq!(field(&first, "notes"), "鈴木 (not 鈴気)\\n");
    assert_eq!(field(&place.succeed(&["take", "job"]), "claim"), "2.1");
    assert_eq!(field(&place.succeed(&["take", "job"]), "claim"), "3.1");
    let nothing = place.succeed(&["take", "job"]);
    assert_eq!([field(&nothing, "state"), field(&nothing, "in_work")], ["nothing_free", "3"]);
    assert!((880..=900).contains(&field(&nothing, "free_in_seconds").parse::<u32>().unwrap()), "{nothing}");
    let second = place.succeed(&["take", "job", "--second"]);
    assert_eq!(field(&second, "second"), "true");

    // What cannot be a result, and why.
    place.write("late.srt", "1\n00:00:01,000 --> 00:00:02,000\nA\n\n2\n00:00:05,250 --> 00:00:06,000\nB\n");
    place.fail(&["done", "job", "--claim", "2.1", "--subtitles", "late.srt"], "range_out_of_bounds", "line 6 of the subtitle file: the subtitle begins at 5.250 s");
    // The first time that is not possible any more is the end of the section.
    let end = field(second.split_once("\"section\"").unwrap().1, "duration").parse::<f64>().unwrap();
    let milliseconds = (end * 1000.0).round() as u64;
    place.write("end.srt", format!("1\n00:00:0{},{:03} --> 00:00:09,000\nA\n", milliseconds / 1000, milliseconds % 1000));
    place.fail(&["done", "job", "--claim", field(&second, "claim"), "--subtitles", "end.srt"], "range_out_of_bounds", "line 2");
    place.write("empty.srt", "");
    place.fail(&["done", "job", "--claim", "2.1", "--subtitles", "empty.srt"], "invalid_subtitles", "--no-speech");
    place.fail(&["done", "job", "--claim", "2.7", "--no-speech"], "unknown_claim", "2.7");
    place.fail(&["done", "job", "--claim", "9.1", "--no-speech"], "unknown_claim", "9.1");
    place.fail(&["done", "job", "--claim", "second", "--no-speech"], "unknown_claim", "such as 3.1");
    place.fail(&["give-up", "job", "--claim", "2.1", "--reason", " "], "invalid_request", "--reason");
    place.fail(&["merge", "job", "--output", "all.srt"], "job_not_finished", "3 of 3 sections have no result: 1 (in_work), 2 (in_work), 3 (in_work)");
    place.fail(&["merge", "job", "--output", "all.txt"], "unsupported_output", ".srt or .vtt");

    // A text that SubRip cannot state, and an end behind the section.
    place.write("web.vtt", "WEBVTT\n\n00:01.000 --> 00:59.000\n&lt;i&gt;x&lt;/i&gt; &amp; <b>y</b>\n");
    let done = place.succeed(&["done", "job", "--claim", "3.1", "--subtitles", "web.vtt"]);
    assert_eq!([field(&done, "accepted"), field(&done, "shortened"), field(&done, "sections_left")], ["true", "1", "2"]);
    // The same again, and something else for the same section.
    assert_eq!(field(&place.succeed(&["done", "job", "--claim", "3.1", "--subtitles", "web.vtt"]), "accepted"), "true");
    let other = place.succeed(&["done", "job", "--claim", "3.1", "--no-speech"]);
    assert_eq!([field(&other, "accepted"), field(&other, "why_not")], ["false", "another result was there first"]);

    let state = |section: usize| {
        let status = place.succeed(&["status", "job"]);
        let row = status.lines().find(|line| line.contains(&format!("{{ \"number\":{section},"))).unwrap().to_string();
        (field(&row, "state").to_string(), field(&row, "last_reason").to_string())
    };
    place.succeed(&["give-up", "job", "--claim", "2.1", "--reason", "too \"loud\""]);
    assert_eq!(state(2), ("free".to_string(), "too \\".to_string()));
    assert_eq!(field(&place.succeed(&["take", "job"]), "claim"), "2.2");
    for number in 2..=3 {
        place.succeed(&["give-up", "job", "--claim", &format!("2.{number}"), "--reason", "no words"]);
        assert_eq!(field(&place.succeed(&["take", "job"]), "state"), if number == 2 { "taken" } else { "nothing_free" });
    }
    assert_eq!(state(2), ("set_aside".to_string(), "no words".to_string()));
    place.succeed(&["done", "job", "--claim", "1.1", "--no-speech"]);
    place.fail(&["merge", "job", "--output", "all.srt"], "job_not_finished", "1 of 3 sections have no result: 2 (set_aside)");
    place.fail(&["reopen", "job", "--section", "4", "--reason", "x"], "invalid_range", "(1..=3)");
    // Nobody can do anything until the section is reopened.
    for options in [&["take", "job"][..], &["take", "job", "--second"]] {
        let stopped = place.succeed(options);
        assert_eq!([field(&stopped, "state"), field(&stopped, "claim"), field(&stopped, "set_aside")], ["all_set_aside", "null", "1"]);
        assert!(stopped.contains("\"reopen\":\"share reopen job") && !stopped.contains("--second"), "{stopped}");
    }
    assert_eq!(field(&place.succeed(&["reopen", "job", "--section", "2", "--reason", "it is a song"]), "discarded_result"), "null");
    place.fail(&["reopen", "job", "--section", "2", "--reason", "x"], "invalid_request", "free");
    // The claims from before are void.
    assert_eq!(field(&place.succeed(&["done", "job", "--claim", "2.3", "--no-speech"]), "accepted"), "false");
    let again = place.succeed(&["take", "job"]);
    assert_eq!([field(&again, "claim"), field(&again, "reason_of_the_last_one")], ["2.4", "it is a song"]);
    assert_eq!(field(&place.succeed(&["done", "job", "--claim", "2.4", "--no-speech"]), "sections_left"), "0");
    assert_eq!(field(&place.succeed(&["take", "job"]), "state"), "finished");
    // A result is discarded only on demand.
    place.fail(&["reopen", "job", "--section", "2", "--reason", "x"], "invalid_request", "--discard-result");
    let reopened = place.succeed(&["reopen", "job", "--section", "2", "--reason", "x", "--discard-result"]);
    assert_eq!([field(&reopened, "discarded_result"), field(&reopened, "section_state")], ["job/results/2.3", "free"]);
    assert_eq!(field(&place.succeed(&["take", "job"]), "claim"), "2.5");
    assert_eq!(field(&place.succeed(&["done", "job", "--claim", "2.5", "--no-speech"]), "sections_left"), "0");

    place.fail(&["merge", "job", "--output", "all.srt"], "unsupported_output", "WebVTT can");
    assert!(!place.0.join("all.srt").exists());
    let merged = place.succeed(&["merge", "job", "--output", "all.vtt"]);
    assert_eq!([field(&merged, "subtitles"), field(&merged, "syntax")], ["1", "webvtt"]);
    let text = place.read("all.vtt");
    assert!(text.contains("--> 00:00:12.000\n&lt;i&gt;x&lt;/i&gt; &amp; <b>y</b>\n"), "{text}");
    place.fail(&["merge", "job", "--output", "all.vtt"], "output_exists", "all.vtt");
    place.succeed(&["merge", "job", "--output", "all.vtt", "--overwrite"]);

    // A result that was changed is not taken for one.
    let result = place.read("job/results/3.0");
    place.write("job/results/3.0", result.replace("x", "z"));
    place.fail(&["merge", "job", "--output", "all.vtt", "--overwrite"], "invalid_job", "results/3.0");
    assert_eq!(place.read("all.vtt"), text);
}

/// A movie whose sound begins late, with another tone in each channel.
#[test]
fn times_are_those_of_the_movie() {
    use omva::aac::encode::{Encoder, Request, Settings, PRIMING};
    const COUNT: usize = 48000 * 6;
    let place = Place::new("movie");
    let settings = Settings::new(Request { sample_rate: 48000, channels: 2, bit_rate: 128_000 }).unwrap();
    let tone = |hertz: f64| -> Vec<f32> { (0..COUNT).map(|i| if i % 96_000 < 80_000 { sin_pi(i as f64 * 2.0 * hertz / 48000.0) as f32 / 4.0 } else { 0.0 }).collect() };
    let tones = [tone(200.0), tone(3000.0)];
    let mut encoder = Encoder::new(&settings);
    let mut frames = encoder.push(&[&tones[0], &tones[1]]).unwrap();
    frames.extend(encoder.finish().unwrap());
    let units: Vec<Vec<u8>> = frames.into_iter().map(|frame| frame.data).collect();
    let track = TestTrack {
        entries: vec![aac(settings.config()[..2].try_into().unwrap(), 128_000)],
        samples: units.iter().map(|unit| Stated { size: unit.len() as u32, duration: 1024, shift: 0, sync: true }).collect(),
        // 0.75 s late.
        edits: vec![(36_000, -1, NORMAL), (COUNT as u32, PRIMING as i32, NORMAL)],
        units,
        ..sound(0)
    };
    place.write("movie.mp4", progressive(&[video(200), track]));
    let plan = place.succeed(&["plan", "movie.mp4", "--job", "job", "--seconds", "3", "--language", "jpn"]);
    assert_eq!([field(&plan, "start_time"), field(&plan, "channels")], ["0.750000", "2"]);
    for number in 1..=2 {
        // How often each channel changes its sign in the first second.
        let wav = std::fs::read(place.0.join(format!("job/sounds/{number}.wav"))).unwrap();
        let samples: Vec<i16> = wav[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        let changes = [0, 1].map(|channel| samples[channel..96_000].iter().step_by(2).zip(samples[channel + 2..].iter().step_by(2)).filter(|(a, b)| (**a < 0) != (**b < 0)).count());
        assert!((150..450).contains(&changes[0]) && (3500..6500).contains(&changes[1]), "{number}: {changes:?}");

        let got = place.succeed(&["take", "job"]);
        place.write("x.srt", format!("1\n00:00:00,200 --> 00:00:00,400\n{number}\n"));
        let done = place.succeed(&["done", "job", "--claim", field(&got, "claim"), "--subtitles", "x.srt"]);
        // Its times count from the beginning of the sound file, like those of the agent.
        assert_eq!([field(&done, "times_count_from"), field(&done, "start")], ["the beginning of the sound file", "0.400000"], "{done}");
    }
    let merged = place.succeed(&["merge", "job", "--output", "all.srt"]);
    assert!(merged.contains("\"add_to_the_movie\":\"convert movie.mp4 --subtitles all.srt --language jpn --output <path>\""), "{merged}");
    let start = |line: &str| line.split(" --> ").next().unwrap().to_string();
    let times: Vec<String> = place.read("all.srt").lines().filter(|line| line.contains("-->")).map(start).collect();
    // The second section begins within a pause.
    assert_eq!(times[0], "00:00:00,950");
    let second = field(plan.split_once("\"number\":2").unwrap().1, "start").parse::<f64>().unwrap();
    assert_eq!(times[1], format!("00:00:0{:.3}", second + 0.2).replace('.', ","));
    let place_in_tone = (second - 0.75) % 2.0;
    assert!(place_in_tone > 80.0 / 48.0 && place_in_tone < 2.0, "{second}");
}

/// Files as other programs write them.
#[test]
fn files_of_other_programs_are_read() {
    let place = Place::new("files");
    place.write_sound("talk.wav", 4);
    let utf_16 = |text: &str| -> Vec<u8> { [0xFEFF].into_iter().chain(text.encode_utf16()).flat_map(u16::to_le_bytes).collect() };
    // 98 kB, but 147 kB in UTF-8.
    place.write("long.txt", utf_16(&"字".repeat(49_000)));
    place.fail(&["plan", "talk.wav", "--job", "job", "--notes", "long.txt"], "invalid_request", "long.txt has more than 100000 bytes in UTF-8");
    assert!(!place.0.join("job").exists());
    place.write("notes.txt", utf_16(&"字".repeat(33_000)));
    place.succeed(&["plan", "talk.wav", "--job", "job", "--notes", "notes.txt"]);
    assert_eq!(field(&place.succeed(&["take", "job"]), "notes").chars().count(), 33_000);
    // A tab, a cue without a duration, and one without a text.
    let cues = "1\n00:00:00,000 --> 00:00:01,000\n\tHello\n\n2\n00:00:01,000 --> 00:00:01,000\nGone\n\n3\n00:00:02,000 --> 00:00:03,000\n\n";
    place.write("tab.srt", cues);
    let done = place.succeed(&["done", "job", "--claim", "1.1", "--subtitles", "tab.srt"]);
    assert_eq!([field(&done, "subtitles"), field(&done, "left_out")], ["1", "2"]);
    place.succeed(&["merge", "job", "--output", "all.vtt"]);
    assert!(place.read("all.vtt").ends_with("\n\tHello\n\n"), "{}", place.read("all.vtt"));

    // Damaged notes take nobody's time: the section stays free.
    place.succeed(&["plan", "talk.wav", "--job", "other", "--notes", "notes.txt"]);
    place.write("other/notes.txt", "x");
    place.fail(&["take", "other"], "invalid_job", "notes.txt");
    assert_eq!(field(&place.succeed(&["status", "other"]), "free"), "1");
}

/// Where there is sound but no subtitle, and what lies on both sides of a joint without a
/// pause.
#[test]
fn what_may_be_missing_is_stated() {
    let place = Place::new("missing");
    let sample = |i: usize| (sin_pi(i as f64 * 600.0 / RATE as f64) * 9000.0) as i16;
    // 20 s of sound without any pause, then 4 s of silence.
    let samples: Vec<u8> = (0..24 * RATE).flat_map(|i| if i < 20 * RATE { sample(i) } else { 0 }.to_le_bytes()).collect();
    place.write("tone.wav", [omva::wav::header(RATE as u32, 1, 16, 24 * RATE as u64), samples].concat());
    place.succeed(&["plan", "tone.wav", "--job", "a job", "--seconds", "12"]);
    for (lines, missing) in [("00:00:00,000 --> 00:00:04,000", 1), ("00:00:00,800 --> 00:00:12,000", 0)] {
        let got = place.succeed(&["take", "a job"]);
        assert!(field(&got, "done").starts_with(if cfg!(windows) { "share done \\" } else { "share done 'a job' --claim " }), "{got}");
        place.write("x.srt", format!("1\n{lines}\ntext {missing}\n"));
        let done = place.succeed(&["done", "a job", "--claim", field(&got, "claim"), "--subtitles", "x.srt"]);
        assert_eq!(done.matches("{ \"start\":").count(), missing, "{done}");
    }
    let merged = place.succeed(&["merge", "a job", "--output", "all.vtt"]);
    assert_eq!([field(&merged, "text_before"), field(&merged, "text_behind")], ["text 1", "text 0"]);
    // From the end of the first subtitle on, over the joint.
    let missing = merged.split_once("\"sound_without_subtitles\"").unwrap().1;
    assert_eq!(field(missing, "start"), "4.000000");
    assert!(field(missing, "end").parse::<f64>().unwrap() > 12.0, "{missing}");
    // An agent gets the times of its own sound.
    assert_eq!(field(&merged, "next"), "{}");

    let xml = place.succeed(&["status", "a job", "--format", "xml"]);
    assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<share component=\"share\" version=\"") && xml.contains(" job=\"a job\"") && xml.ends_with("</share>\n"), "{xml}");
    let csv = place.succeed(&["status", "a job", "--format", "csv"]);
    assert_eq!(csv.lines().filter(|line| line.starts_with("section,")).count(), 2, "{csv}");
}
