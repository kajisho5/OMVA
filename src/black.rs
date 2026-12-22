// black: black frame detection for H.264 video tracks in MP4/MOV.
// Contract: docs/black-spec.md. Section numbers in comments refer to it.

use omva::measure::black::{detect, parse_dec, Params, Report};
use omva::{PErr, R};

#[path = "usage.rs"] mod usage;

fn io_err(code: &str, msg: &str) -> PErr {
    PErr::new("io_error", code, msg)
}

fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn err_json(e: &PErr) -> String {
    format!(
        "{{\"error\":{{\"code\":\"{}\",\"category\":\"{}\",\"message\":\"{}\"}}}}",
        json_escape(&e.code), json_escape(&e.category), json_escape(&e.message)
    )
}

const USAGE: &str = "Usage: black [--format json|xml|csv] [--track <n>] [--pixel-threshold <p>] [--picture-ratio <r>] [--min-duration <seconds>] <input>";

const FLAGS: &[&str] = &["--format", "--track", "--pixel-threshold", "--picture-ratio", "--min-duration"];

// ---------- arguments (§2) ----------

struct Args {
    format: String,
    params: Params,
    input: String,
}

/// Argument syntax (§2.2). Err(()) is a usage error.
fn parse_args(args: &[String]) -> Result<Args, ()> {
    let mut format = "json".to_string();
    let mut params = Params::default();
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.starts_with("--") {
            let (name, inline_val) = match a.find('=') {
                Some(p) => (&a[..p], Some(a[p + 1..].to_string())),
                None => (a.as_str(), None),
            };
            if !FLAGS.contains(&name) { return Err(()); }
            let value = match inline_val {
                Some(v) => v,
                None => {
                    if i + 1 >= args.len() { return Err(()); }
                    i += 1;
                    args[i].clone()
                }
            };
            match name {
                "--format" => {
                    if value != "json" && value != "xml" && value != "csv" { return Err(()); }
                    format = value;
                }
                "--track" => {
                    if value.is_empty() || !value.bytes().all(|c| c.is_ascii_digit()) { return Err(()); }
                    let v: u64 = value.parse().map_err(|_| ())?;
                    if v == 0 { return Err(()); }
                    params.track = v;
                }
                "--pixel-threshold" => params.pixel = parse_dec(&value).ok_or(())?,
                "--picture-ratio" => params.ratio = parse_dec(&value).ok_or(())?,
                "--min-duration" => params.min_dur = parse_dec(&value).ok_or(())?,
                _ => return Err(()),
            }
            i += 1;
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(());
        } else {
            positional.push(a.clone());
            i += 1;
        }
    }
    if positional.len() != 1 { return Err(()); }
    Ok(Args { format, params, input: positional[0].clone() })
}

// ---------- report (§6) ----------

fn to_json(path: &str, r: &Report) -> String {
    let mut s = String::new();
    s.push_str("{\n");
    s.push_str(&format!(
        "  \"input\": {{ \"path\": \"{}\", \"track_index\": {}, \"codec_name\": \"h264\", \"backend_id\": \"{}\", \"width\": {}, \"height\": {}, \"range\": \"{}\", \"timescale\": {}, \"frames\": {}, \"duration\": {} }},\n",
        json_escape(path), r.track_index, json_escape(&r.backend_id), r.width, r.height,
        r.range(), r.timescale, r.frames, r.secs(r.span())
    ));
    s.push_str(&format!(
        "  \"parameters\": {{ \"pixel_threshold\": {}, \"luma_threshold\": {}, \"picture_ratio\": {}, \"min_black_pixels\": {}, \"min_duration\": {} }},\n",
        r.params.pixel.canonical(), r.luma_threshold, r.params.ratio.canonical(), r.min_black_pixels, r.params.min_dur.canonical()
    ));
    if r.segments.is_empty() {
        s.push_str("  \"segments\": [],\n");
    } else {
        s.push_str("  \"segments\": [\n");
        for (i, seg) in r.segments.iter().enumerate() {
            let v = r.segment_values(seg);
            s.push_str(&format!(
                "    {{ \"start_frame\": {}, \"end_frame\": {}, \"frames\": {}, \"start_pts\": {}, \"end_pts\": {}, \"start\": {}, \"end\": {}, \"duration\": {}, \"min_black_ratio\": {} }}{}\n",
                v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8],
                if i + 1 < r.segments.len() { "," } else { "" }
            ));
        }
        s.push_str("  ],\n");
    }
    s.push_str(&format!(
        "  \"summary\": {{ \"segment_count\": {}, \"black_frames\": {}, \"total_black_duration\": {}, \"black_ratio\": {} }},\n",
        r.segments.len(), r.black_frames(), r.secs(r.black_ticks()), r.black_ratio()
    ));
    s.push_str("  \"verified\": true,\n");
    s.push_str("  \"checks\": [\n");
    for (i, c) in r.checks.iter().enumerate() {
        s.push_str(&format!(
            "    {{ \"name\": \"{}\", \"expected\": \"{}\", \"actual\": \"{}\", \"ok\": {} }}{}\n",
            json_escape(c.name), json_escape(&c.expected), json_escape(&c.actual), c.ok,
            if i + 1 < r.checks.len() { "," } else { "" }
        ));
    }
    s.push_str("  ]\n");
    s.push('}');
    s
}

