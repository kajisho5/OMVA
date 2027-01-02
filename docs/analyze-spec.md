# OMVA analyze Contract Specification

| Item | Content |
|---|---|
| Document name | OMVA analyze Contract Specification |
| Version | 0.7-draft (2027-01-02) |
| Status | **Draft, unpublished**. The first implementation specification for "material map," a cross-cutting component that does not belong to any tier of overall design v0.3 §4 |
| Reference implementation | analyze v1 of kajisho5/OMVA (Rust, zero external crates). The description in this specification is based on the design decisions at the time of drafting and the actual behavior of each referenced component specification (probe 0.4 / decode 0.5 / silence 0.3 / loudness 0.6) |
| Primary standards and referenced specifications | ISO/IEC 14496-12 (ISO BMFF; structure of chpl), movie model specification v0.6 (key frames, and when the movie shows them), probe contract specification (definition of basic information), silence component specification (definition of silence intervals), loudness component specification (definition of loudness measurement), decode contract specification (which samples of AAC-LC / MP3 a file plays, and their quantization) |

## 1. Positioning of this specification

- analyze is a component that returns a "map" of the material as a structured report in a single invocation. The map is a machine-readable summary of the contents of the material, used by the user (primarily an AI agent) to grasp "what the material is and where things are within it" without having to re-play or re-decode the material
- As with probe, the contract of analyze refers to a promise concerning three points: **what it accepts (input), what it returns (output), and how it fails (errors)**. The implementation method is not included in the contract. However, this specification stipulates the derivation method for the values of each section to the extent necessary to guarantee "returning the same map for the same input"
- analyze does **not redefine anything**. For basic information, it directly references the definitions of the probe specification; for silence intervals, the definitions of the silence specification; for loudness values, the definitions of the loudness specification. What analyze newly defines is only "how sections are bundled together," "how section availability is expressed," "the audio measurement pipeline (§7)," and "derivation of keyframe times and chapters (§5 and §6)"
- analyze does **not produce output media**. Its deliverable is the report only, and it does not rewrite the input file either (overall design §2.2-8 "do not break"). When the report is written to a file (--output in §2.1), only that file becomes the target of writing
- Normative expressions: provisions in this specification written as "**must**" or "**must not**" are mandatory conditions for conformance. "**is output**" and "**is omitted**" define observable behavior of a conformant implementation. Places written as "In the current reference implementation, ..." are informative and not provisions

## 2. Interface

### 2.1 Invocation Form

```
analyze [--format <形式>] [--output <レポートパス>] [--overwrite] <ファイル>
```

- `<形式>` must be one of `json` / `xml` / `csv` (case-sensitive). If omitted, it defaults to `json`
- `--format` can be specified multiple times. In that case, the **last specification** takes effect
- When `--output` is specified, the report is written to that file instead of standard output, and nothing is written to standard output. If the value given for `--output` specifies the same path as the input file, it becomes io_error / output_is_input. If the output destination already exists and `--overwrite` is not given, it becomes io_error / output_exists (following the convention of existing components). These checks are performed before execution of the processing, and if they fail, no report is created
- When writing to --output, analyze first writes the generated report to a new file in the folder of the output path, the temporary file. Its name is the output path, the process number and `.part`, with a counter if this name exists. An existing file is never overwritten or deleted for this (movie model specification, §5.6). After the write completes, the temporary file is read back and verified byte-for-byte against the generated report; only once this verification succeeds is the temporary file renamed onto the output path. Until the rename succeeds, the output path itself is never touched, so on any failure — whether or not --overwrite was given — a pre-existing file at the output path retains its original contents. Failure to write the temporary file, or failure to rename it onto the output path, is reported as io_error / write_failed; failure of the read-back itself due to an I/O error is reported as verification_failed / probe_unavailable (the verification means could not be executed); a content mismatch found by the read-back is reported as verification_failed / mismatch. In every failure case, the temporary file is removed.
- `--overwrite` has no effect when `--output` is absent, and this is not treated as an error
- There must be exactly one positional argument (the file path). The order of options and the positional argument is free

### 2.2 Argument Syntax Errors (Usage Errors)

If any of the following applies, the implementation must treat it as a usage error, return an error of the category `usage` (Registry §3.1) with the usage `analyze [--format json|xml|csv] [--output <path>] [--overwrite] <file>` in `details`, and exit with exit code **2**. Nothing is written to standard output.

1. There is no positional argument, or there are two or more
2. The value for `--format` / `--output` is not given as a following argument (it is at the end of the argument list)
3. The value of `--format` is none of `json` / `xml` / `csv` (including the empty string)
4. There is an argument starting with `-` that is none of `--format` / `--format=` / `--output` / `--output=` / `--overwrite` (therefore, a file name starting with `-` cannot be specified)

### 2.3 Exit Codes and Output Destinations

