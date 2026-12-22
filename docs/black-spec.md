# OMVA black (Black Frame Detection) Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA black Contract Specification |
| Version | 0.2-draft (2026-12-18) |
| Status | **Draft, unpublished**. The third component of Stage 3 (Measure and Adjust) of the Overall Design, and the first component that consumes multi-frame decoding. It stands on the backend contract specification (video-decode-backend-spec) 0.3 |
| Reference implementation | `src/measure/black.rs` (the measurement, a module of the `omva` library) and `src/black.rs` (the command line and the output formats). Rust, no external crates |
| Primary standard references | ISO/IEC 14496-12 (ISO BMFF), ISO/IEC 14496-15 (avcC and the NAL length format), ITU-T H.264 / ISO/IEC 14496-10 (decoding is delegated to the backend contract specification) |
| Referenced documents | Overall Design v0.3, frame contract specification 0.2 (container parsing and the time model), backend contract specification 0.3, OMVA Error Taxonomy Registry 0.3, silence specification v0.1 (the model for the verification design and the report) |

## 1. Positioning of this Specification

- black **detects the intervals in which the video is (almost) black** in an H.264 video track of an MP4/MOV file, and reports them. Its responsibility is limited to "detecting black intervals and reporting their measured boundaries". Cutting the intervals out is the responsibility of cut; black does not do it
- black **creates no output file**. The deliverable is the report only, and the input file is never rewritten
- black examines **every picture of the track**. It is the first component that passes more than one access unit to the decode backend (frame passes a single keyframe)
- It follows the flow common to all components: **entry probe (actual measurement) → execution with measured values → exit verification**. Because there is no output file, the target of the exit verification is the detection result itself (§7)
- The definition of detection is §5 of this document. Agreement with the output of ffmpeg `blackdetect` is not the definition. For comparability during the migration period, the default values of the parameters and the judgment formulas are deliberately aligned with `blackdetect` (§5.2)
- Axes on which this component is better than `blackdetect`: §10. Axes on which it is worse, stated explicitly: on the measured inputs it is about as fast as single-threaded `blackdetect` when IDR access units are frequent, about 2.5 to 2.9 times slower when the only IDR access unit is the first sample, and slower than `blackdetect` with its default threads in both cases (§11 open issue 4); one decode request holds every decoded picture from one IDR access unit to the next in memory, and up to as many requests as there are worker threads are held at once (§4.1, §11 open issue 1); the input is limited to H.264 (profiles and formats the backend declares) in MP4/MOV
- Normative wording: provisions written with "**must**" / "**must not**" are mandatory conditions of conformance

## 2. Interface

### 2.1 Invocation

```
black [--format <format>] [--track <n>] [--pixel-threshold <p>] [--picture-ratio <r>] [--min-duration <seconds>] <input file>
```

- Every option accepts both the `--name value` form and the `--name=value` form. An option may be given more than once, in which case the **last one** takes effect
- `--format` is one of `json` / `xml` / `csv` (case-sensitive). `json` if omitted
- `--track` is the 1-based number of the video track, counted among video tracks only. `1` if omitted (the same meaning as in the frame specification §3.3)
- `--pixel-threshold` is p, `--picture-ratio` is r, `--min-duration` is D. Their meaning, defaults and ranges are given in §5.2

### 2.2 Argument Syntax Errors (usage errors)

In the following cases a single usage line is written to stderr and the exit code is 2 (no JSON is written; Registry §3.1):

1. An unknown option, or an argument other than a lone `-` that begins with `-` and is not the value of an option
2. An option that requires a value has none
3. The value of `--format` is not one of `json` / `xml` / `csv`
4. The value of `--track` is not a string of decimal digits, is `0`, or does not fit in 64 bits
5. The value of `--pixel-threshold`, `--picture-ratio` or `--min-duration` does not match the numeric grammar: an optional leading `-`, an integer part of 1 to 12 decimal digits, and an optional fractional part (`.` followed by 1 to 18 decimal digits). Exponential notation is not permitted
6. The number of positional arguments is not exactly 1

A value with a leading `-` matches the grammar and is then rejected as an out-of-range value (§2.4 step 2). This boundary between usage and invalid_argument is the one the Registry §3.5 defines and the frame specification uses. The silence specification classifies a non-numeric value as invalid_range; black does not follow it.

### 2.3 Exit Codes and Output Destinations

