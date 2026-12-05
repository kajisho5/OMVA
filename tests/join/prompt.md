You are implementing a new self-contained Rust binary named `join` for an existing MP4 toolset (Rust edition 2021, std library ONLY, no external crates). The complete source of the sibling tool `cut.rs` from the same project is included at the end of this prompt. Your output must be the COMPLETE source of the new file `join.rs` — Rust code only, no explanations, no markdown fences.

ARCHITECTURE RULES (mandatory):
- Follow cut.rs architecture exactly. Reuse its code verbatim wherever applicable: PErr/error handling, err_json, escaping helpers, binary read helpers, box parsing (BoxFull, parse_boxes_full, find_child), parse_hdlr, parse_stsd_first_entry, esds helpers, codec mapping, looks_like_mp4, TrackData/TrakTemplate/InputParsed, all stbl readers (stco/co64/stsz/stsc/build_chunks/expand_stts/expand_ctts/read_stss), timescale/elst readers, all box builders (wrap_box, build_mdat, synth_ftyp, build_stsc, build_stco, build_co64, build_stts, build_ctts, build_stss, build_stsz, build_elst, build_edts), patch_mdhd/patch_tkhd/patch_mvhd, rebuild_stbl_cut/rebuild_minf/rebuild_mdia_cut/rebuild_trak_cut/rebuild_moov_cut, detect_faststart, find_probe_path, the minimal JSON parser, ProbeStream/ProbeFormat/ProbeDoc/extract_probe_doc/extract_error, CheckResult and str_check/int_check/dur_check, fmt_duration and any other helpers cut.rs defines.
- Start the file with `#![allow(dead_code)]` like cut.rs.
- Do NOT rename anything that already exists in cut.rs. Do NOT reference other files of the project; join.rs must compile standalone as its own [[bin]].

FUNCTION: join concatenates 2..N MP4/MOV inputs into ONE MP4 by stream copy (no re-encode, no transitions, no fades).

CLI:
  join [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input1> <input2> [more inputs ...] --output <path>
- Positional arguments (in order) are the inputs. --output is required. --format/--faststart/--no-faststart/--overwrite work exactly as in cut.rs (both `--flag value` and `--flag=value` forms).
- Syntax errors (unknown flag, missing --output, zero inputs, invalid --format) -> print the usage line to stderr and exit with code 2, exactly like cut.rs main(). Usage line: "Usage: join [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input1> <input2> [...] --output <path>"
- Exactly ONE input is a semantic error (not a syntax error): after parsing, run() returns PErr category "invalid_argument", code "too_few_inputs", message "join requires at least two input files" -> stderr JSON, exit 1.

RUN FLOW (mirror cut.rs run()):
1. If the output path equals ANY input path (use paths_equal from cut.rs against each input) -> io_error / output_is_input.
2. If output exists and !overwrite -> io_error / output_exists.
3. Read every input file (fs::read, io_err on failure) and parse EVERY input with parse_input before writing anything. Any error aborts with that structured error; no output/temp file may be created. (parse_input already rejects non-MP4 with unsupported_format/unsupported_format and subtitle/text tracks with unsupported_format/unsupported_track_type.)
4. Compatibility gate (below). On mismatch, return the structured error; no file created.
5. Build the output bytes, write to "<output>.part" temp file, run verification; on ANY failure delete the temp file and return the error. On success, handle pre-existing output exactly like cut.rs (remove if overwrite) and rename temp -> output.
6. Print the report (selected format) to stdout. Exit 0.

COMPATIBILITY GATE:
All inputs must agree, per track index, on ALL of:
- number of tracks (track_data length)
- codec_type and codec_name (TrackData fields)
- track timescale (TrackData.timescale)
- the raw bytes of the track's stsd box (compare d[stsd.hdr_start..stsd.end] from each input's template stbl_children; find it with find_child(stbl_children, b"stsd"))
Check in this order: track count first, then per track in track order: codec_type, codec_name, timescale, stsd. On the FIRST mismatch return PErr::new("invalid_argument", "incompatible_streams", msg) where msg names the differing input index (the later input k, 0-based), the track index, the parameter name, and both values, e.g.:
  "input 2 track 0: codec_name mismatch (h264 vs mpeg4)"
  "input 1 track 1: timescale mismatch (44100 vs 48000)"
  "input 1: track count mismatch (2 vs 3)"   (for the count check, no track index)
  "input 1 track 0: stsd mismatch"          (for stsd, no values)
This gate is the core promise of the tool: NEVER silently join clips whose parameters differ.

