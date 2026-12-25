use super::*;
use crate::test_files::Random;

fn cue(start: u64, end: u64, text: &str, styles: &[Style], line: usize) -> Cue {
    Cue { start, end, text: text.to_string(), styles: styles.to_vec(), line }
}

/// The code and the message of the error.
fn error(text: &[u8]) -> (String, String) {
    let e = parse(text).err().expect("an error");
    (e.code, e.message)
}

#[test]
fn a_subrip_file_is_read() {
    let file = "\u{FEFF}1\r\n00:00:01,000 --> 00:00:02,500\r\nfirst line\r\nsecond <i>line</i>\r\n\r\n\
                \r\n00:00:00.250 --> 100:00:00,001 X1:10 X2:20\r\n{\\an8}<font color=\"#ffff00\">5 < 6</font> > <b>4</B>\n\n\
                3\n00:00:03,000 --> 00:00:04,000\n\n4\n00:00:03,000 --> 00:00:03,000\nnever";
    let found = parse(file.as_bytes()).unwrap();
    assert_eq!(found.syntax, "subrip");
    assert_eq!(found.cues, [
        cue(250, 360_000_001, "5 < 6 > 4", &[(8..9, BOLD)], 7),
        cue(1000, 2500, "first line\nsecond line", &[(18..22, ITALIC)], 2),
    ]);
    assert_eq!((found.left_out, found.markup_removed), (2, 4));
}

#[test]
fn a_webvtt_file_is_read() {
    let file = "WEBVTT - a title\nKind: captions\n\nNOTE not shown\n00:01.000 -> 00:02.000 is text here\n\n\
                STYLE\n::cue { color: red }\n\nNOTES\n00:01.000 --> 00:02.000 line:0 align:start\n\
                <v Someone>a &lt;b&gt; &amp;amp; <u.big>c</u></v>\n\n\
                01:00:00.000 --> 01:00:00.001\n<b><i>x</i> y</b> <00:59:59.000>z";
    let found = parse(file.as_bytes()).unwrap();
    assert_eq!(found.syntax, "webvtt");
    assert_eq!(found.cues, [
        cue(1000, 2000, "a <b> &amp; c", &[(12..13, UNDERLINED)], 11),
        cue(3_600_000, 3_600_001, "x y z", &[(0..1, BOLD | ITALIC), (1..3, BOLD)], 14),
    ]);
    // The settings, `<v>`, `</v>`, the class and the time.
    assert_eq!((found.left_out, found.markup_removed), (0, 5));
}

#[test]
fn what_is_not_understood_is_an_error_with_its_line() {
    let one = "1\n00:00:01,000 --> 00:00:02,000\ntext\n\n";
    for (more, line) in [
        ("behind an empty line", 5),
        ("2\ntext without times", 6),
        ("2", 5),
        ("00:00:03,000 -> 00:00:04,000\ntext", 5),
        ("00:00:03,00 --> 00:00:04,00\ntext", 5),
        ("00:60:03,000 --> 00:60:04,000\ntext", 5),
        ("00:03,000 --> 00:04,000\ntext", 5),
        ("00:00:04,000 --> 00:00:03,000\ntext", 5),
        ("+0:00:03,000 --> 00:00:04,000\ntext", 5),
    ] {
        let (code, message) = error((one.to_string() + more).as_bytes());
        assert_eq!(code, "invalid_subtitles");
        assert!(message.starts_with(&format!("line {line} ")), "{more:?}: {message}");
    }
    for nothing in ["", "\n\n", "WEBVTT", "WEBVTT\n\n00:01.000 --> 00:02.000\n<c></c>"] {
        assert_eq!(error(nothing.as_bytes()).0, "invalid_subtitles", "{nothing:?}");
    }
    // Only WebVTT has times without hours, and only with a point.
    assert!(error(b"WEBVTT\n\n00:01,000 --> 00:02,000\ntext").1.starts_with("line 3 "));
}

