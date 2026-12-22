//! probe: what kind of file an input is, and which streams it has.

use omva::{err_json, probe::probe};

#[path = "usage.rs"]
mod usage;

/// The output format and the file. `None` if the arguments are not valid.
fn parse_args(args: &[String]) -> Option<(String, String)> {
    let (mut format, mut file) = ("json".to_string(), None);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--format" {
            format = args.next()?.clone();
        } else if let Some(value) = arg.strip_prefix("--format=") {
            format = value.to_string();
        } else if arg.starts_with('-') || file.replace(arg.clone()).is_some() {
            return None;
        }
    }
    matches!(format.as_str(), "json" | "xml" | "csv").then_some((format, file?))
}

fn main() {
    let code = run();
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(code);
}

fn run() -> i32 {
    let mut usage = usage::Usage::start("probe", &["--format"]);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((format, file)) = parse_args(&args) else {
        eprintln!("Usage: probe [--format json|xml|csv] <file>");
        usage.set_end("usage", None);
        return 2;
    };
    usage.set_files(&[&file]);
    match probe(&file) {
        Ok(report) => {
            print!("{}", report.render(&format));
            0
        }
        Err(e) => {
            eprintln!("{}", err_json(&e));
            usage.set_end(&e.category, Some(&e.code));
            1
        }
    }
}