- 0: success. The report is written to stdout
- 1: structured error. A single line of JSON `{"error":{"code":"...","category":"...","message":"..."}}` is written to stderr. Nothing is written to stdout
- 2: usage error (§2.2)

### 2.4 Order of Processing

Processing must be performed in the following order, and the first failure determines the error:

1. Argument syntax (§2.2)
2. Validation of argument values: a leading `-`, p > 1 or r > 1 is `invalid_argument / invalid_range`
3. Reading the input file (`file_not_found` / `io_error`)
4. Container parsing and track selection (§3)
5. Sample locations (§3.3), then presentation times (§3.2)
6. Sample description and configuration record (§3.4), in the order the provisions of §3.4 are written
7. Splitting into requests and decoding, request by request in order (§4)
8. Detection (§5)
9. Verification (§7)
10. Output of the report (§6)

### 2.5 Determinism

- For the same input bytes and the same arguments, the report must be byte-identical. black must not read the clock, locale, environment or thread count for anything that affects the report. The number of worker threads (§4.3) decides only how the work is scheduled: the report, and the error returned on failure, must be the same for any number of them

### 2.6 Telemetry

- The usage record common to all components is written with the tool name `black`. It does not affect the report or the exit code
- A run that returns the report is recorded with status `completed`; a run that ends in a structured error or a usage error is recorded with status `failed` and its category and code

## 3. Entry: Container Parsing and Track Selection

### 3.1 General Rules

- The format judgment, box parsing, track enumeration, track selection and the reading of `mdhd` (timescale), `elst` (E), `stsd`, `stts`, `ctts`, `stsc`, `stsz` and `stco` / `co64` follow the frame specification §3.1 to §3.3 and §4.2 unchanged, including the error returned for each failure
- **`stss` is not read.** black does not use sync samples (§4.1)
- If the selected track has 0 samples, it is `corrupt_file / no_keyframe` (the same as frame)

### 3.2 Presentation Times

- dts_i, cto_i, raw_pts_i and E are as defined in the frame specification §4.2. N is the number of samples
- **Presentation order**: the samples are sorted in ascending order of raw_pts, and samples with equal raw_pts in ascending order of sample index. The sample at position j (0 <= j < N) of this order is written σ(j)
- **Ticks**: t_j = raw_pts_σ(j) − E for 0 <= j < N, and t_N = t_(N−1) + δ, where δ is the `stts` delta of the sample σ(N−1) (0 if `stts` does not cover that sample). The picture at position j occupies the interval [t_j, t_(j+1)) in units of 1/timescale
- Ticks may be negative. The edit list is used only for the shift by E; pictures outside the edited range are examined like any other (§11 open issue 2)
- All of this is integer arithmetic. An overflow of 64-bit signed arithmetic is `corrupt_file / invalid_header`

### 3.3 Sample Locations

- The byte range of every sample is derived from `stsc`, `stsz` and `stco` / `co64`. The `stsc` entry that applies to chunk c (1-based) is the last entry in table order whose first_chunk is c or less; if there is none, samples_per_chunk = 1 and sample_description_index = 1 (the same rule as frame)
- If the chunks are exhausted before all N samples are located, or a sample's byte range extends beyond the end of the file, it is `corrupt_file / truncated`

### 3.4 Sample Description and Configuration Record

- If the sample_description_index of a sample is 0 or exceeds the number of `stsd` entries, it is `corrupt_file / invalid_header`
- **All samples must refer to the same sample description.** If they do not, it is `unsupported_format / unsupported_format` (§11 open issue 3)
- If the fourcc of that entry is not `avc1`, it is `unsupported_format / unsupported_codec`
- The extraction of the configuration record (`avcC`) follows the frame specification §3.5 unchanged, including the errors

## 4. Decode Delegation

### 4.1 Splitting into Requests

- The backend is batch-style and a request must start at an IDR access unit (backend contract §3, §7.7). black therefore splits the samples, in decoding order (sample index order), into consecutive requests
- **Request start**: sample 0 is a request start. A later sample is a request start if and only if it contains a NAL unit whose nal_unit_type is 5. This is judged by walking the sample from its first byte as length-prefixed NAL units (the NAL length size of the configuration record): the walk stops at the end of the sample, at a length of 0, or at a length that extends beyond the sample; only NAL units seen before the walk stops are considered
- A request is a request start together with all following samples up to (not including) the next request start
- black does not judge whether a sample is a valid IDR access unit; that is the backend's job. If sample 0 is not an IDR access unit, the backend's `unsupported_format / non_idr_start_not_supported` is returned
- The memory used at one time is that of the requests being processed at that time: one request with one worker thread, and otherwise up to as many requests as there are worker threads (§4.3). An input with a long interval between IDR access units needs correspondingly more memory (§11 open issue 1)

