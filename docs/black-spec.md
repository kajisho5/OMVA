# OMVA black (Black Frame Detection) Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA black Contract Specification |
| Version | 0.11-draft (2027-01-02) |
| Status | **Draft, unpublished**. The third component of Stage 3 (Measure and Adjust) of the Overall Design, and the first component that consumes multi-frame decoding. It stands on the backend contract specification (video-decode-backend-spec) 0.9 |
| Reference implementation | `src/measure/black.rs` (the measurement, a module of the `omva` library) and `src/black.rs` (the command line and the output formats), with `src/movie.rs` (what the movie shows), `src/picture.rs` (what black shares with frame) and `src/video.rs` (both decoders). Rust, no external crates |
| Primary standard references | ISO/IEC 14496-12 (ISO BMFF), ISO/IEC 14496-15 (avcC, hvcC and the NAL length format), ITU-T H.264 and H.265, H.262, RFC 6386 (VP8), the specifications of AV1 and VP9 (decoding is delegated to the backend contract specification) |
| Referenced documents | Overall Design v0.3, movie model specification v0.6 (reading the file, and when the movie shows a picture), frame contract specification 0.3 (track selection and configuration record), backend contract specification 0.9, OMVA Error Taxonomy Registry 0.8, silence specification v0.1 (the model for the verification design and the report) |

## 1. Positioning of this Specification

- black **detects the intervals in which the video is (almost) black** in a video track of an MP4/MOV file in H.264, HEVC, AV1, VP9, VP8, MPEG-2, FFV1, Motion JPEG, PNG, Hap, H.261, Theora or without compression, or of an animation in GIF, PNG or WebP, and reports them. Its responsibility is limited to "detecting black intervals and reporting their measured boundaries". Cutting the intervals out is the responsibility of cut; black does not do it
- black **creates no output file**. The deliverable is the report only, and the input file is never rewritten
- black reports on **every picture that the movie shows** of the track, at the time at which it is shown. Pictures that an edit list hides, as in a file that was cut without re-encoding, are not on the screen and do not count. A picture is examined unless those already examined show that no segment can contain it (§4.4)
- It follows the flow common to all components: **entry probe (actual measurement) → execution with measured values → exit verification**. Because there is no output file, the target of the exit verification is the detection result itself (§7)
- The definition of detection is §5 of this document. Agreement with the output of ffmpeg `blackdetect` is not the definition. For comparability during the migration period, the default values of the parameters and the judgment formulas are deliberately aligned with `blackdetect` (§5.2)
- Axes on which this component is better than `blackdetect`: §10. Axes on which it is worse, stated explicitly: it is slower when every picture has to be examined (`--min-duration 0`: 1.4 times with frequent IDR access units, 4.2 times when the only IDR access unit is the first sample), and with a single IDR access unit also with the default minimum duration (1.5 times; §11 open issue 4); the input is limited to H.264 (profiles and formats the backend declares) in MP4/MOV
- Normative wording: provisions written with "**must**" / "**must not**" are mandatory conditions of conformance

## 2. Interface

### 2.1 Invocation

```
black [--format <format>] [--track <n>] [--pixel-threshold <p>] [--picture-ratio <r>] [--min-duration <seconds>] <input file>
```

- Every option accepts both the `--name value` form and the `--name=value` form. An option may be given more than once, in which case the **last one** takes effect
- `--format` is one of `json` / `xml` / `csv` (case-sensitive). `json` if omitted
- `--track` is the 1-based number of the video track, counted among video tracks only. `1` if omitted (the same meaning as in the frame specification §3.2)
- `--pixel-threshold` is p, `--picture-ratio` is r, `--min-duration` is D. Their meaning, defaults and ranges are given in §5.2

### 2.2 Argument Syntax Errors (usage errors)

In the following cases an error of the category `usage` is returned (Registry §3.1), and the exit code is 2:

1. An unknown option, or an argument other than a lone `-` that begins with `-` and is not the value of an option
2. An option that requires a value has none
3. The value of `--format` is not one of `json` / `xml` / `csv`
4. The value of `--track` is not a string of decimal digits, is `0`, or does not fit in 64 bits
5. The value of `--pixel-threshold`, `--picture-ratio` or `--min-duration` does not match the numeric grammar: an optional leading `-`, an integer part of 1 to 12 decimal digits, and an optional fractional part (`.` followed by 1 to 18 decimal digits). Exponential notation is not permitted
6. The number of positional arguments is not exactly 1

A value with a leading `-` matches the grammar and is then rejected as an out-of-range value (§2.4 step 2). This boundary between usage and invalid_argument is the one the Registry §3.5 defines and the frame specification uses. The silence specification classifies a non-numeric value as invalid_range; black does not follow it.

### 2.3 Exit Codes and Output Destinations

- 0: success. The report is written to stdout
- 1: structured error. A single line of JSON `{"error":{"code":"...","category":"...","message":"..."}}` is written to stderr, with `details` under the conditions of the frame specification §10. Nothing is written to stdout
- 2: usage error (§2.2)

### 2.4 Order of Processing

Processing must be performed in the following order, and the first failure determines the error:

1. Argument syntax (§2.2)
2. Validation of argument values: a leading `-`, p > 1 or r > 1 is `invalid_argument / invalid_range`
3. Opening the input file (`file_not_found` / `io_error`)
4. Reading the file and selecting the track (§3.1)
5. The pictures and their times (§3.2)
6. Sample entry and configuration record (§3.3), in the order the provisions of §3.3 are written
7. Splitting into requests, choosing the pictures and decoding them (§4). Of several errors, §4.2 states which one is returned
8. Detection (§5)
9. Verification (§7)
10. Output of the report (§6)

### 2.5 Determinism

- For the same input bytes and the same arguments, the report must be byte-identical. black must not read the clock, locale, environment or thread count for anything that affects the report. The number of worker threads (§4.3) decides only how the work is scheduled: the pictures that are examined (§4.4), the report, and the error returned on failure must be the same for any number of them

### 2.6 Telemetry

- The usage record common to all components is written with the tool name `black`. It does not affect the report or the exit code
- A run that returns the report is recorded with status `completed`; a run that ends in a structured error or a usage error is recorded with status `failed` and its category and code

## 3. Entry: Reading the File and Selecting the Track

### 3.1 Reading the File and Selecting the Track

- Both follow the frame specification §3.1 and §3.2 unchanged, including the error returned for each failure and their order. The file is thus read with the movie model, also if it is fragmented
- The sync flags of the file are not used (§4.1)

### 3.2 Pictures and Their Times

- **What counts**: the pictures of the selected track that the movie shows, at the times at which it shows them (movie-model-spec.md §4). A picture that it does not show does not count, also if it has to be decoded because other pictures refer to it. A picture that it shows more than once counts each time
- **Presentation order**: the pictures are numbered in the order in which they appear. N is their number. The picture at position j (0 <= j < N) appears at t_j and is shown until u_j. u_j = t_(j+1), except where the movie shows nothing of the track between the two (a **pause**). A last picture without a duration (movie-model-spec.md §4.1) is examined as well. For it, u_j = t_j
- **Ticks**: t_j and u_j are counted in units of 1/timescale seconds. timescale is the timescale of the track if all t_j and u_j are whole numbers of its units. Otherwise it is the rate n of movie-model-spec.md §4.3. This happens if an edit list delays or cuts the track at a time that lies between two units of its timescale
- An edit list that repeats the media too often is refused (movie-model-spec.md §4.4)
- All of this is integer arithmetic

### 3.3 Sample Entry and Configuration Record

- **All samples of the track must use the same sample entry.** If they do not, it is `unsupported_format / unsupported_format` (§11 open issue 3)
- The check of the type of the entry (`avc1`, `hvc1`, `hev1`, `av01` or `vp09`) and the extraction of the configuration record (`avcC`, `hvcC`, `av1C`, `vpcC`) follow the frame specification §3.3 unchanged, including the errors

## 4. Decode Delegation

### 4.1 Splitting into Requests

- A request must start at an IDR access unit (backend contract §7.7), and requests do not depend on one another. black therefore splits the samples, in decoding order (sample index order), into consecutive requests, so that several of them can be processed side by side (§4.3)
- **Request start**: the first sample of the track is a request start. A later sample is a request start if and only if it contains a NAL unit whose nal_unit_type is 5, or with HEVC 16 to 20 (an IDR or BLA picture). A CRA picture (21) is no request start, because pictures behind it may refer to those in front of it. With AV1 it is a sample whose first frame is a shown key frame with a sequence header in front of it, with VP9 one that begins with a key frame, and with VP8 one with a key frame that is shown. With MPEG-2 it is a sample with a sequence header and the I picture of a closed group (backend contract §7.9 to §7.11). For H.264 and HEVC this is judged by walking the sample from its first byte as length-prefixed NAL units (the NAL length size of the configuration record): the walk stops at the end of the sample, at a length of 0, or at a length that extends beyond the sample; only NAL units seen before the walk stops are considered
- A request is a request start together with the following samples up to the last one in front of the next request start that the movie shows. If the movie shows none of the samples between two request starts, there is no request for them
- black does not judge whether a sample is a valid IDR access unit; that is the backend's job. If a request starts with the first sample of the track and this is not an IDR access unit, the backend's `unsupported_format / non_idr_start_not_supported` is returned
- The decoder lends each picture of a request for the time of the examination (backend contract §6.3). In memory are, for each worker thread, the reference pictures of at most three requests: the one in progress, the next one, and the first one of the next group (§4.4), and up to two pictures more than there are threads that work on the same request (§4.3). This depends neither on the number of pictures nor on the distance between two IDR access units. In addition, there is a list of some 16 to 32 bytes for each picture that the movie shows, unless there are too many of them (§4.4). The input file is read sample by sample, when the decoder needs the next one

### 4.2 Request and Response