MERGE MODEL (per track t; segments = inputs in CLI order):
- Merged sizes/durs/cto arrays = concatenation over segments of that segment's TrackData arrays, in segment order.
- Output decode timestamps are the cumulative sum of merged durs (automatic when stts is rebuilt from merged durs). So segment k's samples start at dts = sum of all durs of segments < k, per track independently.
- cto values are copied unchanged per sample.
- new_stts = build_stts(merged durs).
- new_ctts = Some(build_ctts(merged cto)) iff at least one segment has has_ctts AND any merged cto != 0; otherwise None.
- new_stss: if NO segment has stss -> None. Else merged list: for each segment, if it has stss, append each entry offset by (cumulative sample count of previous segments) (entries are 1-based sample numbers); if it lacks stss, append ALL of that segment's sample numbers (1-based, offset). Sort ascending.
- new_stsz = build_stsz(merged sizes, uniform) where uniform = Some(u) iff EVERY segment's stsz_uniform == Some(u) for the same u, else None.
- mdhd duration for the track = sum of ALL merged durs (u64, track timescale units).
- Presented timeline: output elst media_time = the FIRST segment's elst_mt for that track. Define for a sample in segment k: dts_out = (sum of durs of segments < k in this track) + dts_in; presented_out = dts_out + cto - media_time.
- Presented duration of the merged track (track timescale units, i64 math) = max over all merged samples of (presented_out + dur) - min over all merged samples of presented_out. If a track somehow has zero samples total, duration 0.
- tkhd duration per track = round(presented_duration_track_units * mvhd_timescale / track_timescale), clamped >= 0, as u64. mvhd timescale = FIRST input's mvhd_timescale.
- mvhd duration = max over tracks of tkhd durations.
- mdhd/tkhd/mvhd bytes: patch the FIRST input's boxes with patch_mdhd/patch_tkhd/patch_mvhd exactly like cut.rs.
- edts/elst: build_elst(tkhd_duration, media_time) and build_edts preserving non-elst edts children from the FIRST input's template (same as cut.rs), had_edts from first input's template.
- TrackPlanBuild equivalent: reuse cut's struct/fields (new_stsz, new_stts, new_ctts, new_stss, mdhd_bytes, tkhd_bytes, edts_bytes, had_edts) but replace filtered_chunks with the merged chunk list: Vec of (segment_index, chunk) where chunk is Vec<(u64 offset, u32 size)> referencing THAT segment's data buffer. mdat assembly iterates tracks in order; per track, segments in order; per segment, its chunks in order; appending bytes from that segment's buffer. rel_offsets and sample_counts per track accumulate across segments in the same order.
- moov assembly: build_moov_with_offsets_cut equivalent using the FIRST input's moov_children/templates/mvhd_box and the merged plans; the two-pass stco/co64 offset computation EXACTLY as in cut.rs build_cut_output (placeholder moov with base 0 -> moov length -> base -> if max offset > u32::MAX rebuild with co64). ftyp from first input (ftyp_raw or synth_ftyp()). faststart (default ON) places moov before mdat; --no-faststart places mdat first.
- Output track order = first input's track order.

VERIFICATION (verify_join, mirroring verify_cut):
- Locate probe via find_probe_path() (fallback: "probe" on PATH). Run `probe --format json <path>` for EVERY input and for the temp output; parse each with parse_json/extract_probe_doc. If spawning fails -> verification_failed/probe_unavailable. If probe fails on an input, propagate its parsed error like verify_cut does; if it fails on the output -> verification_failed/mismatch.
- Also parse the temp output with parse_input (own parser) for sample counts.
- Tolerance for duration checks: 0.05 * (number of inputs) seconds. Implement dur_check with an explicit tolerance parameter (keep a dur_check wrapper with 0.05 if convenient).
- Checks list:
  - "stream_count": input[0] probe stream count vs output probe stream count.
  - per stream i (against input[0]'s probe doc): "stream[i].codec_type", "stream[i].codec_name" (str_check); video: "stream[i].width", "stream[i].height" (int_check); audio: "stream[i].sample_rate", "stream[i].channels" (int_check).
  - "stream[i].samples": expected = total merged sample count for track i (from own parse of all inputs), actual = own parse of output track i sample count.
  - "stream[i].duration": expected = SUM over all inputs of probe stream i duration; actual = output probe stream i duration; tolerance as above. (If any input's stream i duration is None, expected is None.)
  - video only: "stream[i].starts_with_keyframe" — output track i stss is None or contains 1 (same as cut).
  - "format.duration": expected = SUM over all inputs of probe format duration; actual = output probe format duration; tolerance as above.
  - "output.faststart": detect_faststart(temp data) == requested faststart flag.
- run(): if any check has ok == false, delete temp and return verification_failed/mismatch with message "verification checks failed: <names joined by ', '>" (same as cut).

REPORT (mirror cut's three renderers, same field order/style, fmt_duration for durations):
JSON structure:
{
  "inputs": [
    { "path": "...", "format_name": "...", "duration": 10.000000, "size": 123, "streams": 2 },
    ... one object per input, in CLI order; omit "duration" line if that input's probe format duration is None (same conditional style as cut)
  ],
  "output": { "path": "...", "size": 123, "faststart": true },
  "join": { "input_count": 3, "total_duration": 30.000000 },
  "streams": [
    { "index": 0, "codec_name": "h264", "codec_type": "video", "samples": 900, "duration": 29.967000 },
    ... output streams; duration = presented duration of the merged track in seconds (f64)
  ],
  "verified": true,
  "checks": [ { "name": "...", "expected": "...", "actual": "...", "ok": true }, ... ]
}
"join.total_duration" = sum of input probe format durations (if any input format duration is None, use 0.0 for the sum; still print the field).
XML: root element <join_report verified="true">, one <input .../> element per input (same attributes as cut's input element), <output .../>, <join input_count="N" total_duration="..."/>, <streams>...</streams>, <checks>...</checks> — same attribute style as cut's render_xml_report.
CSV: one "input,<path>,<format_name>,<duration>,<size>,<streams>" line per input; "output,<path>,<size>,<faststart>"; "join.input_count,<N>"; "join.total_duration,<...>"; then "stream,..." lines, "check,..." lines, and "verified,<bool>" — same style as cut's render_csv_report.

main(): parse args; on None print usage (above) to stderr and exit(2); on run() Ok print report; on Err print err_json to stderr and exit(1). No panics on malformed input files: every failure path must go through PErr (the parser in cut.rs already behaves this way — keep it).

Output ONLY the complete Rust source of join.rs. No commentary, no markdown code fences.
