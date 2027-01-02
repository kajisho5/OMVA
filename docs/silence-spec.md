# OMVA silence Component Specification (Stage 3, Second Component) v0.4 Draft

Created 2026-12-05. Revised 2026-12-23 (v0.2), 2026-12-25 (v0.3) and 2027-01-02 (v0.4). The implementation specification for silence, the second component of Stage 3, "Measure and Adjust," in §4 of the overall design v0.3 (video-editing-engine-overall-design.md). Prerequisites: the loudness specification (omva-stage3-loudness-spec.md), the probe contract specification 0.3 (how a WAV file is read), the actual CLI, report, and error classification of the existing components (probe / remux / cut / extract / join / decode / loudness), and actual measurements of the silencedetect filter of ffmpeg 9.1 (§8 of this document).

Status: Draft. The reference implementation silence v0.1 has been implemented; its acceptance tests are in tests/silence/run_tests.py. v0.2 reads the file by the rules of the probe specification (§3, §7); v0.3 takes the sound part by part and changes how the two scans go through it (§5.2); v0.4 corrects the minimum number of samples (§2.4). The reference implementation follows all of them.

## 1. Role and Responsibility

- **Detects and reports silent segments** in audio. In light of the principle of one component = one responsibility (overall design §2.1-2), the responsibility of silence is limited to "detection of segments at or below the threshold, and measured reporting of their boundaries." Cutting segments out, removing them, and measuring loudness are not the responsibility of silence (cutting is the responsibility of cut; loudness is the responsibility of loudness)
- silence **creates no output file**. The deliverable is the report only, and the input file is not rewritten either (overall design §2.2-8, "do not break")
- The definition of detection is §2 of this document; agreement with the output of ffmpeg silencedetect is not the definition (overall design §8, "Independence of Semantics"). However, for comparability during the migration period, the parameter default values and the formula for judging silence are deliberately aligned with silencedetect (§2.3)

## 2. Definition of Detection

### 2.1 Sample Values

- The PCM samples of the input WAV are read as amplitude values v per channel. Normalization is the same as in loudness (for a signed n-bit integer, v = raw value / 2^(n-1); for pcm_u8, v = (raw value − 128) / 128). The range of v is from -1.0 to 1.0 inclusive
- A "frame" means the set of samples of all channels at the same point in time. Frame indices are 0-based and agree with the number of samples per channel

### 2.2 Silent Frames