- Each request is passed in the sequential form (backend contract §6.3) as { codec: `h264`, `hevc`, `av1`, `vp9`, `vp8` or `mpeg2video`, config: the configuration record, access_units: the sequence of { data: the sample bytes, pts: the composition time, dts: the decode time } for each sample of the request that is to be decoded (§4.4), timescale: that of the track }. No deadline is set
- An error returned by the backend must be returned unaltered (category, code)
- **Order of errors**: of the pictures that are decoded, the first one in sample order that gives an error (one of the backend's, or one of the two provisions below) determines the error. This holds also when requests are processed side by side (§4.3), and when the first picture of a request is decoded ahead of the request in front of it (§4.4): a later error is never returned in place of an earlier one. What is wrong with a picture that is not decoded is not noticed. With `--min-duration 0`, every picture that the movie shows is examined
- For each access unit, the backend must lend the Y plane of its frame, with width >= 1, height >= 1, stride >= width and at least stride × (height − 1) + width bytes. A response that does not satisfy this is `verification_failed / mismatch`
- **width, height and full_range must be identical for all pictures that are decoded.** If they are not, it is `unsupported_format / unsupported_format`. W and H below are this width and height

### 4.3 Worker Threads

- The requests are independent of one another (each starts at an IDR access unit and carries the configuration record), so black may process several groups of them (§4.4) at the same time on worker threads. One thread processes one group: it builds its requests, passes them to the backend, checks the responses (§4.2), and counts the black pixels of the pictures that are examined (the two counts of §7)
- The number of worker threads is the parallelism the operating system reports as available to the process (1 if it cannot be read). There is no option to set it in this version
- A thread that finds no group any more helps with the pictures of a request (backend contract §8). It then decodes and examines pictures before it is certain that they are to be examined. What it finds counts in sample order, and only if a single thread would have decoded the picture: all other results and errors are dropped. Together, no more threads than stated above are at work
- The first picture of a group is also needed by the thread that processes the group in front of it. It is decoded once, by the thread that needs it first, and the other one waits for it
- A group behind one that has failed need not be processed. A worker thread that cannot be started is not an error: the other threads do its work
- None of this may change the report or the error returned (§2.5, §4.2)

### 4.4 Which Pictures Are Examined

To examine a picture is to decode it and to count its black pixels. The report consists of the segments and of what is calculated from them, so a picture that no segment can contain need not be examined. As a segment has a minimum duration, two pictures that are not black exclude everything between them if they are close enough to each other.

- **Settled position**: let t_s be the time at which the position behind the nearest picture in front of j that was examined and is not black appears, or, if there is none within the stretch without a pause that contains j, the beginning of this stretch. Let u be the time at which the nearest such picture behind j appears, or the end of the stretch. The position j is settled if its own picture was examined and is not black, or if u − t_s is less than D. Every run (§5.3) that contains j lies between t_s and u, so that it is too short to be a segment. With D = 0, only the positions of pictures that are not black are settled
- **Open sample**: a sample is open if the movie shows it, it has not been examined, and at least one of its positions is not settled. When black has finished, **no sample must be open**. This, and not the order in which black proceeds, is what makes the report that of a complete examination
- **Groups**: the requests, in order, are divided into groups. A group begins with a request. The following ones belong to it as long as the first picture of each appears behind that of the first request, in the same stretch, and less than D after that one disappears. At most eight follow, so that a long black part is divided among the threads as well. The last one of them begins the next group instead. If there is none, the next request does. (For a sample with several positions, the first one counts. If one of the pictures is not shown, the group ends.) If the first pictures of two groups are not black, everything between them is settled, and no more than these two pictures are decoded
- **Within a group**, in this order:
  1. The first picture of the group is decoded, and examined if it is shown. If neither the movie nor the stream shows it, as VP9 allows, every shown sample of the group counts as open until one has been examined, because the size of the pictures has to be known. If no sample of the group is open now, the group is finished
  2. If the first picture of the next group is open, it is examined. If it gives an error, it is as if it had not been examined; the next group reports the error
  3. For each request of the group, in order: if one of its samples is open, the first picture of the next request of the group is examined if it is open, and then the samples of the request are gone through in decoding order, up to the last one that is open. An open sample is decoded and examined. One that is not open is decoded if it is the first one of the request or if other pictures may refer to it (nal_ref_idc is not 0; backend contract §7.7, §7.8 for HEVC, and §7.9 for AV1 and VP9, which leave nothing out), and is left out otherwise. Which samples are open is determined anew after each picture
- **Too many pictures**: if an edit list repeats the media so often that the movie shows more than twice as many pictures as the track has samples, and 65,536 more, every sample that is shown is open until it is examined. Nothing is settled then, and each request is a group. Otherwise the list of the pictures (§4.1) could take a multiple of the size of the file
- What other groups have found is not used. The pictures that are examined therefore depend on the file and the arguments only (§2.5)

## 5. Definition of Detection

### 5.1 Black Pixel and Black Picture

- Only the Y (luma) plane of the display region (W × H samples) is examined. Chroma is not examined. If the planes are G, B and R (matrix_coefficients 0 with 4:4:4), the luma of BT.709 is formed from them, in the same range and with the same bits (§6.3 of the backend contract specification). G alone would make a magenta picture black
- **Luma threshold T**: for limited range (full_range = false), T = 16 + floor(p × 219). For full range (full_range = true), T = floor(p × 255). If the samples have b bits, more than 8, they are examined with all of them: T = 16 × 2^(b−8) + floor(p × 219 × 2^(b−8)), or T = floor(p × (2^b − 1))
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

- A **run** is a maximal sequence of consecutive black pictures in presentation order without a pause between them: positions [s, e) with 0 <= s < e <= N, where every picture at positions s to e − 1 is black and u_j = t_(j+1) for s <= j < e − 1. The picture at s − 1 (if any) is not black or is followed by a pause, and the same holds for e − 1 and the picture at e
- The run spans the ticks from t_s to u_(e−1) (§3.2). **A run that reaches the last picture, or a pause, includes the time for which its last picture is shown**
- A run is **reported as a segment** if and only if (u_(e−1) − t_s) / timescale >= D, evaluated exactly (with D = d / 10^k, (u_(e−1) − t_s) × 10^k >= d × timescale)
- During a pause the movie shows no picture of the track. Such a time is not black in the sense of this specification, however a player fills it, and it is no part of a segment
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
  "summary": { "segment_count": 1, "black_frames": 10, "total_black_duration": 1.000000, "black_ratio": 0.285714, "examined_frames": 17 },
  "verified": true,
  "checks": [
    { "name": "frame_count", "expected": "35", "actual": "35", "ok": true }
  ]
}
```

- Definitions of the fields:
  - `input.track_index` is the 0-based index of the selected track among all tracks (the same as frame). `input.backend_id` is the value the backend returned. `input.range` is `limited` or `full`. `input.timescale` is the unit of the ticks (§3.2). `input.frames` is N. `input.duration` is the time for which the movie shows the track, the sum of all u_j − t_j divided by timescale; probe reports it as the `duration` of the stream. Only if the movie lacks something that the file has, `input.left_out` follows, an array of texts (mpegts-spec.md §8). The `input` row of CSV always has it as its last column, with `; ` between the texts
  - `parameters.pixel_threshold`, `picture_ratio` and `min_duration` are the values as interpreted, written as decimal numbers without loss (the integer part without leading zeros, the fractional part without trailing zeros, at least one fractional digit). `parameters.luma_threshold` is T. `parameters.min_black_pixels` is the smallest B for which a picture is black, ceil(r × W × H)
  - `segments` is in ascending order of start. With no segment it is an empty array (this is not an error). `start_frame` and `end_frame` are the positions s and e in presentation order (e is exclusive), `frames` is e − s. `start_pts` and `end_pts` are the ticks t_s and u_(e−1). `start`, `end` and `duration` are t_s / timescale, u_(e−1) / timescale and (u_(e−1) − t_s) / timescale. Two segments with a pause between them have the same position as end_frame and start_frame, but other times
  - `summary.black_frames` is the sum of `frames` over the reported segments. `summary.total_black_duration` is the sum of the lengths of the reported segments. `summary.black_ratio` is that sum divided by the time for which the movie shows the track. It is 0 if this time is 0, which happens if the movie shows nothing but a last picture without a duration. `summary.examined_frames` is the number of samples that were examined (§4.4), each counted once
- Seconds and ratios are written with exactly 6 fractional digits, rounded half away from zero from the exact rational value
- XML takes `black` as the root element with the attribute `verified`, and represents input / parameters / segments / summary / checks by elements and attributes carrying the same names and values as JSON (the manner of silence)
- CSV has no header. The rows are, in this order: one `input` row, one `parameters` row, one `segment` row per segment, one `summary` row, one `check` row per check (name, expected, actual, ok) and one `verified` row. The columns of each row are the fields of the JSON object in the order of the skeleton above

## 7. Verification

- Detection is performed twice by independent methods and cross-checked, and only then reported. The following are recorded as `checks` (name / expected / actual / ok):
  - `frame_count`: nothing is missing that the report depends on. expected = the number of samples that the movie shows, each counted once. actual = the number of those that were examined or that cannot matter. This is judged from the finished result, without what was noted while examining: every picture that was not examined is taken as black, and the runs that are long enough are determined with the second scan of `segments_rescan`. A sample that was not examined cannot matter if none of its positions lies in one of them. ok is exact agreement
  - `black_recount`: the black pixels of every examined picture are counted twice. The first count is that of the luma values that are T or less. The second count is that of the values above T, subtracted from W × H. expected = the total of the first counts over the examined pictures, actual = the total of the second counts. ok requires agreement for every picture
  - `segments_rescan`: the segments are derived twice. The first scan walks the pictures in presentation order with a state machine and applies the duration rule of §5.3 as written. The second scan finds the beginning and the end of each run on its own, by comparing each black picture with the one in front of it and the one behind it, and applies the duration rule as a comparison against the minimum number of ticks ceil(d × timescale / 10^k). expected = the number of segments of the first scan, actual = that of the second scan. ok is complete agreement of the sequences of (s, e)
  - `segments_consistency`: the segments are in ascending order, do not overlap, lie within 0 <= s < e <= N, consist only of black pictures without a pause between them, are bounded by non-black pictures, pauses or the ends of the track, and the sum of their lengths agrees with `summary.black_frames`. expected = `consistent`, actual = `consistent` or `inconsistent`
- Success is returned with `verified: true` only when every check is ok. If even one is not, no report is returned, and the failure is `verification_failed / mismatch` (a report that fails verification is not returned)

## 8. Error Classification

Error codes are those of the OMVA Error Taxonomy Registry (0.8) §4. Exit codes follow §2.3.

### 8.1 Referenced Codes and Their Occurrence Conditions

| category | code | Occurrence condition in black |
|---|---|---|
| io_error | file_not_found | The input path does not exist |
| io_error | io_error | The input could not be read for another reason |
| unsupported_format | unsupported_format | The input is not MP4/MOV, or the movie model refuses it with this code (frame specification §3.1). The samples do not all use the same sample entry (§3.3). width, height or full_range is not identical for all frames (§4.2) |
| unsupported_format | external_media_data | The samples of a track lie in another file (movie-model-spec.md §3.2) |
| unsupported_format | no_video_track | There is no video track |
| unsupported_format | unsupported_edit_list | The edit list of the selected track plays a part at another speed than 1.0 (frame specification §3.2), or repeats the media too often (§3.2) |
| unsupported_format | no_samples | The movie shows no picture of the selected track |
| unsupported_format | unsupported_codec | The type of the sample entry is not `avc1`, `hvc1`, `hev1`, `av01` or `vp09`, or the pictures are for Dolby Vision alone (frame specification §3.3) |
| corrupt_file | truncated / invalid_header / missing_required_box | What the movie model refuses with these codes, and an `avcC`, `hvcC`, `av1C` or `vpcC` that is damaged, incomplete or absent (frame specification §3.1, §3.3) |
| invalid_argument | invalid_range | p, r or D has a leading `-`, or p > 1, or r > 1 |
| invalid_argument | track_out_of_range | `--track` exceeds the number of video tracks |
| verification_failed | mismatch | A check of §7 is not ok, or a response of the backend does not satisfy §4.2 |
| (as returned) | (as returned) | Every error of the backend is returned unaltered (backend contract §9): `non_idr_start_not_supported`, `unsupported_profile`, `unsupported_chroma_format`, `unsupported_bit_depth`, `dimensions_exceeded`, `interlaced_not_supported`, `truncated`, `invalid_bitstream` and others |

### 8.2 Codes Newly Defined in this Specification

- None. Registry 0.8 only adds black to the components that use `no_samples`, `unsupported_edit_list` and `external_media_data`

## 9. Conformance Tests

Two sets of tests exist.

- **Unit tests** in `src/measure/black.rs` and `src/black.rs` (35 tests, run by `cargo test`; they need nothing but cargo). They build their inputs by hand (I_PCM pictures and skipped pictures), so every luma value and every tick is chosen by the test
- **Acceptance tests** in `tests/black/run_tests.py` (29 cases; they need cargo, ffmpeg and ffprobe with libx264, and are not run by the repository's CI). They build their inputs at run time with ffmpeg; nothing is committed. For each input the script decodes the Y planes with ffmpeg (single thread, no range conversion), reads the packet times with ffprobe, rebuilds the **whole report** from the definitions of §3.2 and §5 to §7 in exact rational arithmetic, and compares it with the report of black field by field, including the order of the fields. Which pictures were examined is not part of the definition: with D = 0 it must be all of them, and otherwise their number and their black pixels must lie between those of the segments and those of the whole track. For the files with an edit list, when the movie shows which picture is calculated from the numbers with which the edit list was made, and not taken from ffmpeg or ffprobe

What the comparison of a whole report covers is what the report exposes: which pictures are black (through the segments, in particular with D = 0, where every run is reported), the total number of black pixels of the track (`black_recount`, with D = 0), `min_black_ratio` of each segment, the positions, ticks and seconds of each segment, the parameters as interpreted, and the summary. The number of black pixels of each single picture is not in the report, so it is confirmed only through these.

| Subject | What is confirmed | Where |
|---|---|---|
| §5.1 Knife edges of the luma value | A luma value of exactly T is black and T + 1 is not, for limited and for full range | Unit tests (hand-built pictures) |
| §5.1 Knife edges of the ratio | A picture with exactly `min_black_pixels` black pixels is black and one fewer is not | Unit tests; acceptance case `exact_ratio` (r at the 18-digit truncation of one picture's share, and the next value) |
| §5.1 to §5.3 Definition | The whole report agrees with the independent computation, with D omitted, D = 0, and values of D on both sides of a run's duration | Acceptance cases `runs_and_minimum_duration`, `all_black`, `no_black`, `odd_size` |
| §5.1 Range | Limited and full range use their own T; sweeps of p and r, including r = 0.999999999999999999 | Acceptance cases `full_range`, `limited_range_thresholds` |
| §3.2 Presentation order | An input with B pictures, whose runs differ between decoding order and presentation order, is reported in presentation order | Acceptance case `presentation_order`; unit tests |
| §3.2 Ticks | A rate of 24000/1001, and an input whose pictures have unequal durations, with D one tick on either side of a run | Acceptance cases `ntsc_rate`, `variable_durations` |
| §4.1 Requests | Inputs with several IDR access units, an input whose only IDR access unit is the first sample, and an open-GOP input with non-IDR I pictures give the same result as the definition | Acceptance cases `several_idr`, `single_idr`, `open_gop` |
| §2.5, §4.2, §4.3 Worker threads | The JSON report is identical for 0, 1, 2, 3, 4, 8 and 64 worker threads, on an input with seven requests and on an input with one request; on an input with two failing requests, the error of the first one in sample order is returned for 1, 2, 3, 4, 8 and 64 worker threads, 20 times each; an error in the first picture of a request comes behind those of the request in front; for 150 random movies with few key frames, two thirds of them with damaged pictures, the report or the error is the same for 1, 2, 4 and 8 worker threads; work handed to several threads returns its results by index, and every piece before the one that ends the work is done; no more threads than there are free are started | Unit tests (hand-built pictures) |
| §4.4 Settled positions | For 4,000 random lists of pictures with pauses and random knowledge of each picture, a position is settled exactly if no segment contains it when everything unknown is taken as black | Unit tests |
| §4.4 Report | For 150 random movies (whole, cut, with a pause and a part in another place) and five values of D, the segments are those of a complete examination, for 1, 2, 3 and 8 worker threads | Unit tests (hand-built pictures) |
| §4.4 What is left out | How many pictures are examined for several values of D; pictures that no other picture refers to are not decoded, so that damage in them is not met; with an edit list that repeats the movie, everything is examined from the stated number of pictures on, with the same segments | Unit tests (hand-built pictures) |
| §7 The two counts | Both counts agree with a sample-by-sample count on pseudo-random planes of nine sizes, for eight values of T including 0 and 255 | Unit tests |
| §5.3 End of a run | A run that reaches the last picture or a pause includes the time for which its last picture is shown | Unit tests; acceptance cases `runs_and_minimum_duration`, `parts_and_pauses`, `blackdetect_difference` |
| §3.1 Container and track | MOV; a file with an audio track and two video tracks, with `--track` omitted, 1, 2 and 3 | Acceptance cases `mov_container`, `second_video_track` |
| §3.1 Reading the file | A fragmented file gives the report of the original; a file that ffmpeg joined from two recordings, whose samples bring the parameter sets of the second one | Acceptance cases `fragments`, `joined_by_ffmpeg`; unit tests |
| §3.2 What is examined | A file cut without re-encoding, whose movie begins within a picture behind the key frame: the pictures in front of it are not examined. A track that starts late. Pauses, parts in another order, and a part that is shown twice. Times that the timescale of the track cannot express | Acceptance cases `hidden_pictures`, `late_start`, `parts_and_pauses`; unit tests |
| §4.4 Acceptance | In 300 pictures with a key frame in every 15th and a black part of 65, all are examined with D = 0, 120 to 300 with D = 0.2, and 65 to 120 with D = 2; the segments are those of the definition | Acceptance case `left_out` |
| §4.1 Memory | With a single IDR access unit in front of 200 pictures of 1280×720, which take 276 MB together, the peak stays below 60 MB plus 2 MB for each processor | Acceptance case `memory` |
| §6 Report | XML and CSV carry the values of JSON; the report is byte-identical across runs and environments; the last of a repeated option takes effect; `--name=value` | Acceptance cases `formats`, `repeatable` |
| §7 Verification | All four checks are present and ok in every compared report | Every acceptance case that compares a report |
| §2.2 Usage errors | 23 argument lists give exit code 2 and an error of the category `usage` as one line of JSON | Acceptance case `usage_errors`; unit tests |
| §2.4, §8 Errors | `invalid_range` is returned before the file is opened; boundary values are accepted; `file_not_found`, `unsupported_format` (empty file, WAV, MP3, Matroska), `no_video_track`, `no_samples`, `unsupported_edit_list` (another speed), `unsupported_codec`, `truncated`, `interlaced_not_supported`, `unsupported_profile`, `track_out_of_range` occur under their conditions | Acceptance cases `argument_values`, `input_errors`, `second_video_track`, `parts_and_pauses`; unit tests |
| §2.6 Telemetry | The report and the exit code are unchanged with the usage record on; a successful run is recorded as `completed`, a failed one with its category and code; the input path is not recorded | Acceptance case `usage_record` |
| §10 Comparison | The differences from ffmpeg `blackdetect` stated in §10 points 1 and 2 are observed as stated | Acceptance cases `blackdetect_difference`, `hidden_pictures` |

That the acceptance tests detect a wrong implementation was checked by breaking the reference implementation in seven ways: decoding order instead of presentation order; T larger by 1 for limited range; `>` instead of `>=` for the ratio; a track end without the duration of the last picture; the limited-range formula used for full range; runs that go on across a pause; times that ignore the edit list. Each was detected (by 16, 19, 5, 21, 1, 1 and 2 of the 28 cases). The implementation of version 0.2-draft fails in 6 cases: `hidden_pictures`, `late_start`, `parts_and_pauses`, `fragments`, `memory` and `input_errors`. Of 23 further changes of single lines in black and in the one-by-one form of the decoder, the unit tests detected 20 at first and all 23 after three checks had been added. Of 22 changes in the parts that version 0.4 added, they detected 20 at first and all 22 after two checks had been added. The reports of version 0.4 were also compared with those of version 0.3: for 142 files and five values of D, everything is the same but the number of examined pictures and `black_recount`. 120 of these files have black parts at random places and random settings, and 80 of them were cut from others by OMVA or ffmpeg.

Damaged input was also checked, outside the test script: 3,392 damaged copies of three small inputs (nine IDR access units with B pictures; the same cut without re-encoding; the same in fragments), with 1 to 4 random bytes overwritten, cut at a random length, or with 4 bytes replaced by an extreme or a random 32-bit value anywhere in the file or within its `moov` box. All ended with exit code 0 (1,234) or with a structured error (`truncated` 1,175, `invalid_bitstream` 740, `invalid_header` 150, `missing_required_box` 77, eight others 16). None crashed, and none took longer than 5 seconds. For every copy, the exit code, the standard output and the standard error were the same on one processor and on four. Version 0.4 was compared with version 0.3 on 31,067 more damaged copies: whenever both gave a report, the segments were the same. For 1,702 copies only version 0.4 gave a report, because it did not meet the damage, and there was none for which only version 0.3 did.

Not covered by any test: `io_error` other than `file_not_found`, `verification_failed / mismatch` (no input is known that makes a check fail), `external_media_data`, and the backend errors other than the ones named above.

## 10. Points Better than ffmpeg (blackdetect)

Measured with `blackdetect` of ffmpeg 9.1, the latest stable release on 2026-12-24. Point 1 is the same with ffmpeg 6.1.1.

1. **The end of the track**: when a black run reaches the last picture, `blackdetect` reports `black_end` as the time of the last picture, so the reported run is short by the duration of that picture (a 0.5-second run of 5 pictures at 10 pictures per second at the end of a track is reported as `black_end:3.4 black_duration:0.4` where the pictures occupy 3.0 to 3.5). black ends the run when its last picture disappears (§5.3), so the duration includes the last picture, and the minimum-duration rule is applied to the real duration. Two consequences were measured: a single black picture at the end of a 30-pictures-per-second track is reported by `blackdetect` (with `d=0`) as `black_start:0.966667 black_end:0.966667 black_duration:0`; and a run of 3 black pictures (0.1 seconds, 0.9 to 1.0) at the end of such a track is **not reported** by `blackdetect` with `d=0.1`, while black with D = 0.1 reports it (positions 27 to 30, duration 0.100000)
2. **What the movie shows**: `blackdetect` works on the pictures and times that ffmpeg reads from the file, and these are not always those that the movie shows. Three differences were measured
   - If the movie begins within a picture, as it does when a file is cut without re-encoding at a time within a picture, ffmpeg leaves this picture out and shows all others earlier by the time for which it would have been on the screen. In a file that ffmpeg itself had cut at 2.55 s from a recording with 10 pictures per second, all pictures came 0.05 s early, while the sound was in its place. `blackdetect` reported 0 to 0.3 s and 1.4 to 1.8 s there; the movie is black from 0 to 0.35 s and from 1.45 s to its end at 1.95 s
   - A pause counts as black if there is black in front of it and behind it: 0.3 s of black, a pause of 1.0 s and 0.3 s of black were reported as one run of 1.5 s
   - The last picture of a part of an edit list counts with its start only, as at the end of the track (point 1)
3. **Verification**: the result is derived twice by independent methods and cross-checked, and a report that fails is not returned (§7). `blackdetect` has no self-check
4. **Exact boundaries**: positions (pictures) and ticks are reported as integers, and seconds are derived from them. `blackdetect` prints seconds only
5. **Self-description**: the parameters as interpreted, the integer luma threshold T, the range (limited / full) it was derived from and the minimum number of black pixels are in the report. The log lines of `blackdetect` carry none of them
6. **Work that cannot change the result is left out**: with frequent IDR access units and the default minimum duration, black needs less than a tenth of the time of `blackdetect` (§11 open issue 4), and the report is that of a complete examination (§4.4). `blackdetect` examines every picture
7. **Exact judgment**: the thresholds are evaluated in decimal integer arithmetic (§5.1), so a judgment never depends on binary floating-point rounding
8. **Structured failure**: failures are returned as registry codes. `blackdetect` writes log lines

## 11. Open Issues

1. **Memory (resolved in 0.3-draft)**: Until version 0.2, a request held every picture between two IDR access units. Now the pictures are examined one after the other (§4.1). Measured on 300 pictures of 1920×1080 (libx264, 30 pictures per second, on a machine with 4 processors), with `--min-duration 0`: 58 MB when the only IDR access unit is the first sample, and 111 MB with an IDR access unit every 30 pictures, where four groups are in progress at once; there 24 MB with the default minimum duration. Version 0.4, which decoded the pictures of a request one after the other, took 25 MB and 95 MB, version 0.3 took 44 MB and 130 MB, version 0.2 took 937.9 MB and 469.7 MB. `blackdetect` of ffmpeg 9.1 took 92 to 95 MB
2. **Edit list (resolved in 0.3-draft)**: black examines what the movie shows, with all parts of the edit list (§3.2)
3. **More than one sample description**: rejected in this version (§3.3). It was checked with a hand-built file only; no file of this kind from other software was available
4. **Speed**: on the two 1920×1080 inputs of issue 1, without black parts, on the same machine; medians of seven runs each, in turn with `blackdetect` of ffmpeg 9.1 with its default threads

   | IDR access units | Minimum duration | black | ffmpeg 9.1 |
   |---|---|---|---|
   | every 30 pictures | 2 s | 0.04 s | 0.81 s |
   | every 30 pictures | 0.1 s | 0.63 s | 0.79 s |
   | every 30 pictures | 0 | 1.06 s | 0.84 s |
   | the first sample only | 2 s | 1.19 s | 0.94 s |
   | the first sample only | 0.1 s | 1.48 s | 0.92 s |
   | the first sample only | 0 | 1.49 s | 0.89 s |

   The more of the movie is black, the more pictures are examined. With a single IDR access unit, everything that other pictures refer to has to be decoded. Version 0.4 needed 2.93 s for the last row. The rest is the speed of the decoder. Measured on one machine and two inputs only
5. **Other codecs and formats**: the acceptance range is that of the backends (H.264 with any chroma format and up to 14 bits, HEVC with any chroma format and up to 16 bits, AV1 and VP9 with up to 12 bits, VP8, MPEG-2, Motion JPEG, FFV1, H.261, Theora, and PNG, GIF, WebP, Hap and uncompressed pictures without transparent pixels. H.264 and MPEG-2 can be interlaced. A picture with two fields is examined as one)
6. **Declared sample counts (resolved in 0.3-draft)**: the movie model refuses a track with more samples than the file has bytes (movie-model-spec.md §3.5), and an edit list that repeats the media too often (§3.2)
7. **Parameter sets in front of a request**: a request has the parameter sets of the configuration record and those in its own samples. If an IDR access unit relies on parameter sets that stand only in the samples of an earlier request, black decodes with the wrong ones (frame specification §13 states the same limit and why such a file is damaged)

## 12. Versioning Policy

- The version of this document is `major.minor`. Additions that do not break existing users (a new report field, a new check) raise the minor version; a change to the definition of §5, to the meaning of a report field or to an error condition raises the major version
- While in draft the document may change without notice; changes are recorded in the Change History

## Change History

- 0.1-draft (2026-12-18): first version
- 0.2-draft (2026-12-18): requests are processed on worker threads (§4.3 added; §2.5, §4.1 and §4.2 state that the report and the error returned do not depend on the number of threads, and that memory is that of up to as many requests as there are worker threads). The definition of detection, the report and the error conditions are unchanged. Measurements of §11 taken again after the backend's speed-up
- 0.3-draft (2026-12-24): **black examines what the movie shows** (§1, §3.2). Until now it examined every sample of the track and used the edit list only for a shift. Of a file that was cut without re-encoding, it therefore also reported black pictures in front of the cut, with negative times, and `input.duration` and `black_ratio` contained them; and it read the length of an empty edit in front of the first picture wrongly, so that all times were wrong. ffmpeg `blackdetect` leaves such pictures out as well
  - Input (§3): the file is read with the movie model. Fragmented files are read (until now `corrupt_file / no_keyframe`). Only the needed parts of the file are read, and the pictures behind the last one that is shown are not decoded (§4.1)
  - Segments (§5.3): a run ends at a pause. `start_pts`, `end_pts` and `timescale` are in a finer unit if the timescale of the track cannot express the times (§3.2)
  - Decoding (§4): the pictures are taken from the backend one after the other, with the sequential form of the backend contract specification 0.5. The memory in use no longer depends on the distance between two IDR access units (§11 open issue 1)
  - Errors (§8): `no_samples` replaces `no_keyframe`; `unsupported_edit_list` and `external_media_data` are new. An `avcC` without a PPS is `corrupt_file / missing_required_box` instead of `invalid_argument / invalid_request`
- 0.4-draft (2026-12-25): **pictures that no segment can contain are not examined** (§4.4 added; §1, §2.4, §2.5 and §4.1 to §4.3 changed). The definition of detection and the reported segments are unchanged
  - Report (§6): new field `summary.examined_frames`. The numbers of `black_recount` are those of the examined pictures
  - Verification (§7): `frame_count` checks that every picture was examined that the report depends on. The second count of `black_recount` counts the pixels that are not black
  - Errors (§4.2): damage in a picture that is not decoded, and another size or range of it, is not reported any more. `--min-duration 0` examines everything
- 0.5-draft (2026-12-25): **threads without a group help with the pictures of a request** (§4.1, §4.3), so that movies with few IDR access units no longer depend on one thread. The definition of detection, the report and the pictures that count as examined are unchanged. If both the headers of an access unit and its picture data are damaged, the error is that of the headers (backend contract 0.9 §8)
- 0.5-draft correction (2027-01-01): MPEG transport streams are read (mpegts-spec.md). New field `input.left_out` (§6)
- 0.6-draft (2027-01-01): HEVC (§3.3, §4.1, §5.1, and §7.8 of the backend contract specification). Samples with more than 8 bits are examined with all their bits. `input.codec_name` is the codec of the track
- 0.7-draft (2027-01-01): AV1 and VP9 (§3.3, §4.1, §5.1, and §7.9 of the backend contract specification)
- 0.8-draft (2027-01-02): VP8 and MPEG-2 (§4.1, and §7.10 and §7.11 of the backend contract specification)
- 0.9-draft (2027-01-02): **The luma of pictures in G, B and R is formed from all three planes** (§5.1). Until now their first plane, G, was taken for it, so that a magenta picture was reported as black. Motion JPEG and PNG in movies (§1)
- 0.10-draft (2027-01-02): animations in GIF and WebP, and FFV1 (§1). A movie with pictures that are transparent in parts is refused, because nothing states what is behind them
- 0.11-draft (2027-01-02): uncompressed pictures, Hap, H.261, Theora and animated PNG (§1)