### 4.2 Request and Response

- Each request is passed as { codec: `h264`, config: the configuration record, access_units: { data: the sample bytes, pts: raw_pts_i, dts: dts_i } for each sample of the request, timescale }. No deadline is set
- An error returned by the backend must be returned unaltered (category, code)
- **Order of errors**: the outcome must be the one obtained by processing the requests one after another in sample order, checking the frames of each response in the order the backend returned them (the two provisions below), and ending at the first error. This holds also when requests are processed side by side (§4.3): the error of a later request is never returned in place of the error of an earlier one
- The response must contain exactly one frame for each access unit of the request, each source_index appearing once, and each frame must satisfy width >= 1, height >= 1, and for its Y plane stride >= width and length >= stride × height. A response that does not is `verification_failed / mismatch`
- **width, height and full_range must be identical for all frames of the track.** If they are not, it is `unsupported_format / unsupported_format`. W and H below are this width and height

### 4.3 Worker Threads

- The requests are independent of one another (each starts at an IDR access unit and carries the configuration record), so black may process several of them at the same time on worker threads. Processing a request is: building it, passing it to the backend, checking the response (§4.2), and counting the black pixels of its pictures (the two counts of §7)
- The number of worker threads is the parallelism the operating system reports as available to the process (1 if it cannot be read). There is no option to set it in this version
- Each request is decoded on the one thread that processes it; the backend is asked not to use worker threads of its own for it
- When there are fewer requests than worker threads, the remaining threads count the pictures of a request side by side
- A request after one that has failed need not be processed. A worker thread that cannot be started is not an error: the other threads do its work
- None of this may change the report or the error returned (§2.5, §4.2)

## 5. Definition of Detection

### 5.1 Black Pixel and Black Picture

- Only the Y (luma) plane of the display region (W × H samples) is examined. Chroma is not examined
- **Luma threshold T**: for limited range (full_range = false), T = 16 + floor(p × 219). For full range (full_range = true), T = floor(p × 255)
- **Black pixel**: a pixel whose luma value Y satisfies Y <= T
- **Black picture**: with B the number of black pixels of the picture, the picture is black if and only if B / (W × H) >= r
- p and r are the decimal numbers given as arguments, and the floor and the comparison are evaluated **exactly** in integer arithmetic (with p = P / 10^k, floor(P × 219 / 10^k); with r = R / 10^k, B × 10^k >= R × W × H). Binary floating point must not be used for a judgment

### 5.2 Parameters

| Parameter | Default | Range | Meaning |
|---|---|---|---|
| p (`--pixel-threshold`) | 0.10 | 0 <= p <= 1 | The position of the luma threshold within the luma range (§5.1) |
| r (`--picture-ratio`) | 0.98 | 0 <= r <= 1 | The minimum ratio of black pixels for a picture to be black |
| D (`--min-duration`) | 2.0 | D >= 0 | The minimum duration, in seconds, of a reported segment |

- The defaults and the formulas of §5.1 are aligned with ffmpeg `blackdetect` (`pixel_black_th`, `picture_black_ratio_th`, `black_min_duration`). With the defaults, T = 37 for limited range and T = 25 for full range
- With r = 0 every picture is black. With p = 1 and limited range, T = 235, and a pixel above 235 is not black

### 5.3 Segments

- A **run** is a maximal sequence of consecutive black pictures in presentation order: positions [s, e) with 0 <= s < e <= N, where every picture at positions s to e − 1 is black, the picture at s − 1 (if any) is not black and the picture at e (if any) is not black
- The run spans the ticks [t_s, t_e) (§3.2). **A run that reaches the last picture ends at t_N, that is, it includes the duration of the last picture**
- A run is **reported as a segment** if and only if (t_e − t_s) / timescale >= D, evaluated exactly (with D = d / 10^k, (t_e − t_s) × 10^k >= d × timescale)
- Positions and ticks are the authoritative values. Seconds in the report are derived from them (§6)

