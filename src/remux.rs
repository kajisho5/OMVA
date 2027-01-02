//! remux: writes the tracks of a file into a new MP4 or MOV file without
//! re-encoding them. Specification: docs/stage2-spec.md and
//! docs/movie-model-spec.md.

use omva::mux::compose::is_enabled;
use omva::mux::{self, Options, Plan, Report};
use omva::{PErr, R};

#[path = "writer.rs"]
mod writer;

fn main() {
    writer::main(writer::Component {
        name: "remux",
        options: &["--format", "--input-rate", "--faststart", "--no-faststart", "--output", "--overwrite", "--without"],
        arguments: "[--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] [--without <track>[,<track>...]] [--input-rate <number>[/<number>]] \
                    <input> --output <path>",
        several_inputs: false,
        request: |options| {
            options.value("--input-rate", omva::mux::rate)?;
            Some(options.value("--without", tracks)?.unwrap_or_default())
        },
        run: |options, without| run(options, without),
    })
}

/// The numbers of tracks, counted from 0 like those that probe states.
fn tracks(value: &str) -> Option<Vec<usize>> {
    value.split(',').map(|number| number.parse().ok()).collect()
}

/// Write all tracks but those with the numbers `without`.
fn run(options: &Options, without: &[usize]) -> R<Report> {
    options.check_output()?;
    let mut inputs = options.open(false, |_, index| !without.contains(&index))?;
    let count = inputs[0].tracks.len();
    if let Some(number) = without.iter().find(|&&number| number >= count) {
        let message = format!("track {number} is to be left out, but the input has the tracks 0 to {}", count - 1);
        let details = format!("{{\"requested_track\":{number},\"track_count\":{count}}}");
        return Err(PErr::with_details("invalid_argument", "track_out_of_range", message, details));
    }
    // Players show no track that is not enabled. If the one that they would have taken
    // is left out, another one takes its place.
    for kind in ["video", "audio"] {
        let movie = &inputs[0];
        let of_kind: Vec<usize> = (0..count).filter(|&index| movie.tracks[index].kind == kind).collect();
        let (gone, kept): (Vec<usize>, Vec<usize>) = of_kind.into_iter().partition(|index| without.contains(index));
        let is_any = |tracks: &[usize]| tracks.iter().any(|&index| is_enabled(movie, index));
        if let Some(&first) = kept.first().filter(|_| is_any(&gone) && !is_any(&kept)) {
            inputs[0].enable(first);
        }
    }
    let mut plan = Plan::copy(&inputs, options.faststart);
    plan.tracks.retain(|parts| !without.contains(&parts[0].track));
    if plan.tracks.is_empty() {
        return Err(PErr::new("invalid_argument", "invalid_request", "no track is left"));
    }
    let written = mux::write(&plan, &options.output, options.overwrite)?;
    Ok(Report::new("remux", options, &inputs, None, written))
}
