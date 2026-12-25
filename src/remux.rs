//! remux: writes all tracks of an MP4 or MOV file into a new
//! file without re-encoding them. Specification: docs/stage2-spec.md and
//! docs/movie-model-spec.md.

use omva::movie::Clock;
use omva::mux::{self, Names, Options, Part, Plan, Report};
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
    let clock = Clock::new(inputs[0].timescales());
    let to = mux::length(&inputs[0], clock);
    let part = |track: usize| {
        let samples = 0..inputs[0].tracks[track].samples.count();
        vec![Part { input: 0, track, samples, from: 0, to, at: 0, hold: false, closed: true }]
    };
    let plan = Plan {
        inputs: &inputs,
        clock,
        tracks: (0..inputs[0].tracks.len()).map(part).collect(),
        whole: true,
        sound: false,
        faststart: options.faststart,
        names: Names::Numbered,
    };
    let written = mux::write(&plan, &options.output, options.overwrite)?;
    Ok(Report::new("remux", options, &inputs, None, written))
}
