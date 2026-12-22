//! The main function of the components that write MP4 and MOV files: remux,
//! cut, extract and join. Each of them compiles this file as a module, like
//! `usage.rs`.

use omva::mux::{Options, Report};
use omva::{err_json, R};
use std::io::Write;

#[path = "usage.rs"]
mod usage;

pub struct Component {
    pub name: &'static str,
    /// All options.
    pub options: &'static [&'static str],
    /// What the usage line states behind the name.
    pub arguments: &'static str,
    /// Whether there can be more than one input.
    pub several_inputs: bool,
}

/// Run a component with the arguments of the process. `run` returns `None` if
/// the value of an option is wrong.
pub fn main(component: Component, run: impl FnOnce(&Options) -> Option<R<Report>>) {
    let mut record = usage::Usage::start(component.name, component.options);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = Options::parse(&args, component.options, component.several_inputs);
    if let Some(options) = &options {
        record.set_files(&options.files());
    }
    let code = match options.as_ref().and_then(|options| Some((options, run(options)?))) {
        Some((options, Ok(report))) => {
            print!("{}", (options.render)(&report));
            0
        }
        Some((_, Err(e))) => {
            eprintln!("{}", err_json(&e));
            record.set_end(&e.category, Some(&e.code));
            1
        }
        None => {
            eprintln!("Usage: {} {}", component.name, component.arguments);
            record.set_end("usage", None);
            2
        }
    };
    let _ = std::io::stdout().flush();
    drop(record);
    std::process::exit(code);
}