### 5.4 Measured Value Reported Alongside

- For each segment, `min_black_ratio` is the smallest B / (W × H) among its pictures. It shows the margin against r

## 6. Report

- On success the report is written to stdout in the format given by `--format`. The JSON skeleton:

```json
{
  "input": { "path": "...", "track_index": 0, "codec_name": "h264", "backend_id": "omva-cpu-h264", "width": 64, "height": 48, "range": "limited", "timescale": 10240, "frames": 35, "duration": 3.500000 },
  "parameters": { "pixel_threshold": 0.1, "luma_threshold": 37, "picture_ratio": 0.98, "min_black_pixels": 3011, "min_duration": 0.3 },
  "segments": [
    { "start_frame": 10, "end_frame": 20, "frames": 10, "start_pts": 10240, "end_pts": 20480, "start": 1.000000, "end": 2.000000, "duration": 1.000000, "min_black_ratio": 1.000000 }
  ],
  "summary": { "segment_count": 1, "black_frames": 10, "total_black_duration": 1.000000, "black_ratio": 0.285714 },
  "verified": true,
  "checks": [
    { "name": "frame_count", "expected": "35", "actual": "35", "ok": true }
  ]
}
```

- Definitions of the fields:
  - `input.track_index` is the 0-based index of the selected track among all tracks (the same as frame). `input.backend_id` is the value the backend returned. `input.range` is `limited` or `full`. `input.frames` is N. `input.duration` is (t_N − t_0) / timescale
  - `parameters.pixel_threshold`, `picture_ratio` and `min_duration` are the values as interpreted, written as decimal numbers without loss (the integer part without leading zeros, the fractional part without trailing zeros, at least one fractional digit). `parameters.luma_threshold` is T. `parameters.min_black_pixels` is the smallest B for which a picture is black, ceil(r × W × H)
  - `segments` is in ascending order of start. With no segment it is an empty array (this is not an error). `start_frame` and `end_frame` are the positions s and e in presentation order (e is exclusive), `frames` is e − s. `start_pts` and `end_pts` are the ticks t_s and t_e. `start`, `end` and `duration` are t_s / timescale, t_e / timescale and (t_e − t_s) / timescale
  - `summary.black_frames` is the sum of `frames` over the reported segments. `summary.total_black_duration` is the sum of (t_e − t_s) over the reported segments divided by timescale. `summary.black_ratio` is that sum divided by (t_N − t_0), and 0 if t_N − t_0 is 0
- Seconds and ratios are written with exactly 6 fractional digits, rounded half away from zero from the exact rational value. A negative value has a leading `-`
- XML takes `black` as the root element with the attribute `verified`, and represents input / parameters / segments / summary / checks by elements and attributes carrying the same names and values as JSON (the manner of silence)
- CSV has no header. The rows are, in this order: one `input` row, one `parameters` row, one `segment` row per segment, one `summary` row, one `check` row per check (name, expected, actual, ok) and one `verified` row. The columns of each row are the fields of the JSON object in the order of the skeleton above

## 7. Verification

- Detection is performed twice by independent methods and cross-checked, and only then reported. The following are recorded as `checks` (name / expected / actual / ok):
  - `frame_count`: expected = N (the number of samples declared by `stsz`), actual = the number of decoded pictures examined. ok is exact agreement
  - `black_recount`: the black pixels of every picture are counted twice. The first count compares each luma value with T. The second count builds a 256-bin histogram of the luma values and sums the bins 0 to T. expected = the total of the first counts over all pictures, actual = the total of the second counts. ok requires agreement for every picture, and that every histogram sums to W × H
  - `segments_rescan`: the segments are derived twice. The first scan walks the pictures in presentation order with a state machine and applies the duration rule of §5.3 as written. The second scan collects the positions of the black pictures, groups consecutive positions, and applies the duration rule as a comparison against the minimum number of ticks ceil(d × timescale / 10^k). expected = the number of segments of the first scan, actual = that of the second scan. ok is complete agreement of the sequences of (s, e)
  - `segments_consistency`: the segments are in ascending order, do not overlap or touch, lie within 0 <= s < e <= N, consist only of black pictures, are bounded by non-black pictures or the ends of the track, and the sum of their lengths agrees with `summary.black_frames`. expected = `consistent`, actual = `consistent` or `inconsistent`