| Situation | Exit code | Standard output | Standard error |
|---|---|---|---|
| Success (without --output) | 0 | Report from §13 | Nothing is written |
| Success (with --output) | 0 | Nothing is written (the report goes to the file) | Nothing is written |
| Processing failure | 1 | Nothing is written | Structured error from §14 (one line of JSON) |
| Argument syntax error | 2 | Nothing is written | An error of the category `usage` as one line of JSON |

### 2.4 Determinism and Environment Independence

- For the same file content, the implementation must always return byte-identical reports. The report must not include the file path, timestamps, or random numbers (however, `input.path` in §13 is the path string exactly as passed by the caller, and is included following the convention of existing components. If the notation of the path differs, the report will differ as well, but if the file content and the path are both the same, the report is identical)
- **Scope of byte-identity across implementations**: the byte-identical requirement of this section applies in full to the sections of the report that are derived from the container structure (`info`, `keyframes`, `chapters`), which follow probe's arithmetic and rounding rules (see probe section 2.4). For the measured sections (`silence`, `loudness`), the report is a deterministic function of the measurement samples produced by section 7, including the sample quantization specified in section 7.2; byte-identity therefore holds between any two implementations whose quantized measurement samples agree. Because the AAC/MP3 primary standards define only tolerance-based conformance for decoders, analyze does not, by itself, guarantee bit-identical decoded samples across independent decode implementations; that guarantee is the responsibility of the audio decode contract. With the reference decode implementation, the measured sections' values agree bit-for-bit with the standalone silence-detection and loudness-measurement components (section 16).
- No external process must be launched. Decoding and measurement are all performed by the implementation's own code
## 3. Input and Format Determination

- The accepted inputs are all formats that the probe specification reads (§3 there): **ISO BMFF (MP4 / MOV / M4A, etc.), MPEG audio (MP3, MP2, MP1), WAV, and the containers and pictures that are read as movies**, for which the rules for ISO BMFF apply. Below, "MP3" also stands for the other two layers of MPEG audio; their sound cannot be measured (§7.2)
- The procedure for format determination is identical to probe specification §3. An input of another format becomes an overall error of unsupported_format / unsupported_format
- For an input that has been successfully determined, the basic information (§4) is derived first. For an input whose basic information derivation becomes an overall error (no moov, corrupted box structure, etc.), that error becomes the overall error of analyze

## 4. Basic Information Section (info)

- The `info` section of the report includes, in exactly the same structure, values, and notation, the `streams` and `format` defined in probe specification §5 (ISO BMFF) / §6 (MPEG audio) / §7 (WAV). They are not redefined. In the reference implementation, the section is the result of the same code as probe
- The field omission rules and the notation and rounding of numeric values (probe specification §8.4) also follow the probe specification
- The `info` section is always output upon success. The section does not have a `status` (because, as stated in §3, if the basic information cannot be obtained it becomes an overall error)
## 5. Keyframe Map Section (keyframes)

### 5.1 Scope

- The scope is each track of an ISO BMFF input whose probe codec_type is `video`. For MP3 / WAV inputs, and for ISO BMFF inputs without a video track, `tracks` is an empty array (this is not treated as an error)
- The elements of `tracks` are arranged in the order in which the target tracks appear (ascending order of the streams index)

### 5.2 Definition of Derivation

- **Key frames** are the sync samples of the track, as the file states them (movie-model-spec.md §3.3 and §3.4): the samples that `stss` names, all samples if there is no `stss`, and in movie fragments the samples whose flags say so
- **Times** are the times at which the movie begins to show these pictures (movie-model-spec.md §4), in seconds on the timeline of the movie. The composition offsets, the edit list and the start time of a recording that does not begin at 0 are taken into account. These are the times of probe, cut and frame: `frame --time <time>` returns this very picture, and `cut --start <time>` begins with it
- A key frame that the movie does not show has no time in the list, for example one in front of the point at which the file was cut without re-encoding. A key frame that it shows more than once has one for each time. A last picture without a duration is shown (movie-model-spec.md §4.1)
- The times are in ascending order. They are expressed to 6 decimal places, rounded half away from zero from the exact fraction
- Whether a decoder can start at a key frame without the pictures in front of it is not examined. In files with open GOPs it cannot show all pictures behind it (frame contract specification §4.4)

### 5.3 Shape of Track Elements

- A track that could be derived: `{ "stream_index": <streams index>, "count": <length of the time sequence>, "times": [<seconds>, ...] }`
- A track that could not be derived: `{ "stream_index": <index>, "status": "unavailable", "code": <code from §14>, "message": <human-readable explanation> }`. In this case as well, the section as a whole retains `status: "ok"`, and the maps of other tracks are still returned (no track is silently dropped)
- The section itself always has `status: "ok"` and includes `tracks`

A file whose boxes or tables are damaged has no key frame map, because it ends with the overall error of the basic information (§4). The only code of a track element is therefore the following one, defined in Registry §4.3:

