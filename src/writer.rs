//! The main function of the components that write MP4 and MOV files: remux,
//! cut, extract and join. Each of them compiles this file as a module, like
//! `component.rs`.

use omva::mux::{Options, Report};
use omva::R;

#[path = "component.rs"]
mod component;

pub struct Component<A> {
    pub name: &'static str,
    /// All options.
    pub options: &'static [&'static str],
    /// What the usage line states behind the name.
    pub arguments: &'static str,
    /// Whether there can be more than one input.
    pub several_inputs: bool,
    /// What the component needs besides the options of all writers. `None` if
    /// the value of an option is wrong.
    pub request: fn(&Options) -> Option<A>,
    pub run: fn(&Options, &A) -> R<Report>,
}

/// The same for a run that only says what the component can do.
#[allow(dead_code)]
pub fn tell(name: &'static str, options: &'static [&'static str], text: impl FnOnce() -> String) {
    let component = component::Component { name, options, arguments: "" };
    component::main(component, |_| Some(()), |_| Vec::new(), |_| Ok(text()))
}

pub fn main<A>(writer: Component<A>) {
    let parse = |args: &[String]| {
        let options = Options::parse(args, writer.options, writer.several_inputs)?;
        let request = (writer.request)(&options)?;
        Some((options, request))
    };
    let run = |(options, request): &(Options, A)| {
        let report = (writer.run)(options, request)?;
        Ok((options.render)(&report))
    };
    let component = component::Component { name: writer.name, options: writer.options, arguments: writer.arguments };
    component::main(component, parse, |(options, _)| options.files(), run)
}
