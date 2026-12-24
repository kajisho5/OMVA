//! The main function of every component. Each of them compiles this file as a
//! module, like `usage.rs`. How a run ends is specified in the error taxonomy
//! registry, §2.

use omva::{err_json, process, R};
use std::io::Write;

#[path = "usage.rs"]
mod usage;

pub struct Component {
    pub name: &'static str,
    /// All options.
    pub options: &'static [&'static str],
    /// What the usage line states behind the name.
    pub arguments: &'static str,
}

/// Run a component with the arguments of the process, and end the process.
/// `parse` returns `None` if the arguments are not valid. `files` are the paths
/// of the inputs and the output. `run` returns the text for standard output.
pub fn main<A>(
    component: Component,
    parse: impl FnOnce(&[String]) -> Option<A>,
    files: impl FnOnce(&A) -> Vec<&str>,
    run: impl FnOnce(&A) -> R<String>,
) {
    let mut record = usage::Usage::start(component.name, component.options);
    let result = process::caught(|| {
        let Some(args) = parse(&process::arguments()?) else { return Ok(false) };
        record.set_files(&files(&args));
        process::print(&run(&args)?)?;
        Ok(true)
    });
    match &result {
        Ok(true) => {}
        Ok(false) => record.set_end("usage", None),
        Err(e) => record.set_end(&e.category, Some(&e.code)),
    }
    drop(record);
    let (code, message) = match result {
        Ok(true) => std::process::exit(0),
        Ok(false) => (2, format!("Usage: {} {}", component.name, component.arguments)),
        Err(e) => (1, err_json(&e)),
    };
    let _ = writeln!(std::io::stderr(), "{message}");
    std::process::exit(code)
}