| Condition | code |
|---|---|
| The edit list plays a part of the track at another speed than 1.0, or repeats the media too often (movie-model-spec.md §4.4) | unsupported_edit_list |

## 6. Chapter Section (chapters)

### 6.1 Location and Reading

- Chapters are read from the ISO BMFF `chpl` box. The search order is: (1) `chpl` directly under `moov`, (2) `chpl` directly under `udta` directly under `moov`. Only the first one found is used
- For MP3 / WAV inputs, and for ISO BMFF inputs without a chpl, chapters are an empty list (this is not treated as an error)
- How to read the contents of the chpl box (offsets are from the start of the box content):
  - Byte 0 is the version. **A chpl whose version is not 1 is ignored and treated as having no chapters**
  - Offset 4–7 is reserved space, and is not read
  - The u8 at offset 8 is the chapter count N
  - Starting at offset 9, each chapter is a repetition of "start time (u64, big-endian, in units of **100 nanoseconds**) + title length (u8) + title (title-length bytes, UTF-8)"
  - If the declared N entries do not fit within the box's range, the chpl is treated as corrupted and becomes unavailable per §6.3
  - If a title is invalid as UTF-8, it is replaced with the replacement character (U+FFFD) (the same approach used for fourcc stringification in the probe specification)

### 6.2 Derivation of Fields

- Chapters are arranged in the order they appear within chpl, and `index` is a 0-indexed sequential number (not reordered by start time)
- `start` = start time (in units of 100ns) / 10,000,000 (seconds)
- `end` = the `start` of the next chapter. For the last chapter, if info.format.duration is defined, that value is used; if it is not defined, `end` is omitted (null is not returned)
- `title` = the title string. If the title length is 0, it is an empty string
- Times are expressed to 6 decimal places

### 6.3 Shape of the Section

- Normal case: `{ "status": "ok", "chapters": [ { "index": 0, "start": 0.000000, "end": 5.000000, "title": "..." }, ... ] }`
- If chpl is corrupted: `{ "status": "unavailable", "code": "truncated", "message": "..." }`, and `chapters` is not included
## 7. Audio Measurement Pipeline

The silence section (§8) and loudness section (§9) are computed against a common "measurement target sample sequence." This section defines the derivation of that sample sequence. The purpose is for analyze's measured values to match the output of the independent components silence / loudness, and to that end, analyze measures the **same samples** as the chain of independent components (decode → WAV → silence / loudness).

### 7.1 Selection of the Track to Measure

- The measurement target is the **first** stream among info.streams whose codec_type is `audio` (the one with the smallest index), that is, the track that decode selects without `--track`. This version does not provide a means of selecting an arbitrary track from multiple audio tracks (Open Question §17-3)
- For inputs with no audio stream at all, both the silence section and loudness section become unavailable per §11 (code: `no_audio_track`)
- The streams of WAV / MP3 input always consist of a single audio stream, which becomes the measurement target

### 7.2 Sample Derivation by Format

- **WAV**: Samples are read by the same rules that loudness / silence use to read from WAV. The accepted PCM formats are pcm_s16le / pcm_s24le / pcm_s32le / pcm_u8 (loudness specification §3.1), and normalization is defined as: for signed n-bit integers, v = raw value / 2^(n-1); for pcm_u8, v = (raw value − 128) / 128. Float WAV and other formats are unmeasurable (§11)
- **MP3 and ISO BMFF**: The samples **must** be those that decode writes for the same file (decode specification §4 to §6). They contain what the file plays: without priming and padding, with silence for the pauses between and inside the parts of a track, also if the samples are described in movie fragments, and also behind the end of the first file if another MP3 file was appended. In the reference implementation, both components run the same code (`omva::sound`). What decode refuses is unmeasurable (§11.2), among it all audio codecs of ISO BMFF other than aac, and MPEG audio of the layers I and II
- **Times that contradict the sound**: If the checks `drift` or `stream0.duration` of the decode specification §8.2 fail for the file, it is unmeasurable (§11.2, code: `mismatch`). decode writes no output for such a file, so there is nothing with which the values could agree
- **Quantization of decode results (important)**: The decode results of MP3 / AAC (sample values x in f32) must undergo, prior to measurement, the same quantization that the decode component applies when writing out to WAV (decode specification §7.2). That is, for each sample: "clamp x to [−1.0, 1.0], multiply by 32767.0, round (f32 round, with 0.5 rounding away from zero) to form i16, and set v = i16 value / 32768.0." This makes analyze's measurement samples bit-for-bit identical to "the samples obtained when decode's output WAV is passed to silence / loudness"
- The channel count and sample rate of the measurement samples are, for WAV, the declared values of fmt, and for decoding, the decoder's output values (for AAC, the values from AudioSpecificConfig; for MP3, the values from the frame header)

### 7.3 Scope of Measurement

