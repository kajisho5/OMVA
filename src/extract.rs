//! extract: writes one audio track of an MP4 or MOV file into an M4A file
//! without re-encoding it. Specification: docs/cut-extract-join-spec.md and
//! docs/movie-model-spec.md.

use omva::movie::{Clock, Movie};
use omva::mux::{self, Names, Options, Part, Plan, Report, Section};
use omva::{json_escape, PErr, R};

#[path = "writer.rs"]
mod writer;

fn main() {
    writer::main(writer::Component {
        name: "extract",
        options: &["--format", "--faststart", "--no-faststart", "--output", "--overwrite", "--track"],
        arguments: "[--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] [--track <n>] <input> \
                    --output <path>",
        several_inputs: false,
        request: |options| Some(options.value("--track", |value| value.parse().ok())?.unwrap_or(1)),
        run: |options, &number| run(options, number),
    })
}

/// Write the audio track `number`, counted from 1.
fn run(options: &Options, number: usize) -> R<Report> {
    if options.output.to_ascii_lowercase().ends_with(".wav") {
        return Err(PErr::new(
            "unsupported_format",
            "decode_required",
            "WAV output requires decoding; extract only performs stream copy to M4A",
        ));
    }
    options.check_output()?;
    let is_sound = |movie: &Movie, index: usize| movie.tracks[index].kind == "audio";
    let inputs = options.open(false, |movie, index| {
        is_sound(movie, index) && (0..index).filter(|&before| is_sound(movie, before)).count() + 1 == number
    })?;
    let movie = &inputs[0];
    let sound: Vec<usize> = (0..movie.tracks.len()).filter(|&i| movie.tracks[i].kind == "audio").collect();
    let track = select(movie, &sound, number)?;

    let clock = Clock::new(movie.timescales());
    let to = movie.timeline(track, clock).end();
    let samples = 0..movie.tracks[track].samples.count();
    if samples.is_empty() {
        return Err(PErr::new("unsupported_format", "no_samples", format!("track {track} contains no samples")));
    }
    let plan = Plan {
        inputs: &inputs,
        clock,
        tracks: vec![vec![Part { input: 0, track, samples, from: 0, to, at: 0, hold: false, closed: true }]],
        whole: true,
        sound: true,
        faststart: options.faststart,
        names: Names::Numbered,
    };
    let written = mux::write(&plan, &options.output, options.overwrite)?;
    let section = Section {
        name: "extract",
        element: "selection",
        fields: vec![
            ("audio_tracks", sound.len().into()),
            ("selected_audio_track", number.into()),
            ("selected_stream_index", track.into()),
            ("codec_name", movie.tracks[track].codec.as_str().into()),
        ],
        row_per_field: false,
    };
    Ok(Report::new("extract", options, &inputs, Some(section), written))
}

/// The track that is the audio track `number`. `sound` are all audio tracks.
fn select(movie: &Movie, sound: &[usize], number: usize) -> R<usize> {
    if sound.is_empty() {
        return Err(PErr::new("unsupported_format", "no_audio_track", "no audio track found in input"));
    }
    if let Some(&track) = number.checked_sub(1).and_then(|n| sound.get(n)) {
        return Ok(track);
    }
    let describe = |(i, &track): (usize, &usize)| {
        let channels = movie.tracks[track].channels.map_or("null".to_string(), |c| c.to_string());
        format!(
            "{{\"track\":{},\"stream_index\":{track},\"codec_name\":\"{}\",\"channels\":{channels}}}",
            i + 1,
            json_escape(&movie.tracks[track].codec)
        )
    };
    let tracks: Vec<String> = sound.iter().enumerate().map(describe).collect();
    Err(PErr::with_details(
        "invalid_argument",
        "track_out_of_range",
        format!("audio track {number} requested but input has {} audio track(s)", sound.len()),
        format!(
            "{{\"requested_track\":{number},\"audio_track_count\":{},\"available_tracks\":[{}]}}",
            sound.len(),
            tracks.join(",")
        ),
    ))
}
