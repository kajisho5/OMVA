//! remux: writes all tracks of an MP4 or MOV file into a new
//! file without re-encoding them. Specification: docs/stage2-spec.md and
//! docs/movie-model-spec.md.

use omva::mux::{self, Options, Plan, Report};
use omva::R;

#[path = "writer.rs"]
mod writer;

fn main() {
    writer::main(writer::Component {
        name: "remux",
        options: &["--format", "--faststart", "--no-faststart", "--output", "--overwrite"],
        arguments: "[--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input> --output <path>",
        several_inputs: false,
        request: |_| Some(()),
        run: |options, _| run(options),
    })
}

fn run(options: &Options) -> R<Report> {
    options.check_output()?;
    let inputs = options.open(false, |_| true)?;
    let plan = Plan::copy(&inputs, options.faststart);
    let written = mux::write(&plan, &options.output, options.overwrite)?;
    Ok(Report::new("remux", options, &inputs, None, written))
}