- Measurement is performed only when the channel count is 1 or 2, the scope of silence / loudness. If a WAV has 0 or 3 or more, it is unmeasurable (§11, code: `unsupported_format`). decode refuses such a stream with a code of its own (§11.2)
- If decoding fails partway through (e.g., bitstream corruption), it is treated as unmeasurable, and the category / code of that failure is retained on the section side (§11). Measurement must not be performed using only the samples that could be partially decoded

## 8. Silence Section (silence)

- The definition of silent intervals is **authoritative in silence component specification §2** (including the determination of silent frames, the definition of intervals, and the minimum sample count M = ceil(D × sample_rate)). This specification does not redefine it
- Parameters are fixed to silence's default values: threshold T = −60 dBFS, minimum duration D = 2.0 seconds. v0.1 does not provide a means of changing the parameters (Open Question §17-4). The parameters used are recorded together within the section, so that the execution conditions can be reproduced from the result alone (the self-descriptiveness of silence specification §8-5)
- The content of the section includes the parts of the silence component's report excluding input (parameters / segments / summary), the stream_index of the measurement target, and the sample count, sample rate, and channel count obtained in §7. The field definitions and notation (peak_dbfs to 2 decimal places, seconds to 6 decimal places, threshold_amplitude to 6 decimal places) follow silence specification §6
- If measurement could not be performed, it becomes unavailable per §11

## 9. Loudness Section (loudness)

- The measurement items and definitions are **authoritative in loudness component specification §2** (Integrated Loudness / True Peak / Sample Peak / LRA / maximum values of Momentary and Short-term). Only measurement is performed; no normalization is done. This specification does not redefine it
- The content of the section is the same set of fields as the measurement mode's measurement in the loudness component, and the notation (Integrated / True Peak / Sample Peak / Momentary / Short-term to 2 decimal places, LRA to 1 decimal place) also follows loudness's convention. For inputs where measurement is not possible (e.g., all samples are 0), each value becomes null, the same as loudness, and the reason is recorded together in `note`. This is not unavailable, but rather null as the result of a successfully completed measurement (§11.2)
- If measurement could not be performed, it becomes unavailable per §11

## 10. Scene Section (scenes)

- Scene detection (detection of scene-change points) presupposes pixel decoding of video, and is a **future section** dependent on the video decode foundation
- In v0.1, the scene section must always be output in the following form regardless of the content of the input:

```json
"scenes": { "status": "unavailable", "code": "decode_required", "message": "scene detection requires the video decode foundation, which is not part of analyze v1" }
```

- The section **must not be silently omitted**. Regardless of the presence or absence of a video track (even for audio-only input), the section is always output. In a future version where the video decode foundation is introduced and scene detection is implemented, the shape of this section will be extended (§17-5)
## 11. Section Availability Model

### 11.1 Meaning of status

- Each section of the report (excluding info) has a `status` field, whose value is either `ok` or `unavailable`
- A section that is `unavailable` must always be accompanied by `code` (a code from the classification system in §14) and `message` (a human-readable explanation). The measurement value fields of that section are not included
- Even if one section is unavailable, the other sections are derived and returned as far as possible. **The failure of a section must not become the failure of the whole**. The only cases that become an overall error are §3 (failure of format determination or derivation of basic information), a file that can no longer be read while its sound is measured (io_error), and §12 (verification mismatch)

### 11.2 Conditions for unavailable (Audio Sections)

The silence section and the loudness section become unavailable in the following cases. Since both sections depend on the same sample sequence, in principle they become unavailable simultaneously:

| Condition | code |
|---|---|
| There is no audio stream | no_audio_track |
| The audio codec is not aac (ISO BMFF) | unsupported_codec |
| The WAV is outside the range of supported PCM formats (including float) | unsupported_format |
| The WAV has 0 channels, or 3 or more | unsupported_format |
| The times that the file states contradict its sound (§7.2) | mismatch |
| decode refuses the track or the stream, or decoding fails | the code of that failure (decode specification §10), such as unsupported_channel_config, no_samples or invalid_bitstream |

- However, as stated in §9, the inability to measure Integrated for input in which all samples are 0 is not unavailable (the measurement is established, and the value becomes null)

## 12. Verification Design (Common Flow: Entry probe → Execution → Cross-check by Internal Re-measurement)

Since analyze does not produce output media, the object of verification is "the map itself". The derivation of each section is re-derived by an independent second method, cross-checked, and then reported (the approach of the silence specification §5.2).