- Success is returned with `verified: true` only when every check is ok. If even one is not, no report is returned, and the failure is `verification_failed / mismatch` (a report that fails verification is not returned)

## 8. Error Classification

Error codes are those of the OMVA Error Taxonomy Registry (0.3) §4. Exit codes follow §2.3.

### 8.1 Referenced Codes and Their Occurrence Conditions

| category | code | Occurrence condition in black |
|---|---|---|
| io_error | file_not_found | The input path does not exist |
| io_error | io_error | The input could not be read for another reason |
| unsupported_format | unsupported_format | The input is not judged to be MP4/MOV (frame §3.1). The samples do not all refer to the same sample description (§3.4). width, height or full_range is not identical for all frames (§4.2) |
| unsupported_format | no_video_track | There is no video track |
| unsupported_format | unsupported_codec | The fourcc of the sample description is not `avc1` |
| corrupt_file | truncated / invalid_header / missing_required_box | Container parsing failures as defined in the frame specification §3 and in §3.2 to §3.4 of this document |
| corrupt_file | no_keyframe | The selected track has 0 samples |
| invalid_argument | invalid_range | p, r or D has a leading `-`, or p > 1, or r > 1 |
| invalid_argument | track_out_of_range | `--track` exceeds the number of video tracks |
| verification_failed | mismatch | A check of §7 is not ok, or a response of the backend does not satisfy §4.2 |
| (as returned) | (as returned) | Every error of the backend is returned unaltered (backend contract §9): `non_idr_start_not_supported`, `unsupported_profile`, `unsupported_chroma_format`, `unsupported_bit_depth`, `dimensions_exceeded`, `interlaced_not_supported`, `truncated`, `invalid_bitstream`, `invalid_request` and others |

### 8.2 Codes Newly Defined in this Specification

- None. Registry 0.3 only adds black to the components that use the codes of §8.1

## 9. Conformance Tests

Two sets of tests exist.