fn to_xml(path: &str, r: &Report) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<black verified=\"true\">\n");
    s.push_str(&format!(
        "  <input path=\"{}\" track_index=\"{}\" codec_name=\"h264\" backend_id=\"{}\" width=\"{}\" height=\"{}\" range=\"{}\" timescale=\"{}\" frames=\"{}\" duration=\"{}\"/>\n",
        xml_escape(path), r.track_index, xml_escape(&r.backend_id), r.width, r.height,
        r.range(), r.timescale, r.frames, r.secs(r.span())
    ));
    s.push_str(&format!(
        "  <parameters pixel_threshold=\"{}\" luma_threshold=\"{}\" picture_ratio=\"{}\" min_black_pixels=\"{}\" min_duration=\"{}\"/>\n",
        r.params.pixel.canonical(), r.luma_threshold, r.params.ratio.canonical(), r.min_black_pixels, r.params.min_dur.canonical()
    ));
    if r.segments.is_empty() {
        s.push_str("  <segments/>\n");
    } else {
        s.push_str("  <segments>\n");
        for seg in &r.segments {
            let v = r.segment_values(seg);
            s.push_str(&format!(
                "    <segment start_frame=\"{}\" end_frame=\"{}\" frames=\"{}\" start_pts=\"{}\" end_pts=\"{}\" start=\"{}\" end=\"{}\" duration=\"{}\" min_black_ratio=\"{}\"/>\n",
                v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8]
            ));
        }
        s.push_str("  </segments>\n");
    }
    s.push_str(&format!(
        "  <summary segment_count=\"{}\" black_frames=\"{}\" total_black_duration=\"{}\" black_ratio=\"{}\"/>\n",
        r.segments.len(), r.black_frames(), r.secs(r.black_ticks()), r.black_ratio()
    ));
    s.push_str("  <checks>\n");
    for c in &r.checks {
        s.push_str(&format!(
            "    <check name=\"{}\" expected=\"{}\" actual=\"{}\" ok=\"{}\"/>\n",
            xml_escape(c.name), xml_escape(&c.expected), xml_escape(&c.actual), c.ok
        ));
    }
    s.push_str("  </checks>\n");
    s.push_str("</black>");
    s
}

fn to_csv(path: &str, r: &Report) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "input,{},{},h264,{},{},{},{},{},{},{}",
        csv_escape(path), r.track_index, csv_escape(&r.backend_id), r.width, r.height,
        r.range(), r.timescale, r.frames, r.secs(r.span())
    ));
    lines.push(format!(
        "parameters,{},{},{},{},{}",
        r.params.pixel.canonical(), r.luma_threshold, r.params.ratio.canonical(), r.min_black_pixels, r.params.min_dur.canonical()
    ));
    for seg in &r.segments {
        lines.push(format!("segment,{}", r.segment_values(seg).join(",")));
    }
    lines.push(format!(
        "summary,{},{},{},{}",
        r.segments.len(), r.black_frames(), r.secs(r.black_ticks()), r.black_ratio()
    ));
    for c in &r.checks {
        lines.push(format!(
            "check,{},{},{},{}",
            csv_escape(c.name), csv_escape(&c.expected), csv_escape(&c.actual), c.ok
        ));
    }
    lines.push("verified,true".to_string());
    lines.join("\n")
}

// ---------- run ----------

