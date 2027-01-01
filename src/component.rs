//! The main function of every component. Each of them compiles this file as a
//! module, like `usage.rs`. How a run ends is specified in the error taxonomy
//! registry, §2.

use omva::{head, process, PErr, R};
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

impl Component {
    /// What is wrong with arguments that could not be parsed. The reason is
    /// named only if it is certain.
    fn usage_error(&self, arguments: &[String]) -> PErr {
        let name = |argument: &str| argument.split('=').next().unwrap_or_default().to_string();
        let is_known = |argument: &String| self.options.contains(&name(argument).as_str());
        // What follows an option of the component can be its value.
        let unknown = (0..arguments.len())
            .filter(|&i| arguments[i].starts_with("--") && !is_known(&arguments[i]))
            .find(|&i| i == 0 || !is_known(&arguments[i - 1]) || arguments[i - 1].contains('='))
            .map(|i| name(&arguments[i]));
        let message = match unknown {
            _ if arguments.is_empty() => "there are no arguments".to_string(),
            Some(option) => format!("{} has no option {option}", self.name),
            None => "the arguments do not have the form that the usage states".to_string(),
        };
        let usage = format!("{} {}", self.name, self.arguments);
        PErr::with_details("usage", "usage", message, format!("{{\"usage\":\"{}\"}}", omva::json_escape(&usage)))
    }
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
        let arguments = process::arguments()?;
        let Some(args) = parse(&arguments) else { return Err(component.usage_error(&arguments)) };
        record.set_files(&files(&args));
        process::print(&head::report(component.name, &run(&args)?))
    });
    let is_usage = |e: &PErr| e.category == "usage";
    if let Err(e) = &result {
        record.set_end(&e.category, Some(e.code.as_str()).filter(|_| !is_usage(e)));
    }
    drop(record);
    let Err(e) = result else { std::process::exit(0) };
    let _ = writeln!(std::io::stderr(), "{}", head::error(component.name, &e));
    std::process::exit(if is_usage(&e) { 2 } else { 1 })
}
