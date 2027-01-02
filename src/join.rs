//! join: writes several MP4 or MOV files one after another into a new file
//! without re-encoding them. Specification: docs/cut-extract-join-spec.md and
//! docs/movie-model-spec.md.

use omva::movie::{Clock, Movie, Track};
use omva::mux::{self, Names, Options, Part, Plan, Report, Section};
use omva::sound;
use omva::{json_escape, PErr, R};

#[path = "writer.rs"]
mod writer;

fn main() {
    writer::main(writer::Component {
        name: "join",
        options: &["--format", "--faststart", "--no-faststart", "--output", "--overwrite"],
        arguments: "[--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input1> <input2> \
                    [more inputs ...] --output <path>",
        several_inputs: true,
        request: |_| Some(()),
        run: |options, _| run(options),
    })
}

fn run(options: &Options) -> R<Report> {
    let count = options.inputs.len();
    if count < 2 {
        return Err(PErr::with_details(
            "invalid_argument",
            "too_few_inputs",
            "join requires at least two input files",
            format!("{{\"inputs_provided\":{count},\"inputs_required\":2}}"),
        ));
    }
    options.check_output()?;
    let inputs = options.open(true, |_, _| true)?;
    check_compatibility(&inputs)?;

    let clock = Clock::new(inputs.iter().flat_map(|input| input.timescales()));
    let lengths: Vec<i128> = inputs.iter().map(|input| mux::length(input, clock)).collect();
    // When the output begins to play each of the inputs.
    let offsets: Vec<i128> = (0..count).map(|input| lengths[..input].iter().sum()).collect();
    let part = |input: usize, track: usize| Part {
        input,
        track,
        samples: 0..inputs[input].tracks[track].samples.count(),
        from: 0,
        to: lengths[input],
        at: offsets[input],
        hold: inputs[input].tracks[track].kind == "video" && input + 1 < count,
        closed: input + 1 == count,
    };
    let plan = Plan {
        inputs: &inputs,
        clock,
        tracks: (0..inputs[0].tracks.len()).map(|track| (0..count).map(|input| part(input, track)).collect()).collect(),
        whole: false,
        sound: false,
        faststart: options.faststart,
        names: Names::Indexed,
    };
    let mut silences = Vec::new();
    for (number, input) in inputs.iter().enumerate().skip(1) {
        for index in 0..input.tracks.len() {
            let count = sound::lacking_mp3(input, index, clock)?;
            if count > 0 {
                silences.push(format!(
                    "input[{number}]/stream[{index}]: the silence of {count} frames of MP3 whose data is missing. They take that of the input in front of it, and sound wrong"
                ));
            }
        }
    }
    let mut written = mux::write(&plan, &options.output, options.overwrite)?;
    written.not_carried_over.extend(silences);
    let section = Section {
        name: "join",
        element: "join",
        fields: vec![
            ("input_count", count.into()),
            ("total_duration", clock.seconds(lengths.iter().sum()).into()),
        ],
        row_per_field: true,
    };
    let mut report = Report::new("join_report", options, &inputs, Some(section), written);
    report.add_to_inputs("offset", offsets.iter().map(|&offset| clock.seconds(offset).into()));
    Ok(report)
}

/// Refuse inputs whose tracks cannot use the headers of the first input.
fn check_compatibility(inputs: &[Movie]) -> R<()> {
    let refuse = |message: String, details: String| {
        Err(PErr::with_details("invalid_argument", "incompatible_streams", message, format!("{{{details}}}")))
    };
    let first = &inputs[0];
    let count = first.tracks.len();
    for (number, input) in inputs.iter().enumerate().skip(1) {
        let other = input.tracks.len();
        if other != count {
            return refuse(
                format!("input {number}: track count mismatch ({count} vs {other})"),
                format!(
                    "\"input_index\":{number},\"field\":\"track_count\",\"input0_value\":{count},\"input_value\":{other}"
                ),
            );
        }
    }
    for (number, input) in inputs.iter().enumerate().skip(1) {
        for (index, (a, b)) in first.tracks.iter().zip(&input.tracks).enumerate() {
            let place = format!("input {number} track {index}");
            let common = |field: &str| format!("\"input_index\":{number},\"track\":{index},\"field\":\"{field}\"");
            let text = |value: &str| format!("\"{}\"", json_escape(value));
            let fields = [
                ("codec_type", text(a.kind), text(b.kind)),
                ("codec_name", text(&a.codec), text(&b.codec)),
                ("timescale", a.timescale.to_string(), b.timescale.to_string()),
            ];
            let unlike = |(field, a, b): (&str, String, String)| {
                refuse(
                    format!("{place}: {field} mismatch ({} vs {})", a.trim_matches('"'), b.trim_matches('"')),
                    format!("{},\"input0_value\":{a},\"input_value\":{b}", common(field)),
                )
            };
            if let Some(field) = fields.into_iter().find(|(_, a, b)| a != b) {
                return unlike(field);
            }
            let differ = mux::differences((first, index), (input, index));
            if !differ.is_empty() {
                let names: Vec<String> = differ.iter().map(|name| text(name)).collect();
                return refuse(
                    format!("{place}: stsd mismatch ({})", differ.join(", ")),
                    format!(
                        "{},\"input0\":{},\"input\":{},\"differs_in\":[{}]",
                        common("stsd"),
                        describe(a),
                        describe(b),
                        names.join(",")
                    ),
                );
            }
            let (a, b) = (display(first, index), display(input, index));
            if a != b {
                return unlike(("display", text(&a), text(&b)));
            }
        }
    }
    Ok(())
}

/// How a track is placed in the picture: size and matrix, in the notation of
/// CSS.
fn display(movie: &Movie, track: usize) -> String {
    let Some((matrix, width, height)) = movie.display(track).filter(|_| movie.tracks[track].kind == "video") else {
        return String::new();
    };
    let matrix: Vec<String> = matrix.iter().map(f64::to_string).collect();
    format!("{width}x{height} matrix({})", matrix.join(" "))
}

/// The parameters of a track, for the details of an error.
fn describe(track: &Track) -> String {
    let number = |value: Option<u32>| value.map_or("null".to_string(), |v| v.to_string());
    let codec = json_escape(&track.codec);
    if track.kind == "video" {
        let (width, height) = (number(track.width), number(track.height));
        return format!("{{\"codec_name\":\"{codec}\",\"width\":{width},\"height\":{height}}}");
    }
    let (rate, channels) = (number(track.sample_rate), number(track.channels));
    format!("{{\"codec_name\":\"{codec}\",\"sample_rate\":{rate},\"channels\":{channels}}}")
}
