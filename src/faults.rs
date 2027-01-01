//! `faults`: finds what makes somebody send a finished movie back (faults specification).

use omva::input::Input;
use omva::measure::faults::{examine, Fault, Params, Report, KINDS};
use omva::probe::{self, plain, seconds, text, Fields, Value};
use omva::{PErr, R};

#[path = "component.rs"]
mod component;

struct Args {
    render: fn(&View) -> String,
    input: String,
    values: Vec<(&'static str, String)>,
}

/// The options that have a number: name, lowest and highest value.
const NUMBERS: [(&str, f64, f64); 4] = [
    ("--threshold", -200.0, 0.0),
    ("--min-duration", 0.0, 1e6),
    ("--still-difference", 0.0, 1.0),
    ("--length-difference", 0.0, 1e6),
];

/// `None` if the arguments are not valid. The last one counts if an option is given more
/// than once.
fn parse_args(args: &[String]) -> Option<Args> {
    let (mut render, mut input, mut values): (fn(&View) -> String, _, _) = (View::json, None, Vec::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if !arg.starts_with("--") {
            if input.replace(arg.clone()).is_some() {
                return None;
            }
            continue;
        }
        let (name, value) = match arg.split_once('=') {
            Some(option) => option,
            None => (arg.as_str(), args.next()?.as_str()),
        };
        match (name, value) {
            ("--format", "json") => render = View::json,
            ("--format", "xml") => render = View::xml,
            ("--format", "csv") => render = View::csv,
            _ => values.push((NUMBERS.iter().find(|number| number.0 == name)?.0, value.to_string())),
        }
    }
    Some(Args { render, input: input?, values })
}

fn params(values: &[(&'static str, String)]) -> R<Params> {
    let mut params = Params::default();
    for (name, value) in values {
        let range = NUMBERS.iter().find(|number| number.0 == *name).map_or(0.0..=0.0, |number| number.1..=number.2);
        let number = value.parse().ok().filter(|number| range.contains(number)).ok_or_else(|| {
            let message = format!("invalid {name} value: {value}; it must be from {} to {}", range.start(), range.end());
            PErr::new("invalid_argument", "invalid_range", message)
        })?;
        match *name {
            "--threshold" => params.threshold = number,
            "--min-duration" => params.min_duration = number,
            "--still-difference" => params.still_difference = number,
            _ => params.length_difference = number,
        }
    }
    Ok(params)
}

/// The report as fields, which the three notations share.
struct View {
    input: Fields,
    parameters: Fields,
    faults: Vec<Fields>,
    skipped: Vec<Fields>,
    summary: Fields,
    checks: Vec<Fields>,
}

fn fault(fault: &Fault) -> Fields {
    let number = |value: f64| match fault.measure {
        "samples" | "pictures" => plain(value),
        _ => seconds(value),
    };
    vec![
        ("kind", text(fault.kind)),
        ("track_index", plain(fault.track)),
        ("channel", fault.channel.and_then(plain)),
        ("start", fault.time.and_then(|time| seconds(time.0))),
        ("end", fault.time.and_then(|time| seconds(time.1))),
        ("duration", fault.time.and_then(|time| seconds(time.1 - time.0))),
        ("measure", text(fault.measure)),
        ("value", fault.value.and_then(number)),
        ("limit", fault.limit.and_then(number)),
        ("message", text(&fault.message)),
    ]
}

impl View {
    fn new(path: &str, params: &Params, report: &Report) -> View {
        let mut summary: Fields = vec![("fault_count", plain(report.faults.len()))];
        summary.extend(KINDS.iter().map(|kind| (*kind, plain(report.count(kind)))));
        summary.extend([
            ("not_examined_count", plain(report.skipped.len())),
            ("audio_tracks", plain(report.audio_tracks)),
            ("video_tracks", plain(report.video_tracks)),
            ("samples_examined", plain(report.samples)),
            ("pictures_examined", plain(report.pictures)),
        ]);
        let skipped = report.skipped.iter();
        let checks = report.checks.iter();
        View {
            input: vec![
                ("path", text(path)),
                ("unrecognized_bytes", plain(report.unrecognized_bytes)),
                ("missing_frames", report.missing_frames.and_then(plain)),
                ("left_out", Some(Value::List(report.left_out.clone())).filter(|_| !report.left_out.is_empty())),
            ],
            parameters: vec![
                ("threshold_db", seconds(params.threshold)),
                ("min_duration", seconds(params.min_duration)),
                ("still_difference", seconds(params.still_difference)),
                ("length_difference", seconds(params.length_difference)),
            ],
            faults: report.faults.iter().map(fault).collect(),
            skipped: skipped
                .map(|s| vec![("kind", text(s.kind)), ("track_index", plain(s.track)), ("reason", text(&s.reason))])
                .collect(),
            summary,
            checks: checks
                .map(|c| {
                    vec![
                        ("name", text(c.name)),
                        ("expected", text(&c.expected.to_string())),
                        ("actual", text(&c.actual.to_string())),
                        ("ok", plain(c.expected == c.actual)),
                        ("track_index", plain(c.track)),
                    ]
                })
                .collect(),
        }
    }

    fn json(&self) -> String {
        let object = |fields: &Fields| probe::json(fields, "  ");
        let array = |rows: &[Fields]| {
            let rows: Vec<String> = rows.iter().map(|row| format!("    {}", probe::json(row, "    "))).collect();
            if rows.is_empty() { "[]".to_string() } else { format!("[\n{}\n  ]", rows.join(",\n")) }
        };
        format!(
            "{{\n  \"input\": {},\n  \"parameters\": {},\n  \"faults\": {},\n  \"not_examined\": {},\n  \"summary\": {},\n  \
             \"verified\": true,\n  \"checks\": {}\n}}\n",
            object(&self.input),
            object(&self.parameters),
            array(&self.faults),
            array(&self.skipped),
            object(&self.summary),
            array(&self.checks)
        )
    }

    fn xml(&self) -> String {
        let list = |name: &str, each: &str, rows: &[Fields]| {
            let rows: String = rows.iter().map(|row| format!("    <{each}{} />\n", probe::xml(row))).collect();
            format!("  <{name}>\n{rows}  </{name}>\n")
        };
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<faults verified=\"true\">\n  <input{} />\n  <parameters{} />\n{}{}  \
             <summary{} />\n{}</faults>\n",
            probe::xml(&self.input),
            probe::xml(&self.parameters),
            list("findings", "fault", &self.faults),
            list("not_examined", "item", &self.skipped),
            probe::xml(&self.summary),
            list("checks", "check", &self.checks)
        )
    }

    fn csv(&self) -> String {
        let row = |name: &str, fields: &Fields| format!("{name}{}\n", probe::csv(fields));
        let rows = |name: &str, all: &[Fields]| all.iter().map(|fields| row(name, fields)).collect::<String>();
        row("input", &self.input)
            + &row("parameters", &self.parameters)
            + &rows("fault", &self.faults)
            + &rows("not_examined", &self.skipped)
            + &row("summary", &self.summary)
            + &rows("check", &self.checks)
            + "verified,true\n"
    }
}

fn run(args: &Args) -> R<String> {
    let params = params(&args.values)?;
    let report = examine(Input::open(&args.input)?, &params)?;
    Ok((args.render)(&View::new(&args.input, &params, &report)))
}

fn main() {
    let component = component::Component {
        name: "faults",
        options: &["--threshold", "--min-duration", "--still-difference", "--length-difference", "--format"],
        arguments: "<file> [--threshold <dB>] [--min-duration <seconds>] [--still-difference <ratio>] \
                    [--length-difference <seconds>] [--format json|xml|csv]",
    };
    component::main(component, parse_args, |args| vec![&args.input], run);
}