- The following are cross-checked as `checks` (name / expected / actual / ok). The format is identical to the existing component:
  - `audio_sample_count` (only when audio measurement was performed): expected = the sample count per channel that the file states, actual = the sample count per channel actually passed to the measurement. ok is an exact match. The definition of the stated value is as follows per format: for WAV, the frame count of the data chunk (data size / block_align). For AAC and MP3, the number of samples per channel that the decode specification derives from the tables or the frame headers (§5.3 and §6.4 there), which is the expected value of the check pcm_samples of the decode component
  - `silence_segments_rescan` (only when the silence section is ok): expected = the segment sequence from the first scan, actual = the segment sequence from the second scan of silence specification §5.2. ok is an exact match of the segment sequence (the sequence of start and end samples)
  - `keyframes_rescan` (only when there is one or more video tracks): expected = the keyframe time sequence from the first derivation, which goes through all shown pictures in the order of the movie, actual = the time sequence from a second derivation. This one works out the pieces from the edit list anew and goes through the key frames alone: for each it determines the next composition time of the track, and from that in which pieces it is shown. ok is an exact match across all tracks
- Only when all checks are ok is success returned with `verified: true`. If even one mismatch occurs, the report is not returned, and failure is returned with `verification_failed / mismatch` (the reinterpretation of the silence specification §5.2: a report that failed verification is not returned)
- For input in which not even one of the above checks is created (such as an ISO BMFF with no audio and no video), checks is an empty array, and verified is true
## 13. Output (Report Formats)

### 13.1 Overall Structure

The report consists of the following sections. The output order is fixed in this order.

1. `input`: `{ "path": <path string passed by the caller> }`
2. `info`: `{ "streams": [...], "format": {...} }` (§4)
3. `keyframes`: the section in §5
4. `chapters`: the section in §6
5. `silence`: the section in §8
6. `loudness`: the section in §9
7. `scenes`: the section in §10
8. `verified` and `checks`: §12

### 13.2 JSON

- The indentation is 2 spaces. A newline (LF) is appended at the end. String escaping follows the same JSON rules as probe specification §8.3
- Numeric notation: seconds (duration-type values) are fixed to 6 decimal places. Loudness-related values use the number of digits specified in §9. Integers are output as-is. Fields whose value cannot be obtained are **omitted** (null is not returned), except: (1) the loudness measurement value fields (§9), which may return null in accordance with loudness conventions; and (2) the silence section's segment `peak_dbfs` (referenced by §8), which is null when everything within the segment is 0, per silence specification §2.5. No other field may be null.
- Skeleton:

```json
{
  "input": { "path": "..." },
  "info": {
    "streams": [ { "index": 0, "codec_name": "h264", "codec_type": "video" } ],
    "format": { "format_name": "mov,mp4,m4a,3gp,3g2,mj2", "size": 123456 }
  },
  "keyframes": { "status": "ok", "tracks": [ { "stream_index": 0, "count": 4, "times": [0.000000, 3.000000, 6.000000, 9.000000] } ] },
  "chapters": { "status": "ok", "chapters": [ { "index": 0, "start": 0.000000, "end": 5.000000, "title": "Opening" } ] },
  "silence": { "status": "ok", "stream_index": 1, "sample_rate": 48000, "channels": 2, "samples": 480000,
    "parameters": { "threshold_db": -60.0, "threshold_amplitude": 0.001000, "min_duration": 2.0, "min_samples": 96000 },
    "segments": [ { "start_sample": 48000, "end_sample": 168000, "start": 1.000000, "end": 3.500000, "duration": 2.500000, "peak_dbfs": null } ],
    "summary": { "segment_count": 1, "total_silent_samples": 120000, "total_silent_duration": 2.500000, "silent_ratio": 0.500000 } },
  "loudness": { "status": "ok", "stream_index": 1,
    "measurement": { "integrated_lufs": -23.04, "true_peak_dbtp": -1.20, "sample_peak_dbfs": -1.31, "lra_lu": 6.2, "momentary_max_lufs": -10.11, "shortterm_max_lufs": -12.34 } },
  "scenes": { "status": "unavailable", "code": "decode_required", "message": "scene detection requires the video decode foundation, which is not part of analyze v1" },
  "verified": true,
  "checks": [ { "name": "audio_sample_count", "expected": "480000", "actual": "480000", "ok": true } ]
}
```

### 13.3 XML

- The first line outputs `<?xml version="1.0" encoding="UTF-8"?>`. A newline (LF) is appended at the end
- The root element is `analyze`. Sections are represented as elements, scalar values as attributes, and repeated elements (stream / track / chapter / segment / check) as child elements (following the convention of silence / loudness). A section with status unavailable is represented using attributes only, as in `<scenes status="unavailable" code="..." message="..."/>`
- Attribute value escaping follows the same XML rules as probe specification §8.3

### 13.4 CSV