fn run(args: &Args) -> R<String> {
    args.params.validate()?;
    let data = match std::fs::read(&args.input) {
        Ok(d) => d,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                return Err(io_err("file_not_found", "input file not found"));
            }
            return Err(io_err("io_error", "failed to read input"));
        }
    };
    let report = detect(&data, &args.params)?;
    Ok(match args.format.as_str() {
        "xml" => to_xml(&args.input, &report),
        "csv" => to_csv(&args.input, &report),
        _ => to_json(&args.input, &report),
    })
}

fn real_main() -> i32 {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let mut rec = usage::Usage::start("black", FLAGS);

    let args = match parse_args(&raw_args) {
        Ok(a) => a,
        Err(()) => {
            eprintln!("{}", USAGE);
            rec.set_end("usage", None);
            return 2;
        }
    };
    rec.set_files(&[args.input.as_str()]);

    match run(&args) {
        Ok(report) => {
            println!("{}", report);
            // No set_end on success: the usage record is "completed" exactly when no end was set.
            0
        }
        Err(e) => {
            eprintln!("{}", err_json(&e));
            rec.set_end(&e.category, Some(&e.code));
            1
        }
    }
}

fn main() {
    let code = real_main();
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;
    use omva::measure::black::{Check, Segment};

    fn args_of(extra: &[&str]) -> Args {
        let mut v: Vec<String> = extra.iter().map(|s| s.to_string()).collect();
        v.push("clip.mp4".to_string());
        match parse_args(&v) {
            Ok(a) => a,
            Err(()) => panic!("arguments rejected: {:?}", extra),
        }
    }

    fn usage_error(v: &[&str]) -> bool {
        let v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
        parse_args(&v).is_err()
    }

    /// Two black pictures of 16x16 samples, at 10 per second.
    fn report() -> Report {
        let check = |name, value: &str| Check { name, expected: value.to_string(), actual: value.to_string(), ok: true };
        Report {
            params: args_of(&["--min-duration", "0.1"]).params,
            track_index: 0,
            backend_id: "omva-cpu-h264".to_string(),
            width: 16,
            height: 16,
            full_range: false,
            timescale: 10,
            frames: 2,
            first_tick: 0,
            last_tick: 2,
            luma_threshold: 37,
            min_black_pixels: 251,
            segments: vec![Segment { start: 0, end: 2, start_tick: 0, end_tick: 2, min_black: 256 }],
            checks: vec![
                check("frame_count", "2"),
                check("black_recount", "512"),
                check("segments_rescan", "1"),
                check("segments_consistency", "consistent"),
            ],
        }
    }

    #[test]
    fn argument_syntax_errors_are_usage_errors() {
        let a = args_of(&[]);
        assert_eq!((a.format.as_str(), a.params.track), ("json", 1));
        assert_eq!((a.params.pixel.canonical(), a.params.ratio.canonical(), a.params.min_dur.canonical()),
                   ("0.1".to_string(), "0.98".to_string(), "2.0".to_string()));

        let a = args_of(&["--format=xml", "--track", "2", "--min-duration", "1", "--min-duration=0.5"]);
        assert_eq!((a.format.as_str(), a.params.track, a.params.min_dur.canonical()), ("xml", 2, "0.5".to_string()));

        // A negative number is a well-formed value: it is rejected later, as invalid_range.
        assert!(args_of(&["--min-duration", "-1"]).params.validate().is_err());
        // A lone "-" is a positional argument.
        assert!(!usage_error(&["-"]));

        assert!(usage_error(&[]));
        assert!(usage_error(&["a.mp4", "b.mp4"]));
        assert!(usage_error(&["--unknown", "1", "a.mp4"]));
        assert!(usage_error(&["-x", "a.mp4"]));
        assert!(usage_error(&["a.mp4", "--format"]));
        assert!(usage_error(&["--format", "yaml", "a.mp4"]));
        assert!(usage_error(&["--track", "0", "a.mp4"]));
        assert!(usage_error(&["--track", "1x", "a.mp4"]));
        assert!(usage_error(&["--track", "99999999999999999999", "a.mp4"]));
        assert!(usage_error(&["--pixel-threshold", "abc", "a.mp4"]));
        assert!(usage_error(&["--picture-ratio", "1.", "a.mp4"]));
        assert!(usage_error(&["--min-duration", "", "a.mp4"]));
    }

    #[test]
    fn the_three_formats_carry_the_same_report() {
        let r = report();
        assert_eq!(to_json("clip.mp4", &r), concat!(
            "{\n",
            "  \"input\": { \"path\": \"clip.mp4\", \"track_index\": 0, \"codec_name\": \"h264\", \"backend_id\": \"omva-cpu-h264\", \"width\": 16, \"height\": 16, \"range\": \"limited\", \"timescale\": 10, \"frames\": 2, \"duration\": 0.200000 },\n",
            "  \"parameters\": { \"pixel_threshold\": 0.1, \"luma_threshold\": 37, \"picture_ratio\": 0.98, \"min_black_pixels\": 251, \"min_duration\": 0.1 },\n",
            "  \"segments\": [\n",
            "    { \"start_frame\": 0, \"end_frame\": 2, \"frames\": 2, \"start_pts\": 0, \"end_pts\": 2, \"start\": 0.000000, \"end\": 0.200000, \"duration\": 0.200000, \"min_black_ratio\": 1.000000 }\n",
            "  ],\n",
            "  \"summary\": { \"segment_count\": 1, \"black_frames\": 2, \"total_black_duration\": 0.200000, \"black_ratio\": 1.000000 },\n",
            "  \"verified\": true,\n",
            "  \"checks\": [\n",
            "    { \"name\": \"frame_count\", \"expected\": \"2\", \"actual\": \"2\", \"ok\": true },\n",
            "    { \"name\": \"black_recount\", \"expected\": \"512\", \"actual\": \"512\", \"ok\": true },\n",
            "    { \"name\": \"segments_rescan\", \"expected\": \"1\", \"actual\": \"1\", \"ok\": true },\n",
            "    { \"name\": \"segments_consistency\", \"expected\": \"consistent\", \"actual\": \"consistent\", \"ok\": true }\n",
            "  ]\n",
            "}",
        ));
        assert_eq!(to_xml("clip.mp4", &r), concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<black verified=\"true\">\n",
            "  <input path=\"clip.mp4\" track_index=\"0\" codec_name=\"h264\" backend_id=\"omva-cpu-h264\" width=\"16\" height=\"16\" range=\"limited\" timescale=\"10\" frames=\"2\" duration=\"0.200000\"/>\n",
            "  <parameters pixel_threshold=\"0.1\" luma_threshold=\"37\" picture_ratio=\"0.98\" min_black_pixels=\"251\" min_duration=\"0.1\"/>\n",
            "  <segments>\n",
            "    <segment start_frame=\"0\" end_frame=\"2\" frames=\"2\" start_pts=\"0\" end_pts=\"2\" start=\"0.000000\" end=\"0.200000\" duration=\"0.200000\" min_black_ratio=\"1.000000\"/>\n",
            "  </segments>\n",
            "  <summary segment_count=\"1\" black_frames=\"2\" total_black_duration=\"0.200000\" black_ratio=\"1.000000\"/>\n",
            "  <checks>\n",
            "    <check name=\"frame_count\" expected=\"2\" actual=\"2\" ok=\"true\"/>\n",
            "    <check name=\"black_recount\" expected=\"512\" actual=\"512\" ok=\"true\"/>\n",
            "    <check name=\"segments_rescan\" expected=\"1\" actual=\"1\" ok=\"true\"/>\n",
            "    <check name=\"segments_consistency\" expected=\"consistent\" actual=\"consistent\" ok=\"true\"/>\n",
            "  </checks>\n",
            "</black>",
        ));
        assert_eq!(to_csv("clip.mp4", &r), concat!(
            "input,clip.mp4,0,h264,omva-cpu-h264,16,16,limited,10,2,0.200000\n",
            "parameters,0.1,37,0.98,251,0.1\n",
            "segment,0,2,2,0,2,0.000000,0.200000,0.200000,1.000000\n",
            "summary,1,2,0.200000,1.000000\n",
            "check,frame_count,2,2,true\n",
            "check,black_recount,512,512,true\n",
            "check,segments_rescan,1,1,true\n",
            "check,segments_consistency,consistent,consistent,true\n",
            "verified,true",
        ));
    }

    #[test]
    fn a_report_without_segments_keeps_the_element() {
        let r = Report { segments: Vec::new(), ..report() };
        assert!(to_json("clip.mp4", &r).contains("  \"segments\": [],\n"));
        assert!(to_xml("clip.mp4", &r).contains("  <segments/>\n"));
    }
}
