//! probe: what kind of file an input is, and which streams it has.

use omva::probe::probe;

#[path = "component.rs"]
mod component;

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
    let component = component::Component {
        name: "probe",
        options: &["--format"],
        arguments: "[--format json|xml|csv] <file>",
    };
    component::main(component, parse_args, |(_, file)| vec![file], |(format, file)| Ok(probe(file)?.render(format)))
}