/// Two cues without an empty line in between are two cues.
#[test]
fn a_missing_empty_line_hides_no_cue() {
    let both = |line| vec![cue(1000, 2000, "one", &[], 2), cue(3000, 4000, "5:00 --> later\ntwo", &[], line)];
    let numbered = "1\n00:00:01,000 --> 00:00:02,000\none\n2\n00:00:03,000 --> 00:00:04,000\n5:00 --> later\ntwo\n";
    assert_eq!(parse(numbered.as_bytes()).unwrap().cues, both(5));
    assert_eq!(parse(numbered.replace("2\n00:00:03", "00:00:03").as_bytes()).unwrap().cues, both(4));
    let error_in = |text: String| error(text.as_bytes()).1;
    assert!(error_in(numbered.replace("00:00:03", "00:00:O3")).starts_with("line 5 "));

    let web = "WEBVTT\n00:01.000 --> 00:02.000\none\n2\n00:03.000 --> 00:04.000\ntwo";
    assert_eq!(parse(web.as_bytes()).unwrap().cues, [cue(1000, 2000, "one", &[], 2), cue(3000, 4000, "two", &[], 5)]);
    assert!(error_in(web.replace("two", "5 --> 6")).starts_with("line 6 "));
    // Is this one to be seen? Browsers say yes.
    assert!(error_in(web.replace("WEBVTT\n", "WEBVTT\n\nNOTE\n")).starts_with("line 4 "));
}

#[test]
fn characters_can_have_names_and_numbers() {
    let web = |text: &str| format!("WEBVTT\n\n00:01.000 --> 00:02.000\n{text}");
    let file = web("&quot;R&amp;D&quot; &#39;&#x5B57;&#X1f600;&apos;&hellip;\n&lt;&nbsp;&; &a;&12;R&D & b;&lrm;");
    let found = parse(file.as_bytes()).unwrap();
    assert_eq!(found.cues[0].text, "\"R&D\" '字\u{1F600}'…\n<\u{A0}&; &a;&12;R&D & b;\u{200E}");
    for unknown in ["&l;x&nbs;", "&#0;", "&#x110000;", "&#xD800;", "&#10;", "&#99999999999;", "&unknown;"] {
        let (code, message) = error(web(&format!("one\n{unknown}")).as_bytes());
        assert_eq!(code, "unsupported_format");
        assert!(message.starts_with("line 5 "), "{message}");
    }
}

#[test]
fn only_encodings_that_are_certain_are_read() {
    let text = "1\n00:00:01,000 --> 00:00:02,000\n字幕 \u{1F600}\n";
    let expected = [cue(1000, 2000, "字幕 \u{1F600}", &[], 2)];
    let wide = |bytes: fn(u16) -> [u8; 2]| [0xFEFF].into_iter().chain(text.encode_utf16()).flat_map(bytes).collect::<Vec<u8>>();
    for bytes in [text.as_bytes().to_vec(), wide(u16::to_le_bytes), wide(u16::to_be_bytes)] {
        assert_eq!(parse(&bytes).unwrap().cues, expected);
    }
    // The same text in Shift_JIS, and half a character in UTF-16.
    let sjis = [&b"1\n00:00:01,000 --> 00:00:02,000\n"[..], &[0x8E, 0x9A, 0x96, 0x8B]].concat();
    assert_eq!(error(&sjis).0, "unsupported_text_encoding");
    assert_eq!(error(&[&wide(u16::to_le_bytes)[..], &[0]].concat()).0, "unsupported_text_encoding");
}

/// Cues that overlap in all ways.
fn random_cues(random: &mut Random) -> Vec<Cue> {
    let mut cues: Vec<Cue> = (0..1 + random.below(8))
        .map(|number| {
            let start = random.below(40);
            let text: String = (0..1 + random.below(6)).map(|_| random.one_of(&['a', '<', '&', 'é', '字', '\u{1F600}', ' '])).collect();
            let text = format!("{number}{text}.");
            let count = text.chars().count();
            let at = random.below(count as u64) as usize;
            let styles = match random.below(3) {
                0 => Vec::new(),
                1 => vec![(0..at + 1, BOLD | UNDERLINED)],
                _ => vec![(at..count, ITALIC)],
            };
            cue(start, start + 1 + random.below(20), &text, &styles, 0)
        })
        .collect();
    cues.sort_by_key(|cue| cue.start);
    cues
}

