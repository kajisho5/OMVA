//! remux: writes all video and audio tracks of an MP4 or MOV file into a new
//! file without re-encoding them. Specification: docs/stage2-spec.md and
//! docs/movie-model-spec.md.

use omva::movie::{Clock, Movie};
use omva::mux::{self, Names, Options, Part, Plan, Report};
use omva::sample_entry::read_esds;
use omva::{PErr, R};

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
    let inputs = options.open()?;
    check_combinations(&inputs[0])?;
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

/// Refuse a sample entry that is not in the list of the specification, §4.1.
fn check_combinations(movie: &Movie) -> R<()> {
    for (index, track) in movie.tracks.iter().enumerate() {
        for (number, (typ, at)) in track.entries.iter().enumerate() {
            let object_type = match typ {
                b"mp4a" => read_esds(&movie.moov, track.stsd_version, at.start, at.end).object_type_indication,
                _ => None,
            };
            let listed = match (track.kind, typ) {
                ("video", b"avc1" | b"hev1" | b"hvc1" | b"av01" | b"mp4v" | b"vp09") => true,
                ("audio", b"mp4a") => matches!(object_type, Some(0x40 | 0x6B | 0x69)),
                ("audio", b"ac-3" | b"ec-3") => true,
                _ => false,
            };
            if !listed {
                let with = match typ {
                    b"mp4a" => format!(" with esds objectTypeIndication {object_type:?}"),
                    _ => String::new(),
                };
                return Err(PErr::new(
                    "unsupported_format",
                    "unsupported_combination",
                    format!(
                        "track {index} stsd entry {number}: sample entry '{}'{with} is not in the stage2 §4.1 \
                         storable-combination list",
                        String::from_utf8_lossy(typ)
                    ),
                ));
            }
        }
    }
    Ok(())
}