- Let the threshold (dBFS) be T, and the amplitude threshold be A = 10^(T/20)
- A frame is **silent** if and only if |v| <= A holds for **all channels** of that frame (if even one channel exceeds it, the frame is not silent). The comparison is less-than-or-equal (<=), and an amplitude exactly equal to A is counted as silent
- A mode that judges per channel (the equivalent of ffmpeg's mono option) is outside the scope of v0.1 (open question §9-2)

### 2.3 Parameters

| Parameter | Default value | Definition |
|---|---|---|
| Threshold T (--threshold) | -60 dBFS | A numeric value in dBFS. A trailing "dB" (case-insensitive) is accepted. It must be 0 or less. A = 10^(T/20), and the default value -60 gives A = 0.001, which is equal to the noise default value 0.001 of ffmpeg silencedetect |
| Minimum duration D (--min-duration) | 2.0 seconds | A number of seconds, 0 or more. Conversion to a sample count is in §2.4 |

### 2.4 Segments

- A **silence run** is a maximal sequence of consecutive silent frames. It is expressed by the start sample s (the index of the first silent frame), the end sample e (the index of the last silent frame + 1, an exclusive end), and the length L = e − s (a number of samples)
- The minimum sample count M is M = ceil(D × sample_rate) for D as it is written. In numbers of 64 bits the product can lie above a whole number by its rounding error, as with 1.1 × 48,000. So it is made smaller by 10^−15 of itself first
- A silence run is **reported as a segment** if and only if L >= M. A run with L < M is not reported (it is not silently discarded: the fact that it was not reported can be read from the summary counts, which count only segments. Aggregation of short runs themselves is open question §9-5)
- A run that starts at the beginning of the file (s = 0) and a run that ends at the end of the file (e = the total number of frames) are handled by the same rule. A run at the end is reported as closed at the end of the file
- The representation of a segment in seconds is start = s / sample_rate, end = e / sample_rate, duration = L / sample_rate, output to 6 decimal places (the manner of numeric notation of the probe specification). Seconds are for display; the authoritative boundaries are the sample indices

### 2.5 Measured Values Reported Alongside

- The sample peak of the entire input (the maximum of |v| over all channels and all frames) is reported alongside, in dBFS. For a peak amplitude P, peak_dbfs = 20 × log10(P). If P = 0 (all samples are 0), it is not made numeric and is set to null
- For each segment as well, the peak within that segment is reported alongside by the same definition (if everything within the segment is 0, null)

## 3. Input Interface

- The format of the input is decided by §3 of the probe specification, and a WAV file is read by §7 there, as in loudness
- Input is limited to **PCM WAV files**. silence does not accept compressed audio directly
  - Assumed main path: the output WAV of the base decode (decode: AAC-LC / MP3 → WAV output), and the same input range as loudness. The accepted PCM formats are the same as in loudness §3 (pcm_s16le / pcm_s24le / pcm_s32le / pcm_u8. float WAV is not accepted)
  - Channels: mono / stereo are the scope of v0.1. 3 channels or more are rejected with `unsupported_format` (the same restriction as loudness v0.1. Open question §9-3)
  - Sample rate: arbitrary
- If a movie, MPEG audio, FLAC, AC-3, E-AC-3 or a file of AAC frames is passed directly, it is not processed silently; it is rejected with `unsupported_format / decode_required`, and the message includes that decode must be run first (following the precedent of loudness and extract). All other formats, which decode does not read either, are `unsupported_format / unsupported_format`; `details.format` names the format if it is one of the table in §3 of the probe specification

## 4. CLI

```
silence [--format json|xml|csv] <input.wav> [--threshold <dB>] [--min-duration <seconds>]
```

- It performs measurement only, and creates or rewrites no file at all
- Exit codes and the manner of input/output are unified with the existing components: success 0 / structured error 1 (JSON on stderr) / a syntax error in the arguments is an error of the category `usage` with 2
- If a parameter value is invalid (not a number, a positive threshold, a negative minimum duration, etc.), it is `invalid_argument / invalid_range`

## 5. Verification Design (Common Flow: Entry Probe → Execution → Cross-Check by Internal Re-Measurement)

Because silence creates no output file, the target of the exit probe is "the detection result itself." Detection is performed by two independent scans, cross-checked, and only then reported.

### 5.1 Entry (Before Execution)

- The input is actually measured by the rules of the probe specification §7, obtaining that it is WAV/PCM, and the sample_rate, channels, and total number of frames (the value declared in the header)

### 5.2 Internal Re-Measurement and Cross-Check

- Both scans take the sound part by part, as it is read. It is never in memory as a whole, and the result does not depend on the parts
- First scan: goes through the sound in blocks and takes the largest absolute value of each. No block is longer than M (§2.4). A run that begins and ends within one block is therefore too short, and of a block that is not silent as a whole only the first and the last frame above the threshold matter. The values are compared as the integers that are stored: |raw value| <= floor(A × 2^(n-1)). This decides exactly as §2.2 does, because the product with a power of two is exact
- Second scan (re-measurement): compares the amplitudes as §2.2 states it, and goes through the sound in jumps. Behind the last frame that is known to be above the threshold, a segment needs M silent frames. The scan looks at the last of these first and goes backwards. If one of them is above the threshold, no segment begins in front of it, the frames in front of it need not be looked at, and the scan goes on behind it. If none is, a segment has been found, and its end is the next frame above the threshold. The idea is that of Boyer and Moore for finding a word in a text: what cannot be a part of the word is passed over
- It is confirmed that both have found the same sequence of segments (the sequence of s / e). To avoid a common-cause failure, the two have nothing in common but the samples: neither the comparison, nor the order in which they look at the frames, nor what they keep
- The following are cross-checked as `checks` (name / expected / actual / ok). The format is the same as in the existing components
  - `sample_count`: expected = the number of frames declared in the header, actual = the number of frames actually read. ok is exact agreement
  - `segments_rescan`: expected = the number of segments of the first scan, actual = the number of segments and the sequence of boundaries of the second scan. ok is complete agreement of the segment sequences
  - `segments_consistency`: the segments are in ascending order and non-overlapping, all lie within the range 0 <= s < e <= total number of frames, and the sum of the segment lengths agrees with total_silent_samples of the summary, which is formed from the segments of the second scan
- Success is returned as `verified: true` only when every check is ok. If even one disagrees, no report is returned, and failure is returned as `verification_failed / mismatch` (the rule of overall design §2.2-8, "output that fails verification is not left behind," is read for this component, whose output is a report, as "a report that fails verification is not returned")

## 6. Report Format

- The formats are unified with the existing components: `--format json|xml|csv`; on success, the report goes to stdout
- The JSON skeleton:

```json
{
  "input": { "path": "...", "format_name": "wav", "codec": "pcm_s16le", "sample_rate": 48000, "channels": 2, "samples": 240000, "duration": 5.000000, "sample_peak_dbfs": -12.04 },
  "parameters": { "threshold_db": -60.0, "threshold_amplitude": 0.001000, "min_duration": 2.0, "min_samples": 96000 },
  "segments": [
    { "start_sample": 48000, "end_sample": 168000, "start": 1.000000, "end": 3.500000, "duration": 2.500000, "peak_dbfs": null }
  ],
  "summary": { "segment_count": 1, "total_silent_samples": 120000, "total_silent_duration": 2.500000, "silent_ratio": 0.500000 },
  "verified": true,
  "checks": [
    { "name": "sample_count", "expected": "240000", "actual": "240000", "ok": true }
  ]
}
```

- Definitions of the fields:
  - `input.samples` is the number of frames per channel. `input.duration` is samples / sample_rate (to 6 decimal places). `input.sample_peak_dbfs` is as defined in §2.5, to 2 decimal places. If all samples are 0, null
  - `parameters.threshold_db` is the numeric value after interpretation (the "dB" suffix is not included). `parameters.threshold_amplitude` is A = 10^(T/20) to 6 decimal places. `parameters.min_samples` is the M of §2.4
  - `segments` is in ascending order of start sample. If there is no segment, it is an empty array (it is not made an error). `peak_dbfs` is as defined in §2.5, to 2 decimal places; if everything within the segment is 0, null
  - `summary.total_silent_samples` is the sum of the lengths of the reported segments. `summary.silent_ratio` is total_silent_samples / input.samples (to 6 decimal places). For input whose total number of frames is 0, silent_ratio is 0
- XML takes the component name (`silence`) as the root element, and represents input / parameters / segments / summary / checks by elements and attributes (the manner of loudness)
- CSV, as with probe, has no header and a fixed column order, with the following rows as the basis: an `input` row, a `parameters` row, a `segment` row for each segment, a `summary` row, a `check` row, and a `verified` row

## 7. Error Classification

Categories and codes are defined by the OMVA Error Taxonomy Registry 0.5. This section lists only the codes that silence references, together with their occurrence conditions in silence.

| category | code | Registry § | Occurrence condition in silence |
|---|---|---|---|
| io_error | file_not_found | §4.1 | The input file does not exist |
| io_error | io_error | §4.1 | Other read failures (the path does not name a regular file, there is no permission, etc.) |
| unsupported_format | unsupported_format | §4.3 | None of WAV, MP4/MOV and MP3 (`details.format` names the format if it is one of the table in §3 of the probe specification), outside the range of supported PCM formats, 3 channels or more, float WAV |
| unsupported_format | decode_required | §4.3 | A movie or a file of coded sound that decode reads was passed directly. Run it through decode first |
| corrupt_file | invalid_header | §4.4 | A value in the WAV header is invalid, or there are two fmt chunks or two data chunks |
| corrupt_file | missing_required_box | §4.4 | There is no fmt chunk or no data chunk |
| corrupt_file | truncated | §4.4 | The fmt chunk or the data chunk extends beyond the end of the file (`details` states `chunk`, `stated_bytes` and `present_bytes`), or the fmt chunk is less than 16 bytes |
| corrupt_file | no_audio_frames | §4.4 | The file starts with an ID3 tag, but nothing that can be read follows it |
| invalid_argument | invalid_range | §4.5 | A parameter is invalid (--threshold is not a number or is a positive value, --min-duration is not a number or is a negative value, etc.) |
| verification_failed | mismatch | §4.6 | A disagreement in the cross-check by internal re-measurement (§5.2) |

This specification defines no new codes; all codes listed above are referenced from the OMVA Error Taxonomy Registry 0.5.

## 8. Points Better than ffmpeg (silencedetect)

A declaration under principle 6 (overall design §2.1-6). The behavior of the comparison target is that of silencedetect in ffmpeg 9.1, measured on 2026-12-25 (until v0.2: ffmpeg 8.1.2):

- The parameters are noise (an amplitude ratio, default 0.001 = -60 dBFS), duration (default 2 seconds), and mono (default false = judgment over all channels)
- The output is lines of text on stderr (`silence_start: 1` / `silence_end: 3.500021 | silence_duration: 2.500021`). With the further filter `ametadata=mode=print:file=-` the same values appear on stdout as `lavfi.silence_start=1`
- **The positions are those of this component.** The end is the time of the first frame that exceeds the threshold, as in §2.4. If a sine wave that starts from a zero crossing follows digital silence [1.0, 3.5), both report 3.500021, one sample behind the end of the digital silence, because the first sample of the sine is 0. Both state a time of 2000.125375 seconds with all six decimals. Until v0.2, this section called the position of ffmpeg inexact, which was wrong
- Silence shorter than duration never appears. "There is no silence" and "there is silence but it is short" cannot be distinguished
- The parameters used, the measured values of the input (sample count, peak), the totals of the segments, and so on are not reported

The axes on which this component exceeds it are the following:

1. **The structured report is first-class**: segments, parameters, measured input values, and verification results are always returned structured, on stdout. silencedetect returns single values, on stderr or through a second filter, and the user side puts them together
2. **Boundaries as sample indices**: segment boundaries are reported as integer sample indices (start_sample / end_sample) as well, and seconds are derived from them. With silencedetect, the index has to be calculated from the seconds and the sample rate
3. **Measured values reported alongside**: the measured input (sample count, peak), the peak of each segment, and the total and ratio of silence are in the same report. With silencedetect, these cannot be obtained without separately running astats or probe
4. **Built-in verification**: detection is re-derived by an independent second scan, and success is returned only after the sequence of boundaries, the ranges, and the totals are cross-checked. silencedetect has no verification mechanism
5. **Self-descriptiveness**: because the parameters used (the threshold in dB and its conversion to amplitude, the minimum duration and its conversion to samples) remain in the report, the execution conditions can be reproduced from the result alone. No parameters remain in the log lines of silencedetect
6. **Structured failure**: if compressed audio is passed, decode_required is returned, and so on; failures are returned with a classification
7. **Speed and memory (Measured)**: see the table. The shortest of repeated runs, on 2026-12-25 on a virtual machine with 4 cores, 48 kHz stereo 16-bit PCM with the files in memory, ffmpeg 9.1 as a single program that needs 13 ms to start. These are measured values and no conformance condition

| Length | silence | silencedetect |
|---|---|---|
| 20 seconds | 0.006 s, 13 MB | 0.081 s, 31 MB |
| 5 minutes | 0.06 s, 13 MB | 0.44 s, 31 MB |
| 1 hour | 0.97 s, 13 MB | 4.4 s, 31 MB |

The axis in which this component is inferior is declared without concealment:

- **Scope of support**: only PCM WAV with 1 or 2 channels is supported, and a frame is judged over all channels together (§2.2, §3). ffmpeg accepts virtually any format and can also judge each channel on its own

## 9. Open Questions

1. Whether to also allow specification of the threshold as an amplitude ratio (ffmpeg's noise=0.001 form) as an alternative notation for --threshold
2. Whether a per-channel (mono) detection mode is needed (§2.2)
3. The range of support for 3 channels or more (§3)
4. Whether float WAV is acceptable (as in loudness §9-3, the handling is aligned with loudness)
5. Whether to put aggregation of short silence runs below the minimum duration (count, total sample count) in the summary (§2.4)
6. Whether merging of nearby segments (joining silences separated by a short non-silent gap, hysteresis in the judgment) is needed
7. Whether a per-channel peak for each segment needs to be reported alongside

## Change History

- v0.4 draft (2027-01-02): Silence that lasts exactly as long as the minimum duration is found for every duration (§2.4). Until now, `--min-duration 1.1` asked for 52,801 samples at 48,000 Hz instead of 52,800, and silence of exactly 1.1 s was not reported. The default of 2 s is not concerned.
- v0.3 draft (2026-12-25): The sound is taken part by part, and both scans were rewritten (§5.2). Until now the first one went frame by frame, the second one block by block, and the whole sound lay in memory as numbers of 8 bytes. The definition of detection is unchanged; in 896 runs over 448 files, every report was the same as before. §8 was measured anew with ffmpeg 9.1. It states speed, memory, and where this component is behind, and no longer claims that ffmpeg reports the end of a silence less exactly: both report the same position
- v0.2 draft (2026-12-23): The format of the input is decided, and a WAV file is read, by the rules of the probe specification 0.3 (§3). The consequences are those listed in the change history of the loudness specification v0.5. The definition of detection and all values for files that were accepted before are unchanged. The status line, which still said that the component was not implemented, was corrected
- v0.1 draft correction (2026-12-08): §7 reference unified to the OMVA Error Taxonomy Registry 0.1 (§4.x); restructured into the Registry's two-part form (referenced-codes list with occurrence conditions + declaration of no newly defined codes). No code, category, or meaning changed.
- v0.1 draft (2026-12-05): first version. Drafted as the second component of Stage 3