#[test]
fn a_written_file_is_read_back() {
    let mut random = Random(1);
    for round in 0..300 {
        let is_web = round % 2 == 0;
        let cues = random_cues(&mut random);
        let mut file = if is_web { "WEBVTT\n\n".to_string() } else { String::new() };
        for cue in &cues {
            let time = |t: u64| format!("00:00:{:02}{}{:03}", t / 1000, if is_web { '.' } else { ',' }, t % 1000);
            file += &format!("{} --> {}\n", time(cue.start), time(cue.end));
            let names = [(BOLD, "b"), (ITALIC, "i"), (UNDERLINED, "u")];
            for (at, c) in cue.text.chars().enumerate() {
                let face = |at: usize| cue.styles.iter().find(|style| style.0.contains(&at)).map_or(0, |style| style.1);
                let before = at.checked_sub(1).map_or(0, face);
                for (style, name) in names {
                    match (before & style != 0, face(at) & style != 0) {
                        (true, false) => file += &format!("</{name}>"),
                        (false, true) => file += &format!("<{name}>"),
                        _ => {}
                    }
                }
                match c {
                    '<' if is_web => file += "&lt;",
                    '&' if is_web => file += "&amp;",
                    c => file.push(c),
                }
            }
            file += "\n\n";
        }
        let found = parse(file.as_bytes()).unwrap_or_else(|e| panic!("{file}: {}", e.message));
        let without_line = found.cues.into_iter().map(|cue| Cue { line: 0, ..cue }).collect::<Vec<_>>();
        assert_eq!(without_line, cues, "{file}");
        assert_eq!((found.left_out, found.markup_removed), (0, 0));
    }
}

#[test]
fn what_is_written_is_read_back() {
    let mut random = Random(2);
    let characters = ['a', '<', '>', '&', ';', '-', ' ', '\t', '\u{A0}', '\n', '字', '\u{1F600}', 'b', '/', 'i'];
    let mut refused = 0;
    for round in 0..4000 {
        let mut start = random.below(2) * 359_999_000;
        let cues: Vec<Cue> = (0..1 + random.below(3))
            .map(|_| {
                let inner: String = (0..random.below(9)).map(|_| random.one_of(&characters)).collect();
                let lines: Vec<String> = format!("{inner}.").split('\n').filter(|line| line.contains(|c: char| !c.is_whitespace() || c == ' ' || c == '\u{A0}')).map(str::to_string).collect();
                let text = lines.join("\n");
                let count = text.chars().count();
                let (a, b) = (random.below(count as u64) as usize, random.below(count as u64) as usize);
                let faces = [BOLD, ITALIC | UNDERLINED, BOLD | ITALIC, UNDERLINED];
                // Styles that touch each other, and others with something in between.
                let (one, two) = (random.one_of(&faces[..2]), random.one_of(&faces[2..]));
                let styles = vec![(a.min(b)..a.max(b), one), (a.max(b)..count, two)];
                start += random.below(5000);
                cue(start, start + 1 + random.below(5000), &text, &styles[random.below(3) as usize..], 0)
            })
            .map(|cue| Cue { styles: cue.styles.into_iter().filter(|style| !style.0.is_empty()).collect(), ..cue })
            .collect();
        let read = |syntax| {
            let file = write(&cues, syntax);
            let found = parse(file.as_bytes()).map(|found| (found.syntax, found.cues.into_iter().map(|cue| Cue { line: 0, ..cue }).collect::<Vec<_>>()));
            (file, found)
        };
        let (file, found) = read("webvtt");
        assert_eq!(found.unwrap_or_else(|e| panic!("{file}: {}", e.message)), ("webvtt", cues.clone()), "{round}: {file}");
        // SubRip has no way to state a text that looks like a tag, or an empty line.
        let (file, found) = read("subrip");
        if found.is_ok_and(|found| found == ("subrip", cues.clone())) {
            continue;
        }
        refused += 1;
        let looks_empty = |text: &str| text.split('\n').any(|line| line.trim().is_empty());
        assert!(cues.iter().any(|cue| cue.text.contains('<') && cue.text.contains('>') || looks_empty(&cue.text)), "{file}");
    }
    assert!((20..400).contains(&refused), "{refused}");
}

#[test]
fn every_moment_shows_the_cues_of_that_moment() {
    let mut random = Random(2);
    for _ in 0..500 {
        let cues = random_cues(&mut random);
        let last = cues.iter().map(|cue| cue.start).max().unwrap();
        let end = last + 1 + random.below(30);
        let changes: Vec<_> = Changes::new(&cues, end).collect();
        assert!(changes.windows(2).all(|pair| pair[0].0.end == pair[1].0.start && !pair[0].0.is_empty()));
        assert_eq!(changes[0].0.start, 0);
        // The last cue ends when it should, even if a player shows the last sample
        // to the end of the movie.
        assert_eq!(changes.last().unwrap().0.end, end);
        for (range, shown) in &changes {
            for time in range.clone() {
                let now: Vec<&Cue> = cues.iter().filter(|cue| (cue.start..cue.end).contains(&time)).collect();
                let text = now.iter().map(|cue| cue.text.as_str()).collect::<Vec<_>>().join("\n");
                assert_eq!(shown.text, text);
                // Each character has the style that it has in its cue.
                let mut faces = Vec::new();
                for (number, cue) in now.iter().enumerate() {
                    faces.extend((number > 0).then_some(0));
                    let face = |at: usize| cue.styles.iter().find(|style| style.0.contains(&at)).map_or(0, |style| style.1);
                    faces.extend((0..cue.text.chars().count()).map(face));
                }
                for (at, face) in faces.into_iter().enumerate() {
                    assert_eq!(shown.styles.iter().find(|style| style.0.contains(&at)).map_or(0, |style| style.1), face);
                }
            }
        }
    }
}