- **Unit tests** in `src/measure/black.rs` and `src/black.rs` (30 tests, run by `cargo test`; they need nothing but cargo). They build their inputs by hand (I_PCM pictures and skipped pictures), so every luma value and every tick is chosen by the test
- **Acceptance tests** in `tests/black/run_tests.py` (22 cases; they need cargo, ffmpeg and ffprobe with libx264, and are not run by the repository's CI). They build their inputs at run time with ffmpeg; nothing is committed. For each input the script decodes the Y planes with ffmpeg (single thread, no range conversion), reads the packet times with ffprobe, rebuilds the **whole report** from the definitions of §3.2 and §5 to §7 in exact rational arithmetic, and compares it with the report of black field by field, including the order of the fields

What the comparison of a whole report covers is what the report exposes: which pictures are black (through the segments, in particular with D = 0, where every run is reported), the total number of black pixels of the track (`black_recount`), `min_black_ratio` of each segment, the positions, ticks and seconds of each segment, the parameters as interpreted, and the summary. The number of black pixels of each single picture is not in the report, so it is confirmed only through these.

| Subject | What is confirmed | Where |
|---|---|---|
| §5.1 Knife edges of the luma value | A luma value of exactly T is black and T + 1 is not, for limited and for full range | Unit tests (hand-built pictures) |
| §5.1 Knife edges of the ratio | A picture with exactly `min_black_pixels` black pixels is black and one fewer is not | Unit tests; acceptance case `exact_ratio` (r at the 18-digit truncation of one picture's share, and the next value) |
| §5.1 to §5.3 Definition | The whole report agrees with the independent computation, with D omitted, D = 0, and values of D on both sides of a run's duration | Acceptance cases `runs_and_minimum_duration`, `all_black`, `no_black`, `odd_size` |
| §5.1 Range | Limited and full range use their own T; sweeps of p and r, including r = 0.999999999999999999 | Acceptance cases `full_range`, `limited_range_thresholds` |
| §3.2 Presentation order | An input with B pictures, whose runs differ between decoding order and presentation order, is reported in presentation order | Acceptance case `presentation_order`; unit tests |
| §3.2 Ticks | A rate of 24000/1001, and an input whose pictures have unequal durations, with D one tick on either side of a run | Acceptance cases `ntsc_rate`, `variable_durations` |
| §4.1 Requests | Inputs with several IDR access units, an input whose only IDR access unit is the first sample, and an open-GOP input with non-IDR I pictures give the same result as the definition | Acceptance cases `several_idr`, `single_idr`, `open_gop` |
| §2.5, §4.2, §4.3 Worker threads | The JSON report is identical for 0, 1, 2, 3, 4, 8 and 64 worker threads, on an input with seven requests and on an input with one request; on an input with two failing requests, the error of the first one in sample order is returned for 1, 2, 3, 4, 8 and 64 worker threads, 20 times each; work handed to several threads returns its results by index, and every piece before the one that ends the work is done | Unit tests (hand-built pictures) |
| §7 The two counts | Both counts agree with a sample-by-sample count on pseudo-random planes whose widths are and are not multiples of four, for eight values of T including 0 and 255 | Unit tests |
| §5.3 End of track | A run that reaches the last picture ends at t_N | Unit tests; acceptance cases `runs_and_minimum_duration`, `blackdetect_difference` |
| §3.1 Container and track | MOV; a file with an audio track and two video tracks, with `--track` omitted, 1, 2 and 3 | Acceptance cases `mov_container`, `second_video_track` |
| §6 Report | XML and CSV carry the values of JSON; the report is byte-identical across runs and environments; the last of a repeated option takes effect; `--name=value` | Acceptance cases `formats`, `repeatable` |
| §7 Verification | All four checks are present and ok in every compared report | Every acceptance case that compares a report |
| §2.2 Usage errors | 23 argument lists give exit code 2 and a single line that is not JSON | Acceptance case `usage_errors`; unit tests |
| §2.4, §8 Errors | `invalid_range` is returned before the file is opened; boundary values are accepted; `file_not_found`, `unsupported_format` (empty file), `no_video_track`, `unsupported_codec`, `truncated`, `interlaced_not_supported`, `unsupported_profile`, `track_out_of_range` occur under their conditions | Acceptance cases `argument_values`, `input_errors`, `second_video_track`; unit tests |
| §2.6 Telemetry | The report and the exit code are unchanged with the usage record on; a successful run is recorded as `completed`, a failed one with its category and code; the input path is not recorded | Acceptance case `usage_record` |
| §10 Comparison | The differences from ffmpeg `blackdetect` stated in §10 point 1 are observed as stated | Acceptance case `blackdetect_difference` |

That the acceptance tests detect a wrong implementation was checked once by breaking the reference implementation in five ways (decoding order instead of presentation order; T larger by 1 for limited range; `>` instead of `>=` for the ratio; a track end without the duration of the last picture; the limited-range formula used for full range). Each was detected (by 12, 14, 6, 16 and 1 of the 22 cases).

Damaged input was also checked once, outside the test script: 900 damaged copies of one small input (1 to 4 random bytes overwritten; cut at a random length; 4 bytes replaced by an extreme 32-bit value; 300 of each) all ended with exit code 0 or with a structured error (`truncated` 312, `invalid_bitstream` 283, `missing_required_box` 4, success 301). None crashed and none ran longer than 60 seconds. This was done with the implementation of version 0.1-draft. With worker threads (0.2-draft) it was done again in the same three ways on 900 damaged copies of a 96×64 input with nine requests, on a machine with 4 processors: none crashed, and for every copy the exit code, the standard output and the standard error were identical to those of a build that processes the requests one at a time (success 318, `truncated` 421, `invalid_bitstream` 150, four others 11).

Not covered by any test: `io_error` other than `file_not_found`, `verification_failed / mismatch` (no input is known that makes a check fail), an input with more than one sample description, and the backend errors other than the two named above.

## 10. Points Better than ffmpeg (blackdetect)

Measured with ffmpeg 6.1.1 (`blackdetect`), the version available where this specification was drafted. It has not been measured with other versions.

1. **The end of the track**: when a black run reaches the last picture, `blackdetect` reports `black_end` as the time of the last picture, so the reported run is short by the duration of that picture (a 0.5-second run of 5 pictures at 10 pictures per second at the end of a track is reported as `black_end:3.4 black_duration:0.4` where the pictures occupy 3.0 to 3.5). black ends the run at t_N (§5.3), so the duration includes the last picture, and the minimum-duration rule is applied to the real duration. Two consequences were measured: a single black picture at the end of a 30-pictures-per-second track is reported by `blackdetect` (with `d=0`) as `black_start:0.966667 black_end:0.966667 black_duration:0`; and a run of 3 black pictures (0.1 seconds, 0.9 to 1.0) at the end of such a track is **not reported** by `blackdetect` with `d=0.1`, while black with D = 0.1 reports it (positions 27 to 30, duration 0.100000)
2. **Verification**: the result is derived twice by independent methods and cross-checked, and a report that fails is not returned (§7). `blackdetect` has no self-check
3. **Exact boundaries**: positions (pictures) and ticks are reported as integers, and seconds are derived from them. `blackdetect` prints seconds only
4. **Self-description**: the parameters as interpreted, the integer luma threshold T, the range (limited / full) it was derived from and the minimum number of black pixels are in the report. The log lines of `blackdetect` carry none of them
5. **Exact judgment**: the thresholds are evaluated in decimal integer arithmetic (§5.1), so a judgment never depends on binary floating-point rounding
6. **Structured failure**: failures are returned as registry codes. `blackdetect` writes log lines

## 11. Open Issues

1. **Memory and a sequential decode API**: one request holds every decoded picture between two IDR access units, so the peak memory grows with the IDR interval, and up to as many requests as there are worker threads are held at once (§4.3). Measured on 300 pictures of 1920×1080 (libx264, 30 pictures per second, on a machine with 4 processors, measured with ffmpeg 6.1.1 on the same machine): 973.6 MB when the only IDR access unit is the first sample (about 3.1 MB per picture held), 426 to 432 MB with an IDR access unit every 30 pictures (122.8 MB in version 0.1-draft, which processed one request at a time). `blackdetect` used 75 MB with one thread and 107 MB with its default threads on both files. A sequential (streaming) form of the backend contract (backend contract §14) would remove the dependence on the IDR interval
2. **Edit list**: only the shift by E is applied. Pictures that an edit list excludes from presentation are examined and reported like any other, with their shifted (possibly negative) times. ffmpeg drops such pictures. Proposal: decide together with cut, which owns the trimming semantics
3. **More than one sample description**: rejected in this version (§3.4). No input with this property was available to verify against
4. **Speed**: on the two 1920×1080 inputs of issue 1, on a machine with 4 processors, three runs each, taken in turn with ffmpeg 6.1.1. With an IDR access unit every 30 pictures, black took 1.12 to 1.18 seconds; `blackdetect` took 1.06 to 1.14 seconds with one thread and 0.60 to 0.71 seconds with its default threads. With a single IDR access unit, black took 3.09 to 3.73 seconds; `blackdetect` took 1.14 to 1.49 seconds with one thread and 0.63 to 0.82 seconds with its default threads. black is therefore about as fast as single-threaded ffmpeg on the first input (1.7 to 1.9 times slower than ffmpeg with its default threads) and about 2.5 to 2.9 times slower on the second (about 5 times slower than ffmpeg with its default threads), where the whole track is one request and is decoded on one thread (§4.3). For comparison, the implementation of version 0.1-draft, before the backend's speed-up, took 7.6 to 8.2 seconds on both inputs in the same session. Measured on one machine and two inputs only; not measured with other numbers of processors
5. **Other codecs and formats**: the acceptance range is that of the backend (H.264, 4:2:0, 8-bit, progressive)
6. **Declared sample counts**: memory is allocated in proportion to the number of samples the tables declare, and a sample of size 0 occupies no bytes of the file, so a crafted file can declare far more samples than its size suggests and exhaust memory before any error is returned. frame reads the same tables and has the same weakness. Proposal: define one bound common to the components that read sample tables (for example, reject a sample of size 0 or a sample count larger than the file length) in the frame specification, and follow it here

## 12. Versioning Policy

- The version of this document is `major.minor`. Additions that do not break existing users (a new report field, a new check) raise the minor version; a change to the definition of §5, to the meaning of a report field or to an error condition raises the major version
- While in draft the document may change without notice; changes are recorded in the Change History

## Change History

- 0.1-draft (2026-12-18): first version
- 0.2-draft (2026-12-18): requests are processed on worker threads (§4.3 added; §2.5, §4.1 and §4.2 state that the report and the error returned do not depend on the number of threads, and that memory is that of up to as many requests as there are worker threads). The definition of detection, the report and the error conditions are unchanged. Measurements of §11 taken again after the backend's speed-up