- No header row is attached (following the decision in probe specification §11.5). Lines end with LF
- The row types and column order are fixed:
  - `input, path`
  - stream rows and format rows of info: same column order as the CSV in probe specification §8.3 (the row begins with `stream` / `format`)
  - `keyframe, stream_index, ordinal, time` (one row per keyframe; ordinal starts at 0)
  - `chapter, index, start, end, title` (if `end` is omitted, the field is left blank)
  - `silence_parameters, stream_index, sample_rate, channels, samples, threshold_db, threshold_amplitude, min_duration, min_samples` (only when the silence section is ok)
  - `segment, start_sample, end_sample, start, end, duration, peak_dbfs` (one row per segment; if peak_dbfs is null, the field is left blank)
  - `silence_summary, segment_count, total_silent_samples, total_silent_duration, silent_ratio` (only when the silence section is ok)
  - `loudness, stream_index, integrated_lufs, true_peak_dbtp, sample_peak_dbfs, lra_lu, momentary_max_lufs, shortterm_max_lufs` (only when the loudness section is ok; null values are left blank)
  - `unavailable, section, code, message` (one row per unavailable section; section is one of `chapters` / `silence` / `loudness` / `scenes`. A per-track unavailable for keyframes is expressed as `unavailable, keyframes[<stream_index>], code, message`)
  - `check, name, expected, actual, ok`
  - `verified, true|false`
- The quoting rules for values are the same as the CSV rules in probe specification §8.3
## 14. Error Classification

On failure, JSON in the same form as existing components is returned to standard error as a single line (with a trailing newline) (always JSON regardless of the value of --format):

```
{"error":{"code":"<コード>","category":"<カテゴリ>","message":"<人間向けの説明>"}}
```

- What is included in the contract is **category, code, and exit code**. The wording of message is not included in the contract. For the errors of the basic information, `details` follows as in the probe specification §9.
- This section follows OMVA Error Taxonomy Registry 0.8 §6: it (1) lists the codes this specification references, together with their occurrence conditions in analyze, and (2) declares the codes this specification newly defines.

### 14.1 Referenced codes

The only overall errors that analyze returns are the following. Each code is defined in OMVA Error Taxonomy Registry 0.8 at the section noted; the Condition column states its occurrence condition in analyze specifically.

| category | code | Registry § | Condition |
|---|---|---|---|
| io_error | file_not_found | §4.1 | The specified path does not exist, and reading fails as "does not exist" |
| io_error | io_error | §4.1 | Other read failures (the path does not name a regular file, there is no permission, and others) |
| io_error | output_exists | §4.1 | The output destination of --output already exists and --overwrite is not given |
| io_error | output_is_input | §4.1 | The output destination of --output is identical to the input |
| io_error | write_failed | §4.1 | Failure to write the report to --output, per the write procedure of §2.1 (writing or renaming the temporary file fails) |
| unsupported_format | unsupported_format | §4.3 | In the determination procedure of §3, it does not correspond to one of the formats that are read, or it is an MP4/MOV file that is not read (probe specification §9) |
| unsupported_format | external_media_data | §4.3 | The samples of a track lie in another file (probe specification §9) |
| corrupt_file | （basic-information derivation's own code; §4.4） | §4.4 | When the derivation of basic information (§4) results in an overall error, that error (one of truncated / invalid_header / missing_required_box / no_audio_frames) is returned as-is |
| verification_failed | mismatch | §4.6 | A mismatch in the cross-check of §12 |
| verification_failed | probe_unavailable | §4.6 | The re-derivation performed by the cross-check of §12 — the verification means for this component — could not be executed (including when the write-back verification of §2.1 cannot be executed due to an I/O failure during read-back) |

### 14.2 Newly defined codes

This specification defines no codes of its own. `requires_video_decode`, formerly defined in this section, is deprecated under OMVA Error Taxonomy Registry 0.8 §5 (Decision D1) and must not be reused; its meaning is now carried by `decode_required` (§4.3 of the Registry).

- Codes that appear only within a section (i.e., as the `code` of an unavailable section or track element) never become overall errors, and appear nowhere else in the report. The complete enumeration is:
  - keyframes track elements (§5.3): unsupported_edit_list
  - chapters (§6.3): truncated
  - scenes (§10): decode_required
  - silence / loudness (§11.2): no_audio_track / unsupported_codec / unsupported_format / mismatch, and — when decode refuses the input or decoding fails — the code of that failure, retained per §11.2. These are the codes of the categories unsupported_format and corrupt_file in the decode specification §10, except unsupported_output
- No other code may appear as the `code` of a section or track element. All of these codes are defined in OMVA Error Taxonomy Registry 0.8 (§4.3 for the unsupported_format family, §4.4 for the corrupt_file family, §4.6 for mismatch). None of them becomes an overall error by appearing in a section; the codes of §14.1 can additionally appear as overall errors.

## 15. Advantages over ffmpeg

A declaration of Principle 6 (Overall Design §2.1-6). If one attempts to obtain the same information with ffmpeg / ffprobe, a combination of multiple commands and text parsing becomes necessary:

1. **The map is assembled in a single call**: Basic information (ffprobe), keyframe times (ffprobe's packet scanning), chapters (ffprobe), silent intervals (ffmpeg silencedetect's stderr text), and loudness (ffmpeg loudnorm / ebur128's stderr text) are returned in a single structured report, without separate commands or log parsing
2. **Does not stay silent about missing sections**: Information that cannot be obtained is explicitly indicated, per section and per track, with `unavailable` and a reason code. The ffmpeg family does not distinguish between "not appearing in output" meaning "absent" and meaning "failed"
3. **Boundaries are accurate at the sample level**: The boundaries of silent intervals have correct sample indices according to the definition of silence, and analyze returns the same values (measured deviations in silencedetect's second-based display are documented in silence specification §8)
4. **Built-in verification**: Each section of the map is returned after being cross-checked against an independent re-derivation, and `verified` and `checks` are bundled in. There is no equivalent mechanism in the ffmpeg family
5. **Cross-checkability of measured values**: Because audio measurement is computed with the same samples and the same definitions as the independent components (silence / loudness), the values from analyze and the values from the independent components can be cross-checked mechanically
## 16. Conformance Tests (Verifiability)

| Provision | Verification viewpoint | Method |
|---|---|---|
| §2.2 Usage errors | For each condition, exit code 2 and an error of the category `usage` as one line of JSON | Reproduction |
| §2.4 Determinism | Running the same input twice, the reports must match byte-for-byte | Fixture cross-check |
| §4 Basic information | The info section matches the output of probe (streams / format) | Fixture cross-check |
| §5 Keyframes | For a fixture built with a known GOP structure, the time sequence matches the times of its key frames calculated by hand. Without stss, it must be the times of all pictures. For files with B pictures, with an edit list that hides key frames, with an empty edit in front of the first picture, and for a fragmented copy: `frame --time <time>` **must** return a key frame that appears at this time, for every time in the list | Definition-based |
| §6 Chapters | For a fixture having chpl, start / end / title match. Versions other than 1 must be ignored | Definition-based |
| §7 Pipeline | For MP4 / MP3 input, the silent intervals of analyze match, sample by sample, the "output of silence against the output WAV of decode," and the loudness value matches "the output of loudness against the same WAV" (identical down to the post-rounding notation). Among the inputs are a fragmented copy of an MP4 file, which **must** give the silent intervals of the original, a file with a gap in its sound, and two MP3 files in a row | Fixture cross-check |
| §8/§9 Definition reference | For WAV input, analyze's silent intervals and loudness value match the output of the independent components | Fixture cross-check |
| §10 Scene section | For any input, scenes is always output as unavailable (decode_required) | Reproduction |
| §11 Availability | For an MP4 without audio, silence / loudness become unavailable with no_audio_track, while other sections are returned. For audio other than aac, unsupported_codec results. For a WAV with six channels, unsupported_format results. For sound whose stated times are three times as slow as its sample rate, mismatch results | Reproduction |
| §12 Verification | Each item of checks is ok and verified is true | Fixture cross-check |
| §14 Errors | A non-existent path → file_not_found, non-media → unsupported_format, an existing file for --output → output_exists, etc. | Reproduction |

## 17. Open Questions

1. Licensing and governance of the specification document (an open question shared with probe specification §13)
2. Whether an upper bound or summarization format is needed for inputs in which every picture is a key frame, so that the list of times becomes very long. (Whether the times take the edit list into account was open here until version 0.4. They do since version 0.5)
3. Whether a means of selecting among multiple audio tracks (--track) is necessary (§7.1)
4. Whether the silence section's parameters (--threshold / --min-duration) should also be made configurable in analyze (§8)
5. The future shape of the scene section: the detection algorithm (histogram difference, etc.) and threshold, and the field definitions of the section, to be decided together with the specification of the video decoding infrastructure (§10)
6. 5.1ch support for the loudness section (inheriting the same constraints as loudness specification §9-2)
7. Whether another chapter representation format (QuickTime chapters via a text track) should be read together with chpl. v0.1 targets only chpl
8. Whether the keyframe map should also include frame type (I/P/B) and pixel/packet information such as size
9. **Fragmented files.** Resolved in 0.5: all sections read them
10. (Resolved) **Memory.** Until 0.5 the measured samples and their filtered copy were held in memory, 8 bytes for each value. Ten minutes of stereo at 44.1 kHz took 0.82 GB. The sound is measured while it is read or decoded now (loudness specification §5.5, silence specification §5.2), and the same ten minutes take 13 MB

## Change History

- 0.7-draft (2027-01-02): names all formats that are read (§3). The sound of MP3 and PCM within movies is measured, as decode can decode it now
- 0.6-draft (2026-12-25): the sound is measured while it is read or decoded, with the revised silence 0.3 and loudness 0.6. The memory no longer grows with its length (§17-10). No value changes: in 980 runs (448 WAV files, 532 MP3, AAC and movie files), every report was the same as before
- 0.5-draft (2026-12-24): **the key frame times are times of the movie** (§5.2). Until now they were decode times: they left out the composition offsets and the edit list. In a file with B pictures they differed from the times at which the pictures appear unless its edit list made up for the offset, and in a file that was cut without re-encoding they counted from the hidden key frame on. A time from the list could therefore not be passed to cut or frame. Key frames that the movie does not show are no longer listed. The key frames of fragmented files are read (until now a count of 0). The codes invalid_header, missing_required_box and truncated can no longer occur in a track element; the basic information refuses such files (§5.3, §14.2). `keyframes_rescan` is a second derivation from the edit list and the composition times (§12). An MP4 or MOV file is no longer read into memory as a whole: a file of 2 GB took 2,051 MB, and now takes 14 MB. A read failure during the measurement is an overall error and no longer a code of the sections (§11.1). Correction in §14.2: the deprecated code is called `requires_video_decode`
- 0.4-draft (2026-12-24): follows the probe specification 0.4 and the decode specification 0.5. If a file states only in `iTunSMPB` which part of its sound is the recording, its length and its measured samples no longer contain the samples of the encoder. Until now, the times of all silences were about 48 ms late in such files
- 0.3-draft correction (2026-12-24): the temporary file has a name of its own (§2.1). Until now it was always called like the output with `.part` behind it, and a file of the user with this name was deleted
- 0.3-draft (2026-12-23): The audio sections measure the samples of the decode specification 0.4 (§7.2), and the reference implementation no longer has a decoder of its own. The values change where version 0.3 of decode was wrong: fragmented files were reported as empty; if the second of two MP3 files in a row begins with an ID3 tag, it was left out, or nothing was measured; pauses were left out; a track of which the file plays nothing was measured nevertheless; a recording whose stated times are slightly shorter than its sound was measured without its end if it has an edit list; and some MP3 and AAC streams were decoded wrongly or refused (decode specification, change history). A failure of the check on the times has the code mismatch (§11.2, §14.2). `audio_sample_count` compares with what the file states instead of with a number from the decoder (§12). Open question 9 now names only keyframes and chapters, and 10 is new
- 0.2-draft (2026-12-23): The info section and the decision on the format follow the probe specification 0.3 (§3, §4). The fields that are new there are therefore new here, and `width`, `height`, `codec_name`, `channels` and the lengths can differ from version 0.1 where that one was wrong. Files that probe refuses are refused with the same code and the same `details` (§14); `external_media_data` is new. Open question 9 states what the other sections do not read yet
- 0.1-draft correction (2026-12-23): the AAC measurement follows version 0.3-draft of the decode specification. Joint stereo is decoded as ISO/IEC 14496-3 defines it (decode specification §5.2). Until now, the right channel of many stereo files was measured as silent or too quiet, so their loudness was reported too low. Samples after the end that the file states are no longer measured (decode specification §5.3), and an edit list that cannot be applied makes the section unmeasurable. §7.2 and the definition of `audio_sample_count` (§12) refer to that specification.
- 0.1-draft correction (2026-12-09): added the §5.3 code assignment table (invalid_header / missing_required_box / truncated) for per-track unavailable in keyframes; replaced §14.2's final bullet with a complete enumeration of codes that may appear within a section (§5.3, §6.3, §10, §11.2); enumerated the exceptions to "omitted, never null" in §13.2 (loudness measurement fields and the silence section's segment peak_dbfs). The reference implementation already conformed to the §5.3 assignment and was not changed.
- 0.1-draft correction (2026-12-08): clarified the scope of the byte-identical requirement in section 2.4, distinguishing container-derived sections (which follow probe's arithmetic rules and are fully covered) from measured sections (which are byte-identical only to the extent that quantized decode samples agree across implementations, decoder bit-identity not being guaranteed by the AAC/MP3 primary standards).
- 0.1-draft correction (2026-12-08): §14 migrated to the OMVA Error Taxonomy Registry's two-part form (referenced codes with occurrence conditions, declared separately from newly defined codes); `decode_required` replaced by `decode_required` (Registry D1) throughout §10, §11, §13, §14, and §16, with the deprecated code's message text ("scene detection requires the video decode foundation, which is not part of analyze v1") kept unchanged; `write_failed` added to §14 as the overall error for --output write failures (Registry D3); the occurrence condition of `probe_unavailable` aligned with the Registry's definition (D4), naming the §12 re-derivation as the verification means for this component; §2.1's --output write procedure realigned with the frame/loudness components (write to a `.part` temporary file in the same directory, verify by byte-for-byte read-back, then rename, with the temporary file removed on any failure and any stale temporary file removed before writing). After this correction, analyze defines no codes of its own. The reference implementation was updated to match on the same day.
- 0.1-draft (2026-12-07): First edition. Drafted as the implementation specification for the new component analyze (material map). The definitions of basic information, silence, and loudness reference existing specifications, and the section availability model (§11) and the audio measurement pipeline (§7) were newly defined