#[test]
fn a_sample_is_read_back() {
    let look = Look { width: 640, height: 54, font_size: 18 };
    let mut random = Random(3);
    for _ in 0..200 {
        for (_, shown) in Changes::new(&random_cues(&mut random), 60) {
            let sample = look.sample(&shown).unwrap();
            assert_eq!(read_sample(&sample).as_ref(), Some(&shown));
            if !shown.styles.is_empty() {
                assert!((2..sample.len()).all(|end| end == 2 + shown.text.len() || read_sample(&sample[..end]).is_none()));
            }
        }
    }
    assert_eq!(look.sample(&Shown::default()).unwrap(), [0, 0]);
    let longest = Shown { text: "a".repeat(65535), styles: vec![(0..65535, BOLD)] };
    assert_eq!(read_sample(&look.sample(&longest).unwrap()).as_ref(), Some(&longest));
    assert!(look.sample(&Shown { text: "a".repeat(65536), styles: Vec::new() }).is_err());

    // The fields as Apple's description of subtitle media states them.
    let entry = look.entry();
    assert_eq!(entry.len() as u32, u32::from_be_bytes(*entry.first_chunk().unwrap()));
    let fields: [&[u8]; 6] = [&[1, 0xFF], &[0; 4], &[0, 0, 0, 0, 0, 54, 2, 128], &[0; 4], &[0, 1], &[0, 18, 255, 255, 255, 255]];
    assert_eq!(entry[20..46], fields.concat());
    assert_eq!(entry[46..], *b"\0\0\0\x17ftab\0\x01\0\x01\x0ASans-Serif");
}

/// Whatever a file contains, it is read or refused with a reason, and what is
/// read can be written and read back.
#[test]
fn damaged_files_are_read_or_refused() {
    let subrip = "1\n00:00:01,000 --> 00:00:02,500 X1:0\n<b>a</b> <i>字😀</i>\n{\\an8}< 5\n\n2\n0:00:02.000 --> 0:01:00,000\nb &amp; <u>c\n";
    let web = "\u{FEFF}WEBVTT x\n\nNOTE n\n\nid\n00:01.000 --> 00:02.500 line:0\n<v A>a</v> <b.c>字&lt;</b> &amp;\n\n01:00:00.000 --> 01:00:01.000\n<00:01.000>b\n";
    let utf16 = |text: &str| [0xFFu8, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect::<Vec<u8>>();
    let seeds = [subrip.as_bytes().to_vec(), web.as_bytes().to_vec(), utf16(subrip), utf16(web)];
    let parts: [&[u8]; 14] = [b"\n", b"\r\n", b"<", b">", b"-->", b"&", b";", b"{", b"}", b"\n\n", b"99999999999999999999", b"\0", b"\xFF", b":"];
    let look = Look { width: 320, height: 27, font_size: 9 };
    let mut random = Random(11);
    let (mut good, mut bad) = (0, 0);
    for round in 0..8000 {
        let mut file = seeds[round % 4].clone();
        for _ in 0..1 + random.below(4) {
            let at = random.below(file.len() as u64 + 1) as usize;
            let end = (at + random.below(6) as usize).min(file.len());
            let part = parts[random.below(14) as usize];
            file.splice(at..end, part.iter().copied());
        }
        let read = match parse(&file) {
            Ok(read) => (read, good += 1).0,
            Err(error) => {
                let known = ["invalid_subtitles", "unsupported_text_encoding", "unsupported_format"];
                assert!(known.contains(&&*error.code), "{}", error.code);
                bad += 1;
                continue;
            }
        };
        let end = read.cues.iter().map(|cue| cue.end).max().unwrap();
        let mut at = 0;
        for (time, shown) in Changes::new(&read.cues, end) {
            assert!(time.start == at && time.end > at);
            at = time.end;
            if let Ok(sample) = look.sample(&shown) {
                assert_eq!(read_sample(&sample), Some(shown));
            }
        }
        assert_eq!(at, end);
    }
    assert!(good > 500 && bad > 500, "{good} read, {bad} refused");
}
